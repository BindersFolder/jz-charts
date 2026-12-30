//! A custom indicator's outputs, as QuickJS hands them over (`customSeries` in src/js/host.js).
//!
//! The Rust maths only ever reads a custom indicator's output series in rules (`left`/`right` of
//! a condition), so the host sends every array the indicator returned and nothing else. JSON can't
//! say NaN, `undefined` or an infinity, and a rule treats them differently from `null` (which
//! compares as 0), so each element travels tagged:
//!
//! | JS value                     | sent as        |
//! |------------------------------|----------------|
//! | a finite number              | the number     |
//! | NaN                          | `null`         |
//! | true / false                 | `true`/`false` |
//! | undefined (or a hole)        | `[0]`          |
//! | Infinity / -Infinity         | `[1]` / `[2]`  |
//! | null                         | `[3]`          |
//! | a string                     | `[4, "text"]`  |
//! | an object, by its primitive  | `[5, <tagged>]`|
//! | anything else (bigint, ...)  | `[6]`          |
//!
//! `[6]` anywhere, or a result that isn't a plain object, makes the call fall back to QuickJS.

use super::{fallback, JsVal, Obj, Result};
use serde_json::Value;

/// Decodes `customSeries`' answer: `{"series": {key: [tagged...]}}` or `{"bad": true}`.
pub fn decode(text: &str) -> Result<JsVal> {
    let v: Value = match serde_json::from_str(text) {
        Ok(v) => v,
        Err(e) => return fallback(format!("a custom indicator's answer didn't parse: {e}")),
    };
    let Some(Value::Object(series)) = v.get("series") else {
        return fallback("a custom indicator returned something that isn't a plain object");
    };
    let mut out = Obj::with_capacity(series.len());
    for (k, arr) in series {
        let Value::Array(a) = arr else { return fallback("a custom indicator's answer has the wrong shape") };
        // The usual case first: nothing but numbers and NaN.
        if a.iter().all(|x| x.is_number() || x.is_null()) {
            out.0.push((k.clone(), JsVal::Nums(a.iter().map(|x| x.as_f64().unwrap_or(f64::NAN)).collect())));
            continue;
        }
        let mut cells = Vec::with_capacity(a.len());
        for x in a {
            cells.push(cell(x)?);
        }
        out.0.push((k.clone(), JsVal::Arr(cells)));
    }
    Ok(JsVal::Obj(out))
}

fn cell(x: &Value) -> Result<JsVal> {
    Ok(match x {
        Value::Number(n) => JsVal::Num(n.as_f64().unwrap_or(f64::NAN)),
        Value::Null => JsVal::Num(f64::NAN),
        Value::Bool(b) => JsVal::Bool(*b),
        Value::Array(t) => match (t.first().and_then(Value::as_u64), t.get(1)) {
            (Some(0), _) => JsVal::Undef,
            (Some(1), _) => JsVal::Num(f64::INFINITY),
            (Some(2), _) => JsVal::Num(f64::NEG_INFINITY),
            (Some(3), _) => JsVal::Null,
            (Some(4), Some(Value::String(s))) => JsVal::Str(s.clone()),
            (Some(5), Some(p)) => JsVal::Opaque(Box::new(cell(p)?)),
            _ => return fallback("a custom indicator returned a value the Rust maths can't compare"),
        },
        _ => return fallback("a custom indicator's answer has the wrong shape"),
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::maths::MathsError;

    #[test]
    fn decodes_tagged_series() {
        let v = decode(r#"{"series":{"a":[null,1.5,2],"b":[null,[0],[1],[2],[3],[4,"x"],true,[5,[4,"[object Object]"]]]}}"#).unwrap();
        let o = v.as_obj().unwrap();
        let a = o.get("a").unwrap().as_nums().unwrap();
        assert!(a[0].is_nan() && a[1] == 1.5);
        let JsVal::Arr(b) = o.get("b").unwrap() else { panic!() };
        assert!(matches!(b[0], JsVal::Num(x) if x.is_nan()));
        assert_eq!(b[1], JsVal::Undef);
        assert_eq!(b[2], JsVal::Num(f64::INFINITY));
        assert_eq!(b[4], JsVal::Null);
        assert_eq!(b[5], JsVal::Str("x".into()));
        assert_eq!(b[7], JsVal::Opaque(Box::new(JsVal::Str("[object Object]".into()))));
        assert!(matches!(decode(r#"{"bad":true}"#), Err(MathsError::Fallback(_))));
        assert!(matches!(decode(r#"{"series":{"a":[[6]]}}"#), Err(MathsError::Fallback(_))));
    }
}
