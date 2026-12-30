//! `maths::ta` (the series helpers of indicators.js, lines 1-399) against the original JavaScript
//! running in QuickJS, bit for bit; `alma` (which goes through `Math.exp` and `**`) within a
//! relative 1e-12 of QuickJS and bit for bit against Node (hashes and values pasted below).
//!
//! Exported helpers are called as `lib.indicators.<name>`. The private ones (`smoothed`,
//! `extremeBars`, `stochOf`, `cum`, `shiftForward`, `whole`, `pearson`, `avgRanks`, `percentRank`,
//! `updownStreak`, `swma`, `sessionBreak`) are cut out of indicators.js by name and their original
//! text is pasted into the snippet, so the JS under test is the original's, not a retyping.
//!
//! Series go to QuickJS as the hex bits of each f64, so NaN, the infinities and -0 arrive exactly.

#[path = "support/maths_diff.rs"]
mod maths_diff;

use maths_diff::{bar_set, has_null_price, reference, sha, Ctx};
use qt_engine::maths::value::canon_diff;
use qt_engine::maths::{ta, JsVal};

const LENS: [usize; 7] = [0, 1, 2, 3, 14, 200, 5000];

/// JS that turns `a[i]` (a JSON array of hex bit strings) back into numbers.
const DEC: &str = "const dec = (s) => JSON.parse(s).map((h) => { const dv = new DataView(new ArrayBuffer(8)); \
dv.setUint32(0, parseInt(h.slice(0, 8), 16)); dv.setUint32(4, parseInt(h.slice(8), 16)); return dv.getFloat64(0); });";

fn hex(xs: &[f64]) -> String {
    let parts: Vec<String> = xs.iter().map(|x| format!("\"{:016x}\"", x.to_bits())).collect();
    format!("[{}]", parts.join(","))
}

fn lens_json() -> String {
    format!("[{}]", LENS.iter().map(|n| n.to_string()).collect::<Vec<_>>().join(","))
}

fn per_len(f: impl Fn(usize) -> Vec<f64>) -> JsVal {
    JsVal::Arr(LENS.iter().map(|&n| JsVal::Nums(f(n))).collect())
}

/// The original text of a top-level `function <name>(...) { ... }` of indicators.js.
fn js_fn(src: &str, name: &str) -> String {
    let start = src.find(&format!("\nfunction {name}(")).unwrap_or_else(|| panic!("function {name} not found")) + 1;
    let end = start + src[start..].find("\n}\n").expect("end of function") + 2;
    src[start..end].to_string()
}

/// `const N = NaN;`, the original `isNum` line, the exported helpers the private ones call, and
/// the original text of every private helper.
fn private_prelude() -> String {
    let src = std::fs::read_to_string(reference().join("public/lib/indicators.js")).unwrap();
    let is_num = src.lines().find(|l| l.starts_with("const isNum =")).expect("isNum").to_string();
    let mut p = format!("{DEC} const N = NaN; {is_num} const {{ highest, lowest, sum, sma }} = lib.indicators;\n");
    for name in [
        "smoothed",
        "extremeBars",
        "stochOf",
        "cum",
        "shiftForward",
        "whole",
        "pearson",
        "avgRanks",
        "percentRank",
        "updownStreak",
        "swma",
        "sessionBreak",
    ] {
        p.push_str(&js_fn(&src, name));
        p.push('\n');
    }
    p
}

fn closes(set: &str) -> Vec<f64> {
    bar_set(set).iter().map(|b| b.close).collect()
}

