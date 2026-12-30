//! `Date.parse(s)` as V8 does it (src/date/dateparser*.{h,cc}): the ES5 ISO format first, then
//! V8's legacy parser for everything else ("Thu, 03 Dec 2026 06:00:00 +0000" from RSS feeds,
//! "Dec 2, 2026" from Nasdaq, "2026-1-4"). Strings without a zone are read in the computer's own
//! time zone (`tz::local_to_utc_ms`: the `TZ` variable, else the system setting), as Node does.
//! Returns NaN where V8 does. The one implementation for every module (feeds, market info).

use crate::series::days_from_civil;
use crate::tz::local_to_utc_ms;

const NONE: i64 = i64::MIN;
const MAX_SIG: usize = 9;

#[derive(Debug, Clone, Copy, PartialEq)]
enum KwType {
    Month,
    AmPm,
    Zone,
    TimeSep,
    Invalid,
}

#[derive(Debug, Clone, Copy, PartialEq)]
enum Tok {
    Number { n: i64, len: usize },
    Symbol(char),
    Keyword { ty: KwType, value: i64, len: usize },
    White,
    Unknown,
    End,
    Invalid,
}

impl Tok {
    fn is_number(&self) -> bool {
        matches!(self, Tok::Number { .. })
    }
    fn number(&self) -> i64 {
        match self {
            Tok::Number { n, .. } => *n,
            _ => 0,
        }
    }
    fn is_fixed(&self, l: usize) -> bool {
        matches!(self, Tok::Number { len, .. } if *len == l)
    }
    fn is_sign(&self) -> bool {
        matches!(self, Tok::Symbol('+') | Tok::Symbol('-'))
    }
    fn is_keyword_z(&self) -> bool {
        matches!(self, Tok::Keyword { ty: KwType::Zone, value: 0, len: 1 })
    }
}

/// KeywordTable: the first three letters decide; only month names may be longer.
fn keyword(prefix: &[char], len: usize) -> (KwType, i64) {
    const TABLE: &[(&str, KwType, i64)] = &[
        ("jan", KwType::Month, 1),
        ("feb", KwType::Month, 2),
        ("mar", KwType::Month, 3),
        ("apr", KwType::Month, 4),
        ("may", KwType::Month, 5),
        ("jun", KwType::Month, 6),
        ("jul", KwType::Month, 7),
        ("aug", KwType::Month, 8),
        ("sep", KwType::Month, 9),
        ("oct", KwType::Month, 10),
        ("nov", KwType::Month, 11),
        ("dec", KwType::Month, 12),
        ("am", KwType::AmPm, 0),
        ("pm", KwType::AmPm, 12),
        ("ut", KwType::Zone, 0),
        ("utc", KwType::Zone, 0),
        ("z", KwType::Zone, 0),
        ("gmt", KwType::Zone, 0),
        ("cdt", KwType::Zone, -5),
        ("cst", KwType::Zone, -6),
        ("edt", KwType::Zone, -4),
        ("est", KwType::Zone, -5),
        ("mdt", KwType::Zone, -6),
        ("mst", KwType::Zone, -7),
        ("pdt", KwType::Zone, -7),
        ("pst", KwType::Zone, -8),
        ("t", KwType::TimeSep, 0),
    ];
    for (word, ty, v) in TABLE {
        let w: Vec<char> = word.chars().collect();
        let matches = (0..3).all(|j| prefix[j] == w.get(j).copied().unwrap_or('\0'));
        if matches && (len <= 3 || *ty == KwType::Month) {
            return (*ty, *v);
        }
    }
    (KwType::Invalid, 0)
}

fn is_ws(c: char) -> bool {
    crate::jsval::JS_WS.contains(&c)
}

struct Scanner {
    s: Vec<char>,
    i: usize,
    next: Tok,
}

