//! Server-sent events (`GET /api/events`): how alerts pop up in the browser.
//!
//! Same wire format as server.js: on connect `retry: 3000\n\n`; each event
//! `event: <type>\ndata: <JSON.stringify(payload)>\n\n`; every 25 s one `: keep-alive\n\n` to all
//! clients (one shared timer, as in the reference).
//!
//! Publish from anywhere with `state.events.publish("alert", &event)`.

use bytes::Bytes;
use serde_json::Value;
use std::time::Duration;
use tokio::sync::{broadcast, watch};

pub const RETRY: &str = "retry: 3000\n\n";
pub const KEEP_ALIVE: &str = ": keep-alive\n\n";
pub const KEEP_ALIVE_EVERY: Duration = Duration::from_secs(25);

#[derive(Clone, Debug)]
pub struct EventHub {
    tx: broadcast::Sender<Bytes>,
}

impl Default for EventHub {
    fn default() -> Self {
        Self::new()
    }
}

impl EventHub {
    pub fn new() -> EventHub {
        let (tx, _) = broadcast::channel(512);
        EventHub { tx }
    }

    /// `broadcast(type, payload)` in server.js.
    pub fn publish(&self, kind: &str, payload: &Value) {
        let msg = format!("event: {kind}\ndata: {}\n\n", crate::jsjson::stringify(payload));
        let _ = self.tx.send(Bytes::from(msg));
    }

    /// Sends the keep-alive comment to every open stream.
    pub fn keep_alive(&self) {
        let _ = self.tx.send(Bytes::from_static(KEEP_ALIVE.as_bytes()));
    }

    /// How many browsers are listening.
    pub fn clients(&self) -> usize {
        self.tx.receiver_count()
    }

    /// One client's stream: `retry: 3000` first, then every event, until `stop` turns true.
    pub fn stream(
        &self,
        stop: watch::Receiver<bool>,
    ) -> impl futures_util::Stream<Item = Bytes> + Send + 'static {
        let rx = self.tx.subscribe();
        let first = Some(Bytes::from_static(RETRY.as_bytes()));
        futures_util::stream::unfold((first, rx), move |(first, mut rx)| {
            let mut stop = stop.clone();
            async move {
                if let Some(b) = first {
                    return Some((b, (None, rx)));
                }
                loop {
                    if *stop.borrow() {
                        return None;
                    }
                    tokio::select! {
                        r = rx.recv() => match r {
                            Ok(b) => return Some((b, (None, rx))),
                            Err(broadcast::error::RecvError::Lagged(_)) => continue,
                            Err(broadcast::error::RecvError::Closed) => return None,
                        },
                        _ = stop.changed() => return None,
                    }
                }
            }
        })
    }

    /// The shared 25-second keep-alive timer; ends when `stop` turns true.
    pub fn spawn_keep_alive(&self, mut stop: watch::Receiver<bool>) -> tokio::task::JoinHandle<()> {
        let hub = self.clone();
        tokio::spawn(async move {
            let mut t = tokio::time::interval(KEEP_ALIVE_EVERY);
            t.tick().await;
            loop {
                tokio::select! {
                    _ = t.tick() => hub.keep_alive(),
                    _ = stop.changed() => return,
                }
            }
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use futures_util::StreamExt;
    use serde_json::json;

    #[tokio::test]
    async fn wire_format() {
        let hub = EventHub::new();
        let (stop_tx, stop_rx) = watch::channel(false);
        let mut s = Box::pin(hub.stream(stop_rx));
        assert_eq!(s.next().await.unwrap(), Bytes::from_static(b"retry: 3000\n\n"));
        hub.publish("alert", &json!({ "id": "x", "price": 1.0 }));
        assert_eq!(s.next().await.unwrap(), Bytes::from("event: alert\ndata: {\"id\":\"x\",\"price\":1}\n\n"));
        hub.keep_alive();
        assert_eq!(s.next().await.unwrap(), Bytes::from_static(b": keep-alive\n\n"));
        stop_tx.send(true).unwrap();
        assert!(s.next().await.is_none());
    }
}
