//! ptq.js strategy translation: strategy tester JSON -> PTQ composer manifest (`toTerm`, `group`,
//! `translate`). Pure apart from reading indicator definitions from the JS host (`BY_ID`,
//! `defaults`). Values pass through as the reference passes them (a `"9"` length is sent as `"9"`),
//! comparisons coerce as JavaScript's `>=` does, and messages print values as `String(x)` would.

use super::{get, prop, type_error};
use crate::error::Result;
use crate::jsjson;
use crate::jsval;
use crate::state::AppState;
use serde_json::{json, Map, Value};

const PRICE: &[&str] = &["close", "open", "high", "low", "volume"];
const SUPPORTED: &str =
    "SMA, EMA, RSI, ATR, ROC, standard deviation, Bollinger Bands, MACD, Donchian highs and lows, MA Cross and volume";

fn op_of(k: &str) -> Option<&'static str> {
    Some(match k {
        ">" => ">",
        "<" => "<",
        ">=" => ">=",
        "<=" => "<=",
        "crossesAbove" => "crosses_above",
        "crossesBelow" => "crosses_below",
        _ => return None,
    })
}

fn tf_of(k: &str) -> Option<&'static str> {
    Some(match k {
        "1m" => "1m",
        "5m" => "5m",
        "15m" => "15m",
        "1h" => "1h",
        "4h" => "4h",
        "1D" => "1d",
        _ => return None,
    })
}

fn hours_per_bar(k: &str) -> Option<f64> {
    Some(match k {
        "1m" => 1.0 / 60.0,
        "5m" => 1.0 / 12.0,
        "15m" => 0.25,
        "1h" => 1.0,
        "4h" => 4.0,
        "1D" => 24.0,
        _ => return None,
    })
}

fn bounds(k: &str) -> Option<(f64, f64)> {
    Some(match k {
        "length" => (2.0, 400.0),
        "fast" => (2.0, 200.0),
        "slow" => (3.0, 400.0),
        "signal" => (2.0, 100.0),
        "mult" => (0.1, 10.0),
        _ => return None,
    })
}

