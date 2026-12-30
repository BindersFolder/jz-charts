//! Deriv (providers.js): synthetic indices (Volatility 75, Boom, Crash, Jump, Step) and its forex,
//! metals and OTC indices, from Deriv's public market-data socket. No key or account.

use super::{base_for, finish, hosts, jnum, plain};
use crate::error::Result;
use crate::jsjson;
use crate::jsval;
use crate::providers::{dedupe, mark, DerivMap, DerivSymbol};
use crate::series::{self, Candle, MAX_BARS};
use crate::state::AppState;
use futures_util::{SinkExt, StreamExt};
use serde_json::{json, Value};
use std::sync::Arc;
use std::time::Duration;
use tokio_tungstenite::tungstenite::Message;

const DERIV_NATIVE: &[(&str, f64)] = &[
    ("1m", 60.0),
    ("2m", 120.0),
    ("3m", 180.0),
    ("5m", 300.0),
    ("10m", 600.0),
    ("15m", 900.0),
    ("30m", 1800.0),
    ("1h", 3600.0),
    ("2h", 7200.0),
    ("4h", 14400.0),
    ("8h", 28800.0),
    ("1D", 86400.0),
];
/// Deriv's most candles per request.
const DERIV_PAGE: f64 = 2000.0;

type Ws = tokio_tungstenite::WebSocketStream<tokio_tungstenite::MaybeTlsStream<tokio::net::TcpStream>>;

/// `derivSocket()`: one socket for a run of requests; `ask` answers each message with the next
/// reply.
struct DerivSocket {
    ws: Option<Ws>,
    timeout: Duration,
}

impl DerivSocket {
    async fn open(st: &AppState) -> DerivSocket {
        let url = hosts(st).deriv_ws.clone();
        let timeout = st.net.timeout();
        // The reference waits for the socket's open or error event; a connect that hangs is cut
        // off at the request timeout here (and reads as "couldn't be reached").
        let ws = match tokio::time::timeout(timeout, tokio_tungstenite::connect_async(url.as_str())).await {
            Ok(Ok((ws, _))) => Some(ws),
            _ => None,
        };
        DerivSocket { ws, timeout }
    }

    async fn ask(&mut self, msg: &Value) -> Result<Value> {
        let Some(ws) = self.ws.as_mut() else { return Err(plain("Deriv couldn't be reached")) };
        let dropped = || plain("Deriv dropped the connection");
        let deadline = tokio::time::Instant::now() + self.timeout;
        if ws.send(Message::text(jsjson::stringify(msg))).await.is_err() {
            return Err(dropped());
        }
        loop {
            let next = match tokio::time::timeout_at(deadline, ws.next()).await {
                Err(_) => return Err(plain("Deriv timed out")),
                Ok(n) => n,
            };
            let text = match next {
                Some(Ok(Message::Text(t))) => t.as_str().to_owned(),
                Some(Ok(Message::Binary(_))) => return Err(plain("Deriv sent something unreadable")),
                Some(Ok(Message::Ping(_) | Message::Pong(_) | Message::Frame(_))) => continue,
                Some(Ok(Message::Close(_))) | Some(Err(_)) | None => return Err(dropped()),
            };
            let j = jsjson::parse(&text).map_err(|_| plain("Deriv sent something unreadable"))?;
            if jsval::truthy(j.get("error")) {
                return Err(plain(format!("Deriv: {}", jsval::to_string(j["error"].get("message")))));
            }
            return Ok(j);
        }
    }

    fn close(mut self) {
        if let Some(mut ws) = self.ws.take() {
            tokio::spawn(async move {
                let _ = tokio::time::timeout(Duration::from_secs(5), ws.close(None)).await;
            });
        }
    }
}

/// `derivRequest(msg)`: one message on its own socket.
async fn deriv_request(st: &AppState, msg: &Value) -> Result<Value> {
    let mut sock = DerivSocket::open(st).await;
    let r = sock.ask(msg).await;
    sock.close();
    r
}

