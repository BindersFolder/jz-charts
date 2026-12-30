//! Quant Terminal engine: the local HTTP API of the original Node server (reference/server.js),
//! in Rust, serving the original screens unchanged. Used by the `qt-server` binary and, in-process,
//! by the Mac app.
//!
//! ```no_run
//! # async fn demo() -> Result<(), String> {
//! let running = qt_engine::launch(qt_engine::Config::from_env()).await?;
//! println!("listening on {}", running.url());
//! running.shutdown.trigger();
//! running.join.await.ok();
//! # Ok(()) }
//! ```
//!
//! Module map: `http` (routes), `state` (AppState), `config`, `error`, `store`, `events` (SSE),
//! `net` (outgoing HTTP + cache), `js` (QuickJS host), `custom` (custom indicators), `series`,
//! `tz`, `jsjson`/`jsval` (JavaScript-exact JSON and conversions), `providers` (market data), and
//! the modules later builders fill in: `feeds`, `imports`, `market_info`, `alerts`, `ptq`.

pub mod alerts;
pub mod config;
pub mod custom;
pub mod error;
pub mod events;
pub mod feeds;
pub mod history;
pub mod http;
pub mod imports;
pub mod js;
pub mod jsdate;
pub mod jsjson;
pub mod jsval;
pub mod market_info;
pub mod maths;
pub mod net;
pub mod providers;
pub mod ptq;
pub mod series;
pub mod state;
pub mod store;
pub mod tz;

pub use config::Config;
pub use error::{AppError, Result};
pub use state::{AppState, ShutdownHandle};

use hyper::service::service_fn;
use hyper_util::rt::TokioIo;
use std::time::Duration;
use tokio::net::TcpListener;
use tokio::task::{JoinHandle, JoinSet};

/// A server that is listening.
pub struct Running {
    /// The port it got (the first free one from `cfg.port`).
    pub port: u16,
    pub state: AppState,
    /// `trigger()` stops it (as `POST /api/shutdown` does).
    pub shutdown: ShutdownHandle,
    /// Ends when the server has stopped.
    pub join: JoinHandle<()>,
}

impl Running {
    /// `http://localhost:<port>`, as the banner prints it.
    pub fn url(&self) -> String {
        format!("http://localhost:{}", self.port)
    }
}

/// Builds the state (data folder, JS host) without loading custom indicators or listening.
pub async fn state(cfg: Config) -> std::result::Result<AppState, String> {
    tokio::task::spawn_blocking(move || AppState::new(cfg)).await.map_err(|e| e.to_string())?
}

/// server.js `start(port, tries)`: listen on `cfg.host`, moving to the next port while the one
/// tried is in use (up to `cfg.port_tries` more). Custom indicators are not loaded and the alerts
/// loop is not started (see [`launch`]).
pub async fn start(cfg: Config) -> std::result::Result<Running, String> {
    serve(state(cfg).await?).await
}

/// What `node server.js` does: load the custom indicators, listen, start the alerts loop.
pub async fn launch(cfg: Config) -> std::result::Result<Running, String> {
    let st = state(cfg).await?;
    custom::load_all(&st).await.map_err(|e| e.message)?;
    let running = serve(st).await?;
    alerts::start(&running.state);
    Ok(running)
}

async fn bind(cfg: &Config) -> std::io::Result<(TcpListener, u16)> {
    let mut port = cfg.port;
    let mut tries = cfg.port_tries;
    loop {
        match TcpListener::bind((cfg.host.as_str(), port)).await {
            Ok(l) => {
                let p = l.local_addr()?.port();
                return Ok((l, p));
            }
            Err(e) if e.kind() == std::io::ErrorKind::AddrInUse && tries > 0 && port < u16::MAX => {
                port += 1;
                tries -= 1;
            }
            Err(e) => return Err(e),
        }
    }
}

/// Listens with an existing state.
pub async fn serve(st: AppState) -> std::result::Result<Running, String> {
    let (listener, port) = bind(&st.cfg).await.map_err(|e| format!("Couldn't listen on {}:{}: {e}", st.cfg.host, st.cfg.port))?;
    let keep_alive = st.events.spawn_keep_alive(st.shutdown.subscribe());
    let state = st.clone();
    let join = tokio::spawn(async move {
        let mut conns = JoinSet::new();
        let mut stop = state.shutdown.subscribe();
        loop {
            tokio::select! {
                r = listener.accept() => {
                    let Ok((stream, _)) = r else { continue };
                    let st = state.clone();
                    let mut stop = state.shutdown.subscribe();
                    conns.spawn(async move {
                        let svc = service_fn(move |req| {
                            let st = st.clone();
                            async move { Ok::<_, std::convert::Infallible>(http::handle(st, req).await) }
                        });
                        let conn = hyper::server::conn::http1::Builder::new().serve_connection(TokioIo::new(stream), svc);
                        tokio::pin!(conn);
                        tokio::select! {
                            _ = conn.as_mut() => {}
                            _ = async { let _ = stop.wait_for(|s| *s).await; } => {
                                conn.as_mut().graceful_shutdown();
                                let _ = tokio::time::timeout(Duration::from_secs(2), conn).await;
                            }
                        }
                    });
                }
                _ = async { let _ = stop.wait_for(|s| *s).await; } => break,
            }
            while conns.try_join_next().is_some() {}
        }
        drop(listener);
        let _ = tokio::time::timeout(Duration::from_secs(3), async { while conns.join_next().await.is_some() {} }).await;
        conns.abort_all();
        keep_alive.abort();
    });
    Ok(Running { port, shutdown: st.shutdown.clone(), state: st, join })
}
