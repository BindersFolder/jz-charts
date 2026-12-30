//! The indicator registry: what `INDICATORS`, `BY_ID`, `defaults(id)` and `compute(id, bars,
//! params)` are in indicators.js.
//!
//! The built-ins' descriptions (id, name, inputs, output keys) are not typed in by hand: they are
//! read from the original by `tests/gen/indicator-meta.mjs` into `builtin_meta.json`, embedded
//! here, and tests/maths_registry.rs checks them against the reference each run. The calc
//! functions come from `ind/*.rs`. Custom indicators come from QuickJS through [`Customs`].

use super::{fallback, guard_bars, Candle, Customs, JsVal, MathsError, Params, Result, OBJECT_PROTO_KEYS};
use serde_json::{Map, Value};
use std::collections::HashMap;
use std::sync::{Arc, LazyLock};

/// One input of an indicator.
#[derive(Debug, Clone, PartialEq)]
pub struct Input {
    pub key: String,
    /// `label` (a custom indicator may leave it out).
    pub label: Option<String>,
    /// `type`: "int", "float", "select", "source" or "time".
    pub kind: String,
    /// `default` (`None` is `undefined`).
    pub default: Option<Value>,
    /// `options` of a select.
    pub options: Option<Value>,
}

/// An indicator's description.
#[derive(Debug, Clone, PartialEq)]
pub struct Meta {
    pub id: String,
    pub name: Option<String>,
    pub inputs: Vec<Input>,
    /// The output keys, in order (`outputs.map(o => o.key)`).
    pub outputs: Vec<String>,
    /// A custom indicator (runs in QuickJS).
    pub custom: bool,
}

impl Meta {
    /// From `{ id, name, inputs: [{ key, label, type, default, options? }], outputs: [key] }`.
    pub fn from_json(v: &Value, custom: bool) -> Option<Meta> {
        let s = |x: Option<&Value>| x.and_then(Value::as_str).map(String::from);
        let inputs = v
            .get("inputs")?
            .as_array()?
            .iter()
            .map(|i| {
                Some(Input {
                    key: s(i.get("key"))?,
                    label: s(i.get("label")),
                    kind: s(i.get("type"))?,
                    default: i.get("default").cloned(),
                    options: i.get("options").cloned(),
                })
            })
            .collect::<Option<Vec<_>>>()?;
        let outputs = v.get("outputs")?.as_array()?.iter().map(|o| s(Some(o))).collect::<Option<Vec<_>>>()?;
        Some(Meta { id: s(v.get("id"))?, name: s(v.get("name")), inputs, outputs, custom })
    }

    /// `defaults(id)`: `{ key: default }` for every input.
    pub fn defaults(&self) -> Map<String, Value> {
        let mut m = Map::new();
        for i in &self.inputs {
            if let Some(d) = &i.default {
                m.insert(i.key.clone(), d.clone());
            }
        }
        m
    }

    /// This indicator's entry in `GET /api/indicators` (and what ptq.js reads from `BY_ID[id]`):
    /// `{ id, name, inputs: [{ key, type, default, options? }], outputs: [key] }`.
    pub fn list_entry(&self) -> Value {
        let mut m = Map::new();
        m.insert("id".into(), Value::String(self.id.clone()));
        if let Some(n) = &self.name {
            m.insert("name".into(), Value::String(n.clone()));
        }
        let inputs = self
            .inputs
            .iter()
            .map(|i| {
                let mut o = Map::new();
                o.insert("key".into(), Value::String(i.key.clone()));
                o.insert("type".into(), Value::String(i.kind.clone()));
                if let Some(d) = &i.default {
                    o.insert("default".into(), d.clone());
                }
                if let Some(opts) = &i.options {
                    o.insert("options".into(), opts.clone());
                }
                Value::Object(o)
            })
            .collect();
        m.insert("inputs".into(), Value::Array(inputs));
        m.insert("outputs".into(), Value::Array(self.outputs.iter().map(|k| Value::String(k.clone())).collect()));
        Value::Object(m)
    }
}

/// An indicator's `calc(bars, p)`: bars already passed [`guard_bars`]; `p` is the merged settings.
/// Returns the object the JavaScript `calc` returns (keys in the same order).
pub type Calc = fn(&[Candle], &Params) -> Result<JsVal>;

