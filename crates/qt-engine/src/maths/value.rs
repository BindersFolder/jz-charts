//! A JavaScript value, as far as the maths needs one: what an indicator returns, what a backtest
//! or the quant checks return, one element of an output series.
//!
//! `serde_json::Value` can't hold NaN, an infinity or `undefined`, and the original's results are
//! full of them (every series starts with NaN). So results are built from [`JsVal`] and written by
//! the two writers here:
//!
//! - [`JsVal::to_json`]: the text `JSON.stringify` gives (NaN, the infinities and an `undefined`
//!   array slot print `null`; an `undefined` property is left out; integer-like keys come first).
//! - [`JsVal::to_canon`]: a text that keeps every bit (numbers as the 16 hex digits of their
//!   bits), for comparing with the JavaScript in tests. tests/js/canon.mjs writes the same text
//!   from a JS value.

use serde_json::Value;
use std::borrow::Cow;
use std::fmt::Write as _;

#[derive(Debug, Clone, PartialEq)]
pub enum JsVal {
    Undef,
    Null,
    Bool(bool),
    Num(f64),
    Str(String),
    /// An array of numbers (the usual output series). A NaN stands for NaN or `undefined`: every
    /// reader of a series treats the two alike (JSON prints `null`, a rule on it is false).
    Nums(Vec<f64>),
    /// An array of booleans.
    Bools(Vec<bool>),
    /// Any other array.
    Arr(Vec<JsVal>),
    Obj(Obj),
    /// Some object that isn't plain data, known only by what it turns into when compared
    /// (`ToPrimitive`). Comes from custom indicators only.
    Opaque(Box<JsVal>),
}

/// A plain object: keys in the order they were set.
#[derive(Debug, Clone, PartialEq, Default)]
pub struct Obj(pub Vec<(String, JsVal)>);

impl Obj {
    pub fn new() -> Obj {
        Obj(Vec::new())
    }
    pub fn with_capacity(n: usize) -> Obj {
        Obj(Vec::with_capacity(n))
    }
    /// `o[key] = v`: replaces in place when the key exists, as JavaScript does.
    pub fn set(&mut self, key: impl Into<String>, v: impl Into<JsVal>) -> &mut Obj {
        let key = key.into();
        let v = v.into();
        match self.0.iter_mut().find(|(k, _)| *k == key) {
            Some(slot) => slot.1 = v,
            None => self.0.push((key, v)),
        }
        self
    }
    pub fn get(&self, key: &str) -> Option<&JsVal> {
        self.0.iter().find(|(k, _)| k == key).map(|(_, v)| v)
    }
    /// The entries in JavaScript's own order: integer-like keys ascending, then the rest as set.
    pub fn js_order(&self) -> Vec<(&str, &JsVal)> {
        let mut ints: Vec<(u32, &str, &JsVal)> = vec![];
        let mut rest: Vec<(&str, &JsVal)> = vec![];
        for (k, v) in &self.0 {
            match array_index(k) {
                Some(i) => ints.push((i, k, v)),
                None => rest.push((k, v)),
            }
        }
        if ints.is_empty() {
            return rest;
        }
        ints.sort_by_key(|x| x.0);
        ints.into_iter().map(|(_, k, v)| (k, v)).chain(rest).collect()
    }
}

/// A canonical array index ("0", "17", not "01" or "4294967295").
fn array_index(k: &str) -> Option<u32> {
    if k.is_empty() || k.len() > 10 || (k.len() > 1 && k.starts_with('0')) || !k.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    k.parse::<u64>().ok().filter(|n| *n < 4294967295).map(|n| n as u32)
}

impl From<f64> for JsVal {
    fn from(x: f64) -> JsVal {
        JsVal::Num(x)
    }
}
impl From<bool> for JsVal {
    fn from(x: bool) -> JsVal {
        JsVal::Bool(x)
    }
}
impl From<&str> for JsVal {
    fn from(x: &str) -> JsVal {
        JsVal::Str(x.to_string())
    }
}
impl From<String> for JsVal {
    fn from(x: String) -> JsVal {
        JsVal::Str(x)
    }
}
impl From<Vec<f64>> for JsVal {
    fn from(x: Vec<f64>) -> JsVal {
        JsVal::Nums(x)
    }
}
impl From<Vec<bool>> for JsVal {
    fn from(x: Vec<bool>) -> JsVal {
        JsVal::Bools(x)
    }
}
impl From<Vec<JsVal>> for JsVal {
    fn from(x: Vec<JsVal>) -> JsVal {
        JsVal::Arr(x)
    }
}
impl From<Obj> for JsVal {
    fn from(x: Obj) -> JsVal {
        JsVal::Obj(x)
    }
}
impl<T: Into<JsVal>> From<Option<T>> for JsVal {
    /// `None` is `null` (use [`JsVal::Undef`] by hand where the original leaves `undefined`).
    fn from(x: Option<T>) -> JsVal {
        x.map(Into::into).unwrap_or(JsVal::Null)
    }
}

