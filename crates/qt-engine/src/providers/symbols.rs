//! Symbol resolution (providers.js `resolve`, `parseSpread`, `kindOf` and their constants). Pure
//! logic over two lists (Binance's symbols and the US tickers), which come from a [`Source`]:
//! fixtures offline, the network live.

use super::{Resolved, Source};
use crate::error::{AppError, Result};
use crate::jsval;
use crate::state::AppState;
use futures_util::future::BoxFuture;
use regex::Regex;
use std::sync::LazyLock;

pub const FIAT: &[&str] = &["USD", "EUR", "GBP", "JPY", "CHF", "CAD", "AUD", "NZD"];

/// Spot metals, quoted like forex.
pub struct Metal {
    pub ticker: &'static str,
    pub name: &'static str,
    pub word: &'static str,
    pub yahoo: &'static str,
    /// A token backed by the metal, the fallback chart when Yahoo is rate limiting (gold only).
    pub token: Option<&'static str>,
}
pub const METALS: &[Metal] = &[
    Metal { ticker: "XAUUSD", name: "Gold / USD", word: "GOLD", yahoo: "GC=F", token: Some("PAXG") },
    Metal { ticker: "XAGUSD", name: "Silver / USD", word: "SILVER", yahoo: "SI=F", token: None },
];
pub fn metal(t: &str) -> Option<&'static Metal> {
    METALS.iter().find(|m| m.ticker == t)
}

/// CME equity index futures as continuous front-month charts (NQ1!).
pub struct Future {
    pub root: &'static str,
    pub name: &'static str,
    pub yahoo: &'static str,
}
pub const FUTURES: &[Future] = &[
    Future { root: "NQ", name: "E-mini Nasdaq-100 futures", yahoo: "NQ=F" },
    Future { root: "MNQ", name: "Micro E-mini Nasdaq-100 futures", yahoo: "MNQ=F" },
    Future { root: "ES", name: "E-mini S&P 500 futures", yahoo: "ES=F" },
    Future { root: "MES", name: "Micro E-mini S&P 500 futures", yahoo: "MES=F" },
];
pub fn future(root: &str) -> Option<&'static Future> {
    FUTURES.iter().find(|f| f.root == root)
}

pub const MAJOR_CRYPTO: &[&str] = &[
    "BTC", "ETH", "SOL", "XRP", "BNB", "DOGE", "ADA", "AVAX", "LINK", "DOT", "LTC", "BCH", "TRX", "XLM", "ATOM",
    "UNI", "NEAR", "APT", "ARB", "OP", "SUI", "PEPE", "SHIB", "AAVE", "ETC", "FIL", "HBAR", "ICP", "INJ", "TON",
    "XMR", "ZEC", "HYPE",
];

pub const CRYPTO_EXCHANGES: &[&str] = &["BINANCE", "COINBASE", "KRAKEN", "BYBIT", "BLOFIN"];

/// Bare Deriv tickers people type (R_75, 1HZ100V, BOOM1000, CRASH500N, JD25, STPRNG, WLDEUR).
pub static DERIV_BARE: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"^(R_[0-9]+|1HZ[0-9]+V|BOOM[0-9]+N?|CRASH[0-9]+N?|JD[0-9]+|STPRNG[0-9]?|RDBEAR|RDBULL|RB[0-9]+|WLD[A-Z]{3})$").unwrap()
});

/// JS `.` (anything but a line terminator).
const DOT: &str = r"[^\n\r\u{2028}\u{2029}]";

fn re(p: &str) -> Regex {
    Regex::new(p).unwrap()
}

