//! Fetching an area's railway data from Overpass: an area too heavy for one
//! query is fetched again in quarters, and the parts are put back together.

use leptos::{SignalSet, WriteSignal};
use turnout_core::import::{is_too_heavy, merge_overpass_json, overpass_query, quarters};

/// Times an area may be quartered (2 → up to 16 parts).
const MAX_SPLIT_DEPTH: u32 = 2;
const BUSY_MARK: &str = "busy";
const BUSY_MESSAGE: &str = "Overpass 서버가 붐빕니다 — 1–2분 뒤에 다시 시도하세요";
const TOO_LARGE_MESSAGE: &str = "영역이 너무 커서 서버가 처리하지 못했습니다 — 더 작은 타일이나 영역을 고르세요";

/// The Overpass data of `(south, west, north, east)`, reporting progress on `status`.
pub async fn fetch_area(bbox: (f64, f64, f64, f64), status: WriteSignal<String>) -> Result<String, String> {
    let timeout = crate::components::app_settings::load_settings().await.overpass_timeout;
    let mut pending = vec![(bbox, 0)];
    let mut parts = Vec::new();
    while let Some((area, depth)) = pending.pop() {
        if depth > 0 {
            status.set(format!("영역이 커서 나눠 받는 중... {}개 완료, {}개 남음", parts.len(), pending.len() + 1));
        }
        match crate::tauri::fetch_overpass(&overpass_query(timeout, area)).await {
            Ok(json) => parts.push(json),
            Err(e) if is_too_heavy(&e) && depth < MAX_SPLIT_DEPTH => pending.extend(quarters(area).map(|q| (q, depth + 1))),
            Err(e) => return Err(explain(&e)),
        }
    }
    merge_overpass_json(&parts).map_err(|e| e.to_string())
}

fn explain(error: &str) -> String {
    if is_too_heavy(error) {
        TOO_LARGE_MESSAGE.to_string()
    } else if error.contains(BUSY_MARK) {
        BUSY_MESSAGE.to_string()
    } else {
        error.to_string()
    }
}
