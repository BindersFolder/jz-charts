//! The library entry the Mac app uses: start in-process, fall forward to the next free port, serve
//! the event stream, stop cleanly through the shutdown handle (open event streams included).

use qt_engine::Config;
use std::path::PathBuf;
use std::time::Duration;

fn reference() -> PathBuf {
    std::env::var("QT_REFERENCE")
        .map(PathBuf::from)
        .unwrap_or_else(|_| PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../reference"))
}

fn temp(tag: &str) -> PathBuf {
    let d = std::env::temp_dir().join(format!("qt-srv-{tag}-{}", uuid::Uuid::new_v4()));
    std::fs::create_dir_all(&d).unwrap();
    d
}

fn config(port: u16, data: &PathBuf, custom: &PathBuf) -> Config {
    let mut c = Config::for_root(reference());
    c.port = port;
    c.offline = true;
    c.data_dir = data.clone();
    c.custom_dir = custom.clone();
    c
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn two_servers_share_nothing_and_stop_cleanly() {
    let (data, custom) = (temp("data"), temp("custom"));
    let port = 47000 + (std::process::id() % 1000) as u16;
    let a = qt_engine::start(config(port, &data, &custom)).await.unwrap();
    let b = qt_engine::start(config(a.port, &data, &custom)).await.unwrap();
    assert!(b.port > a.port, "the second server moves on to the next free port");

    let client = reqwest::Client::new();
    let h: serde_json::Value = client.get(format!("http://127.0.0.1:{}/api/health", b.port)).send().await.unwrap().json().await.unwrap();
    assert_eq!(h["app"], "quant-terminal");
    assert_eq!(h["engine"], "rust");

    // The event stream starts with the retry line and carries published events.
    let mut ev = client.get(format!("http://127.0.0.1:{}/api/events", a.port)).send().await.unwrap();
    assert_eq!(ev.headers()["content-type"], "text/event-stream");
    assert_eq!(ev.chunk().await.unwrap().unwrap(), "retry: 3000\n\n");
    a.state.events.publish("alert", &serde_json::json!({ "text": "hi" }));
    assert_eq!(ev.chunk().await.unwrap().unwrap(), "event: alert\ndata: {\"text\":\"hi\"}\n\n");

    // Stopping ends the open stream and the server task.
    a.shutdown.trigger();
    tokio::time::timeout(Duration::from_secs(10), a.join).await.expect("server a stops").unwrap();
    let rest = tokio::time::timeout(Duration::from_secs(5), ev.chunk()).await.expect("stream ends");
    assert!(matches!(rest, Ok(None) | Err(_)));
    assert!(client.get(format!("http://127.0.0.1:{}/api/health", a.port)).send().await.is_err());

    // b is untouched by a's shutdown.
    assert!(client.get(format!("http://127.0.0.1:{}/api/health", b.port)).send().await.unwrap().status().is_success());
    b.shutdown.trigger();
    tokio::time::timeout(Duration::from_secs(10), b.join).await.expect("server b stops").unwrap();
    std::fs::remove_dir_all(data).unwrap();
    std::fs::remove_dir_all(custom).unwrap();
}