static SPREAD_ID: LazyLock<Regex> = LazyLock::new(|| re(&format!(r"^SPREAD:({DOT}+?) ([/*+-]) ({DOT}+)$")));
static FX_SLASH: LazyLock<Regex> = LazyLock::new(|| re(r"^([A-Z]{3})/([A-Z]{3})$"));
static QUOTE_PAIR: LazyLock<Regex> = LazyLock::new(|| re(r"^[A-Z0-9]{2,12}/(USDT|USDC|FDUSD|BUSD|USD)$"));
static OP_SPLIT: LazyLock<[Regex; 2]> = LazyLock::new(|| {
    let s = jsval::JS_WS_CLASS;
    [
        re(&format!(r"^({DOT}+?)[{s}]*([/*])[{s}]*({DOT}+)$")),
        re(&format!(r"^({DOT}+?)[{s}]+([+-])[{s}]+({DOT}+)$")),
    ]
});
static NUM_STR: LazyLock<Regex> = LazyLock::new(|| re(r"^-?[0-9]+(\.[0-9]+)?$"));
static SPREAD_A: LazyLock<Regex> = LazyLock::new(|| re(r"^[A-Z0-9]{2,12}$"));
static SPREAD_B: LazyLock<Regex> = LazyLock::new(|| re(r"^[A-Z0-9]{2,6}$"));
static WS_RUN: LazyLock<Regex> = LazyLock::new(|| re(&format!("[{}]+", jsval::JS_WS_CLASS)));
static FUT: LazyLock<Regex> = LazyLock::new(|| re(r"^(CME(?:_MINI)?:)?([A-Z]{2,3})(1!)?$"));
static PERP: LazyLock<Regex> =
    LazyLock::new(|| re(r"^(?:(BINANCE|BYBIT|BLOFIN):)?([A-Z0-9]{2,15}?)(USDT|USDC)?[-/]?(?:\.P|PERP)$"));
static INDIAN: LazyLock<Regex> = LazyLock::new(|| re(r"\.(NS|BO)$"));
static CARET: LazyLock<Regex> = LazyLock::new(|| re(r"(^|:)\^"));
static SAFE: LazyLock<Regex> = LazyLock::new(|| re(r"^([A-Z0-9_]{1,20}:)?[A-Z0-9][A-Z0-9.\-_^=/]{0,29}$"));
static SIX_LETTERS: LazyLock<Regex> = LazyLock::new(|| re(r"^[A-Z]{6}$"));
static YAHOO_CHARS: LazyLock<Regex> = LazyLock::new(|| re(r"[=^.]"));
static STABLE_PAIR: LazyLock<Regex> = LazyLock::new(|| re(r"^([A-Z0-9]{2,12})[-/]?(USDT|USDC|FDUSD)$"));
static USD_SUFFIX: LazyLock<Regex> = LazyLock::new(|| re(r"[-/]?USD$"));
static SLASH_PAIR: LazyLock<Regex> = LazyLock::new(|| re(r"^([A-Z0-9]{2,12})/([A-Z0-9]{2,6})$"));
static DASH_SLASH: LazyLock<Regex> = LazyLock::new(|| re(r"[-/]"));
static COINBASE_ID: LazyLock<Regex> = LazyLock::new(|| re(r"^[A-Z]{2,10}-USD$"));

/// `/^-?\d+(\.\d+)?$/.test(String(x).trim())`.
pub fn is_num_str(x: &str) -> bool {
    NUM_STR.is_match(jsval::trim(x))
}

/// A spread or ratio: `a op b`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Spread {
    pub a: String,
    pub op: String,
    pub b: String,
}

/// `s.toUpperCase()`.
pub fn upper(s: &str) -> String {
    s.to_uppercase()
}

/// providers.js `parseSpread(raw)`.
pub fn parse_spread(raw: &str) -> Option<Spread> {
    let s = upper(jsval::trim(raw));
    if s.starts_with("SPREAD:") {
        let m = SPREAD_ID.captures(&s)?;
        return Some(Spread { a: m[1].to_string(), op: m[2].to_string(), b: m[3].to_string() });
    }
    if let Some(fx) = FX_SLASH.captures(&s) {
        if FIAT.contains(&&fx[1]) && FIAT.contains(&&fx[2]) {
            return None; // EUR/USD is a pair, not a ratio
        }
    }
    if QUOTE_PAIR.is_match(&s) {
        return None; // SOL/USDT: a quote currency on the right means a trading pair
    }
    for r in OP_SPLIT.iter() {
        if let Some(m) = r.captures(&s) {
            let (a, b) = (jsval::trim(&m[1]), jsval::trim(&m[3]));
            if !a.is_empty() && !b.is_empty() {
                return Some(Spread { a: a.to_string(), op: m[2].to_string(), b: b.to_string() });
            }
        }
    }
    None
}

