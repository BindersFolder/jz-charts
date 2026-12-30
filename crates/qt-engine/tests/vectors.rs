//! The native ports checked against the original JavaScript: series.js (parseTf, isIntraday,
//! bucketStart, resample, nativeBase) and JavaScript number/JSON printing. Expected values in
//! tests/vectors/vectors.json come from tests/gen/vectors.mjs run in Node on the reference code.

use qt_engine::jsjson;
use qt_engine::series::{self, Candle};
use serde_json::{json, Value};
use std::path::PathBuf;
use std::sync::LazyLock;

static V: LazyLock<Value> = LazyLock::new(|| {
    let p = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("tests/vectors/vectors.json");
    serde_json::from_str(&std::fs::read_to_string(p).unwrap()).unwrap()
});

pub fn reference() -> PathBuf {
    std::env::var("QT_REFERENCE")
        .map(PathBuf::from)
        .unwrap_or_else(|_| PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../reference"))
}

/// A vector number: JSON number, or "__NaN" / "__Infinity" for the non-finite ones.
fn num(v: &Value) -> f64 {
    match v {
        Value::String(s) if s == "__NaN" => f64::NAN,
        Value::String(s) if s == "__Infinity" => f64::INFINITY,
        Value::String(s) if s == "__-Infinity" => f64::NEG_INFINITY,
        v => v.as_f64().unwrap(),
    }
}

fn same(a: f64, b: f64) -> bool {
    (a.is_nan() && b.is_nan()) || a == b
}

#[test]
fn parse_tf_and_is_intraday_match_node() {
    for (tf, want) in V["parseTf"].as_object().unwrap() {
        match (series::parse_tf(tf), want.get("ok")) {
            (Ok(t), Some(w)) => {
                assert!(same(t.n, num(&w["n"])), "{tf:?} n");
                assert_eq!(t.unit.to_string(), w["unit"].as_str().unwrap(), "{tf:?} unit");
                assert!(same(t.seconds, num(&w["seconds"])), "{tf:?} seconds");
            }
            (Err(e), None) => assert_eq!(e, want["err"].as_str().unwrap(), "{tf:?}"),
            (got, _) => panic!("{tf:?}: got {got:?}, node said {want}"),
        }
    }
    for (tf, want) in V["isIntraday"].as_object().unwrap() {
        match (series::is_intraday(tf), want.get("ok")) {
            (Ok(b), Some(w)) => assert_eq!(b, w.as_bool().unwrap(), "{tf:?}"),
            (Err(e), None) => assert_eq!(e, want["err"].as_str().unwrap()),
            (got, _) => panic!("{tf:?}: got {got:?}, node said {want}"),
        }
    }
}

#[test]
fn bucket_start_matches_node() {
    let times: Vec<f64> = V["times"].as_array().unwrap().iter().map(num).collect();
    for case in V["bucketStart"].as_array().unwrap() {
        let tf = series::parse_tf(case["tf"].as_str().unwrap()).unwrap();
        for (t, want) in times.iter().zip(case["starts"].as_array().unwrap()) {
            let got = series::bucket_start(*t, &tf);
            assert!(same(got, num(want)), "bucketStart({t}, {}) = {got}, node {want}", case["tf"]);
        }
    }
}

#[test]
fn resample_matches_node_byte_for_byte() {
    let btc: Vec<Candle> =
        serde_json::from_str(&std::fs::read_to_string(reference().join("test/fixtures/btc-1d.json")).unwrap()).unwrap();
    for (tf, want) in V["resampleBtc"].as_object().unwrap() {
        assert_eq!(series::candles_json(&series::resample(&btc, tf).unwrap()), want.as_str().unwrap(), "btc {tf}");
    }
    let minutes: Vec<Candle> = serde_json::from_str(V["minutes"].as_str().unwrap()).unwrap();
    assert!(minutes[17].volume.is_nan(), "null volume reads as NaN");
    for (tf, want) in V["resampleMinutes"].as_object().unwrap() {
        assert_eq!(series::candles_json(&series::resample(&minutes, tf).unwrap()), want.as_str().unwrap(), "minutes {tf}");
    }
}

#[test]
fn native_base_matches_node() {
    let tfs: Vec<&str> = V["nativeTfs"].as_array().unwrap().iter().map(|x| x.as_str().unwrap()).collect();
    for (k, list) in V["natives"].as_object().unwrap() {
        let natives: Vec<&str> = list.as_array().unwrap().iter().map(|x| x.as_str().unwrap()).collect();
        for (tf, want) in tfs.iter().zip(V["nativeBase"][k].as_array().unwrap()) {
            let got = series::native_base(tf, &natives).unwrap();
            assert_eq!(got.map(Value::String).unwrap_or(Value::Null), want["ok"], "{k} {tf}");
        }
    }
}

#[test]
fn numbers_and_json_print_like_node() {
    for case in V["numbers"].as_array().unwrap() {
        let x = num(&case[0]);
        assert_eq!(jsjson::number_to_string(x), case[1].as_str().unwrap(), "String({x:e})");
        assert_eq!(jsjson::number(x), case[2].as_str().unwrap(), "JSON.stringify({x:e})");
    }
    let v = json!({ "b": 1, "10": true, "a": [], "2": {}, "s": "q\"\n\u{1}é\u{2028}", "n": null });
    assert_eq!(jsjson::stringify(&v), V["stringify"][0].as_str().unwrap());
    let p = json!({ "x": [1, { "y": null }], "z": {} });
    assert_eq!(jsjson::stringify_pretty(&p), V["stringify"][1].as_str().unwrap());
}
