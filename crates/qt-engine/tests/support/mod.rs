//! Shared by the PTQ and market-info tests: a recording fake HTTP server on 127.0.0.1:<free port>
//! (hyper, no extra dependencies), temp folders, the reference folder and a test state.
#![allow(dead_code)]

use bytes::Bytes;
use http_body_util::{BodyExt, Full, StreamBody};
use hyper::body::Frame;
use hyper::{Request, Response};
use hyper_util::rt::TokioIo;
use std::convert::Infallible;
use std::path::PathBuf;
use std::sync::{Arc, Mutex};
use std::time::Duration;
use tokio::net::TcpListener;
use tokio::task::JoinHandle;

pub fn reference() -> PathBuf {
    std::env::var("QT_REFERENCE")
        .map(PathBuf::from)
        .unwrap_or_else(|_| PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../reference"))
}

pub fn vectors() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("tests/vectors")
}

/// A fresh folder under the system temp dir; removed when dropped.
pub struct Temp(pub PathBuf);

impl Temp {
    pub fn new(tag: &str) -> Temp {
        let d = std::env::temp_dir().join(format!("qt-{tag}-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&d).unwrap();
        Temp(d)
    }
}

impl Drop for Temp {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

/// A state reading the screens from the reference folder, keeping data under `scratch`. Not
/// offline (the PTQ and market-info functions under test talk to the fakes only).
pub async fn state(scratch: &Temp) -> qt_engine::AppState {
    let mut c = qt_engine::Config::isolated(reference(), &scratch.0);
    c.offline = false;
    let st = qt_engine::state(c).await.unwrap();
    // Never let a test fall back to a real PTQ: point it at a closed port until the test says otherwise.
    st.ptq.set_url(Some(&format!("http://127.0.0.1:{}", closed_port().await)));
    st.ptq.set_homes(Some(vec![]));
    st
}

/// A port nothing listens on: bound, noted, released.
pub async fn closed_port() -> u16 {
    let l = TcpListener::bind("127.0.0.1:0").await.unwrap();
    l.local_addr().unwrap().port()
}

/// One request as the fake saw it.
#[derive(Debug, Clone)]
pub struct Seen {
    pub method: String,
    /// The raw request target (path and query).
    pub target: String,
    /// Header values read as Latin-1, as Node reads them.
    pub headers: Vec<(String, String)>,
    pub body: Vec<u8>,
}

impl Seen {
    pub fn header(&self, k: &str) -> Option<&str> {
        self.headers.iter().find(|(h, _)| h.eq_ignore_ascii_case(k)).map(|(_, v)| v.as_str())
    }
    pub fn path(&self) -> &str {
        self.target.split('?').next().unwrap_or("")
    }
}

/// What the fake answers.
#[derive(Debug, Clone)]
pub struct Reply {
    pub status: u16,
    pub headers: Vec<(String, String)>,
    pub body: Vec<u8>,
    /// Wait this long before answering at all.
    pub delay_ms: u64,
    /// Send the headers and the first byte of the body, then wait this long before the rest.
    pub stall_ms: u64,
}

impl Reply {
    pub fn json(status: u16, text: impl Into<String>) -> Reply {
        Reply {
            status,
            headers: vec![("content-type".into(), "application/json".into())],
            body: text.into().into_bytes(),
            delay_ms: 0,
            stall_ms: 0,
        }
    }
}

type Handler = Arc<dyn Fn(&Seen) -> Reply + Send + Sync>;

pub struct Fake {
    pub port: u16,
    pub seen: Arc<Mutex<Vec<Seen>>>,
    task: JoinHandle<()>,
}

impl Fake {
    pub fn url(&self) -> String {
        format!("http://127.0.0.1:{}", self.port)
    }
    pub fn requests(&self) -> Vec<Seen> {
        self.seen.lock().unwrap().clone()
    }
}

impl Drop for Fake {
    fn drop(&mut self) {
        self.task.abort();
    }
}

pub async fn fake(handler: impl Fn(&Seen) -> Reply + Send + Sync + 'static) -> Fake {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let port = listener.local_addr().unwrap().port();
    let seen: Arc<Mutex<Vec<Seen>>> = Arc::default();
    let handler: Handler = Arc::new(handler);
    let log = seen.clone();
    let task = tokio::spawn(async move {
        let mut conns = tokio::task::JoinSet::new();
        loop {
            let Ok((stream, _)) = listener.accept().await else { continue };
            let (log, handler) = (log.clone(), handler.clone());
            conns.spawn(async move {
                let svc = hyper::service::service_fn(move |req: Request<hyper::body::Incoming>| {
                    let (log, handler) = (log.clone(), handler.clone());
                    async move {
                        let method = req.method().to_string();
                        let target = req.uri().to_string();
                        let headers = req
                            .headers()
                            .iter()
                            .map(|(k, v)| (k.as_str().to_string(), v.as_bytes().iter().map(|b| *b as char).collect()))
                            .collect();
                        let body = req.into_body().collect().await.map(|b| b.to_bytes().to_vec()).unwrap_or_default();
                        let s = Seen { method, target, headers, body };
                        log.lock().unwrap().push(s.clone());
                        let r = handler(&s);
                        if r.delay_ms > 0 {
                            tokio::time::sleep(Duration::from_millis(r.delay_ms)).await;
                        }
                        let mut b = Response::builder().status(r.status);
                        for (k, v) in &r.headers {
                            b = b.header(k.as_str(), v.as_str());
                        }
                        let body = if r.stall_ms > 0 && !r.body.is_empty() {
                            let (first, rest) = (Bytes::copy_from_slice(&r.body[..1]), Bytes::copy_from_slice(&r.body[1..]));
                            let stall = r.stall_ms;
                            let chunks = futures_util::stream::iter(vec![Ok::<_, Infallible>(Frame::data(first))]).chain(
                                futures_util::stream::once(async move {
                                    tokio::time::sleep(Duration::from_millis(stall)).await;
                                    Ok::<_, Infallible>(Frame::data(rest))
                                }),
                            );
                            StreamBody::new(chunks).boxed_unsync()
                        } else {
                            Full::new(Bytes::from(r.body)).boxed_unsync()
                        };
                        Ok::<_, Infallible>(b.body(body).unwrap())
                    }
                });
                let _ = hyper::server::conn::http1::Builder::new().serve_connection(TokioIo::new(stream), svc).await;
            });
        }
    });
    Fake { port, seen, task }
}

use futures_util::StreamExt as _;
