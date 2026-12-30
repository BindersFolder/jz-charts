//! A JavaScript object as alerts.js keeps one in memory: keys in insertion order, and a key may
//! hold `undefined` (`watchlist: undefined`, `conditions: undefined` in `add`). Such a key is left
//! out of the JSON, but it keeps its place: a later `Object.assign` that sets it puts the value
//! there, not at the end, exactly as in JavaScript. Plus the few property reads of JSON values the
//! reference does (`input.conditions?.[0]?.left`, `lists[name]`).

use indexmap::IndexMap;
use serde_json::{json, Map, Value};

/// `None` is `undefined`.
pub type JsObj = IndexMap<String, Option<Value>>;

pub fn from_map(m: Map<String, Value>) -> JsObj {
    m.into_iter().map(|(k, v)| (k, Some(v))).collect()
}

/// `JSON.stringify` view: `undefined` keys dropped.
pub fn to_value(o: &JsObj) -> Value {
    Value::Object(o.iter().filter_map(|(k, v)| v.as_ref().map(|v| (k.clone(), v.clone()))).collect())
}

/// `o[k]` (own keys only).
pub fn get<'a>(o: &'a JsObj, k: &str) -> Option<&'a Value> {
    o.get(k).and_then(|v| v.as_ref())
}

/// `o[k] = v` (keeps the key's place when it already exists).
pub fn set(o: &mut JsObj, k: &str, v: Value) {
    o.insert(k.to_string(), Some(v));
}

fn array_index(k: &str) -> Option<usize> {
    if k.is_empty() || (k.len() > 1 && k.starts_with('0')) || !k.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    k.parse().ok()
}

/// `v?.[key]` on a JSON value: objects by key, arrays and strings by index (and `length`);
/// anything else (or `undefined`/`null`) gives `undefined`.
pub fn prop(v: Option<&Value>, key: &str) -> Option<Value> {
    match v? {
        Value::Object(m) => m.get(key).cloned(),
        Value::Array(a) => {
            if key == "length" {
                Some(json!(a.len()))
            } else {
                array_index(key).and_then(|i| a.get(i).cloned())
            }
        }
        Value::String(s) => {
            if key == "length" {
                Some(json!(s.encode_utf16().count()))
            } else {
                let u = array_index(key).and_then(|i| s.encode_utf16().nth(i))?;
                Some(Value::String(char::from_u32(u as u32).map(String::from).unwrap_or_else(|| "\u{FFFD}".into())))
            }
        }
        _ => None,
    }
}

/// `x ?? y`.
pub fn nullish_or(x: Option<Value>, y: impl FnOnce() -> Option<Value>) -> Option<Value> {
    match x {
        None | Some(Value::Null) => y(),
        x => x,
    }
}

/// `x || y`.
pub fn or_else(x: Option<Value>, y: impl FnOnce() -> Option<Value>) -> Option<Value> {
    if crate::jsval::truthy(x.as_ref()) {
        x
    } else {
        y()
    }
}

/// `a === b` for JSON values (objects and arrays only equal themselves, so never here).
pub fn strict_eq(a: Option<&Value>, b: Option<&Value>) -> bool {
    match (a, b) {
        (None, None) => true,
        (Some(Value::Null), Some(Value::Null)) => true,
        (Some(Value::Bool(x)), Some(Value::Bool(y))) => x == y,
        (Some(Value::Number(x)), Some(Value::Number(y))) => x.as_f64() == y.as_f64(),
        (Some(Value::String(x)), Some(Value::String(y))) => x == y,
        _ => false,
    }
}

/// `[...new Set(v || [])]`: the distinct items, in order. `Err` is the TypeError JavaScript throws
/// for a value that can't be iterated.
pub fn distinct(v: Option<Value>) -> Result<Vec<Option<Value>>, String> {
    if !crate::jsval::truthy(v.as_ref()) {
        return Ok(vec![]);
    }
    let not_iterable = |what: String| Err(format!("{what} is not iterable (cannot read property Symbol(Symbol.iterator))"));
    match v.unwrap() {
        Value::Array(items) => {
            let mut out: Vec<Option<Value>> = vec![];
            for x in items {
                let seen = !matches!(x, Value::Object(_) | Value::Array(_)) && out.iter().any(|y| strict_eq(y.as_ref(), Some(&x)));
                if !seen {
                    out.push(Some(x));
                }
            }
            Ok(out)
        }
        Value::String(s) => {
            let mut out: Vec<Option<Value>> = vec![];
            for c in s.chars() {
                let x = Value::String(c.to_string());
                if !out.iter().any(|y| y.as_ref() == Some(&x)) {
                    out.push(Some(x));
                }
            }
            Ok(out)
        }
        Value::Number(n) => not_iterable(format!("number {}", crate::jsjson::number_to_string(n.as_f64().unwrap_or(f64::NAN)))),
        Value::Bool(b) => not_iterable(format!("boolean {b}")),
        _ => not_iterable("object".into()),
    }
}

/// `x += 1` on a JSON value (`fired`): numbers add, strings append "1", `undefined` gives NaN.
pub fn plus_one(v: Option<&Value>) -> Value {
    match v {
        Some(Value::String(s)) => Value::String(format!("{s}1")),
        v => int_or_float(crate::jsval::to_number(v) + 1.0),
    }
}

/// A number value, kept integral when it is one (so it compares equal to parsed JSON).
pub fn int_or_float(x: f64) -> Value {
    if x.fract() == 0.0 && x.abs() < 9007199254740992.0 && !(x == 0.0 && x.is_sign_negative()) {
        json!(x as i64)
    } else {
        crate::jsjson::num(x)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn undefined_keys_keep_their_place() {
        let mut o = JsObj::new();
        set(&mut o, "id", json!("x"));
        o.insert("watchlist".into(), None);
        set(&mut o, "tf", json!("1D"));
        assert_eq!(crate::jsjson::stringify(&to_value(&o)), r#"{"id":"x","tf":"1D"}"#);
        set(&mut o, "watchlist", json!("Main"));
        assert_eq!(crate::jsjson::stringify(&to_value(&o)), r#"{"id":"x","watchlist":"Main","tf":"1D"}"#);
    }

    #[test]
    fn property_reads() {
        let v = json!({ "conditions": [{ "left": "rsi" }], "s": "ab" });
        assert_eq!(prop(prop(prop(Some(&v), "conditions").as_ref(), "0").as_ref(), "left"), Some(json!("rsi")));
        assert_eq!(prop(prop(Some(&v), "s").as_ref(), "1"), Some(json!("b")));
        assert_eq!(prop(Some(&json!(5)), "0"), None);
        assert_eq!(distinct(Some(json!(["a", "b", "a", 1, 1.0]))).unwrap(), vec![Some(json!("a")), Some(json!("b")), Some(json!(1))]);
        assert_eq!(distinct(Some(json!(null))).unwrap(), vec![]);
        assert!(distinct(Some(json!(5))).unwrap_err().starts_with("number 5 is not iterable"));
        assert_eq!(plus_one(Some(&json!(2))), json!(3));
        assert_eq!(plus_one(None), Value::Null);
    }
}