/// The series every helper runs on.
fn series() -> Vec<(String, Vec<f64>)> {
    let mut v: Vec<(String, Vec<f64>)> = Vec::new();
    for set in ["btc-1d", "walk-1500", "short-5", "one-bar", "empty", "flat-200", "plateaus-400"] {
        v.push((set.to_string(), closes(set)));
    }
    let base: Vec<f64> = closes("walk-1500")[..300].to_vec();
    let with = |f: &dyn Fn(usize) -> bool| -> Vec<f64> { base.iter().enumerate().map(|(i, &x)| if f(i) { f64::NAN } else { x }).collect() };
    v.push(("hole-single".into(), with(&|i| i == 50)));
    v.push(("hole-run".into(), with(&|i| (100..130).contains(&i))));
    v.push(("hole-start".into(), with(&|i| i < 7)));
    v.push(("hole-end".into(), with(&|i| i >= 296)));
    v.push(("holes-scattered".into(), with(&|i| i % 17 == 3)));
    v.push(("all-nan".into(), vec![f64::NAN; 40]));
    let inf = f64::INFINITY;
    v.push((
        "specials".into(),
        vec![
            1.0, -0.0, 0.0, inf, 2.0, 3.0, -inf, 5.0, f64::NAN, 7.0, 7.0, 7.0, 6.0, -1e300, 1e300, 1e-310, 4.0, 4.0, 3.0, 9.0, 0.1, 0.2, 0.3, -0.0,
            -0.0, 0.0, 2.5, 2.5, 1.0, 8.0, 3.0, 3.0, 0.7, 0.30000000000000004,
        ],
    ));
    v
}

#[derive(Default)]
struct Tally {
    exact: usize,
    close: usize,
    max_rel: f64,
    differ: Vec<String>,
}

