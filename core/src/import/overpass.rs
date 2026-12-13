//! The Overpass query for an import, and how an area too heavy for one query
//! is fetched in parts and put back together.

use std::collections::HashSet;

use crate::error::{CoreError, Result};
use crate::grid::km_per_degree;

use super::features::MODE_KEYS;

/// What Overpass says when a query ran out of time or memory: such an area
/// is fetched again in quarters.
pub const TOO_HEAVY_MARKS: [&str; 2] = ["Query timed out", "out of memory"];

/// Optional map layers, available for local and online imports.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(default)]
pub struct MapLayers {
    pub train_routes: bool,
    pub roads: bool,
    pub water: bool,
}

#[derive(Clone, Debug, Default, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(default)]
pub struct RegionFileSettings {
    pub path: Option<String>,
    pub layers: MapLayers,
}

/// Overpass query for the railway ways in a bbox plus the station data around
/// them: stops and platforms of rail modes, and the `stop_area` / platform
/// relations holding them. Bus stops and their stop areas are left out.
#[must_use]
pub fn overpass_query(timeout: u32, bbox: (f64, f64, f64, f64)) -> String {
    MapLayers::default().query(timeout, bbox)
}

impl MapLayers {
    /// These layers with roads and water, which building new tracks needs.
    #[must_use]
    pub fn with_roads_and_water(self) -> Self {
        Self { roads: true, water: true, ..self }
    }

    /// Select route and waterway member lists without expanding relations
    /// that can run far outside the area; water areas come with their rings.
    #[must_use]
    pub fn query(self, timeout: u32, (s, w, n, e): (f64, f64, f64, f64)) -> String {
        let b = format!("{s},{w},{n},{e}");
        let modes = MODE_KEYS.iter().map(|(k, _)| *k).collect::<Vec<_>>().join("|");
        let rail_mode = format!("[~\"^({modes})$\"~\"^yes$\"]");
        let roads = if self.roads { format!("way[highway]({b});") } else { String::new() };
        let (water, water_lists) = if self.water {
            (
                format!("node[natural=water]({b});way[natural=water]({b});rel[natural=water][type=multipolygon]({b});\
                         node[waterway]({b});way[waterway]({b});rel[waterway][type=multipolygon]({b});"),
                format!("rel[natural=water][type!=multipolygon]({b});rel[waterway][type!=multipolygon]({b});"),
            )
        } else { (String::new(), String::new()) };
        let route_list = if self.train_routes { format!("rel[route=train]({b});") } else { String::new() };
        let lists = format!("{route_list}{water_lists}");
        let routes = if lists.is_empty() { lists } else { format!("({lists});out body;") };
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
             {roads}{water});(._;>;);out body;{routes}"
        )
    }
}

/// [`overpass_query`] plus what station reinforcement needs: buildings and
/// roads as obstacles (with inline geometry, no separate nodes), the
/// `route=train` relations serving the area's rail stops with their member
/// lists (the stop order, without fetching the members outside the area),
/// and their route masters.
#[must_use]
pub fn overpass_query_extended(timeout: u32, bbox: (f64, f64, f64, f64)) -> String {
    let (s, w, n, e) = bbox;
    let b = format!("{s},{w},{n},{e}");
    let base = overpass_query(timeout, bbox);
    let body = base.trim_end_matches("(._;>;);out body;").trim_end_matches(';');
    format!(
        "{body}->.base;(.base;>;);out body;\
         rel(bn.rail)[\"route\"=\"train\"]->.routes;\
         rel(bw.rail)[\"route\"=\"train\"]->.wroutes;\
         (.routes;.wroutes;)->.routes;.routes out body;\
         rel(br.routes)[\"type\"=\"route_master\"];out body;\
         (way[\"building\"]({b});way[\"highway\"][\"area\"!=\"yes\"]({b}););out geom;"
    )
}

/// Largest side of one Overpass query, kilometers: a bigger area is fetched in
/// parts from the start, as one big query tends to fail on a busy server.
pub const MAX_PART_KM: f64 = 10.0;
/// Rounding slack, so an area of exactly `MAX_PART_KM` is not cut in two.
const PART_SLACK: f64 = 1e-6;

/// `(south, west, north, east)` cut into a grid of equal parts no more than
/// [`MAX_PART_KM`] a side on the ground.
#[must_use]
pub fn parts((s, w, n, e): (f64, f64, f64, f64)) -> Vec<(f64, f64, f64, f64)> {
    let height = (n - s) * km_per_degree();
    let width = (e - w) * km_per_degree() * f64::midpoint(s, n).to_radians().cos();
    let count = |km: f64| (km / MAX_PART_KM - PART_SLACK).ceil().max(1.0) as usize;
    let (rows, cols) = (count(height), count(width));
    let lat = |r: usize| s + (n - s) * r as f64 / rows as f64;
    let lon = |c: usize| w + (e - w) * c as f64 / cols as f64;
    (0..rows).flat_map(|r| (0..cols).map(move |c| (lat(r), lon(c), lat(r + 1), lon(c + 1)))).collect()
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
    fn extended_query_adds_routes_and_obstacles_to_the_base_query() {
        let q = overpass_query_extended(60, (50.0, 8.0, 50.1, 8.1));
        assert!(q.starts_with("[out:json][timeout:60];"));
        assert!(q.contains("\"];)->.base;(.base;>;);out body;"));
        assert!(q.contains("rel(bn.rail)[\"route\"=\"train\"]"));
        assert!(q.contains("way[\"building\"](50,8,50.1,8.1)"));
        assert!(q.ends_with("out geom;"));
    }

    #[test]
    fn water_areas_bring_rings_but_waterway_relations_only_their_members() {
        let q = MapLayers { water: true, ..MapLayers::default() }.query(60, (50.0, 8.0, 50.1, 8.1));
        let (expanded, lists) = q.split_once("(._;>;);out body;").expect("expanded part");
        assert!(expanded.contains("rel[waterway][type=multipolygon](50,8,50.1,8.1);"));
        assert!(!expanded.contains("type!=multipolygon"));
        assert_eq!(
            lists,
            "(rel[natural=water][type!=multipolygon](50,8,50.1,8.1);rel[waterway][type!=multipolygon](50,8,50.1,8.1););out body;"
        );
    }

    #[test]
    fn big_areas_are_cut_into_parts_of_at_most_ten_km() {
        let tile = crate::grid::Tile::at(4, 50.11, 8.68).bounds();
        let cut = parts(tile);
        assert_eq!(cut.len(), 16, "a 40 km tile is 4 × 4 parts");
        assert_eq!(cut[0].0, tile.0);
        assert_eq!(cut[0].1, tile.1);
        assert_eq!(cut[15].2, tile.2);
        assert_eq!(cut[15].3, tile.3);
        let small = (50.10, 8.66, 50.12, 8.70);
        assert_eq!(parts(small), vec![small]);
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
