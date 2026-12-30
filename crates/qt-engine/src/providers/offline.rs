//! Offline mode (`QT_OFFLINE=1`), as providers.js does it: every chart is the BTC daily fixture
//! (resampled to the timeframe asked for), the screeners are their fixtures, Binance lists BTCUSDT
//! and ETHUSDT, the calendar is empty, and nothing else touches the network, except where the
//! reference has no offline branch (India screener, live spread, probes, Deriv's symbol list):
//! those go to the live source, as they do in Node.

use super::live::Live;
use super::{CandleSet, DerivMap, Pair, Probe, Resolved, Source, SymbolMap};
use crate::error::{AppError, Result};
use crate::jsval;
use crate::series::{self, Candle};
use crate::state::AppState;
use futures_util::future::BoxFuture;
use indexmap::IndexMap;
use serde_json::Value;
use std::collections::HashSet;
use std::sync::{Arc, OnceLock};

/// Parsed fixtures, read once.
#[derive(Default)]
pub struct OfflineData {
    btc: OnceLock<std::result::Result<Arc<Vec<Candle>>, String>>,
    us_tickers: OnceLock<Arc<HashSet<String>>>,
}

pub struct Offline;

fn fixture_text(st: &AppState, name: &str) -> Result<String> {
    let p = st.cfg.fixtures_dir.join(name);
    std::fs::read_to_string(&p).map_err(|e| AppError::internal(crate::custom::node_fs_message(&e, "open", &p)))
}

/// providers.js `fixture(name)`: the parsed file.
pub fn fixture(st: &AppState, name: &str) -> Result<Value> {
    Ok(crate::jsjson::parse(&fixture_text(st, name)?)?)
}

fn btc(st: &AppState) -> Result<Arc<Vec<Candle>>> {
    st.providers
        .offline
        .btc
        .get_or_init(|| {
            let t = fixture_text(st, "btc-1d.json").map_err(|e| e.message)?;
            serde_json::from_str::<Vec<Candle>>(&t).map(Arc::new).map_err(|e| e.to_string())
        })
        .clone()
        .map_err(AppError::internal)
}

impl Source for Offline {
    fn ready(&self, _st: &AppState) -> Result<()> {
        Ok(())
    }

    fn binance_symbols(&self, _st: AppState) -> BoxFuture<'static, Arc<SymbolMap>> {
        Box::pin(async {
            let mut m = SymbolMap::new();
            m.insert("BTCUSDT".into(), Pair { base: "BTC".into(), quote: "USDT".into() });
            m.insert("ETHUSDT".into(), Pair { base: "ETH".into(), quote: "USDT".into() });
            Arc::new(m)
        })
    }

    fn us_tickers(&self, st: AppState) -> BoxFuture<'static, Arc<HashSet<String>>> {
        Box::pin(async move {
            st.providers
                .offline
                .us_tickers
                .get_or_init(|| {
                    let rows = fixture(&st, "screener-us.json").unwrap_or(Value::Array(vec![]));
                    Arc::new(
                        rows.as_array()
                            .into_iter()
                            .flatten()
                            .map(|r| jsval::to_string(r.get("ticker")))
                            .collect(),
                    )
                })
                .clone()
        })
    }

    fn perp_symbols(&self, _st: AppState) -> BoxFuture<'static, Arc<HashSet<String>>> {
        Box::pin(async { Arc::new(["BTCUSDT".to_string(), "ETHUSDT".to_string()].into_iter().collect()) })
    }

    fn deriv_symbols(&self, st: AppState) -> BoxFuture<'static, Arc<DerivMap>> {
        Live.deriv_symbols(st)
    }

    fn coinbase_products(&self, _st: AppState) -> BoxFuture<'static, Arc<HashSet<String>>> {
        Box::pin(async { Arc::new(HashSet::new()) })
    }

    fn kraken_pairs(&self, _st: AppState) -> BoxFuture<'static, Arc<IndexMap<String, String>>> {
        Box::pin(async { Arc::new(IndexMap::new()) })
    }

    fn candles(&self, st: AppState, sym: Resolved, tf: String, limit: f64) -> BoxFuture<'static, Result<CandleSet>> {
        Box::pin(async move {
            let bars = btc(&st)?;
            let candles = if tf == "1D" {
                bars[jsval::tail_start(bars.len(), limit)..].to_vec()
            } else {
                let r = series::resample(&bars, &tf).map_err(AppError::bad_request)?;
                r[jsval::tail_start(r.len(), limit)..].to_vec()
            };
            Ok(CandleSet { symbol: sym.id, tf, provider: "fixture".into(), candles, notes: vec![] })
        })
    }

    fn fast_quotes(&self, _st: AppState, _resolved: Vec<Resolved>) -> BoxFuture<'static, IndexMap<String, Value>> {
        Box::pin(async { IndexMap::new() })
    }

    fn remote_search(&self, _st: AppState, _q: String) -> BoxFuture<'static, Vec<Value>> {
        Box::pin(async { vec![] })
    }

    fn crypto_screener(&self, st: AppState) -> BoxFuture<'static, Result<Value>> {
        Box::pin(async move { fixture(&st, "screener-crypto.json") })
    }

    fn nasdaq_screener(&self, st: AppState, _kind: String) -> BoxFuture<'static, Result<Value>> {
        Box::pin(async move { fixture(&st, "screener-us.json") })
    }

    fn india_screener(&self, st: AppState) -> BoxFuture<'static, Result<Value>> {
        Live.india_screener(st)
    }

    fn economic_calendar(&self, _st: AppState) -> BoxFuture<'static, Result<Value>> {
        Box::pin(async { Ok(Value::Array(vec![])) })
    }

    fn spread(&self, st: AppState, sym: Resolved) -> BoxFuture<'static, Result<Value>> {
        Live.spread(st, sym)
    }

    fn probe_checks(&self, st: AppState) -> Vec<Probe> {
        Live.probe_checks(st)
    }
}