impl Scanner {
    fn new(s: &str) -> Scanner {
        let mut sc = Scanner { s: s.chars().collect(), i: 0, next: Tok::End };
        sc.next = sc.scan();
        sc
    }
    fn ch(&self) -> Option<char> {
        self.s.get(self.i).copied()
    }
    fn scan(&mut self) -> Tok {
        let Some(c) = self.ch() else { return Tok::End };
        if c.is_ascii_digit() {
            let (mut n, mut len) = (0i64, 0usize);
            while let Some(d) = self.ch().filter(|d| d.is_ascii_digit()) {
                if len < MAX_SIG {
                    n = n * 10 + (d as i64 - '0' as i64);
                }
                len += 1;
                self.i += 1;
            }
            return Tok::Number { n, len };
        }
        if matches!(c, ':' | '-' | '+' | '.' | ')') {
            self.i += 1;
            return Tok::Symbol(c);
        }
        if c >= 'A' && !is_ws(c) {
            let mut prefix = ['\0'; 3];
            let mut len = 0;
            while let Some(w) = self.ch().filter(|w| *w >= 'A' && !is_ws(*w)) {
                if len < 3 {
                    prefix[len] = if w.is_ascii_uppercase() { w.to_ascii_lowercase() } else { w };
                }
                len += 1;
                self.i += 1;
            }
            let (ty, value) = keyword(&prefix, len);
            return Tok::Keyword { ty, value, len };
        }
        if is_ws(c) {
            while self.ch().is_some_and(is_ws) {
                self.i += 1;
            }
            return Tok::White;
        }
        if c == '(' {
            let mut balance = 0;
            loop {
                match self.ch() {
                    Some(')') => {
                        balance -= 1;
                        self.i += 1;
                        if balance == 0 {
                            break;
                        }
                    }
                    Some('(') => {
                        balance += 1;
                        self.i += 1;
                    }
                    Some(_) => self.i += 1,
                    None => break,
                }
            }
            return Tok::Unknown;
        }
        self.i += 1;
        Tok::Unknown
    }
    fn next(&mut self) -> Tok {
        let t = self.next;
        self.next = self.scan();
        t
    }
    fn peek(&self) -> Tok {
        self.next
    }
    fn skip_symbol(&mut self, c: char) -> bool {
        if self.next == Tok::Symbol(c) {
            self.next();
            true
        } else {
            false
        }
    }
}

#[derive(Default)]
struct Day {
    comp: [i64; 3],
    index: usize,
    named_month: Option<i64>,
    iso: bool,
}

impl Day {
    fn add(&mut self, n: i64) -> bool {
        if self.index < 3 {
            self.comp[self.index] = n;
            self.index += 1;
            true
        } else {
            false
        }
    }
    fn is_empty(&self) -> bool {
        self.index == 0
    }
    fn write(&mut self) -> Option<(i64, i64, i64)> {
        if self.index < 1 {
            return None;
        }
        while self.index < 3 {
            self.comp[self.index] = 1;
            self.index += 1;
        }
        let is_day = |x: i64| (1..=31).contains(&x);
        let (mut year, month, day);
        match self.named_month {
            None => {
                if self.iso || !is_day(self.comp[0]) {
                    year = self.comp[0];
                    month = self.comp[1];
                    day = self.comp[2];
                } else {
                    month = self.comp[0];
                    day = self.comp[1];
                    year = self.comp[2];
                }
            }
            Some(m) => {
                month = m;
                if !is_day(self.comp[0]) {
                    year = self.comp[0];
                    day = self.comp[1];
                } else {
                    day = self.comp[0];
                    year = self.comp[1];
                }
            }
        }
        if !self.iso {
            if (0..=49).contains(&year) {
                year += 2000;
            } else if (50..=99).contains(&year) {
                year += 1900;
            }
        }
        if !(-(1i64 << 30)..(1i64 << 30)).contains(&year) || !(1..=12).contains(&month) || !is_day(day) {
            return None;
        }
        Some((year, month - 1, day))
    }
}

#[derive(Default)]
struct Time {
    comp: [i64; 4],
    index: usize,
    hour_offset: Option<i64>,
}

fn is_minute(n: i64) -> bool {
    (0..=59).contains(&n)
}