impl Tally {
    async fn check(&mut self, ctx: &Ctx, key: String, body: &str, args: Vec<String>, rust: JsVal, tolerant: bool) {
        let mine = rust.to_canon();
        let theirs = match ctx.js_canon(body, args).await {
            Ok(t) => t,
            Err(e) => {
                self.differ.push(format!("{key}: QuickJS threw `{e}`"));
                return;
            }
        };
        if mine == theirs {
            self.exact += 1;
            return;
        }
        let d = canon_diff(&mine, &theirs);
        if d.structure.is_none() && tolerant && d.max_rel <= 1e-12 {
            self.close += 1;
            self.max_rel = self.max_rel.max(d.max_rel);
            return;
        }
        self.differ.push(format!(
            "{key}: {} of {} numbers differ (largest relative {:e}), first {:?}, structure {:?}",
            d.differing, d.numbers, d.max_rel, d.first, d.structure
        ));
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn ta_helpers_match_quickjs_bit_for_bit() {
    let ctx = Ctx::new().await;
    let pre = private_prelude();
    let mut t = Tally::default();
    let lens = lens_json();
    let all = series();

    for (name, s) in &all {
        let sh = hex(s);
        let args = || vec![sh.clone(), lens.clone()];
        // ---- exported: (src, n)
        type F = fn(&[f64], usize) -> Vec<f64>;
        let simple: [(&str, F); 15] = [
            ("change", ta::change),
            ("sum", ta::sum),
            ("sma", ta::sma),
            ("ema", ta::ema),
            ("rma", ta::rma),
            ("wma", ta::wma),
            ("hma", ta::hma),
            ("dema", ta::dema),
            ("tema", ta::tema),
            ("stdev", ta::stdev),
            ("dev", ta::dev),
            ("highest", ta::highest),
            ("lowest", ta::lowest),
            ("rsiOf", ta::rsi_of),
            ("linreg", |s, n| ta::linreg(s, n, 0.0)),
        ];
        for (f, rf) in simple {
            let body = format!("{DEC} const s = dec(a[0]); return JSON.parse(a[1]).map((n) => lib.indicators.{f}(s, n));");
            t.check(&ctx, format!("{f}|{name}"), &body, args(), per_len(|n| rf(s, n)), false).await;
        }
        // through the `ta` object and with the defaults
        let body = format!("{DEC} const s = dec(a[0]); const ta = lib.indicators.ta; return [ta.rsi(s), lib.indicators.change(s), ta.alma(s, 9), ta.linreg(s, 14)];");
        let rust = JsVal::Arr(vec![
            JsVal::Nums(ta::rsi_of(s, 14)),
            JsVal::Nums(ta::change(s, 1)),
            JsVal::Nums(ta::alma(s, 9, 0.85, 6.0)),
            JsVal::Nums(ta::linreg(s, 14, 0.0)),
        ]);
        t.check(&ctx, format!("defaults|{name}"), &body, args(), rust, true).await;
        for off in [1.0, -1.5, 0.25] {
            let body = format!("{DEC} const s = dec(a[0]); return JSON.parse(a[1]).map((n) => lib.indicators.linreg(s, n, {off}));");
            t.check(&ctx, format!("linreg({off})|{name}"), &body, args(), per_len(|n| ta::linreg(s, n, off)), false).await;
        }
        for (o, sg) in [(0.85, 6.0), (0.5, 3.0), (0.0, 1.0)] {
            let body = format!("{DEC} const s = dec(a[0]); return JSON.parse(a[1]).map((n) => lib.indicators.alma(s, n, {o}, {sg}));");
            t.check(&ctx, format!("alma({o},{sg})|{name}"), &body, args(), per_len(|n| ta::alma(s, n, o, sg)), true).await;
        }
        // vwma with a volume series: reversed (NaN where the series has NaN), and a shorter one
        let rev: Vec<f64> = s.iter().rev().map(|x| x.abs()).collect();
        let short: Vec<f64> = rev[..rev.len() / 2].to_vec();
        for (vn, vol) in [("rev", &rev), ("short", &short)] {
            let body = format!("{DEC} const s = dec(a[0]), v = dec(a[2]); return JSON.parse(a[1]).map((n) => lib.indicators.vwma(s, v, n));");
            t.check(&ctx, format!("vwma({vn})|{name}"), &body, vec![sh.clone(), lens.clone(), hex(vol)], per_len(|n| ta::vwma(s, vol, n)), false)
                .await;
        }
        // crossover / crossunder against a series (an sma, a shorter one) and constants
        for (bn, b) in [("sma3", ta::sma(s, 3)), ("ema2", ta::ema(s, 2)), ("short", s[..s.len() / 2].to_vec())] {
            let body = format!("{DEC} const s = dec(a[0]), b = dec(a[1]); return [lib.indicators.crossover(s, b), lib.indicators.crossunder(s, b)];");
            let rust = JsVal::Arr(vec![JsVal::Bools(ta::crossover(s, &b)), JsVal::Bools(ta::crossunder(s, &b))]);
            t.check(&ctx, format!("cross({bn})|{name}"), &body, vec![sh.clone(), hex(&b)], rust, false).await;
        }
        let mid = s.get(s.len() / 2).copied().unwrap_or(1.0);
        for c in [mid, 0.0, f64::NAN, 1e9] {
            let body = format!("{DEC} const s = dec(a[0]), c = dec(a[1])[0]; return [lib.indicators.crossover(s, c), lib.indicators.crossunder(s, c)];");
            let rust = JsVal::Arr(vec![JsVal::Bools(ta::crossover_value(s, c)), JsVal::Bools(ta::crossunder_value(s, c))]);
            t.check(&ctx, format!("cross({c})|{name}"), &body, vec![sh.clone(), hex(&[c])], rust, false).await;
        }

        // ---- private, original text
        for alpha in [0.25, 2.0 / 15.0, 1.0] {
            let body = format!("{pre} const s = dec(a[0]); return JSON.parse(a[1]).map((n) => smoothed(s, n, dec(a[2])[0]));");
            t.check(&ctx, format!("smoothed({alpha})|{name}"), &body, vec![sh.clone(), lens.clone(), hex(&[alpha])], per_len(|n| ta::smoothed(s, n, alpha)), false)
                .await;
        }
        let body = format!("{pre} const s = dec(a[0]); return JSON.parse(a[1]).map((n) => [extremeBars(s, n, (a, b) => a > b), extremeBars(s, n, (a, b) => a < b)]);");
        let rust = JsVal::Arr(
            LENS.iter()
                .map(|&n| JsVal::Arr(vec![JsVal::Nums(ta::extreme_bars(s, n, |a, b| a > b)), JsVal::Nums(ta::extreme_bars(s, n, |a, b| a < b))]))
                .collect(),
        );
        t.check(&ctx, format!("extremeBars|{name}"), &body, args(), rust, false).await;
        // stochOf(src, src, src, n) as stoch RSI uses it, and with shifted high/low
        let hi: Vec<f64> = s.iter().map(|x| x + 1.5).collect();
        let lo: Vec<f64> = s.iter().skip(1).map(|x| x - 0.5).collect();
        let body = format!(
            "{pre} const s = dec(a[0]), h = dec(a[2]), l = dec(a[3]); return JSON.parse(a[1]).map((n) => [stochOf(s, s, s, n), stochOf(s, h, l, n)]);"
        );
        let rust = JsVal::Arr(LENS.iter().map(|&n| JsVal::Arr(vec![JsVal::Nums(ta::stoch_of(s, s, s, n)), JsVal::Nums(ta::stoch_of(s, &hi, &lo, n))])).collect());
        t.check(&ctx, format!("stochOf|{name}"), &body, vec![sh.clone(), lens.clone(), hex(&hi), hex(&lo)], rust, false).await;
        let body = format!("{pre} const s = dec(a[0]); return [cum(s), updownStreak(s), swma(s), avgRanks(s)];");
        let rust = JsVal::Arr(vec![JsVal::Nums(ta::cum(s)), JsVal::Nums(ta::updown_streak(s)), JsVal::Nums(ta::swma(s)), JsVal::Nums(ta::avg_ranks(s))]);
        t.check(&ctx, format!("cum,updownStreak,swma,avgRanks|{name}"), &body, vec![sh.clone()], rust, false).await;
        let ks: [i64; 8] = [-2000, -5, -1, 0, 1, 3, 26, 2000];
        let body = format!("{pre} const s = dec(a[0]); return [-2000, -5, -1, 0, 1, 3, 26, 2000].map((k) => shiftForward(s, k));");
        let rust = JsVal::Arr(ks.iter().map(|&k| JsVal::Nums(ta::shift_forward(s, k))).collect());
        t.check(&ctx, format!("shiftForward|{name}"), &body, vec![sh.clone()], rust, false).await;
        // whole(highest(src, n), src, n) as the original uses it, and whole over a longer `out`
        let body = format!(
            "{pre} const s = dec(a[0]); return JSON.parse(a[1]).map((n) => [whole(highest(s, n), s, n), whole(s.concat([1, 2, 3]), s, n)]);"
        );
        let longer: Vec<f64> = s.iter().copied().chain([1.0, 2.0, 3.0]).collect();
        let rust = JsVal::Arr(
            LENS.iter().map(|&n| JsVal::Arr(vec![JsVal::Nums(ta::whole(&ta::highest(s, n), s, n)), JsVal::Nums(ta::whole(&longer, s, n))])).collect(),
        );
        t.check(&ctx, format!("whole|{name}"), &body, args(), rust, false).await;
        let body = format!("{pre} const s = dec(a[0]); return JSON.parse(a[1]).map((n) => percentRank(s, n));");
        t.check(&ctx, format!("percentRank|{name}"), &body, args(), per_len(|n| ta::percent_rank(s, n)), false).await;
        // pearson as the original uses it (index vs window, time vs ranks) and edge pairs
        let idx: Vec<f64> = (0..s.len()).map(|i| i as f64).collect();
        let half: Vec<f64> = s[..s.len() / 2].to_vec();
        let flat = vec![3.0; s.len()];
        let body = format!(
            "{pre} const s = dec(a[0]); const idx = s.map((_, i) => i); const rev = s.slice().reverse(); \
             return [pearson(idx, s), pearson(s, rev), pearson(idx, avgRanks(s)), pearson(s, s.slice(0, Math.floor(s.length / 2))), \
             pearson(s, s.map(() => 3)), pearson(s, s), \
             ...[5, 14, 30].map((w) => s.length >= w ? pearson(idx.slice(0, w), s.slice(s.length - w)) : -1)];"
        );
        let rev: Vec<f64> = s.iter().rev().copied().collect();
        let mut pv = vec![
            ta::pearson(&idx, s),
            ta::pearson(s, &rev),
            ta::pearson(&idx, &ta::avg_ranks(s)),
            ta::pearson(s, &half),
            ta::pearson(s, &flat),
            ta::pearson(s, s),
        ];
        for w in [5usize, 14, 30] {
            pv.push(if s.len() >= w { ta::pearson(&idx[..w], &s[s.len() - w..]) } else { -1.0 });
        }
        t.check(&ctx, format!("pearson|{name}"), &body, vec![sh.clone()], JsVal::Nums(pv), false).await;
    }

    // ---- bars: tr, atr, source
    let names = ["open", "high", "low", "close", "volume", "hl2", "hlc3", "ohlc4", "hlcc4", "nonsense"];
    for set in maths_diff::bar_set_names() {
        let bars = bar_set(&set);
        if has_null_price(&bars) {
            continue; // guarded upstream (guard_bars): JS reads a null price as 0
        }
        ctx.js_bars(&set).await;
        let body = "const b = globalThis.__bars[a[0]]; const I = lib.indicators; \
                    return [I.tr(b), I.atr(b), ...JSON.parse(a[1]).map((n) => I.atr(b, n)), I.ta.atr(b, 5)];";
        let mut v = vec![JsVal::Nums(ta::tr(&bars)), JsVal::Nums(ta::atr(&bars, 14))];
        v.extend(LENS.iter().map(|&n| JsVal::Nums(ta::atr(&bars, n))));
        v.push(JsVal::Nums(ta::atr(&bars, 5)));
        t.check(&ctx, format!("tr,atr|{set}"), body, vec![set.clone(), lens.clone()], JsVal::Arr(v), false).await;
        let body = "const b = globalThis.__bars[a[0]]; return JSON.parse(a[1]).map((n) => lib.indicators.source(b, n));";
        let rust = JsVal::Arr(names.iter().map(|n| JsVal::Nums(ta::source(&bars, n))).collect());
        let nj = format!("[{}]", names.iter().map(|n| format!("\"{n}\"")).collect::<Vec<_>>().join(","));
        t.check(&ctx, format!("source|{set}"), body, vec![set.clone(), nj], rust, false).await;
        // vwma on the bars' own close and volume
        let (c, v) = (ta::source(&bars, "close"), ta::source(&bars, "volume"));
        let body = "const b = globalThis.__bars[a[0]]; const I = lib.indicators; \
                    return JSON.parse(a[1]).map((n) => I.vwma(I.source(b, 'close'), I.source(b, 'volume'), n));";
        t.check(&ctx, format!("vwma|{set}"), body, vec![set.clone(), lens.clone()], per_len(|n| ta::vwma(&c, &v, n)), false).await;
    }

    // ---- periodKey: a spread of times with every period
    let day = 86400.0;
    let mut times: Vec<f64> = vec![
        0.0,
        -0.0,
        -1.0,
        -0.0004,
        -0.0005,
        -0.0015,
        0.0004,
        0.9999,
        1.5,
        -86400.0,
        -86399.9999,
        -86400.5,
        86399.999,
        86399.9999,
        86399.99999,
        86400.0,
        1_700_000_000.0,
        1_700_000_000.123_456,
        1_704_067_199.0,     // 2023-12-31 23:59:59
        1_704_067_199.9995,  // fractional ms just before the year
        1_704_067_200.0,     // 2024-01-01
        1_709_164_800.0,     // 2024-02-29
        1_709_251_199.999,   // last ms of Feb 2024
        1_709_251_200.0,     // 2024-03-01
        951_782_400.0,       // 2000-02-29
        -2_208_988_800.0,    // 1900-01-01
        -62_135_596_800.0,   // 0001-01-01
        -62_135_596_801.0,   // year 0
        -62_198_755_200.0,   // -0001-01-01
        253_402_300_799.0,   // 9999-12-31
        8.64e12,             // the last valid Date
        8.64e12 + 0.0009,    // still valid after truncation
        8.64e12 + 0.001,     // invalid
        -8.64e12,
        -8.64e12 - 1.0,
        1e300,
        f64::INFINITY,
        f64::NEG_INFINITY,
        f64::NAN,
        3.0 * day,           // Sunday 1970-01-04
        4.0 * day,           // Monday 1970-01-05
        4.0 * day - 0.5,
        -4.0 * day,
        -3.0 * day - 0.25,
        1_704_067_200.0 - 0.5,
    ];
    for k in -10..10 {
        times.push(1_710_000_000.0 + k as f64 * 302_400.5); // half weeks around March 2024
    }
    let periods = ["day", "month", "year", "week", "", "Day", "D", "1W"];
    let tj = hex(&times);
    let pj = format!("[{}]", periods.iter().map(|p| format!("\"{p}\"")).collect::<Vec<_>>().join(","));
    let body = format!("{DEC} const ts = dec(a[0]); return JSON.parse(a[1]).map((p) => ts.map((t) => lib.indicators.periodKey(t, p)));");
    let rust = JsVal::Arr(periods.iter().map(|p| JsVal::Arr(times.iter().map(|&x| JsVal::Str(ta::period_key(x, p))).collect())).collect());
    t.check(&ctx, "periodKey".into(), &body, vec![tj, pj], rust, false).await;

    // ---- sessionBreak
    let combos: Vec<(Option<&str>, usize, usize)> =
        vec![(None, 0, 0), (None, 0, 5), (Some("x"), 0, 0), (Some("x"), 0, 1), (Some("x"), 0, 2), (Some(""), 3, 6), (Some("2024-0-1"), 7, 8), (Some("w1"), 10, 12)];
    let cj = format!(
        "[{}]",
        combos
            .iter()
            .map(|(k, s, i)| format!("[{},{s},{i}]", k.map(|k| format!("\"{k}\"")).unwrap_or("null".into())))
            .collect::<Vec<_>>()
            .join(",")
    );
    let body = format!("{pre} return JSON.parse(a[0]).map(([k, s, i]) => sessionBreak(k, s, i));");
    let rust = JsVal::Bools(combos.iter().map(|&(k, s, i)| ta::session_break(k, s, i)).collect());
    t.check(&ctx, "sessionBreak".into(), &body, vec![cj], rust, false).await;

    eprintln!(
        "maths_ta: {} exact vs QuickJS, {} within tolerance (alma; largest relative difference {:e}), {} DIFFER",
        t.exact,
        t.close,
        t.max_rel,
        t.differ.len()
    );
    for d in t.differ.iter().take(30) {
        eprintln!("  DIFFERS: {d}");
    }
    assert!(t.differ.is_empty(), "{} cases differ from QuickJS", t.differ.len());
}

/// `alma` against Node, bit for bit. The hashes are `sha(canon(alma(closes, n, offset, sigma)))`
/// (the harness's `sha`: the first 12 bytes of SHA-256, of tests/js/canon.mjs's text) and the hex
/// values are the f64 bits of `alma(small, ..)`; both made with Node 22 by a throwaway script
/// (/tmp/qt-ta-alma.mjs, run from the checkout root) that imports reference/public/lib/indicators.js
/// and tests/js/canon.mjs and prints them.
#[test]
fn alma_matches_node_bit_for_bit() {
    let hashes: [(&str, usize, f64, f64, &str); 24] = [
        ("btc-1d", 9, 0.85, 6.0, "c2ae8f52cba1a6e687dd9f31"),
        ("btc-1d", 21, 0.85, 6.0, "0e8791ccf102a403e5e059ef"),
        ("btc-1d", 50, 0.5, 3.0, "67e004e07ecb79cabdbcf71e"),
        ("btc-1d", 1, 0.85, 6.0, "690b5782eaa6c7c3682918ed"),
        ("btc-1d", 2, 0.85, 6.0, "8d8f87d11c1ef8eb2c61066b"),
        ("btc-1d", 200, 0.85, 6.0, "5de2bf39848e61204dac84b8"),
        ("btc-1d", 14, 0.0, 6.0, "a680737a28933c8b4be980a4"),
        ("btc-1d", 14, 1.0, 10.0, "25af964572166164d57077bf"),
        ("walk-1500", 9, 0.85, 6.0, "9bd437786cdeb1bf29e425d2"),
        ("walk-1500", 21, 0.85, 6.0, "4695a216da1dc8b18bf741c8"),
        ("walk-1500", 50, 0.5, 3.0, "b959c975c6e5213291ec21da"),
        ("walk-1500", 1, 0.85, 6.0, "20e8594061ef5c7367a09a5a"),
        ("walk-1500", 2, 0.85, 6.0, "534cc962e6140e267678de7b"),
        ("walk-1500", 200, 0.85, 6.0, "dacbcbb9ef49931cd80fcf46"),
        ("walk-1500", 14, 0.0, 6.0, "905d681a279b530cdf21b8f6"),
        ("walk-1500", 14, 1.0, 10.0, "64f6e37b2ce066772f54fe76"),
        ("plateaus-400", 9, 0.85, 6.0, "2788a1fa1e336a773224d6a3"),
        ("plateaus-400", 21, 0.85, 6.0, "727a41b1e3e89b08ebf0f20e"),
        ("plateaus-400", 50, 0.5, 3.0, "97a3739b60c91fb7132ffb0f"),
        ("plateaus-400", 1, 0.85, 6.0, "f4baf3acb48d4ab5a3384e3f"),
        ("plateaus-400", 2, 0.85, 6.0, "7654ea6b096030158db3c277"),
        ("plateaus-400", 200, 0.85, 6.0, "e6e191e6a8fdcde87761a9a0"),
        ("plateaus-400", 14, 0.0, 6.0, "3325404627db33c58799ba42"),
        ("plateaus-400", 14, 1.0, 10.0, "38c4d6ce6fd6a17b9d6eee42"),
    ];
    let mut bad = vec![];
    for (set, n, o, sg, want) in hashes {
        let got = sha(&JsVal::Nums(ta::alma(&closes(set), n, o, sg)).to_canon());
        if got != want {
            bad.push(format!("alma({set}, {n}, {o}, {sg}): {got} != Node's {want}"));
        }
    }
    let small = [10.0, 11.5, 12.25, 11.0, 13.75, 14.0, 13.5, 15.125, 16.0, 15.5, 17.25, 18.0];
    let node: [(usize, f64, f64, [&str; 12]); 2] = [
        (
            5,
            0.85,
            6.0,
            [
                "7ff8000000000000",
                "7ff8000000000000",
                "7ff8000000000000",
                "7ff8000000000000",
                "4028884917f5a15f",
                "402afa5801a6db1a",
                "402b7c487e0fec5b",
                "402c6f447cc8b931",
                "402e8574c12b1940",
                "402f55c9d1f037f0",
                "4030432d583b5587",
                "4031518a26b18958",
            ],
        ),
        (
            4,
            0.3,
            2.5,
            [
                "7ff8000000000000",
                "7ff8000000000000",
                "7ff8000000000000",
                "402669a7c844ce11",
                "4027da0432a81c2a",
                "4028f1030f2e4259",
                "402a070502a82455",
                "402be9d0bdafd0bf",
                "402cce47610ce51a",
                "402de61bc7586ea9",
                "402f997b53fafb67",
                "40306f62aeccd26e",
            ],
        ),
    ];
    for (n, o, sg, want) in node {
        let got = ta::alma(&small, n, o, sg);
        for (i, w) in want.iter().enumerate() {
            let w = f64::from_bits(u64::from_str_radix(w, 16).unwrap());
            if !((got[i].is_nan() && w.is_nan()) || got[i].to_bits() == w.to_bits()) {
                bad.push(format!("alma(small, {n}, {o}, {sg})[{i}]: {:e} != Node's {:e}", got[i], w));
            }
        }
    }
    assert!(bad.is_empty(), "{}", bad.join("\n"));
}