/// What a comparison sees of a value: the result of `ToPrimitive` with the number hint.
#[derive(Debug, Clone, PartialEq)]
pub enum Prim<'a> {
    Undef,
    Null,
    Bool(bool),
    Num(f64),
    Str(Cow<'a, str>),
}

impl Prim<'_> {
    /// `Number(p)`.
    pub fn to_number(&self) -> f64 {
        match self {
            Prim::Undef => f64::NAN,
            Prim::Null => 0.0,
            Prim::Bool(b) => f64::from(u8::from(*b)),
            Prim::Num(x) => *x,
            Prim::Str(s) => crate::jsval::string_to_number(s),
        }
    }
}

/// `a < b` as JavaScript decides it (`None` is "undefined": one side is NaN).
pub fn js_less(a: &Prim, b: &Prim) -> Option<bool> {
    if let (Prim::Str(x), Prim::Str(y)) = (a, b) {
        // Strings compare by UTF-16 code units.
        return Some(x.encode_utf16().lt(y.encode_utf16()));
    }
    let (x, y) = (a.to_number(), b.to_number());
    if x.is_nan() || y.is_nan() {
        None
    } else {
        Some(x < y)
    }
}
/// `a < b`.
pub fn js_lt(a: &Prim, b: &Prim) -> bool {
    js_less(a, b) == Some(true)
}
/// `a > b`.
pub fn js_gt(a: &Prim, b: &Prim) -> bool {
    js_less(b, a) == Some(true)
}
/// `a <= b`.
pub fn js_le(a: &Prim, b: &Prim) -> bool {
    js_less(b, a) == Some(false)
}
/// `a >= b`.
pub fn js_ge(a: &Prim, b: &Prim) -> bool {
    js_less(a, b) == Some(false)
}

impl JsVal {
    /// `Array.isArray(v)`.
    pub fn is_array(&self) -> bool {
        matches!(self, JsVal::Nums(_) | JsVal::Bools(_) | JsVal::Arr(_))
    }

    /// `v.length` of an array (0 for anything else).
    pub fn len(&self) -> usize {
        match self {
            JsVal::Nums(a) => a.len(),
            JsVal::Bools(a) => a.len(),
            JsVal::Arr(a) => a.len(),
            _ => 0,
        }
    }
    pub fn is_empty(&self) -> bool {
        self.len() == 0
    }

    /// `v[i]` of an array: `Undef` outside it (a negative index too).
    pub fn at(&self, i: i64) -> JsVal {
        if i < 0 {
            return JsVal::Undef;
        }
        let i = i as usize;
        match self {
            JsVal::Nums(a) => a.get(i).map(|x| JsVal::Num(*x)).unwrap_or(JsVal::Undef),
            JsVal::Bools(a) => a.get(i).map(|x| JsVal::Bool(*x)).unwrap_or(JsVal::Undef),
            JsVal::Arr(a) => a.get(i).cloned().unwrap_or(JsVal::Undef),
            _ => JsVal::Undef,
        }
    }

    pub fn as_obj(&self) -> Option<&Obj> {
        match self {
            JsVal::Obj(o) => Some(o),
            _ => None,
        }
    }
    pub fn as_nums(&self) -> Option<&[f64]> {
        match self {
            JsVal::Nums(a) => Some(a),
            _ => None,
        }
    }

    /// `String(v)`.
    pub fn to_js_string(&self) -> String {
        match self {
            JsVal::Undef => "undefined".into(),
            JsVal::Null => "null".into(),
            JsVal::Bool(b) => b.to_string(),
            JsVal::Num(x) => crate::jsjson::number_to_string(*x),
            JsVal::Str(s) => s.clone(),
            JsVal::Nums(a) => a.iter().map(|x| crate::jsjson::number_to_string(*x)).collect::<Vec<_>>().join(","),
            JsVal::Bools(a) => a.iter().map(|x| x.to_string()).collect::<Vec<_>>().join(","),
            JsVal::Arr(a) => a
                .iter()
                .map(|x| match x {
                    JsVal::Undef | JsVal::Null => String::new(),
                    x => x.to_js_string(),
                })
                .collect::<Vec<_>>()
                .join(","),
            JsVal::Obj(_) => "[object Object]".into(),
            JsVal::Opaque(p) => p.to_js_string(),
        }
    }