impl Time {
    fn is_empty(&self) -> bool {
        self.index == 0
    }
    fn is_expecting(&self, n: i64) -> bool {
        (self.index == 1 && is_minute(n)) || (self.index == 2 && is_minute(n)) || (self.index == 3 && (0..=999).contains(&n))
    }
    fn add(&mut self, n: i64) -> bool {
        if self.index < 4 {
            self.comp[self.index] = n;
            self.index += 1;
            true
        } else {
            false
        }
    }
    fn add_final(&mut self, n: i64) -> bool {
        if !self.add(n) {
            return false;
        }
        while self.index < 4 {
            self.comp[self.index] = 0;
            self.index += 1;
        }
        true
    }
    fn write(&mut self) -> Option<[i64; 4]> {
        while self.index < 4 {
            self.comp[self.index] = 0;
            self.index += 1;
        }
        let [mut hour, minute, second, ms] = self.comp;
        if let Some(off) = self.hour_offset {
            if !(0..=12).contains(&hour) {
                return None;
            }
            hour %= 12;
            hour += off;
        }
        if !(0..=23).contains(&hour) || !is_minute(minute) || !is_minute(second) || !(0..=999).contains(&ms) {
            if hour != 24 || minute != 0 || second != 0 || ms != 0 {
                return None;
            }
        }
        Some([hour, minute, second, ms])
    }
}

struct Zone {
    sign: i64,
    hour: i64,
    minute: i64,
}

impl Default for Zone {
    fn default() -> Self {
        Zone { sign: NONE, hour: NONE, minute: NONE }
    }
}

impl Zone {
    fn set(&mut self, offset_hours: i64) {
        self.sign = if offset_hours < 0 { -1 } else { 1 };
        self.hour = offset_hours.abs();
        self.minute = 0;
    }
    fn is_expecting(&self, n: i64) -> bool {
        self.hour != NONE && self.minute == NONE && is_minute(n)
    }
    fn is_utc(&self) -> bool {
        self.hour == 0 && self.minute == 0
    }
    fn is_empty(&self) -> bool {
        self.hour == NONE
    }
    /// The offset in seconds, or `None` for local time; `Err` when it can't be written.
    fn write(&mut self) -> Result<Option<i64>, ()> {
        if self.sign == NONE {
            return Ok(None);
        }
        if self.hour == NONE {
            self.hour = 0;
        }
        if self.minute == NONE {
            self.minute = 0;
        }
        let total = self.hour as u64 * 3600 + self.minute as u64 * 60;
        if total > (1u64 << 30) - 1 {
            return Err(());
        }
        Ok(Some(if self.sign < 0 { -(total as i64) } else { total as i64 }))
    }
}

fn read_ms(t: Tok) -> i64 {
    let Tok::Number { n, len } = t else { return 0 };
    let mut number = n;
    let mut length = len;
    if length == 1 {
        number *= 100;
    } else if length == 2 {
        number *= 10;
    } else if length > 3 {
        if length > MAX_SIG {
            length = MAX_SIG;
        }
        let mut factor = 1;
        loop {
            factor *= 10;
            length -= 1;
            if length <= 3 {
                break;
            }
        }
        number /= factor;
    }
    number
}