type Params = Vec<(&'static str, Option<Value>)>;

/// `ok(params)`: the first parameter outside PTQ's bounds, as a sentence.
fn ok(params: &Params) -> Option<String> {
    for (k, v) in params {
        if let Some((lo, hi)) = bounds(k) {
            let x = jsval::to_number(v.as_ref());
            if !(x >= lo && x <= hi) {
                return Some(format!(
                    "{k} {} is outside PTQ's range ({} to {})",
                    jsval::to_string(v.as_ref()),
                    jsjson::number_to_string(lo),
                    jsjson::number_to_string(hi)
                ));
            }
        }
    }
    None
}

fn error(msg: String) -> Value {
    json!({ "error": msg })
}

/// `{ ...a, ...b }` for the shapes JSON can hold.
fn spread_into(m: &mut Map<String, Value>, v: Option<&Value>) {
    match v {
        Some(Value::Object(o)) => {
            for (k, x) in o {
                m.insert(k.clone(), x.clone());
            }
        }
        Some(Value::Array(a)) => {
            for (i, x) in a.iter().enumerate() {
                m.insert(i.to_string(), x.clone());
            }
        }
        Some(Value::String(s)) => {
            for (i, c) in s.chars().enumerate() {
                m.insert(i.to_string(), json!(c.to_string()));
            }
        }
        _ => {}
    }
}

/// ptq.js `toTerm(operand, indicators = {})`: `{ term }`, `{ term, notes }` or `{ error }`.
pub async fn to_term(st: &AppState, operand: Option<&Value>, indicators: Option<&Value>) -> Result<Value> {
    let empty = json!({});
    let indicators = indicators.or(Some(&empty));
    match operand {
        Some(Value::Number(n)) => {
            return Ok(json!({ "term": { "indicator": "constant", "value": jsjson::num(n.as_f64().unwrap_or(f64::NAN)) } }))
        }
        Some(Value::String(s)) if !jsval::trim(s).is_empty() && !jsval::string_to_number(s).is_nan() => {
            return Ok(json!({ "term": { "indicator": "constant", "value": jsjson::num(jsval::string_to_number(s)) } }))
        }
        Some(Value::String(s)) if PRICE.contains(&s.as_str()) => return Ok(json!({ "term": { "indicator": s } })),
        Some(Value::String(s)) if ["hl2", "hlc3", "ohlc4", "hlcc4"].contains(&s.as_str()) => {
            return Ok(error(format!("PTQ compares close, open, high, low or volume, not {s}")))
        }
        _ => {}
    }
    let text = jsval::to_string(operand);
    let mut pieces = text.split('.');
    let key = pieces.next().unwrap_or("");
    let out_raw = pieces.next();
    let spec = prop(indicators, key)?;
    let unknown = || error(format!("\"{text}\" isn't a known indicator"));
    if !jsval::truthy(spec) {
        return Ok(unknown());
    }
    let spec = spec.expect("truthy");
    let id_val = get(spec, "id");
    let id = jsval::to_string(id_val);
    let Some(def) = st.maths.indicator_meta(&id).await? else { return Ok(unknown()) };
    let name = jsval::to_string(def.get("name"));
    let mut p = match st.maths.indicator_defaults(&id).await? {
        Value::Object(m) => m,
        _ => Map::new(),
    };
    let params = get(spec, "params");
    if jsval::truthy(params) {
        spread_into(&mut p, params);
    }
    let first_output = def.get("outputs").and_then(|o| o.get(0)).cloned();
    let out: Option<Value> = match out_raw {
        Some(o) if !o.is_empty() => Some(json!(o)),
        _ => match get(spec, "output") {
            o if jsval::truthy(o) => o.cloned(),
            _ => first_output,
        },
    };
    let is_out = |s: &str| matches!(&out, Some(Value::String(o)) if o == s);
    let pv = |k: &str| p.get(k).cloned();
    if jsval::truthy(p.get("source")) && !matches!(p.get("source"), Some(Value::String(s)) if s == "close") {
        return Ok(error(format!("{name} on {}: PTQ computes indicators on the close", jsval::to_string(p.get("source")))));
    }
    let t = |indicator: &str, params: Params, notes: Vec<&str>| -> Value {
        if let Some(bad) = ok(&params) {
            return error(format!("{name}: {bad}"));
        }
        let mut pm = Map::new();
        for (k, v) in params {
            if let Some(v) = v {
                pm.insert(k.to_string(), v);
            }
        }
        json!({ "term": { "indicator": indicator, "params": Value::Object(pm) }, "notes": notes })
    };
    let spec_id = match id_val {
        Some(Value::String(s)) => s.as_str(),
        _ => "",
    };
    Ok(match spec_id {
        "sma" | "ema" | "rsi" | "atr" | "roc" | "stdev" => t(spec_id, vec![("length", pv("length"))], vec![]),
        "bb" => {
            if is_out("upper") {
                t("bb_upper", vec![("length", pv("length")), ("mult", pv("mult"))], vec![])
            } else if is_out("lower") {
                t("bb_lower", vec![("length", pv("length")), ("mult", pv("mult"))], vec![])
            } else {
                t("sma", vec![("length", pv("length"))], vec![])
            }
        }
        "macd" => {
            if is_out("signal") {
                t("macd_signal", vec![("fast", pv("fast")), ("slow", pv("slow")), ("signal", pv("signal"))], vec![])
            } else if is_out("hist") {
                t("macd_hist", vec![("fast", pv("fast")), ("slow", pv("slow")), ("signal", pv("signal"))], vec![])
            } else {
                t("macd", vec![("fast", pv("fast")), ("slow", pv("slow"))], vec![])
            }
        }
        "donchian" => {
            let note = "PTQ's channel uses the bars before the current one, so a breakout means beating the previous high or low.";
            if is_out("upper") {
                t("highest", vec![("length", pv("length"))], vec![note])
            } else if is_out("lower") {
                t("lowest", vec![("length", pv("length"))], vec![note])
            } else {
                error("Donchian middle line isn't in PTQ's strategy builder yet".into())
            }
        }
        "macross" => {
            let kind = if matches!(p.get("type"), Some(Value::String(s)) if s == "SMA") { "sma" } else { "ema" };
            t(kind, vec![("length", if is_out("slow") { pv("slow") } else { pv("fast") })], vec![])
        }
        "volume" => {
            if is_out("ma") {
                let l = if jsval::truthy(p.get("maLength")) { pv("maLength") } else { Some(json!(20)) };
                t("volume_sma", vec![("length", l)], vec![])
            } else {
                json!({ "term": { "indicator": "volume" } })
            }
        }
        _ => error(format!("{name} isn't in PTQ's strategy builder yet (it takes {SUPPORTED})")),
    })
}

/// `x.length` in JavaScript, for the rule lists.
fn length(v: Option<&Value>) -> Result<Option<Value>> {
    Ok(match v {
        None | Some(Value::Null) => {
            prop(v, "length")?;
            None
        }
        Some(Value::Array(a)) => Some(json!(a.len())),
        Some(Value::String(s)) => Some(json!(s.encode_utf16().count())),
        Some(Value::Object(m)) => m.get("length").cloned(),
        _ => None,
    })
}

fn has_items(v: Option<&Value>) -> Result<bool> {
    Ok(jsval::truthy(length(v)?.as_ref()))
}

/// ptq.js `group(rules, indicators, problems, notes, label, op = "AND")`.
async fn group(
    st: &AppState,
    rules: Option<&Value>,
    indicators: Option<&Value>,
    problems: &mut Vec<String>,
    notes: &mut Vec<String>,
    label: &str,
    op: &str,
) -> Result<Option<Value>> {
    let list = match rules {
        Some(Value::Array(a)) => a.as_slice(),
        None | Some(Value::Null) => {
            prop(rules, "forEach")?;
            &[]
        }
        _ => return Err(type_error("rules.forEach is not a function")),
    };
    let mut conditions = Vec::new();
    for (i, r) in list.iter().enumerate() {
        let op_val = prop(Some(r), "op")?;
        let Some(cmp) = op_of(&jsval::to_string(op_val)) else {
            problems.push(format!(
                "{label} condition {}: \"{}\" isn't one PTQ uses (it takes above, below, crosses above, crosses below)",
                i + 1,
                jsval::to_string(op_val)
            ));
            continue;
        };
        let l = to_term(st, get(r, "left"), indicators).await?;
        let rt = to_term(st, get(r, "right"), indicators).await?;
        for x in [&l, &rt] {
            if let Some(e) = x.get("error") {
                problems.push(format!("{label} condition {}: {}", i + 1, jsval::to_string(Some(e))));
            }
            if let Some(Value::Array(ns)) = x.get("notes") {
                for n in ns.iter().filter_map(Value::as_str) {
                    if !notes.iter().any(|x| x == n) {
                        notes.push(n.to_string());
                    }
                }
            }
        }
        if l.get("error").is_none() && rt.get("error").is_none() {
            conditions.push(json!({ "kind": "comparison", "left": l["term"], "op": cmp, "right": rt["term"] }));
        }
    }
    Ok((!conditions.is_empty()).then(|| json!({ "kind": "group", "op": op, "conditions": conditions })))
}

/// What `translate()` returns.
#[derive(Debug, Clone, PartialEq)]
pub struct Translation {
    pub manifest: Value,
    pub problems: Vec<String>,
    pub notes: Vec<String>,
}

/// ptq.js `translate(strategy, { tf, name })`. The manifest id is `strat_qt_` and 10 random hex
/// digits (`crypto.randomBytes(5)`).
pub async fn translate(st: &AppState, strategy: Option<&Value>, tf: Option<&Value>, name: Option<&Value>) -> Result<Translation> {
    let mut s = Map::new();
    for k in ["entryLong", "exitLong", "entryShort", "exitShort"] {
        s.insert(k.into(), json!([]));
    }
    s.insert("indicators".into(), json!({}));
    spread_into(&mut s, strategy);
    let mut problems = Vec::new();
    let mut notes = Vec::new();
    let mut direction = "long";
    let (mut entry_key, mut exit_key) = ("entryLong", "exitLong");
    if !has_items(s.get("entryLong"))? && has_items(s.get("entryShort"))? {
        direction = "short";
        (entry_key, exit_key) = ("entryShort", "exitShort");
    }
    if has_items(s.get("entryLong"))? && has_items(s.get("entryShort"))? {
        notes.push("PTQ runs one direction per strategy, so this sends the long side.".to_string());
    }
    if !has_items(s.get(entry_key))? {
        problems.push("Add at least one entry condition.".to_string());
    }
    let tf_text = jsval::to_string(tf);
    let timeframe = tf_of(&tf_text);
    if timeframe.is_none() {
        problems.push(format!("PTQ tests on 1m, 5m, 15m, 1h, 4h or 1D, not {tf_text}."));
    }
    let indicators = s.get("indicators");
    let entry = group(st, s.get(entry_key), indicators, &mut problems, &mut notes, "Entry", "AND").await?;
    let exit_op = if matches!(s.get("exitMatch"), Some(Value::String(m)) if m == "any") { "OR" } else { "AND" };
    let exit = group(st, s.get(exit_key), indicators, &mut problems, &mut notes, "Exit", exit_op).await?;
    // PTQ caps a trade by hours, not bars; round up so it never exits earlier than the test did here.
    let max_bars = s.get("maxBarsInTrade");
    let bars = jsval::to_number(max_bars);
    let hpb = hours_per_bar(&tf_text);
    let max_holding_hours = match hpb {
        Some(h) if bars > 0.0 => (bars * h).ceil(),
        _ => 0.0,
    };
    let truthy_num = |x: f64| x != 0.0 && !x.is_nan();
    if truthy_num(max_holding_hours) && max_holding_hours != bars * hpb.unwrap_or(f64::NAN) {
        notes.push(format!(
            "PTQ holds by whole hours, so the {}-bar time exit is sent as {} hours.",
            jsval::to_string(max_bars),
            jsjson::number_to_string(max_holding_hours)
        ));
    }
    if jsval::truthy(s.get("trailingStopPct")) {
        notes.push("PTQ sizes and stops each trade by its own risk settings; the trailing stop isn't sent.".into());
    }
    if jsval::truthy(s.get("stopLossPct")) {
        notes.push("PTQ stops each trade at 2 ATR under its own risk settings; the stop-loss % isn't sent.".into());
    }
    if jsval::truthy(s.get("spreadPct")) {
        notes.push("PTQ applies its own trading costs; the spread isn't sent.".into());
    }
    if jsval::truthy(s.get("takeProfitPct")) {
        notes.push("PTQ sets the take-profit from its own risk settings; the take-profit % isn't sent.".into());
    }
    let id = uuid::Uuid::new_v4().as_bytes()[..5].iter().map(|b| format!("{b:02x}")).collect::<String>();
    let full_name = format!("Quant Terminal: {}", jsval::or_str(name, "strategy"));
    let mut composed = Map::new();
    composed.insert("entry".into(), entry.unwrap_or(Value::Null));
    if let Some(x) = exit {
        composed.insert("exit".into(), x);
    }
    let mut m = Map::new();
    m.insert("id".into(), json!(format!("strat_qt_{id}")));
    m.insert("name".into(), json!(crate::providers::symbols::slice_utf16(&full_name, 80)));
    m.insert("version".into(), json!("1.0.0"));
    m.insert("status".into(), json!("research"));
    m.insert("assetClass".into(), Value::Null);
    m.insert("instrument".into(), Value::Null);
    m.insert("direction".into(), json!(direction));
    m.insert("entryLogic".into(), json!("composed"));
    m.insert("creationMode".into(), json!("composer"));
    m.insert("composed".into(), Value::Object(composed));
    if let Some(t) = timeframe {
        m.insert("signalTimeframe".into(), json!(t));
    }
    m.insert("session".into(), json!({ "enabled": false, "label": "24/7" }));
    m.insert("newsGuard".into(), json!(false));
    m.insert("maxHoldingHours".into(), jsjson::num(max_holding_hours));
    m.insert(
        "risk".into(),
        json!({ "riskPerTradePct": 0.5, "stopAtr": 2, "maxTradesPerDay": 3, "requireBracket": true }),
    );
    m.insert(
        "validation".into(),
        json!({ "walkForward": true, "transactionCosts": true, "overfittingCheck": true, "minOutOfSampleMonths": 12 }),
    );
    m.insert("createdAt".into(), json!(0));
    m.insert("updatedAt".into(), json!(0));
    Ok(Translation { manifest: Value::Object(m), problems, notes })
}
