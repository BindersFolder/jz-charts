//! The foundation of the Rust maths: the registry against the reference, the custom-indicator
//! bridge, the engine's fallback to QuickJS.

#[path = "support/maths_diff.rs"]
mod maths_diff;

use maths_diff::{bar_set, Ctx, CUSTOM_IDS};
use qt_engine::maths::engine::{Maths, Mode};
use qt_engine::maths::{registry, JsVal, MathsError};
use serde_json::{json, Value};

/// builtin_meta.json (embedded in the binary) says what the reference says, and the engine's
/// indicator list is QuickJS's text, custom indicators included.
#[tokio::test(flavor = "multi_thread")]
async fn the_registry_is_the_references() {
    let ctx = Ctx::new().await;
    let js_list = ctx.js.list_indicators().await.unwrap();
    assert_eq!(ctx.maths.list_indicators().await.unwrap(), js_list, "GET /api/indicators");
    let listed: Value = serde_json::from_str(&js_list).unwrap();
    let listed = listed.as_array().unwrap();
    assert_eq!(listed.len(), registry::builtins().len() + CUSTOM_IDS.len());
    for (b, theirs) in registry::builtins().iter().zip(listed) {
        assert_eq!(&b.meta.list_entry(), theirs, "{}", b.meta.id);
    }
    // labels and names (the quant checks print them) against the reference's INDICATORS
    let labels = ctx
        .js
        .snippet(
            "(lib) => lib.indicators.INDICATORS.map((d) => [d.id, d.name, (d.inputs || []).map((i) => i.label ?? null)])",
            vec![],
            qt_engine::js::DEFAULT_DEADLINE,
        )
        .await
        .unwrap();
    let labels: Value = serde_json::from_str(&labels).unwrap();
    for (b, row) in registry::builtins().iter().zip(labels.as_array().unwrap()) {
        assert_eq!(json!(b.meta.id), row[0]);
        assert_eq!(json!(b.meta.name), row[1]);
        assert_eq!(json!(b.meta.inputs.iter().map(|i| i.label.clone()).collect::<Vec<_>>()), row[2], "{}", b.meta.id);
    }
    for id in ["sma", "macd", "frvp", "custom:trend-signals", "nope", "constructor"] {
        assert_eq!(ctx.maths.indicator_meta(id).await.unwrap(), ctx.js.indicator_meta(id).await.unwrap(), "meta of {id}");
        assert_eq!(ctx.maths.indicator_defaults(id).await.unwrap(), ctx.js.indicator_defaults(id).await.unwrap(), "defaults of {id}");
    }
}

