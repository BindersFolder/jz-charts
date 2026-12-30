//! Makes the list of what the scanner showed and which stocks were added by hand, for the replays.
//!
//! In go two lists: every stock-day that met 4 or 5 of the five pillars, with the scanner's saved rows, and
//! every stock added to a watchlist, both in seconds after midnight New York. Out goes
//! `{"20261207":{"ABCD":{"hits":[[from, to, met, missing], ...],"added":at,"after":true}}}`, in seconds after
//! 04:00. The first of `hits` is the first row at 4 or more, the rest say how it went on from there. `after`
//! marks a stock that was on either list the trading day before.

use crate::{opening, Res};
use serde_json::{json, Map, Value};
use std::collections::{BTreeMap, BTreeSet};
use std::path::Path;

const OPENS: i64 = 4 * 3600;
/// Rows come every 2 to 5 minutes. After a longer silence the stock wasn't seen there any more.
const SILENCE: i64 = 600;

/// `[seconds after midnight, met, the pillars not met, change, price]`
type Row = (i64, u64, Vec<String>, Option<f64>, Option<f64>);

/// What was missing, in words. Only the first moment says which pillars were not known rather than not
/// met; where that leaves a later row open, it gets no words. "No news known" is true either way.
fn words(missing: &[String], price: Option<f64>, unknown: &[String], first: bool) -> String {
    let open = |p: &str| unknown.iter().any(|u| u == p);
    let one = |p: &String| match (p.as_str(), price) {
        ("float", _) if open("float") => "float not known",
        ("float", _) => "float 20 million or more",
        ("news", _) => "no news known",
        ("relvol", _) if !open("relvol") => "relative volume under 5",
        ("relvol", _) if first => "relative volume not known",
        ("up", _) => "up less than 10%",
        ("price", Some(p)) if p > 20.0 => "price over $20",
        ("price", Some(_)) => "price under $2",
        _ => "",
    };
    missing.iter().map(one).filter(|w| !w.is_empty()).collect::<Vec<_>>().join(", ")
}

/// The rows from the first at 4 or more, joined while they say the same without a long silence. What the
/// night before showed is one entry at 0: its rows have no time of their own.
fn stretches(rows: &[Row], unknown: &[String]) -> Vec<(i64, i64, u64, String)> {
    let mut out: Vec<(i64, i64, u64, String)> = Vec::new();
    for (at, met, missing, _, price) in rows.iter().skip_while(|r| r.1 < 4) {
        let at = at - OPENS;
        let text = if *met == 4 { words(missing, *price, unknown, out.is_empty()) } else { String::new() };
        match out.last_mut() {
            Some(l) if at <= 0 || l.0 > 0 && l.2 == *met && l.3 == text && at - l.1 <= SILENCE => l.1 = at,
            _ => out.push((at, at, *met, text)),
        }
    }
    out
}

fn read(path: &Path) -> Res<Value> {
    Ok(serde_json::from_slice(&std::fs::read(path)?)?)
}
fn name_of(v: &Value) -> Res<(String, String)> {
    let text = |k: &str| v[k].as_str().map(str::to_string).ok_or_else(|| format!("a line without its {k}"));
    let (day, symbol) = (text("day")?, text("symbol")?);
    if !stockdays::symbol_fits(&symbol) {
        return Err(format!("{symbol} isn't a ticker the replays know").into());
    }
    Ok((day, symbol))
}

fn join(hits: &Value, added: &Value) -> Res<BTreeMap<String, BTreeMap<String, Map<String, Value>>>> {
    let mut out: BTreeMap<String, BTreeMap<String, Map<String, Value>>> = BTreeMap::new();
    let fits = |at: i64| (0..i64::from(stockdays::DAY_SECONDS)).contains(&at);
    for v in hits["list"].as_array().ok_or("no list of scanner stocks")? {
        let (day, symbol) = name_of(v)?;
        let rows: Vec<Row> = serde_json::from_value(v["track"].clone())?;
        let unknown: Vec<String> = serde_json::from_value(v["unknown"].clone())?;
        let got = stretches(&rows, &unknown);
        let first = v["first"].as_i64().map(|s| s - OPENS);
        if got.first().map(|s| s.0) != first || !got.iter().all(|s| fits(s.0)) || got.windows(2).any(|w| w[0].1 > w[1].0) {
            return Err(format!("{symbol} on {day}: its rows don't fit its first moment").into());
        }
        let list = got.into_iter().map(|(a, b, met, text)| if text.is_empty() { json!([a, b, met]) } else { json!([a, b, met, text]) }).collect();
        out.entry(day).or_default().entry(symbol).or_default().insert("hits".into(), Value::Array(list));
    }
    for v in added.as_array().ok_or("no list of added stocks")? {
        let (day, symbol) = name_of(v)?;
        let at = v["first"].as_i64().map(|s| s - OPENS).filter(|s| fits(*s)).ok_or_else(|| format!("{symbol} on {day} was added at no time of that day"))?;
        out.entry(day).or_default().entry(symbol).or_default().insert("added".into(), at.into());
    }
    // The day after, among the days these lists have.
    let lists: Vec<(String, BTreeSet<String>)> = out.iter().map(|(d, s)| (d.clone(), s.keys().cloned().collect())).collect();
    for w in lists.windows(2) {
        for symbol in &w[0].1 {
            out.entry(w[1].0.clone()).or_default().entry(symbol.clone()).or_default().insert("after".into(), true.into());
        }
    }
    Ok(out)
}