/// ParseES5DateTime: the token where the ISO format stopped, `Tok::End` when it was complete.
fn parse_es5(sc: &mut Scanner, day: &mut Day, time: &mut Time, tz: &mut Zone) -> Tok {
    if sc.peek().is_sign() {
        let sign_tok = sc.next();
        if !sc.peek().is_fixed(6) {
            return sign_tok;
        }
        let sign = if sign_tok == Tok::Symbol('-') { -1 } else { 1 };
        let year = sc.next().number();
        if sign < 0 && year == 0 {
            return sign_tok;
        }
        day.add(sign * year);
    } else if sc.peek().is_fixed(4) {
        let y = sc.next().number();
        day.add(y);
    } else {
        return sc.next();
    }
    if sc.skip_symbol('-') {
        if !sc.peek().is_fixed(2) || !(1..=12).contains(&sc.peek().number()) {
            return sc.next();
        }
        let m = sc.next().number();
        day.add(m);
        if sc.skip_symbol('-') {
            if !sc.peek().is_fixed(2) || !(1..=31).contains(&sc.peek().number()) {
                return sc.next();
            }
            let d = sc.next().number();
            day.add(d);
        }
    }
    if !matches!(sc.peek(), Tok::Keyword { ty: KwType::TimeSep, .. }) {
        if sc.peek() != Tok::End {
            return sc.next();
        }
    } else {
        sc.next();
        if !sc.peek().is_fixed(2) || !(0..=24).contains(&sc.peek().number()) {
            return Tok::Invalid;
        }
        let hour_is_24 = sc.peek().number() == 24;
        let h = sc.next().number();
        time.add(h);
        if !sc.skip_symbol(':') {
            return Tok::Invalid;
        }
        if !sc.peek().is_fixed(2) || !is_minute(sc.peek().number()) || (hour_is_24 && sc.peek().number() > 0) {
            return Tok::Invalid;
        }
        let m = sc.next().number();
        time.add(m);
        if sc.skip_symbol(':') {
            if !sc.peek().is_fixed(2) || !is_minute(sc.peek().number()) || (hour_is_24 && sc.peek().number() > 0) {
                return Tok::Invalid;
            }
            let s = sc.next().number();
            time.add(s);
            if sc.skip_symbol('.') {
                if !sc.peek().is_number() || (hour_is_24 && sc.peek().number() > 0) {
                    return Tok::Invalid;
                }
                let ms = read_ms(sc.next());
                time.add(ms);
            }
        }
        if sc.peek().is_keyword_z() {
            sc.next();
            tz.set(0);
        } else if sc.peek().is_sign() {
            tz.sign = if sc.next() == Tok::Symbol('+') { 1 } else { -1 };
            if sc.peek().is_fixed(4) {
                let hm = sc.next().number();
                let (h, m) = (hm / 100, hm % 100);
                if !(0..=23).contains(&h) || !is_minute(m) {
                    return Tok::Invalid;
                }
                tz.hour = h;
                tz.minute = m;
            } else {
                if !sc.peek().is_fixed(2) || !(0..=23).contains(&sc.peek().number()) {
                    return Tok::Invalid;
                }
                tz.hour = sc.next().number();
                if !sc.skip_symbol(':') {
                    return Tok::Invalid;
                }
                if !sc.peek().is_fixed(2) || !is_minute(sc.peek().number()) {
                    return Tok::Invalid;
                }
                tz.minute = sc.next().number();
            }
        }
        if sc.peek() != Tok::End {
            return Tok::Invalid;
        }
    }
    if tz.is_empty() && time.is_empty() {
        tz.set(0);
    }
    day.iso = true;
    Tok::End
}

/// MakeDay(year, month, date) in days since the epoch (month 0-based, may overflow).
fn make_day(year: i64, month: i64, date: i64) -> i64 {
    let y = year + month.div_euclid(12);
    let m = month.rem_euclid(12);
    days_from_civil(y, m + 1, 1) + date - 1
}