/// A custom indicator's series reach the Rust side with NaN, undefined, null, strings, objects and
/// the infinities told apart.
#[tokio::test(flavor = "multi_thread")]
async fn custom_outputs_cross_the_bridge_tagged() {
    let ctx = Ctx::new().await;
    let dir = std::env::temp_dir().join(format!("qt-maths-bridge-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let file = dir.join("odd.js");
    std::fs::write(
        &file,
        r#"export default { name: "Odd", outputs: [{ key: "value" }],
  calc(bars, p, ta) {
    const value = bars.map((b) => b.close);
    const odd = bars.map((b, i) => [NaN, undefined, null, Infinity, -Infinity, "7", true, { a: 1 }, [5], 2.5, -0][i % 11]);
    return { value, odd, note: "text", count: 3 };
  } };"#,
    )
    .unwrap();
    ctx.js.load_custom(file, "custom:odd".into(), "1".into()).await.unwrap();
    let bars = bar_set("short-30");
    let maths = ctx.maths.clone();
    // Reach the bridge the way a port does: through `Customs`.
    let got = tokio::task::spawn_blocking(move || maths.with_customs(|env| (env.meta("custom:odd").map(|m| m.outputs.clone()), env.compute("custom:odd", &bars, None))))
        .await
        .unwrap();
    assert_eq!(got.0, Some(vec!["value".to_string()]));
    let out = got.1.unwrap();
    let o = out.as_obj().unwrap();
    assert_eq!(o.0.iter().map(|(k, _)| k.as_str()).collect::<Vec<_>>(), ["value", "odd"], "only the arrays cross");
    assert_eq!(o.get("value").unwrap().as_nums().unwrap().len(), 30);
    let JsVal::Arr(odd) = o.get("odd").unwrap() else { panic!("odd is a mixed array") };
    assert!(matches!(odd[0], JsVal::Num(x) if x.is_nan()));
    assert_eq!(odd[1], JsVal::Undef);
    assert_eq!(odd[2], JsVal::Null);
    assert_eq!(odd[3], JsVal::Num(f64::INFINITY));
    assert_eq!(odd[4], JsVal::Num(f64::NEG_INFINITY));
    assert_eq!(odd[5], JsVal::Str("7".into()));
    assert_eq!(odd[6], JsVal::Bool(true));
    assert_eq!(odd[7], JsVal::Opaque(Box::new(JsVal::Str("[object Object]".into()))));
    assert_eq!(odd[8], JsVal::Opaque(Box::new(JsVal::Str("5".into()))));
    assert_eq!(odd[9], JsVal::Num(2.5));
    let _ = std::fs::remove_dir_all(&dir);
}

/// What the Rust maths doesn't answer, QuickJS answers, with the same text and errors as before;
/// `QT_MATHS=js` never touches the Rust maths.
#[tokio::test(flavor = "multi_thread")]
async fn fallback_and_js_mode_give_quickjs_answers() {
    let ctx = Ctx::new().await;
    let bars = bar_set("null-prices-200");
    let json = qt_engine::series::candles_json(&bars);
    let rust = ctx.maths.compute("sma", &bars, None).await.unwrap();
    assert_eq!(rust, ctx.js.compute("sma", json.clone(), None).await.unwrap());
    let e = ctx.maths.compute("nope", &bars, None).await.unwrap_err();
    assert_eq!(e.message, "Unknown indicator: nope");
    assert_eq!(e, ctx.js.compute("nope", json.clone(), None).await.unwrap_err());
    let custom = ctx.maths.compute(CUSTOM_IDS[0], &bars, None).await.unwrap();
    assert_eq!(custom, ctx.js.compute(CUSTOM_IDS[0], json, None).await.unwrap());

    let js_only = Maths::with_mode(ctx.js.clone(), Mode::Js);
    let good = bar_set("short-30");
    js_only.compute("sma", &good, None).await.unwrap();
    js_only.list_indicators().await.unwrap();
    assert_eq!(js_only.counters().snapshot(), (0, 0, 0), "QT_MATHS=js: the Rust maths is never asked");
    assert_eq!(ctx.maths.counters().snapshot().2, 0, "no panics");
    assert!(matches!(registry::compute("constructor", &good, None, &qt_engine::maths::NoCustoms), Err(MathsError::Fallback(_))));
    assert_eq!(registry::compute("nope", &good, None, &qt_engine::maths::NoCustoms), Err(MathsError::Thrown("Unknown indicator: nope".into())));
}

/// Every built-in indicator of the reference has a Rust calc: none is left to QuickJS.
#[test]
fn all_89_built_ins_are_native() {
    let all = registry::builtins();
    assert_eq!(all.len(), 89);
    let missing: Vec<&str> = all.iter().filter(|b| b.calc.is_none()).map(|b| b.meta.id.as_str()).collect();
    assert!(missing.is_empty(), "no Rust calc for: {missing:?}");
}

/// The Rust path has no deadline, so a call that would take long goes to QuickJS (which has one).
/// Ordinary settings, a large window on few bars, and an anchor time in ms stay native.
#[test]
fn heavy_calls_go_to_quickjs() {
    let bars = bar_set("btc-1d");
    let n = bars.len() as f64;
    let run = |id: &str, p: Value| registry::compute(id, &bars, Some(&p), &qt_engine::maths::NoCustoms);
    assert!(run("sma", json!({ "length": 200 })).is_ok());
    assert!(run("avwap", json!({ "anchor": 1_700_000_000_000i64 })).is_ok());
    assert!(run("envelope", json!({ "percent": 1_000_000 })).is_ok(), "not a window");
    let big = (registry::WORK_BUDGET / n).floor();
    assert!(run("wma", json!({ "length": big })).is_ok(), "just inside the budget");
    assert!(matches!(run("wma", json!({ "length": 1_000_000 })), Err(MathsError::Fallback(_))));
    assert!(run("rci", json!({ "length": 20 })).is_ok());
    // rci ranks inside every window: 2000 bars with a window of 1300 is 701 x 1300 x 1300 steps.
    assert!(run("rci", json!({ "length": 5000 })).is_ok(), "longer than the bars: no window, no work");
    assert!(run("rci", json!({ "length": 100 })).is_ok());
    let long = bar_set("hourly-2000");
    assert_eq!(long.len(), 2000);
    let heavy = registry::compute("rci", &long, Some(&json!({ "length": 1300 })), &qt_engine::maths::NoCustoms);
    assert!(matches!(heavy, Err(MathsError::Fallback(_))));
}
