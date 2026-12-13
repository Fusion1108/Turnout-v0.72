//! Planned facilities as OSM data: each plan's switches become nodes added
//! to the main track's ways, its loop new ways between them (one for each
//! bridge or tunnel it runs through and each stretch between) and each
//! platform of its own a new area. The data is then imported again
//! as if OSM had them, so the new tracks get the same junctions, platforms,
//! stations and signals.
//! Only the copy in memory changes, so importing again adds nothing twice.

use std::collections::HashMap;

use serde_json::{json, Map, Value};

use crate::geo::mercator_to_latlon;

use super::super::catalog::Vertical;
use super::construction::{Plan, Switch};

/// First id of the OSM nodes and ways added here, below those clipping adds.
pub(super) const FIRST_ID: u64 = 0xFFFF_FFFE_0000_0000;
/// Main track tags the loop keeps: the kind of track, not its name, number,
/// level, speed or direction.
const KEPT_TAGS: [&str; 6] = ["railway", "usage", "gauge", "electrified", "voltage", "frequency"];
const DIRECTION_TAG: &str = "railway:preferred_direction";
const PLATFORM_TAGS: [(&str, &str); 2] = [("railway", "platform"), ("public_transport", "platform")];
/// `railway` values a platform names its mode by (`light_rail=yes`, ...);
/// any other is served by trains (`train=yes`).
const OWN_MODES: [&str; 4] = ["light_rail", "subway", "monorail", "tram"];
const TRAIN_MODE: &str = "train";
const BRIDGE_TAG: &str = "bridge";
const TUNNEL_TAG: &str = "tunnel";
const LAYER_TAG: &str = "layer";

/// The OSM data with every plan added.
pub(super) fn with_plans(data: &Value, plans: &[Plan]) -> Value {
    let mut data = data.clone();
    let Some(elements) = data.get_mut("elements").and_then(Value::as_array_mut) else { return data };
    let mut ids = FIRST_ID..;
    let mut switches: HashMap<(u64, u64), Vec<(f64, u64)>> = HashMap::new();
    let mut added = Vec::new();
    for plan in plans {
        let tags = loop_tags(elements, plan.switches[0], plan.forward);
        let ends = plan.switches.map(|sw| {
            let id = ids.next().unwrap_or_default();
            switches.entry(sw.edge).or_default().push((sw.d, id));
            added.push(node(id, sw.at));
            id
        });
        let track = new_nodes(&plan.track, &mut ids, &mut added);
        let way: Vec<u64> = std::iter::once(ends[0]).chain(track).chain([ends[1]]).collect();
        for (nodes, level) in stretches(&way, &plan.levels) {
            added.push(json!({ "type": "way", "id": ids.next(), "nodes": nodes, "tags": at_level(&tags, level) }));
        }
        let platform_tags = platform_tags(&tags);
        for platform in plan.platforms() {
            let mut outline = new_nodes(&platform[..platform.len() - 1], &mut ids, &mut added);
            outline.push(outline[0]);
            added.push(json!({ "type": "way", "id": ids.next(), "nodes": outline, "tags": platform_tags }));
        }
    }
    for e in elements.iter_mut() {
        split_edges(e, &switches);
    }
    elements.extend(added);
    data
}

fn new_nodes(pts: &[(f64, f64)], ids: &mut std::ops::RangeFrom<u64>, added: &mut Vec<Value>) -> Vec<u64> {
    pts.iter().map(|&p| {
        let id = ids.next().unwrap_or_default();
        added.push(node(id, p));
        id
    }).collect()
}

fn node(id: u64, p: (f64, f64)) -> Value {
    let (lat, lon) = mercator_to_latlon(p.0, p.1);
    json!({ "type": "node", "id": id, "lat": lat, "lon": lon })
}

/// The loop's tags: the main track's kind where the first switch lies, and
/// its running direction.
fn loop_tags(elements: &[Value], sw: Switch, forward: bool) -> Map<String, Value> {
    let main = elements.iter().find(|e| way_nodes(e).is_some_and(|n| n.windows(2).any(|w| joins(w, sw.edge))));
    let mut tags: Map<String, Value> = main.and_then(|e| e.get("tags")).and_then(Value::as_object)
        .map(|t| t.iter().filter(|(k, _)| KEPT_TAGS.contains(&k.as_str())).map(|(k, v)| (k.clone(), v.clone())).collect())
        .unwrap_or_default();
    tags.entry("railway").or_insert_with(|| json!("rail"));
    tags.insert(DIRECTION_TAG.into(), json!(if forward { "forward" } else { "backward" }));
    tags
}

/// A new platform's tags: served by the mode of the track it is for.
fn platform_tags(track: &Map<String, Value>) -> Map<String, Value> {
    let railway = track.get("railway").and_then(Value::as_str).unwrap_or_default();
    let mode = OWN_MODES.iter().find(|&&m| m == railway).copied().unwrap_or(TRAIN_MODE);
    PLATFORM_TAGS.iter().chain([&(mode, "yes")]).map(|(k, v)| ((*k).to_string(), json!(v))).collect()
}

/// The way `nodes` cut where `levels`, one per pair of consecutive nodes,
/// changes: each stretch's nodes, the first sharing the last of the one
/// before, and its level.
fn stretches(nodes: &[u64], levels: &[Vertical]) -> Vec<(Vec<u64>, Vertical)> {
    let mut out: Vec<(Vec<u64>, Vertical)> = Vec::new();
    for (pair, &level) in nodes.windows(2).zip(levels) {
        match out.last_mut() {
            Some((run, last)) if *last == level => run.push(pair[1]),
            _ => out.push((pair.to_vec(), level)),
        }
    }
    out
}

