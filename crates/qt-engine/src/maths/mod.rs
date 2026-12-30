//! The engine's maths in native Rust: the indicators, the strategy tester and the quant checks of
//! `reference/public/lib/{indicators,backtest,quant}.js`, ported so the numbers come out the same
//! as Node's, bit for bit.
//!
//! # What runs where
//!
//! - **Built-in indicators, backtests, quant checks, rule checks (scan, alerts):** here, in Rust.
//! - **Custom indicators** (the user's JavaScript files): still in QuickJS (`crate::js`). When a
//!   strategy, alert or scan names one, the Rust code asks QuickJS for that indicator's outputs
//!   ([`Customs::compute`]) and carries on in Rust.
//! - **Input the port doesn't cover:** a port returns [`MathsError::Fallback`] and the caller
//!   ([`engine::Maths`]) runs the whole call in QuickJS instead, as before the port. This keeps
//!   answers identical for input where JavaScript's loose typing decides the result: a bar with a
//!   missing (null) price, a length that isn't a whole number of 1 or more, a strategy field of
//!   the wrong type, anything that would make the JavaScript throw a `TypeError` (whose text is
//!   QuickJS's own). The port is exact inside its guard and never guesses outside it.
//! - `QT_MATHS=js` turns the Rust maths off: everything runs in QuickJS as before.
//!
//! # Files
//!
//! - `fdlibm.rs`, `jsnum.rs`: JavaScript's number rules (V8's `log`, `exp`, `pow`, `toFixed`, ...).
//! - `value.rs`: [`JsVal`], the value a result is made of, and its JSON and bit-keeping writers.
//! - `params.rs`: an indicator's settings, with the guard.
//! - `registry.rs`: the built-in indicators' descriptions and `compute`.
//! - `custom.rs`: reading a custom indicator's outputs as QuickJS sends them.
//! - `ta.rs`: the series helpers (`sma`, `ema`, `rma`, ...).
//! - `ind/*.rs`: the indicators, in four groups.
//! - `backtest.rs`, `quant.rs`: the strategy tester and the quant checks.
//! - `engine.rs`: [`engine::Maths`], what the HTTP routes and alerts call.
//!
//! # Rules for code in here
//!
//! Copy the JavaScript's order of arithmetic exactly: the same operations in the same order with
//! the same grouping. No `mul_add`, no `iter().sum()` or `fold` in a different order than the JS
//! loop or `reduce`, no algebraic tidying, no `f64::max`/`min`/`round`/`powf`/`ln`/`exp` (use
//! `jsnum`). A running sum stays a running sum. Integers that JavaScript keeps as numbers stay
//! `f64` wherever they enter arithmetic.

pub mod custom;
pub mod fdlibm;
pub mod jsnum;
pub mod params;
pub mod registry;
pub mod value;

pub mod backtest;
pub mod ind;
pub mod quant;
pub mod ta;

pub mod engine;

pub use crate::series::Candle;
pub use params::Params;
pub use value::{JsVal, Obj};

use std::sync::Arc;

/// Why a port didn't return a result.
#[derive(Debug, Clone, PartialEq)]
pub enum MathsError {
    /// What the JavaScript throws for this input, with the same message (`Unknown indicator: x`,
    /// `Unknown operand "x". ...`, `Unknown operator "x"`, ...).
    Thrown(String),
    /// The input is outside what the Rust port covers; the caller runs the call in QuickJS. The
    /// text says why (for logs and tests, never shown to a user).
    Fallback(String),
    /// QuickJS failed while running a custom indicator (its error, a timeout, the host stopped).
    Js(crate::js::JsError),
}

impl MathsError {
    pub fn thrown(m: impl Into<String>) -> MathsError {
        MathsError::Thrown(m.into())
    }
    pub fn fallback(m: impl Into<String>) -> MathsError {
        MathsError::Fallback(m.into())
    }
}

impl std::fmt::Display for MathsError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            MathsError::Thrown(m) => f.write_str(m),
            MathsError::Fallback(m) => write!(f, "not covered by the Rust maths: {m}"),
            MathsError::Js(e) => f.write_str(&e.message),
        }
    }
}
impl std::error::Error for MathsError {}

pub type Result<T> = std::result::Result<T, MathsError>;

/// Shorthand for `Err(MathsError::Fallback(..))`.
pub fn fallback<T>(why: impl Into<String>) -> Result<T> {
    Err(MathsError::Fallback(why.into()))
}

/// The custom indicators, as the Rust maths sees them. They run in QuickJS; [`NoCustoms`] is the
/// world without any (unit tests, benchmarks).
pub trait Customs: Send + Sync {
    /// The custom indicator registered under `id`, if there is one. A custom indicator wins over a
    /// built-in with the same id, as `registerIndicator` replaces it.
    fn meta(&self, id: &str) -> Option<Arc<registry::Meta>>;

    /// `compute(id, bars, params)` in QuickJS. `params` is what the JavaScript would pass
    /// (`spec.params || {}`): `None` for `{}`. The result is an object holding every property of
    /// the indicator's result that is an array; anything else it returned is left out.
    fn compute(&self, id: &str, bars: &[Candle], params: Option<&serde_json::Value>) -> Result<JsVal>;
}

/// No custom indicators.
pub struct NoCustoms;

impl Customs for NoCustoms {
    fn meta(&self, _id: &str) -> Option<Arc<registry::Meta>> {
        None
    }
    fn compute(&self, id: &str, _bars: &[Candle], _params: Option<&serde_json::Value>) -> Result<JsVal> {
        Err(MathsError::Thrown(format!("Unknown indicator: {id}")))
    }
}

/// The bars guard every port starts with: a bar whose time, open, high, low or close is missing
/// (JSON `null`, NaN in [`Candle`]) sends the call to QuickJS, because JavaScript reads that
/// `null` as 0 in sums and as "not a number" elsewhere. A missing volume is fine: the original
/// reads volume as `b.volume ?? 0` or `b.volume || 0` everywhere, so NaN volume means 0 (use
/// [`vol`]).
pub fn guard_bars(bars: &[Candle]) -> Result<()> {
    for b in bars {
        if b.time.is_nan() || b.open.is_nan() || b.high.is_nan() || b.low.is_nan() || b.close.is_nan() {
            return fallback("a bar with a missing time or price");
        }
    }
    Ok(())
}

/// `b.volume ?? 0` and `b.volume || 0`: a missing volume (NaN here, `null` in the JSON) is 0.
#[inline]
pub fn vol(b: &Candle) -> f64 {
    if b.volume.is_nan() {
        0.0
    } else {
        b.volume
    }
}

/// Property names every JavaScript object answers to. `BY_ID[id]` or `indicators[key]` with one of
/// these finds a function instead of nothing, and what follows is a `TypeError`: ports send such
/// names to QuickJS ([`MathsError::Fallback`]).
pub const OBJECT_PROTO_KEYS: [&str; 12] = [
    "constructor",
    "__defineGetter__",
    "__defineSetter__",
    "hasOwnProperty",
    "__lookupGetter__",
    "__lookupSetter__",
    "isPrototypeOf",
    "propertyIsEnumerable",
    "toString",
    "valueOf",
    "__proto__",
    "toLocaleString",
];