/// providers.js `kindOf(id)`: "crypto", "fx", "stock" or "global".
pub fn kind_of(id: &str) -> &'static str {
    let ex = id.split(':').next().unwrap_or("");
    if CRYPTO_EXCHANGES.contains(&ex) {
        "crypto"
    } else if ex == "FX" {
        "fx"
    } else if ex == "US" {
        "stock"
    } else {
        "global"
    }
}

/// `String(raw).slice(0, n)`: the first n UTF-16 units.
pub fn slice_utf16(s: &str, n: usize) -> String {
    let mut used = 0;
    let mut out = String::new();
    for c in s.chars() {
        used += c.len_utf16();
        if used > n {
            break;
        }
        out.push(c);
    }
    out
}

fn r(id: String, exchange: &str, ticker: String) -> Resolved {
    Resolved { id, exchange: exchange.to_string(), ticker }
}

/// providers.js `resolve(raw)`: what a person typed -> `{ id, exchange, ticker }`.
pub fn resolve<'a>(st: &'a AppState, src: &'a dyn Source, raw: &'a str) -> BoxFuture<'a, Result<Resolved>> {
    Box::pin(async move {
        let mut sp = parse_spread(raw);
        // ETH/BTC is Binance's ETHBTC pair when Binance lists it; otherwise it's a ratio.
        if let Some(s) = &sp {
            if s.op == "/"
                && SPREAD_A.is_match(&s.a)
                && SPREAD_B.is_match(&s.b)
                && src.binance_symbols(st.clone()).await.contains_key(&format!("{}{}", s.a, s.b))
            {
                sp = None;
            }
        }
        if let Some(sp) = sp {
            if parse_spread(&sp.a).is_some() || parse_spread(&sp.b).is_some() {
                return Err(AppError::bad_request("Use one operator per spread, like BTCUSDT/ETHUSDT"));
            }
            if is_num_str(&sp.a) && is_num_str(&sp.b) {
                return Err(AppError::bad_request("A spread needs at least one symbol"));
            }
            let side = |x: String| async move {
                if is_num_str(&x) {
                    Ok(crate::jsjson::number_to_string(jsval::string_to_number(&x)))
                } else {
                    resolve(st, src, &x).await.map(|r| r.id)
                }
            };
            let (a, b) = futures_util::try_join!(side(sp.a.clone()), side(sp.b.clone()))?;
            let ticker = format!("{a} {} {b}", sp.op);
            return Ok(r(format!("SPREAD:{ticker}"), "SPREAD", ticker));
        }
        let input = WS_RUN.replace_all(&upper(jsval::trim(raw)), "").into_owned();
        if input.is_empty() {
            return Err(AppError::bad_request("Empty symbol"));
        }
        // NQ1!, CME_MINI:NQ1!, MNQ: futures. A bare root that is also a US stock ticker (ES) stays the stock.
        if let Some(m) = FUT.captures(&input) {
            if future(&m[2]).is_some()
                && (m.get(1).is_some() || m.get(3).is_some() || !src.us_tickers(st.clone()).await.contains(&m[2]))
            {
                return Ok(r(format!("CME:{}1!", &m[2]), "CME", format!("{}1!", &m[2])));
            }
        }
        // BTCUSDT.P, BTC.P, BTCPERP, BINANCE:ETHUSDT.P: crypto perpetuals (TradingView's ".P").
        if let Some(m) = PERP.captures(&input) {
            let exchange = m.get(1).map(|x| x.as_str()).unwrap_or("BINANCE");
            let t = format!("{}{}.P", &m[2], m.get(3).map(|x| x.as_str()).unwrap_or("USDT"));
            return Ok(r(format!("{exchange}:{t}"), exchange, t));
        }
        // Tickers go into upstream URLs, so only the characters real tickers use are allowed. "&"
        // only on Indian listings (M&M.NS), which go to Yahoo, and Yahoo URL-encodes the ticker.
        let indian = INDIAN.is_match(&input);
        let probe = CARET.replacen(&input, 1, "${1}A");
        let probe = if indian { probe.replace('&', "A") } else { probe.into_owned() };
        if !SAFE.is_match(&probe) {
            return Err(AppError::bad_request(format!("\"{}\" isn't a symbol", slice_utf16(raw, 40))));
        }
        if DERIV_BARE.is_match(&input) {
            return Ok(r(format!("DERIV:{input}"), "DERIV", input));
        }
        if input.contains(':') {
            let mut parts = input.split(':');
            let exchange = parts.next().unwrap_or("").to_string();
            let ticker = parts.next().unwrap_or("").to_string();
            return Ok(Resolved { id: format!("{exchange}:{ticker}"), exchange, ticker });
        }
        let fx = input.replacen('/', "", 1);
        if SIX_LETTERS.is_match(&fx) && FIAT.contains(&&fx[..3]) && FIAT.contains(&&fx[3..]) {
            return Ok(r(format!("FX:{fx}"), "FX", fx));
        }
        if metal(&fx).is_some() {
            return Ok(r(format!("FX:{fx}"), "FX", fx));
        }
        if YAHOO_CHARS.is_match(&input) {
            return Ok(r(format!("YAHOO:{input}"), "YAHOO", input));
        }
        let bin = src.binance_symbols(st.clone()).await;
        if bin.is_empty() {
            // Binance unreachable: recognise crypto without its symbol list, so the Coinbase and
            // Kraken fallbacks still get the request.
            if let Some(m) = STABLE_PAIR.captures(&input) {
                let t = format!("{}{}", &m[1], &m[2]);
                return Ok(r(format!("BINANCE:{t}"), "BINANCE", t));
            }
            let base = USD_SUFFIX.replacen(&input, 1, "").into_owned();
            if MAJOR_CRYPTO.contains(&base.as_str()) {
                return Ok(r(format!("BINANCE:{base}USDT"), "BINANCE", format!("{base}USDT")));
            }
        }
        if let Some(m) = SLASH_PAIR.captures(&input) {
            let t = format!("{}{}", &m[1], &m[2]);
            if bin.contains_key(&t) {
                return Ok(r(format!("BINANCE:{t}"), "BINANCE", t));
            }
        }
        if bin.contains_key(&input) {
            return Ok(r(format!("BINANCE:{input}"), "BINANCE", input));
        }
        let crypto = DASH_SLASH.replace_all(&input, "").into_owned();
        if bin.contains_key(&format!("{crypto}USDT")) && !src.us_tickers(st.clone()).await.contains(&input) {
            return Ok(r(format!("BINANCE:{crypto}USDT"), "BINANCE", format!("{crypto}USDT")));
        }
        if COINBASE_ID.is_match(&input) {
            return Ok(r(format!("COINBASE:{input}"), "COINBASE", input));
        }
        Ok(r(format!("US:{input}"), "US", input))
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn spreads() {
        let s = |a: &str, op: &str, b: &str| Some(Spread { a: a.into(), op: op.into(), b: b.into() });
        assert_eq!(parse_spread("btcusdt/ethusdt"), s("BTCUSDT", "/", "ETHUSDT"));
        assert_eq!(parse_spread("EUR/USD"), None);
        assert_eq!(parse_spread("SOL/USDT"), None);
        assert_eq!(parse_spread("AAPL - MSFT"), s("AAPL", "-", "MSFT"));
        assert_eq!(parse_spread("BRK-B"), None);
        assert_eq!(parse_spread("SPREAD:BINANCE:BTCUSDT / BINANCE:ETHUSDT"), s("BINANCE:BTCUSDT", "/", "BINANCE:ETHUSDT"));
        assert_eq!(parse_spread("2 * AAPL"), s("2", "*", "AAPL"));
        assert_eq!(kind_of("KRAKEN:XBTUSD"), "crypto");
        assert_eq!(kind_of("YAHOO:^FTSE"), "global");
        assert_eq!(slice_utf16("abc", 2), "ab");
    }
}
