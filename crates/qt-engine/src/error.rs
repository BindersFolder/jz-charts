//! The one error type every route and module returns.
//!
//! It mirrors what the reference attaches to a thrown `Error`: a `status`, the `upstream` flag
//! (any upstream failure answers 502, whatever status the provider used) and, for the PTQ routes,
//! `code`, `problems` and `notes`. The router turns it into `{ "error": message }` with
//! [`AppError::http_status`], exactly like the catch block at the end of `handle()` in server.js.

use std::fmt;

/// Extra fields some errors carry (PTQ check failures; feed errors keep the provider's own text).
#[derive(Debug, Clone, Default, PartialEq)]
pub struct ErrorDetails {
    /// PTQ's `e.code` ("timeout", "not_running", "licence", "credits", "ptq", "instrument", "translate").
    pub code: Option<String>,
    /// PTQ translate problems (sent by `/api/ptq/check` as `problems`).
    pub problems: Vec<String>,
    /// PTQ translate notes (sent by `/api/ptq/check` as `notes`).
    pub notes: Vec<String>,
    /// A provider's own message, for logs only (feeds.js `detail`); never sent to the browser.
    pub detail: Option<String>,
}

#[derive(Debug, Clone, PartialEq)]
pub struct AppError {
    /// The status the reference put on the error (`e.status`); 0 when it had none (a plain
    /// `throw new Error(...)`), which the router answers with 500.
    pub status: u16,
    /// `e.message`: what the browser shows. Keep the reference's exact text.
    pub message: String,
    /// `e.upstream`: an upstream source failed; the answer is 502 whatever `status` says.
    pub upstream: bool,
    pub details: Option<Box<ErrorDetails>>,
}

pub type Result<T, E = AppError> = std::result::Result<T, E>;

impl AppError {
    pub fn new(status: u16, message: impl Into<String>) -> Self {
        Self { status, message: message.into(), upstream: false, details: None }
    }
    /// 400: a client mistake (`badInput` / `httpError(400, ...)` in the reference).
    pub fn bad_request(message: impl Into<String>) -> Self {
        Self::new(400, message)
    }
    pub fn not_found(message: impl Into<String>) -> Self {
        Self::new(404, message)
    }
    /// A plain `throw new Error(message)`: no status (0), so the router answers 500.
    pub fn internal(message: impl Into<String>) -> Self {
        Self::new(0, message)
    }
    /// `upstreamError(message, status)` in providers.js: answered as 502. `status` is the
    /// provider's HTTP status when there was one (callers check it, e.g. Binance's 400).
    pub fn upstream(message: impl Into<String>, status: Option<u16>) -> Self {
        Self { status: status.unwrap_or(502), message: message.into(), upstream: true, details: None }
    }
    /// 501 `Not built yet: <what>`, for the parts of the port that later builders fill in.
    pub fn not_built(what: &str) -> Self {
        Self::new(501, format!("Not built yet: {what}"))
    }
    pub fn with_code(mut self, code: impl Into<String>) -> Self {
        self.details.get_or_insert_with(Default::default).code = Some(code.into());
        self
    }
    pub fn with_details(mut self, details: ErrorDetails) -> Self {
        self.details = Some(Box::new(details));
        self
    }
    pub fn code(&self) -> Option<&str> {
        self.details.as_ref().and_then(|d| d.code.as_deref())
    }
    /// The status the router answers with:
    /// `e.upstream ? 502 : e.status >= 400 && e.status < 600 ? e.status : 500`.
    pub fn http_status(&self) -> u16 {
        if self.upstream {
            502
        } else if (400..600).contains(&self.status) {
            self.status
        } else {
            500
        }
    }
}

impl fmt::Display for AppError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.message)
    }
}

impl std::error::Error for AppError {}

impl From<std::io::Error> for AppError {
    fn from(e: std::io::Error) -> Self {
        AppError::internal(e.to_string())
    }
}

impl From<serde_json::Error> for AppError {
    fn from(e: serde_json::Error) -> Self {
        AppError::internal(e.to_string())
    }
}

impl From<crate::js::JsError> for AppError {
    fn from(e: crate::js::JsError) -> Self {
        AppError::internal(e.message)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn status_mapping_follows_the_reference() {
        assert_eq!(AppError::upstream("x", Some(404)).http_status(), 502);
        assert_eq!(AppError::new(422, "x").http_status(), 422);
        assert_eq!(AppError::new(302, "x").http_status(), 500);
        assert_eq!(AppError::not_built("alerts").message, "Not built yet: alerts");
        assert_eq!(AppError::bad_request("x").with_code("ptq").code(), Some("ptq"));
    }
}