/// `Date.parse(s)`: milliseconds since the epoch, NaN when V8 can't read it.
pub fn date_parse(s: &str) -> f64 {
    let mut sc = Scanner::new(s);
    let (mut day, mut time, mut tz) = (Day::default(), Time::default(), Zone::default());
    let first = parse_es5(&mut sc, &mut day, &mut time, &mut tz);
    if first == Tok::Invalid {
        return f64::NAN;
    }
    let mut has_read_number = !day.is_empty();
    let mut token = first;
    while token != Tok::End {
        match token {
            Tok::Number { n, .. } => {
                has_read_number = true;
                if sc.skip_symbol(':') {
                    if sc.skip_symbol(':') {
                        if !time.is_empty() {
                            return f64::NAN;
                        }
                        time.add(n);
                        time.add(0);
                    } else {
                        if !time.add(n) {
                            return f64::NAN;
                        }
                        if sc.peek() == Tok::Symbol('.') {
                            sc.next();
                        }
                    }
                } else if sc.skip_symbol('.') && time.is_expecting(n) {
                    // (the '.' is consumed even when the time isn't expecting n, as in V8)
                    time.add(n);
                    if !sc.peek().is_number() {
                        return f64::NAN;
                    }
                    let ms = read_ms(sc.next());
                    if ms < 0 {
                        return f64::NAN;
                    }
                    time.add_final(ms);
                } else if tz.is_expecting(n) {
                    tz.minute = n;
                } else if time.is_expecting(n) {
                    time.add_final(n);
                    let p = sc.peek();
                    if !(p == Tok::End || p == Tok::White || p.is_keyword_z() || p.is_sign()) {
                        return f64::NAN;
                    }
                } else {
                    if !day.add(n) {
                        return f64::NAN;
                    }
                    sc.skip_symbol('-');
                }
            }
            Tok::Keyword { ty, value, .. } => {
                if ty == KwType::AmPm && !time.is_empty() {
                    time.hour_offset = Some(value);
                } else if ty == KwType::Month {
                    day.named_month = Some(value);
                    sc.skip_symbol('-');
                } else if ty == KwType::Zone && has_read_number {
                    tz.set(value);
                } else {
                    if has_read_number {
                        return f64::NAN;
                    }
                    if sc.peek().is_number() {
                        return f64::NAN;
                    }
                }
            }
            t if t.is_sign() && (tz.is_utc() || !time.is_empty()) => {
                tz.sign = if t == Tok::Symbol('+') { 1 } else { -1 };
                let (mut n, mut length) = (0, 0);
                if sc.peek().is_number() {
                    if let Tok::Number { n: x, len } = sc.next() {
                        n = x;
                        length = len;
                    }
                }
                has_read_number = true;
                if sc.peek() == Tok::Symbol(':') {
                    tz.hour = n;
                    tz.minute = NONE;
                } else if length == 1 || length == 2 {
                    tz.hour = n;
                    tz.minute = 0;
                } else if length == 3 || length == 4 {
                    tz.hour = n / 100;
                    tz.minute = n % 100;
                } else {
                    return f64::NAN;
                }
            }
            t if (t.is_sign() || t == Tok::Symbol(')')) && has_read_number => return f64::NAN,
            _ => {}
        }
        token = sc.next();
    }
    let Some((y, m, d)) = day.write() else { return f64::NAN };
    let Some([h, mi, s, ms]) = time.write() else { return f64::NAN };
    let Ok(offset) = tz.write() else { return f64::NAN };
    let days = make_day(y, m, d) as f64;
    let t = ((h * 60 + mi) * 60 + s) as f64 * 1000.0 + ms as f64;
    let date = days * 86_400_000.0 + t;
    let utc = match offset {
        None => {
            // DateCache::kMaxTimeBeforeUTCInMs
            if date.abs() > 864_000_000.0 * 10_000_000.0 + 864_000_000.0 {
                return f64::NAN;
            }
            local_to_utc_ms(date)
        }
        Some(off) => {
            let u = date - off as f64 * 1000.0;
            if u.abs() > 8.64e15 + 864_000_000.0 {
                return f64::NAN;
            }
            u
        }
    };
    // TimeClip
    if !utc.is_finite() || utc.abs() > 8.64e15 {
        return f64::NAN;
    }
    utc.trunc() + 0.0
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn common_forms() {
        assert_eq!(date_parse("Thu, 03 Dec 2026 06:00:00 +0000"), 1796277600000.0);
        assert_eq!(date_parse("2026-12-03"), 1796256000000.0);
        assert_eq!(date_parse("2026-12-03T06:00:00Z"), 1796277600000.0);
        // Local time: New York (EST in December), midnight is 05:00 UTC.
        crate::tz::with_local_zone("America/New_York", || {
            assert_eq!(date_parse("Dec 2, 2026"), 1796187600000.0);
            assert_eq!(date_parse("2026-1-4"), date_parse("2026-01-04T05:00:00Z"));
        });
        assert!(date_parse("").is_nan());
        assert!(date_parse("undefined").is_nan());
    }
}