    /// `ToPrimitive(v, number)`: what `<`, `>`, `<=`, `>=` compare.
    pub fn to_prim(&self) -> Prim<'_> {
        match self {
            JsVal::Undef => Prim::Undef,
            JsVal::Null => Prim::Null,
            JsVal::Bool(b) => Prim::Bool(*b),
            JsVal::Num(x) => Prim::Num(*x),
            JsVal::Str(s) => Prim::Str(Cow::Borrowed(s)),
            JsVal::Opaque(p) => match p.to_prim() {
                Prim::Str(s) => Prim::Str(Cow::Owned(s.into_owned())),
                Prim::Undef => Prim::Undef,
                Prim::Null => Prim::Null,
                Prim::Bool(b) => Prim::Bool(b),
                Prim::Num(x) => Prim::Num(x),
            },
            other => Prim::Str(Cow::Owned(other.to_js_string())),
        }
    }

    /// A parsed JSON value as a `JsVal` (arrays of numbers become `Nums`, of booleans `Bools`).
    pub fn from_json(v: &Value) -> JsVal {
        match v {
            Value::Null => JsVal::Null,
            Value::Bool(b) => JsVal::Bool(*b),
            Value::Number(n) => JsVal::Num(n.as_f64().unwrap_or(f64::NAN)),
            Value::String(s) => JsVal::Str(s.clone()),
            Value::Array(a) => {
                if !a.is_empty() && a.iter().all(Value::is_number) {
                    JsVal::Nums(a.iter().map(|x| x.as_f64().unwrap_or(f64::NAN)).collect())
                } else if !a.is_empty() && a.iter().all(Value::is_boolean) {
                    JsVal::Bools(a.iter().map(|x| x.as_bool().unwrap_or(false)).collect())
                } else {
                    JsVal::Arr(a.iter().map(JsVal::from_json).collect())
                }
            }
            Value::Object(m) => JsVal::Obj(Obj(m.iter().map(|(k, v)| (k.clone(), JsVal::from_json(v))).collect())),
        }
    }

    /// `JSON.stringify(v)` (`"null"` for a top-level `undefined`, as the host's `out()` does).
    pub fn to_json(&self) -> String {
        let mut s = String::with_capacity(256);
        self.write_json(&mut s);
        s
    }

    fn write_json(&self, out: &mut String) {
        match self {
            JsVal::Undef | JsVal::Null => out.push_str("null"),
            JsVal::Bool(b) => out.push_str(if *b { "true" } else { "false" }),
            JsVal::Num(x) => out.push_str(&crate::jsjson::number(*x)),
            JsVal::Str(s) => out.push_str(&crate::jsjson::quote(s)),
            JsVal::Nums(a) => {
                out.push('[');
                for (i, x) in a.iter().enumerate() {
                    if i > 0 {
                        out.push(',');
                    }
                    out.push_str(&crate::jsjson::number(*x));
                }
                out.push(']');
            }
            JsVal::Bools(a) => {
                out.push('[');
                for (i, x) in a.iter().enumerate() {
                    if i > 0 {
                        out.push(',');
                    }
                    out.push_str(if *x { "true" } else { "false" });
                }
                out.push(']');
            }
            JsVal::Arr(a) => {
                out.push('[');
                for (i, x) in a.iter().enumerate() {
                    if i > 0 {
                        out.push(',');
                    }
                    x.write_json(out);
                }
                out.push(']');
            }
            JsVal::Obj(o) => {
                out.push('{');
                let mut first = true;
                for (k, v) in o.js_order() {
                    if matches!(v, JsVal::Undef) {
                        continue;
                    }
                    if !first {
                        out.push(',');
                    }
                    first = false;
                    out.push_str(&crate::jsjson::quote(k));
                    out.push(':');
                    v.write_json(out);
                }
                out.push('}');
            }
            // Never printed in practice (custom outputs are printed by QuickJS itself).
            JsVal::Opaque(_) => out.push_str("{}"),
        }
    }

    /// The bit-keeping text (see the module comment and tests/js/canon.mjs).
    pub fn to_canon(&self) -> String {
        let mut s = String::with_capacity(1024);
        self.write_canon(&mut s, false);
        s
    }

    fn write_canon(&self, out: &mut String, in_array: bool) {
        match self {
            JsVal::Undef => out.push_str(if in_array { "#NaN" } else { "undefined" }),
            JsVal::Null => out.push_str("null"),
            JsVal::Bool(b) => out.push_str(if *b { "true" } else { "false" }),
            JsVal::Num(x) => canon_num(out, *x),
            JsVal::Str(s) => out.push_str(&crate::jsjson::quote(s)),
            JsVal::Nums(a) => {
                out.push('[');
                for (i, x) in a.iter().enumerate() {
                    if i > 0 {
                        out.push(',');
                    }
                    canon_num(out, *x);
                }
                out.push(']');
            }
            JsVal::Bools(a) => {
                out.push('[');
                for (i, x) in a.iter().enumerate() {
                    if i > 0 {
                        out.push(',');
                    }
                    out.push_str(if *x { "true" } else { "false" });
                }
                out.push(']');
            }
            JsVal::Arr(a) => {
                out.push('[');
                for (i, x) in a.iter().enumerate() {
                    if i > 0 {
                        out.push(',');
                    }
                    x.write_canon(out, true);
                }
                out.push(']');
            }
            JsVal::Obj(o) => {
                out.push('{');
                let mut first = true;
                for (k, v) in o.js_order() {
                    if matches!(v, JsVal::Undef) {
                        continue;
                    }
                    if !first {
                        out.push(',');
                    }
                    first = false;
                    out.push_str(&crate::jsjson::quote(k));
                    out.push(':');
                    v.write_canon(out, false);
                }
                out.push('}');
            }
            JsVal::Opaque(_) => out.push_str("\"<opaque>\""),
        }
    }
}

