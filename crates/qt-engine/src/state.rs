//! Everything a request handler or module needs, in one cheap-to-clone handle.
//!
//! Each data module keeps its own state in a struct defined in its own file (`providers::Providers`,
//! `feeds::Feeds`, `imports::Imports`, `market_info::MarketInfo`, `alerts::Alerts`, `ptq::Ptq`),
//! built by its `new(&Config, &Store)`. A module's builder adds fields to that struct only; nothing
//! here changes. No module keeps state in statics, so two servers in one process stay apart.

use crate::config::Config;
use crate::events::EventHub;
use crate::js::JsHost;
use crate::net::Net;
use crate::store::Store;
use std::ops::Deref;
use std::sync::Arc;
use tokio::sync::watch;

/// Stops the server: the accept loop, open event streams, the alerts loop.
#[derive(Clone, Debug)]
pub struct ShutdownHandle(Arc<watch::Sender<bool>>);

impl ShutdownHandle {
    pub fn new() -> Self {
        ShutdownHandle(Arc::new(watch::channel(false).0))
    }
    /// Asks everything to stop (idempotent).
    pub fn trigger(&self) {
        self.0.send_replace(true);
    }
    pub fn is_triggered(&self) -> bool {
        *self.0.borrow()
    }
    /// A receiver that turns `true` when the server stops (`changed().await` to wait for it).
    pub fn subscribe(&self) -> watch::Receiver<bool> {
        self.0.subscribe()
    }
    /// Waits until the server is asked to stop.
    pub async fn stopped(&self) {
        let mut rx = self.subscribe();
        while !*rx.borrow_and_update() {
            if rx.changed().await.is_err() {
                return;
            }
        }
    }
}

impl Default for ShutdownHandle {
    fn default() -> Self {
        Self::new()
    }
}

pub struct Inner {
    pub cfg: Config,
    pub store: Store,
    pub js: JsHost,
    /// The maths: Rust ports first, QuickJS (`js`) for custom indicators and what the ports don't cover.
    pub maths: crate::maths::engine::Maths,
    pub events: EventHub,
    pub net: Net,
    pub shutdown: ShutdownHandle,
    pub custom: crate::custom::CustomIndicators,
    pub providers: crate::providers::Providers,
    pub feeds: crate::feeds::Feeds,
    pub imports: crate::imports::Imports,
    pub history: crate::history::History,
    pub market_info: crate::market_info::MarketInfo,
    pub alerts: crate::alerts::Alerts,
    pub ptq: crate::ptq::Ptq,
}

#[derive(Clone)]
pub struct AppState(Arc<Inner>);

impl Deref for AppState {
    type Target = Inner;
    fn deref(&self) -> &Inner {
        &self.0
    }
}

impl std::fmt::Debug for AppState {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("AppState").field("cfg", &self.cfg).finish()
    }
}

impl AppState {
    /// Opens the data folder and starts the JS host (which loads the libs: blocks for a moment;
    /// call it from `spawn_blocking` in async code). Custom indicators are not loaded here
    /// (`custom::load_all`).
    pub fn new(cfg: Config) -> Result<AppState, String> {
        let store = Store::new(&cfg.data_dir).map_err(|e| format!("The data folder {} can't be used: {e}", cfg.data_dir.display()))?;
        let js = JsHost::start(&cfg.public_dir.join("lib"))?;
        let inner = Inner {
            store: store.clone(),
            maths: crate::maths::engine::Maths::new(js.clone()),
            js,
            events: EventHub::new(),
            net: Net::new(cfg.timeout_ms),
            shutdown: ShutdownHandle::new(),
            custom: crate::custom::CustomIndicators::new(),
            providers: crate::providers::Providers::new(&cfg, &store),
            feeds: crate::feeds::Feeds::new(&cfg, &store),
            imports: crate::imports::Imports::new(&cfg, &store),
            history: crate::history::History::default(),
            market_info: crate::market_info::MarketInfo::new(&cfg, &store),
            alerts: crate::alerts::Alerts::new(&cfg, &store),
            ptq: crate::ptq::Ptq::new(&cfg, &store),
            cfg,
        };
        Ok(AppState(Arc::new(inner)))
    }
}