pub struct Builtin {
    pub meta: Arc<Meta>,
    pub defaults: Map<String, Value>,
    /// `None` while an indicator isn't ported (its calls go to QuickJS).
    pub calc: Option<Calc>,
}

static BUILTINS: LazyLock<Vec<Builtin>> = LazyLock::new(|| {
    let metas: Value = serde_json::from_str(include_str!("builtin_meta.json")).expect("builtin_meta.json");
    let calcs: HashMap<&'static str, Calc> = super::ind::calcs().into_iter().collect();
    metas
        .as_array()
        .expect("a list")
        .iter()
        .map(|v| {
            let meta = Meta::from_json(v, false).expect("a built-in's description");
            Builtin { defaults: meta.defaults(), calc: calcs.get(meta.id.as_str()).copied(), meta: Arc::new(meta) }
        })
        .collect()
});

static BY_ID: LazyLock<HashMap<&'static str, usize>> =
    LazyLock::new(|| BUILTINS.iter().enumerate().map(|(i, b)| (b.meta.id.as_str(), i)).collect());

/// The built-in indicators, in the original's order.
pub fn builtins() -> &'static [Builtin] {
    &BUILTINS
}

/// A built-in by id.
pub fn builtin(id: &str) -> Option<&'static Builtin> {
    BY_ID.get(id).map(|i| &BUILTINS[*i])
}

/// `BY_ID[id]`: the custom indicator of that id if there is one, else the built-in.
pub fn meta(id: &str, env: &dyn Customs) -> Option<Arc<Meta>> {
    env.meta(id).or_else(|| builtin(id).map(|b| b.meta.clone()))
}

/// `defaults(id)` (`{}` for an unknown id).
pub fn defaults(id: &str, env: &dyn Customs) -> Map<String, Value> {
    meta(id, env).map(|m| m.defaults()).unwrap_or_default()
}

/// `compute(id, bars, params)`. `params` is what the JavaScript caller passes (`None` for `{}` or
/// `undefined`). An unknown id throws `Unknown indicator: <id>`, as the original does.
pub fn compute(id: &str, bars: &[Candle], params: Option<&Value>, env: &dyn Customs) -> Result<JsVal> {
    if env.meta(id).is_some() {
        return env.compute(id, bars, params);
    }
    let Some(b) = builtin(id) else {
        if OBJECT_PROTO_KEYS.contains(&id) {
            return fallback(format!("indicator id {id} names an Object.prototype property"));
        }
        return Err(MathsError::Thrown(format!("Unknown indicator: {id}")));
    };
    let Some(calc) = b.calc else {
        return fallback(format!("indicator {id} isn't ported"));
    };
    guard_bars(bars)?;
    let p = Params::new(&b.defaults, params);
    guard_work(&b.meta, bars.len(), &p)?;
    calc(bars, &p)
}

/// The most inner-loop steps a Rust indicator call may need: about a second of work. QuickJS ran
/// every call under a 30 s deadline; the Rust path has none, so a call that asks for more than
/// this (a few thousand bars with a window of hundreds of thousands) goes to QuickJS and keeps
/// that deadline.
pub const WORK_BUDGET: f64 = 5e8;

/// Estimated steps: bars x the largest whole-number ("int") setting, which are the windows; a
/// multiplier or a percentage of any size costs nothing. `rci` ranks inside each window, so its
/// window counts twice.
fn guard_work(meta: &Meta, bars: usize, p: &Params) -> Result<()> {
    let id = meta.id.as_str();
    let n = bars as f64;
    let w = meta
        .inputs
        .iter()
        .filter(|i| i.kind == "int")
        .filter_map(|i| p.raw(&i.key).and_then(Value::as_f64))
        .filter(|x| *x <= super::params::INT_MAX) // larger is never a window: the length getters refuse it
        .fold(1.0, f64::max);
    // rci: one ranking (w x w) per full window, and there are n - w + 1 of those (none if w > n).
    let cost = if id == "rci" { (n - w + 1.0).max(0.0) * w * w } else { n * w };
    if cost > WORK_BUDGET {
        return fallback(format!("indicator {id}: {bars} bars with a setting of {w} is past the work budget"));
    }
    Ok(())
}
