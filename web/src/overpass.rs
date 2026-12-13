//! Fetching an area's railway data from Overpass: a big area is fetched in
//! parts, a part too heavy for one query again in quarters, a part refused by
//! a busy server again after a pause, and the parts are put back together.

use leptos::{SignalSet, WriteSignal};
use turnout_core::import::{is_too_heavy, merge_overpass_json, parts, quarters};

type Bbox = (f64, f64, f64, f64);

/// Times a part may be quartered (2 → a 10 km part down to 2.5 km).
const MAX_SPLIT_DEPTH: u32 = 2;
/// Pauses in a row for a busy server before giving up (about 10 minutes).
const MAX_BUSY_WAITS: u32 = 7;
/// The first pause; each next one is twice as long (15, 30, 60, 120 s), as
/// the servers ask of a client they turn away, up to `MAX_BUSY_WAIT_SECS`.
const FIRST_BUSY_WAIT_SECS: i32 = 15;
const MAX_BUSY_WAIT_SECS: i32 = 120;
/// Doublings past this would only be capped (and could overflow).
const MAX_DOUBLINGS: u32 = 4;
const BUSY_MARK: &str = "busy";
const BUSY_MESSAGE: &str = "Overpass 서버가 모두 붐비거나 멈춰 있습니다 — 10–30분 뒤에 다시 시도하세요";
const TOO_LARGE_MESSAGE: &str = "영역이 너무 커서 서버가 처리하지 못했습니다 — 더 작은 타일이나 영역을 고르세요";

/// One area still to fetch: how often it was quartered, and whether it was
/// already put back once after the server kept refusing it.
#[derive(Clone, Copy)]
struct Part {
    area: Bbox,
    depth: u32,
    deferred: bool,
}

/// The Overpass data of `(south, west, north, east)`, with roads and water
/// whatever the map layers say when `roads_and_water`, reporting progress on `status`.
pub async fn fetch_area(bbox: Bbox, roads_and_water: bool, status: WriteSignal<String>) -> Result<String, String> {
    let settings = crate::components::app_settings::load_settings().await;
    let layers = if roads_and_water { settings.region_file.layers.with_roads_and_water() } else { settings.region_file.layers };
    if settings.region_file.path.is_some() {
        status.set("지역 파일에서 읽는 중...".into());
        match crate::tauri::read_region_file(bbox, roads_and_water).await {
            Ok(Some(json)) => return Ok(json),
            Ok(None) => status.set("파일 범위 밖이거나 범위가 없어 Overpass에서 받는 중...".into()),
            Err(e) => status.set(format!("지역 파일을 읽을 수 없어 Overpass에서 받는 중: {e}")),
        }
    }
    let timeout = settings.overpass_timeout;
    let mut pending: Vec<Part> = parts(bbox).into_iter().rev().map(|area| Part { area, depth: 0, deferred: false }).collect();
    let in_parts = pending.len() > 1;
    let mut done = Vec::new();
    let mut busy_waits = 0;
    while let Some(part) = pending.pop() {
        if in_parts || part.depth > 0 {
            status.set(format!("영역이 커서 나눠 받는 중... {}개 완료, {}개 남음", done.len(), pending.len() + 1));
        }
        match crate::tauri::fetch_overpass(&layers.query(timeout, part.area)).await {
            Ok(json) => {
                done.push(json);
                busy_waits = 0;
            }
            Err(e) if is_too_heavy(&e) && part.depth < MAX_SPLIT_DEPTH => {
                pending.extend(quarters(part.area).map(|area| Part { area, depth: part.depth + 1, deferred: part.deferred }));
            }
            Err(e) if is_too_heavy(&e) => return Err(explain(&e)),
            Err(_) if busy_waits < MAX_BUSY_WAITS => {
                busy_waits += 1;
                pending.push(part);
                wait_for_server(busy_waits, done.len(), status).await;
            }
            // Still refused: fetch the other parts first and try this one last.
            Err(_) if !part.deferred && !pending.is_empty() => {
                busy_waits = 0;
                pending.insert(0, Part { deferred: true, ..part });
            }
            Err(e) => return Err(explain(&e)),
        }
    }
    merge_overpass_json(&done).map_err(|e| e.to_string())
}

/// Pause before asking a busy server again, keeping the parts already fetched.
async fn wait_for_server(attempt: u32, done: usize, status: WriteSignal<String>) {
    let secs = (FIRST_BUSY_WAIT_SECS << (attempt - 1).min(MAX_DOUBLINGS)).min(MAX_BUSY_WAIT_SECS);
    status.set(format!(
        "서버가 붐벼서 {secs}초 뒤 다시 시도합니다 ({attempt}/{MAX_BUSY_WAITS}, 받은 조각 {done}개는 그대로 둡니다)"
    ));
    crate::utils::sleep_ms(secs * 1000).await;
}

fn explain(error: &str) -> String {
    if is_too_heavy(error) {
        TOO_LARGE_MESSAGE.to_string()
    } else if error.contains(BUSY_MARK) {
        // Keep each server's own error, so a down server can be told from a busy one.
        let detail = error.split_once('[').and_then(|(_, rest)| rest.split_once(']')).map_or("", |(d, _)| d);
        format!("{BUSY_MESSAGE}\n서버별 오류: {detail}")
    } else {
        error.to_string()
    }
}
