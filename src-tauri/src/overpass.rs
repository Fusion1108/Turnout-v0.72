use std::time::Duration;

use turnout_core::import::is_too_heavy;

use crate::error::{CommandError, CommandResult};
use crate::server_core::USER_AGENT;

/// Public Overpass servers, tried in turn: a busy or failing one (HTTP 429,
/// 502, 504, or an error page) hands the query to the next.
const OVERPASS_URLS: [&str; 3] = [
    "https://overpass-api.de/api/interpreter",
    "https://overpass.kumi.systems/api/interpreter",
    "https://overpass.private.coffee/api/interpreter",
];
/// How Overpass reports a failed query inside a JSON answer (`"remark"`
/// is also a possible OSM tag key, so the runtime error text is matched too).
const RUNTIME_ERROR_REMARKS: [&str; 2] = ["\"remark\": \"runtime error", "\"remark\":\"runtime error"];
/// Attempts over all servers before giving up.
const MAX_ATTEMPTS: u32 = 5;
/// The wait before each retry grows by this much.
const RETRY_STEP: Duration = Duration::from_secs(2);

#[tauri::command]
#[allow(clippy::needless_pass_by_value)]
pub async fn fetch_overpass(query: String) -> CommandResult<String> {
    let client = reqwest::Client::new();
    let mut last_error = String::new();
    for (attempt, url) in (0..MAX_ATTEMPTS).zip(OVERPASS_URLS.iter().cycle()) {
        if attempt > 0 {
            tokio::time::sleep(RETRY_STEP * attempt).await;
        }
        match fetch_once(&client, url, &query).await {
            Ok(body) => return Ok(body),
            // Too heavy for any server: the caller fetches the area in parts.
            Err(e) if is_too_heavy(&e) => return Err(CommandError::Network(format!("Overpass: {e}"))),
            Err(e) => last_error = e,
        }
    }
    Err(CommandError::Network(format!(
        "Overpass servers are busy ({last_error}) — wait a moment and try again, or select a smaller area"
    )))
}

async fn fetch_once(client: &reqwest::Client, url: &str, query: &str) -> Result<String, String> {
    let resp = client
        .post(url)
        .header("User-Agent", USER_AGENT)
        .form(&[("data", query)])
        .send()
        .await
        .map_err(|e| format!("network error: {e}"))?;
    let status = resp.status().as_u16();
    if status != 200 {
        return Err(format!("HTTP {status}"));
    }
    let body = resp.text().await.map_err(|e| format!("read error: {e}"))?;
    if is_overpass_data(&body) { Ok(body) } else { Err(runtime_error(&body).unwrap_or_else(|| "server error page".into())) }
}

/// The runtime error a JSON answer reports in its `remark`.
fn runtime_error(body: &str) -> Option<String> {
    let value: serde_json::Value = serde_json::from_str(body).ok()?;
    value.get("remark")?.as_str().map(str::to_owned)
}

/// A busy server may answer 200 with an HTML error page, or with JSON whose
/// `remark` reports a runtime error (timeout, out of memory) and partial data.
fn is_overpass_data(body: &str) -> bool {
    body.trim_start().starts_with('{') && !RUNTIME_ERROR_REMARKS.iter().any(|r| body.contains(r))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn error_pages_and_runtime_errors_are_not_data() {
        assert!(is_overpass_data(r#"{"version":0.6,"elements":[]}"#));
        assert!(!is_overpass_data("<?xml version=\"1.0\"?><html><p>Error: runtime error</p></html>"));
        assert!(!is_overpass_data(r#"{"elements":[],"remark":"runtime error: Query timed out"}"#));
        assert!(!is_overpass_data("{\"elements\": [],\n\"remark\": \"runtime error: out of memory\"}"));
        assert!(is_overpass_data(r#"{"elements":[{"type":"node","tags":{"remark":"old halt"}}]}"#));
    }

    #[test]
    fn a_timed_out_query_reports_its_remark() {
        let body = r#"{"elements":[],"remark":"runtime error: Query timed out in \"query\" at line 1 after 61 seconds."}"#;
        let error = runtime_error(body).expect("remark");
        assert!(is_too_heavy(&error), "{error}");
        assert_eq!(runtime_error("<html>busy</html>"), None);
    }
}