fn canon_num(out: &mut String, x: f64) {
    if x.is_nan() {
        out.push_str("#NaN");
    } else {
        let _ = write!(out, "#{:016x}", x.to_bits());
    }
}

/// How two canon texts differ, number by number.
#[derive(Debug, Default, Clone, PartialEq)]
pub struct CanonDiff {
    /// Numbers compared.
    pub numbers: usize,
    /// Numbers whose bits differ.
    pub differing: usize,
    /// The largest relative difference among them (infinite when one side is NaN or they differ in
    /// sign or one is zero).
    pub max_rel: f64,
    /// Where the texts first differ in a number: (byte offset in `a`, a's value, b's value).
    pub first: Option<(usize, f64, f64)>,
    /// The texts differ in something that isn't a number (shape, a string, a length): the first
    /// such place, with a little of each text around it.
    pub structure: Option<String>,
}

/// Compares two canon texts. Equal texts give `differing == 0 && structure.is_none()`.
pub fn canon_diff(a: &str, b: &str) -> CanonDiff {
    let mut d = CanonDiff::default();
    let (ab, bb) = (a.as_bytes(), b.as_bytes());
    let (mut i, mut j) = (0usize, 0usize);
    let num_end = |s: &[u8], from: usize| -> usize {
        let mut k = from + 1;
        while k < s.len() && (s[k].is_ascii_hexdigit() || s[k] == b'N' || s[k] == b'a') {
            k += 1;
        }
        k
    };
    let parse = |t: &str| -> f64 {
        if t == "#NaN" {
            f64::NAN
        } else {
            u64::from_str_radix(&t[1..], 16).map(f64::from_bits).unwrap_or(f64::NAN)
        }
    };
    let mut in_string = false;
    while i < ab.len() && j < bb.len() {
        if !in_string && ab[i] == b'#' && bb[j] == b'#' {
            let (ie, je) = (num_end(ab, i), num_end(bb, j));
            let (ta, tb) = (&a[i..ie], &b[j..je]);
            d.numbers += 1;
            if ta != tb {
                let (x, y) = (parse(ta), parse(tb));
                d.differing += 1;
                // An infinity on either side is an infinite difference ((x - y) / y would be NaN,
                // and f64::max drops NaN, so a finite against an infinite looked "close").
                let rel = if x.is_nan()
                    || y.is_nan()
                    || x.is_infinite()
                    || y.is_infinite()
                    || x == 0.0
                    || y == 0.0
                    || (x < 0.0) != (y < 0.0)
                {
                    if x == y {
                        0.0 // +0 against -0
                    } else {
                        f64::INFINITY
                    }
                } else {
                    ((x - y) / y).abs()
                };
                if rel > d.max_rel || d.first.is_none() {
                    d.max_rel = d.max_rel.max(rel);
                }
                d.first.get_or_insert((i, x, y));
            }
            i = ie;
            j = je;
            continue;
        }
        if ab[i] != bb[j] {
            let ctx = |s: &str, k: usize| {
                let from = s[..k].char_indices().rev().nth(60).map(|(p, _)| p).unwrap_or(0);
                let to = s[k..].char_indices().nth(60).map(|(p, _)| k + p).unwrap_or(s.len());
                s[from..to].to_string()
            };
            d.structure = Some(format!("at byte {i}: `{}` against `{}`", ctx(a, i), ctx(b, j)));
            return d;
        }
        if ab[i] == b'"' {
            // Track strings so a '#' inside one isn't read as a number (strings are JSON-quoted).
            let mut bs = 0;
            let mut k = i;
            while k > 0 && ab[k - 1] == b'\\' {
                bs += 1;
                k -= 1;
            }
            if bs % 2 == 0 {
                in_string = !in_string;
            }
        }
        i += 1;
        j += 1;
    }
    if i != ab.len() || j != bb.len() {
        d.structure = Some(format!("one text ends early (lengths {} and {})", a.len(), b.len()));
    }
    d
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn json_and_canon_writers() {
        let mut o = Obj::new();
        o.set("value", vec![f64::NAN, 1.5, -0.0, f64::INFINITY]);
        o.set("flags", vec![true, false]);
        o.set("10", 1.0);
        o.set("2", "x");
        o.set("skip", JsVal::Undef);
        o.set("mixed", vec![JsVal::Undef, JsVal::Null, JsVal::Str("a\"b".into()), JsVal::Num(f64::NAN)]);
        let v = JsVal::Obj(o);
        assert_eq!(v.to_json(), r#"{"2":"x","10":1,"value":[null,1.5,0,null],"flags":[true,false],"mixed":[null,null,"a\"b",null]}"#);
        assert_eq!(
            v.to_canon(),
            r##"{"2":"x","10":#3ff0000000000000,"value":[#NaN,#3ff8000000000000,#8000000000000000,#7ff0000000000000],"flags":[true,false],"mixed":[#NaN,null,"a\"b",#NaN]}"##
        );
    }

    #[test]
    fn comparisons_follow_javascript() {
        let p = |v: &JsVal| v.to_prim().to_number();
        assert_eq!(p(&JsVal::Null), 0.0);
        assert!(p(&JsVal::Undef).is_nan());
        assert!(js_ge(&JsVal::Null.to_prim(), &JsVal::Num(0.0).to_prim()));
        assert!(!js_ge(&JsVal::Undef.to_prim(), &JsVal::Num(0.0).to_prim()));
        assert!(js_gt(&JsVal::Bool(true).to_prim(), &JsVal::Num(0.5).to_prim()));
        assert!(js_lt(&JsVal::Str("10".into()).to_prim(), &JsVal::Str("9".into()).to_prim()), "two strings compare as text");
        assert!(js_gt(&JsVal::Str("10".into()).to_prim(), &JsVal::Num(9.0).to_prim()));
        let o = JsVal::Obj(Obj::new());
        assert!(js_ge(&o.to_prim(), &o.to_prim()), "[object Object] >= [object Object]");
        assert!(!js_ge(&o.to_prim(), &JsVal::Num(1.0).to_prim()));
        assert!(js_ge(&JsVal::Arr(vec![JsVal::Num(5.0)]).to_prim(), &JsVal::Num(5.0).to_prim()), "[5] >= 5");
        assert_eq!(JsVal::Nums(vec![1.0, 2.5]).at(1), JsVal::Num(2.5));
        assert_eq!(JsVal::Nums(vec![1.0]).at(-1), JsVal::Undef);
    }

    #[test]
    fn canon_diff_counts_numbers() {
        let a = r##"{"v":[#NaN,#3ff0000000000000,#4000000000000000],"s":"#x"}"##;
        assert_eq!(canon_diff(a, a).differing, 0);
        let b = r##"{"v":[#NaN,#3ff0000000000001,#4000000000000000],"s":"#x"}"##;
        let d = canon_diff(a, b);
        assert_eq!((d.numbers, d.differing, d.structure.is_none()), (3, 1, true));
        assert!(d.max_rel < 1e-15 && d.max_rel > 0.0);
        let c = r##"{"v":[#NaN,#3ff0000000000000],"s":"#x"}"##;
        assert!(canon_diff(a, c).structure.is_some());
        // A finite number against a same-sign infinity is an infinite difference, not "close".
        let d = canon_diff(r##"[#3ff0000000000000]"##, r##"[#7ff0000000000000]"##);
        assert_eq!((d.differing, d.max_rel), (1, f64::INFINITY));
    }
}