/// `stockdays-make scanner <scanner's list> <added stocks> <scanner.json>`
pub fn make(hits: &Path, added: &Path, out: &Path) -> Res<bool> {
    let days = join(&read(hits)?, &read(added)?)?;
    let mut text = Vec::new();
    for (day, stocks) in &days {
        text.push(format!("\"{}\":{}", opening(day)?.0, serde_json::to_string(stocks)?));
    }
    let part = out.with_extension("part");
    std::fs::write(&part, format!("{{{}}}\n", text.join(",\n")))?;
    std::fs::rename(&part, out)?;
    let count = |k: &str| days.values().flat_map(BTreeMap::values).filter(|s| s.contains_key(k)).count();
    println!("{} days: {} stock-days on the scanner, {} added by hand, {} the day after", days.len(), count("hits"), count("added"), count("after"));
    println!("Days: {}. A trading day that is missing here puts \"the day after\" a day too late.", days.keys().cloned().collect::<Vec<_>>().join(" "));
    Ok(true)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn row(at: i64, met: u64, missing: &str) -> Value {
        let missing: Vec<&str> = missing.split(' ').filter(|m| !m.is_empty()).collect();
        json!([OPENS + at, met, missing, 12.5, 1.5])
    }

    #[test]
    fn rows_that_say_the_same_are_one_and_the_first_is_the_first_at_four() {
        let track = [
            row(100, 3, "news float"), row(220, 4, "float"), row(340, 4, "float"), row(460, 4, "price"), row(580, 5, ""),
            row(700, 3, "news float"), row(820, 2, "news float up"), row(2000, 2, "news float up"), row(2120, 4, "news"),
        ];
        let hits = json!({ "list": [{ "day": "2026-03-02", "symbol": "ABCD", "first": OPENS + 220, "missing": ["float"], "unknown": ["float"], "track": track }] });
        let got = join(&hits, &json!([])).unwrap();
        assert_eq!(
            got["2026-03-02"]["ABCD"]["hits"],
            json!([[220, 340, 4, "float not known"], [460, 460, 4, "price under $2"], [580, 580, 5], [700, 700, 3], [820, 820, 2], [2000, 2000, 2], [2120, 2120, 4, "no news known"]])
        );
        // A first moment the rows don't bear out is refused.
        let mut wrong = hits.clone();
        wrong["list"][0]["first"] = json!(OPENS + 100);
        assert!(join(&wrong, &json!([])).is_err());
    }

    #[test]
    fn a_later_row_gets_no_words_when_they_are_a_guess() {
        let track = [row(100, 4, "relvol"), row(220, 4, "relvol"), row(340, 4, "up")];
        let list = |unknown: Value| json!({ "list": [{ "day": "2026-03-02", "symbol": "ABCD", "first": OPENS + 100, "unknown": unknown, "track": track }] });
        let hits = |unknown: Value| join(&list(unknown), &json!([])).unwrap()["2026-03-02"]["ABCD"]["hits"].clone();
        assert_eq!(hits(json!(["relvol"])), json!([[100, 100, 4, "relative volume not known"], [220, 220, 4], [340, 340, 4, "up less than 10%"]]));
        assert_eq!(hits(json!([])), json!([[100, 220, 4, "relative volume under 5"], [340, 340, 4, "up less than 10%"]]));
    }

    #[test]
    fn a_night_is_one_entry_at_four_in_the_morning() {
        let track = [row(0, 3, "news float"), row(0, 4, "float"), row(0, 3, "up float"), row(120, 4, "float"), row(240, 4, "float")];
        let hits = json!({ "list": [{ "day": "2026-03-02", "symbol": "ABCD", "first": OPENS, "missing": ["float"], "unknown": [], "track": track }] });
        let got = join(&hits, &json!([])).unwrap();
        assert_eq!(got["2026-03-02"]["ABCD"]["hits"], json!([[0, 0, 4, "float 20 million or more"], [120, 240, 4, "float 20 million or more"]]));
    }

    #[test]
    fn added_stocks_and_the_day_after_stand_beside_it() {
        let added = json!([{ "day": "2026-03-02", "symbol": "ABCD", "first": OPENS + 59 }, { "day": "2026-03-03", "symbol": "WXYZ", "first": OPENS }]);
        let got = join(&json!({ "list": [] }), &added).unwrap();
        assert_eq!(serde_json::to_value(&got).unwrap(), json!({ "2026-03-02": { "ABCD": { "added": 59 } }, "2026-03-03": { "ABCD": { "after": true }, "WXYZ": { "added": 0 } } }));
        for wrong in [json!([{ "day": "2026-03-02", "symbol": "ABCD", "first": OPENS - 1 }]), json!([{ "day": "2026-03-02", "symbol": "AB/D", "first": OPENS }]), json!([{ "symbol": "ABCD", "first": OPENS }])] {
            assert!(join(&json!({ "list": [] }), &wrong).is_err(), "{wrong}");
        }
    }
}
