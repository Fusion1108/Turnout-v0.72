//! The Overpass query for an import, and how an area too heavy for one query
//! is fetched in parts and put back together.

use std::collections::HashSet;

use crate::error::{CoreError, Result};

use super::features::MODE_KEYS;

/// What Overpass says when a query ran out of time or memory: such an area
/// is fetched again in quarters.
pub const TOO_HEAVY_MARKS: [&str; 2] = ["Query timed out", "out of memory"];

/// Overpass query for the railway ways in a bbox plus the station data around
/// them: stops and platforms of rail modes, and the `stop_area` / platform
/// relations holding them. Bus stops and their stop areas are left out.
#[must_use]
pub fn overpass_query(timeout: u32, (s, w, n, e): (f64, f64, f64, f64)) -> String {
    let b = format!("{s},{w},{n},{e}");
    let modes = MODE_KEYS.iter().map(|(k, _)| *k).collect::<Vec<_>>().join("|");
    let rail_mode = format!("[~\"^({modes})$\"~\"^yes$\"]");
    format!(
        "[out:json][timeout:{timeout}];(\
         way[\"railway\"]({b});\
         node[\"railway\"~\"^(station|halt|tram_stop|stop)$\"]({b});\
         node[\"public_transport\"~\"^(station|stop_position|platform)$\"]{rail_mode}({b});\
         way[\"public_transport\"=\"platform\"]{rail_mode}({b});\
         way[\"highway\"=\"platform\"]{rail_mode}({b});\
         relation[\"railway\"=\"platform\"]({b});\
         )->.rail;(\
         .rail;\
         rel(bn.rail)[\"public_transport\"~\"^(stop_area|platform)$\"];\
         rel(bw.rail)[\"public_transport\"~\"^(stop_area|platform)$\"];\
         );(._;>;);out body;"
    )
}

/// The four quarters of `(south, west, north, east)`.
#[must_use]
pub fn quarters((s, w, n, e): (f64, f64, f64, f64)) -> [(f64, f64, f64, f64); 4] {
    let (lat, lon) = (f64::midpoint(s, n), f64::midpoint(w, e));
    [(s, w, lat, lon), (s, lon, lat, e), (lat, w, n, lon), (lat, lon, n, e)]
}

/// Whether an Overpass error says the query was too heavy for the server.
#[must_use]
pub fn is_too_heavy(error: &str) -> bool {
    TOO_HEAVY_MARKS.iter().any(|m| error.contains(m))
}

/// One Overpass answer holding the elements of all `parts`, each once (an
/// element on a quarter's edge comes back with both quarters).
pub fn merge_overpass_json(parts: &[String]) -> Result<String> {
    if let [only] = parts {
        return Ok(only.clone());
    }
    let mut seen = HashSet::new();
    let mut elements = Vec::new();
    for part in parts {
        let value: serde_json::Value = serde_json::from_str(part)
            .map_err(|e| CoreError::Parse { format: "osm", detail: e.to_string() })?;
        let Some(list) = value.get("elements").and_then(serde_json::Value::as_array) else { continue };
        for el in list {
            let key = (el.get("type").and_then(serde_json::Value::as_str).map(str::to_owned), el.get("id").and_then(serde_json::Value::as_u64));
            if seen.insert(key) {
                elements.push(el.clone());
            }
        }
    }
    Ok(serde_json::json!({ "version": 0.6, "elements": elements }).to_string())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn query_keeps_rail_stops_and_their_stop_areas_only() {
        let q = overpass_query(60, (50.0, 8.0, 50.1, 8.1));
        assert!(q.starts_with("[out:json][timeout:60];"));
        assert!(q.contains("way[\"railway\"](50,8,50.1,8.1);"));
        assert!(q.contains("[~\"^(tram|subway|light_rail|monorail|train)$\"~\"^yes$\"]"));
        assert!(q.contains("rel(bn.rail)[\"public_transport\"~\"^(stop_area|platform)$\"];"));
        assert!(!q.contains("relation[\"public_transport\"~\"^(stop_area|platform)$\"](50"), "stop areas only through rail members");
    }

    #[test]
    fn quarters_tile_the_area() {
        let q = quarters((50.0, 8.0, 50.2, 8.4));
        assert_eq!(q[0], (50.0, 8.0, 50.1, 8.2));
        assert_eq!(q[3], (50.1, 8.2, 50.2, 8.4));
    }

    #[test]
    fn parts_merge_without_duplicates() {
        let a = r#"{"elements":[{"type":"node","id":1,"lat":50,"lon":8},{"type":"way","id":1,"nodes":[1,2]}]}"#;
        let b = r#"{"elements":[{"type":"node","id":1,"lat":50,"lon":8},{"type":"node","id":2,"lat":50,"lon":8.1}]}"#;
        let merged = merge_overpass_json(&[a.into(), b.into()]).expect("parts merge");
        let merged: serde_json::Value = serde_json::from_str(&merged).expect("merged JSON");
        assert_eq!(merged["elements"].as_array().map(Vec::len), Some(3));
    }

    #[test]
    fn timeouts_and_memory_errors_are_too_heavy() {
        assert!(is_too_heavy("Overpass servers are busy (runtime error: Query timed out in \"query\" at line 1)"));
        assert!(is_too_heavy("runtime error: Query run out of memory using about 2048 MB of RAM."));
        assert!(!is_too_heavy("HTTP 429"));
    }
}
