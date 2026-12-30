//! Shared by the feeds tests: local fake provider servers (127.0.0.1, random ports) that record every
//! request, and helpers to build an isolated, offline-configured state.
#![allow(dead_code)]

use bytes::Bytes;
use http_body_util::Full;
use hyper::service::service_fn;
use hyper_util::rt::TokioIo;
use std::path::PathBuf;
use std::sync::{Arc, Mutex};

pub fn reference() -> PathBuf {
    std::env::var("QT_REFERENCE")
        .map(PathBuf::from)
        .unwrap_or_else(|_| PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../reference"))
}

/// One request a fake server got.
#[derive(Debug, Clone)]
pub struct Call {
    /// Which provider's server ("alpaca", "polygon", "oanda_practice", "oanda_live").
    pub host: String,
    /// Path and query, as sent.
    pub url: String,
    /// Every header, names lower case.
    pub headers: Vec<(String, String)>,
}

impl Call {
    pub fn header(&self, name: &str) -> Option<&str> {
        self.headers.iter().find(|(k, _)| k.eq_ignore_ascii_case(name)).map(|(_, v)| v.as_str())
    }
    /// The query parameter `k` (form-decoded).
    pub fn param(&self, k: &str) -> Option<String> {
        let u = url::Url::parse(&format!("http://x{}", self.url)).ok()?;
        u.query_pairs().find(|(a, _)| a == k).map(|(_, v)| v.into_owned())
    }
    pub fn path(&self) -> String {
        self.url.split('?').next().unwrap_or("").to_string()
    }
}

pub type Calls = Arc<Mutex<Vec<Call>>>;
/// (host name, the call) -> (status, JSON body text).
pub type Handler = Arc<dyn Fn(&Call) -> (u16, String) + Send + Sync>;

/// A listening fake server; stops when dropped.
pub struct Fake {
    pub base: String,
    task: tokio::task::JoinHandle<()>,
}

impl Drop for Fake {
    fn drop(&mut self) {
        self.task.abort();
    }
}

pub async fn serve(name: &str, calls: Calls, handler: Handler) -> Fake {
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let port = listener.local_addr().unwrap().port();
    let name = name.to_string();
    let task = tokio::spawn(async move {
        let mut conns = tokio::task::JoinSet::new();
        loop {
            let Ok((stream, _)) = listener.accept().await else { continue };
            let (name, calls, handler) = (name.clone(), calls.clone(), handler.clone());
            conns.spawn(async move {
                let svc = service_fn(move |req: hyper::Request<hyper::body::Incoming>| {
                    let call = Call {
                        host: name.clone(),
                        url: req.uri().path_and_query().map(|p| p.to_string()).unwrap_or_default(),
                        headers: req
                            .headers()
                            .iter()
                            .map(|(k, v)| (k.as_str().to_string(), String::from_utf8_lossy(v.as_bytes()).into_owned()))
                            .collect(),
                    };
                    let (status, body) = handler(&call);
                    calls.lock().unwrap().push(call);
                    async move {
                        Ok::<_, std::convert::Infallible>(
                            hyper::Response::builder()
                                .status(status)
                                .header("Content-Type", "application/json")
                                .body(Full::new(Bytes::from(body)))
                                .unwrap(),
                        )
                    }
                });
                let _ = hyper::server::conn::http1::Builder::new().serve_connection(TokioIo::new(stream), svc).await;
            });
        }
    });
    Fake { base: format!("http://127.0.0.1:{port}"), task }
}

/// The four provider servers, all answering through one handler.
pub struct Fakes {
    pub alpaca: Fake,
    pub polygon: Fake,
    pub oanda_practice: Fake,
    pub oanda_live: Fake,
    pub calls: Calls,
}

impl Fakes {
    pub async fn start(handler: Handler) -> Fakes {
        let calls: Calls = Arc::default();
        Fakes {
            alpaca: serve("alpaca", calls.clone(), handler.clone()).await,
            polygon: serve("polygon", calls.clone(), handler.clone()).await,
            oanda_practice: serve("oanda_practice", calls.clone(), handler.clone()).await,
            oanda_live: serve("oanda_live", calls.clone(), handler.clone()).await,
            calls,
        }
    }
    pub fn hosts(&self) -> qt_engine::feeds::Hosts {
        qt_engine::feeds::Hosts {
            alpaca: self.alpaca.base.clone(),
            polygon: self.polygon.base.clone(),
            oanda_practice: self.oanda_practice.base.clone(),
            oanda_live: self.oanda_live.base.clone(),
        }
    }
    pub fn take(&self) -> Vec<Call> {
        std::mem::take(&mut *self.calls.lock().unwrap())
    }
    pub fn calls(&self) -> Vec<Call> {
        self.calls.lock().unwrap().clone()
    }
}

/// A state with its own temp data folder (removed by `Scratch`'s drop).
pub struct Scratch(pub PathBuf);

impl Drop for Scratch {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

pub async fn state(tag: &str, offline: bool) -> (qt_engine::AppState, Scratch) {
    let scratch = std::env::temp_dir().join(format!("qt-{tag}-{}", uuid::Uuid::new_v4()));
    let mut cfg = qt_engine::Config::isolated(reference(), &scratch);
    cfg.offline = offline;
    cfg.timeout_ms = 3000;
    (qt_engine::state(cfg).await.unwrap(), Scratch(scratch))
}

/// Writes feeds.json (or removes it for `None`) with a clearly newer mtime each time.
pub fn write_feeds(st: &qt_engine::AppState, v: Option<&serde_json::Value>) {
    let file = qt_engine::feeds::feeds_file(st).clone();
    match v {
        None => {
            let _ = std::fs::remove_file(&file);
        }
        Some(v) => write_feeds_text(st, &qt_engine::jsjson::stringify(v)),
    }
    let _ = file;
}

pub fn write_feeds_text(st: &qt_engine::AppState, text: &str) {
    use std::sync::atomic::{AtomicU64, Ordering};
    static STAMP: AtomicU64 = AtomicU64::new(0);
    let file = qt_engine::feeds::feeds_file(st).clone();
    std::fs::write(&file, text).unwrap();
    let n = STAMP.fetch_add(5, Ordering::SeqCst) + 5;
    let t = std::time::SystemTime::now() + std::time::Duration::from_secs(n);
    std::fs::File::options().write(true).open(&file).unwrap().set_modified(t).unwrap();
}