/// `tags` with the tags that put a way at `level`: on a bridge, in a tunnel,
/// at its layer.
fn at_level(tags: &Map<String, Value>, level: Vertical) -> Map<String, Value> {
    let mut tags = tags.clone();
    match level.class {
        c if c > 0 => { tags.insert(BRIDGE_TAG.into(), json!("yes")); }
        c if c < 0 => { tags.insert(TUNNEL_TAG.into(), json!("yes")); }
        _ => {}
    }
    if let Some(layer) = level.value {
        tags.insert(LAYER_TAG.into(), json!(layer.to_string()));
    }
    tags
}

fn way_nodes(e: &Value) -> Option<Vec<u64>> {
    (e.get("type")?.as_str()? == "way").then(|| e.get("nodes")?.as_array()?.iter().map(Value::as_u64).collect())?
}

/// Consecutive nodes `w` are the edge, either way round.
fn joins(w: &[u64], (a, b): (u64, u64)) -> bool {
    (w[0] == a && w[1] == b) || (w[0] == b && w[1] == a)
}

/// Put the new switch nodes into a way between the nodes they lie between,
/// in order along the way.
fn split_edges(e: &mut Value, switches: &HashMap<(u64, u64), Vec<(f64, u64)>>) {
    let Some(nodes) = way_nodes(e) else { return };
    if !nodes.windows(2).any(|w| switches.contains_key(&(w[0], w[1])) || switches.contains_key(&(w[1], w[0]))) { return; }
    let mut out = vec![nodes[0]];
    for w in nodes.windows(2) {
        let (mut ahead, mut behind) = (switches.get(&(w[0], w[1])).cloned().unwrap_or_default(), switches.get(&(w[1], w[0])).cloned().unwrap_or_default());
        ahead.sort_by(|a, b| a.0.total_cmp(&b.0));
        behind.sort_by(|a, b| b.0.total_cmp(&a.0));
        out.extend(ahead.iter().chain(&behind).map(|s| s.1));
        out.push(w[1]);
    }
    e["nodes"] = json!(out);
}

#[cfg(test)]
mod tests {
    use super::super::super::features::vertical_of;
    use super::*;

    fn switch(edge: (u64, u64), d: f64) -> Switch {
        Switch { edge, d, at: (0.0, 0.0) }
    }

    #[test]
    fn switches_go_between_their_nodes_in_order_either_way_round() {
        let map = HashMap::from([((2, 3), vec![(20.0, 102), (10.0, 101)])]);
        let mut forward = json!({ "type": "way", "nodes": [1, 2, 3, 4] });
        let mut backward = json!({ "type": "way", "nodes": [4, 3, 2, 1] });
        split_edges(&mut forward, &map);
        split_edges(&mut backward, &map);
        assert_eq!(forward["nodes"], json!([1, 2, 101, 102, 3, 4]));
        assert_eq!(backward["nodes"], json!([4, 3, 102, 101, 2, 1]));
    }

    #[test]
    fn the_loop_is_cut_where_it_goes_onto_and_off_a_bridge() {
        let (ground, bridge) = (Vertical::default(), Vertical::new(Some(1), false, true));
        let parts = stretches(&[1, 2, 3, 4, 5], &[ground, bridge, bridge, ground]);
        assert_eq!(parts, vec![(vec![1, 2], ground), (vec![2, 3, 4], bridge), (vec![4, 5], ground)]);
        assert!(at_level(&Map::new(), ground).is_empty());
    }

    #[test]
    fn the_loop_is_at_the_main_tracks_level_however_that_was_tagged() {
        let levels = [
            Vertical::new(Some(1), false, true),
            Vertical::new(None, false, true),
            Vertical::new(Some(-2), true, false),
            Vertical::new(None, true, false),
            Vertical::new(Some(1), false, false),
            Vertical::new(Some(-1), false, false),
        ];
        for level in levels {
            assert_eq!(vertical_of(&Value::Object(at_level(&Map::new(), level))), level);
        }
    }

    #[test]
    fn a_new_platform_serves_the_mode_of_its_track() {
        let mode = |railway: &str| platform_tags(&Map::from_iter([("railway".to_string(), json!(railway))]));
        assert_eq!(mode("rail").get(TRAIN_MODE), Some(&json!("yes")));
        assert_eq!(mode("light_rail").get("light_rail"), Some(&json!("yes")));
        assert!(!mode("light_rail").contains_key(TRAIN_MODE));
    }

    #[test]
    fn the_loop_keeps_the_kind_of_track_but_not_its_name_or_speed() {
        let elements = vec![json!({ "type": "way", "nodes": [1, 2, 3], "tags": { "railway": "rail", "name": "경북선", "maxspeed": "120", "gauge": "1435" } })];
        let tags = loop_tags(&elements, switch((2, 3), 5.0), false);
        assert_eq!(tags.get("railway"), Some(&json!("rail")));
        assert_eq!(tags.get("gauge"), Some(&json!("1435")));
        assert!(!tags.contains_key("name") && !tags.contains_key("maxspeed"));
        assert_eq!(tags.get(DIRECTION_TAG), Some(&json!("backward")));
    }
}
