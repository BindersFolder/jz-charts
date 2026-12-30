//! Makes the list of trading halts from Databento's Nasdaq status files.
//!
//! A halt begins when Nasdaq says a stock is halted or paused and ends when it says it trades. Out goes
//! `{"20240703":{"KOSS":[[from, to, reason], ...]}}`: seconds after 04:00 New York, `to` null when it
//! didn't trade again that day.

use crate::{movers, opening, time_date, Mover, Res};
use dbn::decode::{dbn::Decoder, DbnMetadata, DecodeRecord};
use dbn::StatusMsg;
use std::collections::{BTreeMap, HashMap};
use std::path::Path;
use stockdays::DAY_SECONDS;

const PRE_OPEN: u16 = 1;
const TRADING: u16 = 7;
const STOPPED: std::ops::RangeInclusive<u16> = 8..=10;

type Halt = (u32, Option<u32>, u16);

/// Whether a message is left out: at the open Nasdaq calls every stock trading, and marks the ones still
/// halted as not trading yet. Those go on halted.
fn still_halted(action: u16, trading: u8) -> bool {
    matches!(action, TRADING | PRE_OPEN) && trading == b'N'
}

/// Halts from (seconds after 04:00, action, reason), in order. A halt of the night before starts at 0.
pub fn pair(events: &[(i64, u16, u16)]) -> Vec<Halt> {
    let day = 0..=i64::from(DAY_SECONDS);
    let mut out: Vec<Halt> = Vec::new();
    let mut from: Option<(i64, u16)> = None;
    for &(at, action, reason) in events {
        if STOPPED.contains(&action) {
            // Halted for one reason and then another is one halt: the first reason, if there was one.
            let (t, r) = from.unwrap_or((at, reason));
            from = Some((t, if r == 0 { reason } else { r }));
        } else if action == TRADING || (action == PRE_OPEN && at >= 0) {
            if let Some((t, r)) = from.take() {
                if at > 0 && day.contains(&t.max(0)) {
                    out.push((t.max(0) as u32, Some(at.min(*day.end()) as u32), r));
                }
            }
        }
    }
    if let Some((t, r)) = from.filter(|(t, _)| day.contains(&(*t).max(0))) {
        out.push((t.max(0) as u32, None, r));
    }
    out
}

fn of_day(file: &Path, day: &str, list: &[Mover]) -> Res<(u32, BTreeMap<String, Vec<Halt>>)> {
    let (number, open) = opening(day)?;
    let mut dec = Decoder::from_zstd_file(file)?;
    let names = dec.metadata().symbol_map_for_date(time_date(number)?)?;
    let ids: HashMap<_, &str> = names
        .inner()
        .iter()
        .filter_map(|(id, name)| list.iter().find(|m| m.symbol == *name).map(|m| (*id, m.symbol.as_str())))
        .collect();
    let mut events: BTreeMap<&str, Vec<(i64, u16, u16)>> = BTreeMap::new();
    while let Some(r) = dec.decode_record::<StatusMsg>()? {
        if still_halted(r.action, r.is_trading as u8) {
            continue;
        }
        if let Some(name) = ids.get(&r.hd.instrument_id.into()) {
            let at = (r.hd.ts_event as i64).div_euclid(1_000_000_000) - open;
            events.entry(name).or_default().push((at, r.action, r.reason));
        }
    }
    let halts = events.into_iter().map(|(s, e)| (s.to_string(), pair(&e))).filter(|(_, h)| !h.is_empty()).collect();
    Ok((number, halts))
}