/// `derivSymbols()`: "R_75" -> { symbol, name, market }, keyed upper case (Deriv's own are mixed
/// case: frxEURUSD, stpRNG). Cached 6 hours; empty when Deriv doesn't answer.
pub(crate) async fn deriv_symbols(st: &AppState) -> Arc<DerivMap> {
    let s2 = st.clone();
    st.net
        .cached("deriv:symbols", Duration::from_secs(6 * 3600), async move {
            let j = deriv_request(&s2, &json!({ "active_symbols": "brief" })).await?;
            let mut m = DerivMap::new();
            for s in j.get("active_symbols").and_then(|a| a.as_array()).map(|a| a.as_slice()).unwrap_or(&[]) {
                let sym = super::or_val(s.get("underlying_symbol"), s.get("symbol"));
                let Some(Value::String(symbol)) = sym else {
                    return Err(plain("Cannot read properties of undefined (reading 'toUpperCase')"));
                };
                let name = super::or_val(s.get("underlying_symbol_name"), s.get("display_name"));
                m.insert(
                    symbol.to_uppercase(),
                    DerivSymbol { symbol: symbol.clone(), name: jsval::to_string(name), market: jsval::to_string(s.get("market")) },
                );
            }
            Ok(Arc::new(m))
        })
        .await
        .unwrap_or_default()
}

/// providers.js `parseDeriv(j)`: Deriv's candles as bars (no volume).
pub fn parse_deriv(j: &Value) -> Vec<Candle> {
    j.get("candles")
        .and_then(|c| c.as_array())
        .map(|a| {
            a.iter()
                .map(|c| Candle {
                    time: jnum(c.get("epoch")),
                    open: jnum(c.get("open")),
                    high: jnum(c.get("high")),
                    low: jnum(c.get("low")),
                    close: jnum(c.get("close")),
                    volume: 0.0,
                })
                .collect()
        })
        .unwrap_or_default()
}

/// `derivCandles(ticker, tf, limit)`: pages of 2,000 back from the latest, on one socket.
pub(crate) async fn deriv_candles(st: &AppState, ticker: &str, tf: &str, limit: f64) -> Result<Vec<Candle>> {
    let natives: Vec<&str> = DERIV_NATIVE.iter().map(|(k, _)| *k).collect();
    let base = base_for(tf, &natives, "Deriv")?;
    let run = async {
        let symbol = deriv_symbols(st).await.get(ticker).map(|d| d.symbol.clone()).unwrap_or_else(|| ticker.to_string());
        let g = DERIV_NATIVE.iter().find(|(k, _)| *k == base).map(|(_, g)| *g).unwrap_or(f64::NAN);
        let per = if base == tf { 1.0 } else { (series::parse_tf(tf).map_err(plain)?.seconds / g).ceil() };
        let want = jsval::min(limit * per, MAX_BARS as f64);
        let mut out: Vec<Candle> = vec![];
        let mut end = json!("latest");
        let mut sock = DerivSocket::open(st).await;
        let paged = async {
            while (out.len() as f64) < want {
                let count = jsval::min(DERIV_PAGE, want - out.len() as f64);
                let msg = json!({
                    "ticks_history": symbol,
                    "style": "candles",
                    "granularity": jsjson::num(g),
                    "count": jsjson::num(count),
                    "end": end,
                });
                let page = parse_deriv(&sock.ask(&msg).await?);
                let got = page.len() as f64;
                let first = page.first().map(|c| c.time);
                out = page.into_iter().chain(std::mem::take(&mut out)).collect();
                if got < jsval::min(DERIV_PAGE, want - (out.len() as f64 - got)) {
                    break;
                }
                end = jsjson::num(first.unwrap_or(f64::NAN) - 1.0);
            }
            Ok::<(), crate::error::AppError>(())
        };
        let r = paged.await;
        sock.close();
        r?;
        Ok::<_, crate::error::AppError>(dedupe(out))
    };
    match run.await {
        Ok(out) => {
            mark(st, "deriv", true, None);
            finish(out, &base, tf, limit)
        }
        Err(e) => {
            mark(st, "deriv", false, Some(&e.message));
            Err(e)
        }
    }
}
