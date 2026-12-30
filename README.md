# JZ Charts

A local-first desktop charting and market replay application built with Rust and Tauri.

## Features

- **Rust charting engine (`crates/qt-engine`)**: Local HTTP engine serving candles, 50+ technical indicators, drawings, alerts, screeners, and custom script execution via embedded QuickJS.
- **Recorded market replay (`crates/jzhistory`, `crates/stockdays`)**:
  - Multi-pane synchronized bar and second-by-second replay for futures and small-cap stocks.
  - Level 2 order book depth, time & sales tape, trading halt markers, and scanner replay support.
  - Local paper-trading simulation with replay-clock-locked order fills (no lookahead).
- **Desktop shell (`app/`)**: Tauri macOS desktop wrapper bundling the local engine and custom UI overlays (`app/screens/`).
- **Security model**:
  - Strict `Host`, `Origin`, and custom write-header validation (`X-Qt`) to prevent DNS rebinding and cross-site request forgery against the local API.
  - All market data and state stay local; licensed historical data packs (`.jzh`) are excluded from source control.

## Repository layout

- `crates/qt-engine` — Core Rust engine, HTTP API, indicators, providers, and parity test vectors
- `crates/jzhistory` — Binary price-history pack reader
- `crates/stockdays` — Stock replay, Level 2 book, tape, and halt reader
- `crates/qt-spike` — Embedded JS runtime experiments
- `app/` — Tauri desktop app and UI screen overlays
- `reference/` — Upstream MIT-licensed `quant-terminal` reference implementation
- `tests/` — Engine, JavaScript practice-trading, HTTP, smoke, and parity tests
- `tools/` — Local history pack export utilities

## Attribution & License

Released under the [MIT License](LICENSE).

Includes the MIT-licensed `quant-terminal` reference implementation in `reference/` (Copyright © 2026 Lewis Jackson; see `reference/LICENSE` and `reference/NOTICE`).