/// `stockdays-make halts <folder of status files> <folder with movers.csv> <halts.json>`
pub fn make(status: &Path, from: &Path, out: &Path) -> Res<bool> {
    let list = movers(&from.join("movers.csv"))?;
    let mut days: Vec<&String> = list.keys().collect();
    days.sort();
    let (mut text, mut absent, mut stocks, mut halts, mut open) = (Vec::new(), Vec::new(), 0, 0, 0);
    let made: Vec<Res<_>> = std::thread::scope(|s| {
        let parts: Vec<_> = days
            .chunks(days.len().div_ceil(4).max(1))
            .map(|part| {
                let list = &list;
                s.spawn(move || {
                    let one = |day: &&String| {
                        let file = status.join(format!("xnas-itch-{}.status.dbn.zst", day.replace('-', "")));
                        (day.to_string(), file.exists().then(|| of_day(&file, day, &list[*day])))
                    };
                    part.iter().map(one).collect::<Vec<_>>()
                })
            })
            .collect();
        parts.into_iter().map(|p| p.join().map_err(|_| "a part stopped".into())).collect()
    });
    for (day, got) in made.into_iter().collect::<Res<Vec<Vec<_>>>>()?.into_iter().flatten() {
        let Some(got) = got else {
            absent.push(day);
            continue;
        };
        let (number, of) = got.map_err(|e| format!("{day}: {e}"))?;
        let rows: Vec<String> = of
            .iter()
            .map(|(s, h)| {
                stocks += 1;
                halts += h.len();
                open += h.iter().filter(|h| h.1.is_none()).count();
                let h: Vec<String> = h.iter().map(|(a, b, r)| format!("[{a},{},{r}]", b.map_or("null".into(), |b| b.to_string()))).collect();
                format!("\"{s}\":[{}]", h.join(","))
            })
            .collect();
        text.push(format!("\"{number}\":{{{}}}", rows.join(",")));
    }
    let part = out.with_extension("part");
    std::fs::write(&part, format!("{{{}}}\n", text.join(",\n")))?;
    std::fs::rename(&part, out)?;
    println!("{} days, {halts} halts of {stocks} stock days, {open} that didn't trade again; {} days without a file: {}", text.len(), absent.len(), absent.join(" "));
    Ok(true)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_news_halt_goes_on_past_the_open() {
        // PULM on 2024-11-13: halted at 08:55, called trading at 09:30 with the mark that it isn't, quoted
        // from 09:45 and trading at 09:50.
        let day = [(0, 1, 0, b'Y'), (17_700, 8, 30, b'N'), (19_800, 7, 0, b'N'), (20_700, 3, 32, b'N'), (21_000, 7, 0, b'Y')];
        let told: Vec<_> = day.into_iter().filter(|e| !still_halted(e.1, e.3)).map(|e| (e.0, e.1, e.2)).collect();
        assert_eq!(pair(&told), [(17_700, Some(21_000), 30)]);
        assert!(!still_halted(TRADING, b'~'), "not said");
    }

    #[test]
    fn halts_pair_with_when_trading_goes_on() {
        // KOSS on 2024-07-03: the night's own lines, then two volatility pauses.
        let day = [(-3000, 7, 0), (-2999, 14, 0), (0, 1, 0), (19_800, 7, 0), (22_365, 9, 50), (22_665, 7, 0), (28_223, 9, 50), (28_523, 7, 0), (46_800, 12, 0)];
        assert_eq!(pair(&day), [(22_365, Some(22_665), 50), (28_223, Some(28_523), 50)]);
        // Quoting before it trades is still halted, and news after a halt with no reason names it.
        assert_eq!(pair(&[(100, 8, 0), (110, 8, 30), (900, 3, 32), (1200, 7, 0)]), [(100, Some(1200), 30)]);
        // Halted since the day before; never open again; and one that ended before 04:00.
        assert_eq!(pair(&[(-90_000, 8, 30), (5000, 7, 0)]), [(0, Some(5000), 30)]);
        assert_eq!(pair(&[(-90_000, 8, 70), (-10, 1, 0)]), [(0, None, 70)]);
        assert_eq!(pair(&[(-90_000, 8, 30), (-80_000, 7, 0), (0, 1, 0)]), []);
        assert_eq!(pair(&[(60_000, 8, 30)]), []);
    }
}
