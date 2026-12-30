//! `qt-server`: the engine as a standalone server, like `node server.js`.
//!
//!   qt-server            start on http://localhost:3877 (or the next free port)
//!   qt-server --open     start and open your browser (or QT_OPEN=1)
//!   PORT=4000 qt-server  pick a port
//!
//! Settings come from the environment (see `qt_engine::config`). Stops on Ctrl+C, SIGTERM and
//! `POST /api/shutdown`, with exit code 0.

use qt_engine::{http, Config};

fn proxy_note() -> Option<String> {
    let env = |k: &str| std::env::var(k).ok().filter(|v| !v.is_empty());
    let p = env("HTTPS_PROXY").or_else(|| env("https_proxy")).or_else(|| env("HTTP_PROXY")).or_else(|| env("http_proxy"))?;
    let shown = regex::Regex::new(r"//[^@]*@").unwrap().replace(&p, "//").into_owned();
    Some(format!("Using your proxy {shown}"))
}

fn open_browser(url: &str) {
    let (cmd, args): (&str, Vec<&str>) = if cfg!(target_os = "windows") {
        ("cmd", vec!["/c", "start", "\"\"", url])
    } else if cfg!(target_os = "macos") {
        ("open", vec![url])
    } else {
        ("xdg-open", vec![url])
    };
    // No desktop: the URL is printed anyway.
    let _ = std::process::Command::new(cmd)
        .args(args)
        .stdin(std::process::Stdio::null())
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::null())
        .spawn();
}

#[tokio::main]
async fn main() {
    let cfg = Config::from_env();
    let running = match qt_engine::launch(cfg).await {
        Ok(r) => r,
        Err(e) => {
            eprintln!("\n  Quant Terminal couldn't start: {e}\n");
            std::process::exit(1);
        }
    };
    let st = running.state.clone();
    let url = running.url();
    println!(
        "\n  Quant Terminal {} is running\n\n  Open:  {url}\n  Stop:  Ctrl+C\n  Data:  {}\n",
        st.cfg.version,
        st.store.dir().display()
    );
    if let Some(n) = proxy_note() {
        println!("  {n}\n");
    }
    if !st.cfg.loopback_only() {
        let lan: Vec<String> = http::lan_addresses(&st.cfg)
            .into_iter()
            .filter(|a| a.contains('.') && a != "127.0.0.1")
            .map(|a| format!("http://{a}:{}", running.port))
            .collect();
        println!("  Also on your network: {}\n", lan.join("  "));
    }
    if std::env::args().any(|a| a == "--open") || std::env::var("QT_OPEN").as_deref() == Ok("1") {
        open_browser(&url);
    }

    #[cfg(unix)]
    let term = async {
        match tokio::signal::unix::signal(tokio::signal::unix::SignalKind::terminate()) {
            Ok(mut s) => {
                s.recv().await;
            }
            Err(_) => std::future::pending::<()>().await,
        }
    };
    #[cfg(not(unix))]
    let term = std::future::pending::<()>();

    tokio::select! {
        _ = running.join => std::process::exit(0),
        _ = tokio::signal::ctrl_c() => {}
        _ = term => {}
    }
    println!("\n  Stopped.");
    std::process::exit(0);
}
