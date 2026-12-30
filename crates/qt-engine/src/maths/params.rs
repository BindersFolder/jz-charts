//! An indicator's settings as its `calc` reads them: `p = { ...defaults(id), ...params }`.
//!
//! The getters are the guard. JavaScript accepts anything for a setting (a length of `"14"`,
//! `2.5`, `0`, `null`) and each gives some result through its loose typing; the Rust ports are
//! written for well-typed settings only. A getter that finds something else returns
//! [`MathsError::Fallback`], and the whole call then runs in QuickJS, so the answer is still the
//! original's.

use super::{fallback, Result};
use serde_json::{Map, Value};

/// The largest whole-number setting the Rust ports take. Past it the call goes to QuickJS, which
/// runs under a deadline.
pub const INT_MAX: f64 = 1_000_000.0;

#[derive(Debug, Clone)]
pub struct Params {
    map: Map<String, Value>,
}

impl Params {
    /// `{ ...defaults, ...params }`. `params` is whatever the caller sent: only a plain object
    /// adds anything (spreading `null`, a number or `true` adds nothing; an array or a string adds
    /// index keys, which no indicator reads).
    pub fn new(defaults: &Map<String, Value>, params: Option<&Value>) -> Params {
        let mut map = defaults.clone();
        if let Some(Value::Object(m)) = params {
            for (k, v) in m {
                map.insert(k.clone(), v.clone());
            }
        }
        Params { map }
    }

    /// The raw value (`None` is `undefined`).
    pub fn raw(&self, key: &str) -> Option<&Value> {
        self.map.get(key)
    }

    /// A number setting, any finite value. Not a JSON number: fallback.
    pub fn num(&self, key: &str) -> Result<f64> {
        match self.map.get(key) {
            Some(Value::Number(n)) => match n.as_f64() {
                Some(x) if x.is_finite() => Ok(x),
                _ => fallback(format!("setting {key} isn't a finite number")),
            },
            _ => fallback(format!("setting {key} isn't a number")),
        }
    }

    /// A whole-number setting of at least `min` (and at most [`INT_MAX`]), as `f64` for
    /// arithmetic. Anything else: fallback. `min` is the smallest value the port was written and
    /// checked for (1 for a length, unless the port says otherwise).
    pub fn int_min(&self, key: &str, min: i64) -> Result<f64> {
        let x = self.num(key)?;
        if x.fract() != 0.0 || x < min as f64 || x > INT_MAX {
            return fallback(format!("setting {key} isn't a whole number from {min} up"));
        }
        Ok(x)
    }

    /// A length: a whole number of 1 or more, as `usize`.
    pub fn len(&self, key: &str) -> Result<usize> {
        Ok(self.int_min(key, 1)? as usize)
    }

    /// A text setting (a source, a select). Not a JSON string: fallback. Any text is fine: the
    /// ports follow the original's `===` and `switch` on it, default branch included.
    pub fn str(&self, key: &str) -> Result<&str> {
        match self.map.get(key) {
            Some(Value::String(s)) => Ok(s),
            _ => fallback(format!("setting {key} isn't text")),
        }
    }

    /// `p.source` for `source(bars, p.source)`: text, or `undefined` (then the original's default
    /// parameter gives "close").
    pub fn source(&self) -> Result<&str> {
        match self.map.get("source") {
            None => Ok("close"),
            Some(Value::String(s)) => Ok(s),
            _ => fallback("setting source isn't text"),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::maths::MathsError;
    use serde_json::json;

    #[test]
    fn getters_guard_their_types() {
        let d = json!({ "length": 14, "mult": 2.0, "source": "close" });
        let p = Params::new(d.as_object().unwrap(), Some(&json!({ "length": 20, "extra": 1 })));
        assert_eq!(p.len("length").unwrap(), 20);
        assert_eq!(p.num("mult").unwrap(), 2.0);
        assert_eq!(p.source().unwrap(), "close");
        for bad in [json!({ "length": 0 }), json!({ "length": 2.5 }), json!({ "length": "14" }), json!({ "length": null }), json!({ "length": 1e7 })] {
            let p = Params::new(d.as_object().unwrap(), Some(&bad));
            assert!(matches!(p.len("length"), Err(MathsError::Fallback(_))), "{bad}");
        }
        let p = Params::new(d.as_object().unwrap(), Some(&json!("abc")));
        assert_eq!(p.len("length").unwrap(), 14);
        assert!(matches!(p.num("nope"), Err(MathsError::Fallback(_))));
    }
}
