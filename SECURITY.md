# Security Policy

## Scope

JZ Charts runs a local HTTP server and embedded JavaScript engine (`rquickjs`) inside a desktop application. Security-relevant areas include:

- `Host` and `Origin` header enforcement and DNS rebinding protections in `crates/qt-engine/src/http.rs`
- Custom indicator script sandboxing and resource/deadline limits in `crates/qt-engine`
- Input validation and parser hardening for binary replay packs (`crates/jzhistory`, `crates/stockdays`)
- Outbound URL / provider request safety

## Reporting a Vulnerability

Please report security issues privately via GitHub Security Advisories on this repository rather than opening a public issue. Include reproduction steps and affected versions/files where possible.
