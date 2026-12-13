//! OSM features around the tracks: platforms, platform edges, stop positions,
//! station names, `stop_area` relations, signals and level crossings, roads
//! and water a new track must keep clear of, plus the per-node track
//! attributes the station and signal planners need.

use std::collections::{HashMap, HashSet};

use crate::geo::latlon_to_mercator;

use super::catalog::{Category, Vertical};
use super::parse_maxspeed_tag;

/// Track attributes of an OSM node, from the first enabled railway way using it.
#[derive(Debug, Clone)]
pub(super) struct NodeAttrs {
    pub category: Category,
    pub vertical: Vertical,
    pub track_ref: Option<String>,
}

/// An OSM element reference used by `stop_area` membership.
pub(super) type ElementRef = (char, u64);

#[derive(Debug, Clone, Default)]
pub(super) struct Names {
    pub tags: HashMap<String, String>,
}

impl Names {
    fn from_tags(tags: &serde_json::Value) -> Self {
        let tags = tags.as_object().map(|o| {
            o.iter()
                .filter(|(k, _)| k.starts_with("name") || k.as_str() == "official_name")
                .filter_map(|(k, v)| Some((k.clone(), v.as_str()?.to_string())))
                .collect()
        }).unwrap_or_default();
        Self { tags }
    }

    pub fn name(&self) -> Option<&str> {
        self.tags.get("name").map(String::as_str).filter(|n| !n.is_empty())
    }
}

/// Modes a platform or stop declares (`train=yes`, `tram=yes`, ...). Empty when
/// none are tagged, meaning any category.
#[derive(Debug, Clone, Default)]
pub(super) struct Modes {
    /// Categories tagged `=yes`.
    only: Vec<Category>,
    /// Categories tagged `=no` (e.g. an S-Bahn platform's `subway=no`).
    not: Vec<Category>,
}

/// Mode keys and the categories they stand for.
pub(super) const MODE_KEYS: [(&str, &[Category]); 5] = [
    ("tram", &[Category::Tram]),
    ("subway", &[Category::Metro]),
    ("light_rail", &[Category::Metro]),
    ("monorail", &[Category::Metro]),
    ("train", &[Category::Rail, Category::HighSpeed]),
];

impl Modes {
    fn from_tags(tags: &serde_json::Value) -> Self {
        let tagged = |value: &str| -> Vec<Category> {
            MODE_KEYS.iter()
                .filter(|(k, _)| tags.get(*k).and_then(|v| v.as_str()) == Some(value))
                .flat_map(|(_, cats)| cats.iter().copied())
                .collect()
        };
        let mut only = tagged("yes");
        if only.is_empty() && tags.get("railway").and_then(|v| v.as_str()) == Some("tram_stop") {
            only.push(Category::Tram);
        }
        Self { only, not: tagged("no") }
    }

    fn of(only: &[Category]) -> Self {
        Self { only: only.to_vec(), not: Vec::new() }
    }

    pub fn allows(&self, category: Category) -> bool {
        !self.not.contains(&category) && (self.only.is_empty() || self.only.contains(&category))
    }

    fn is_rail(&self) -> bool {
        !self.only.is_empty()
    }
}

/// A platform area or line (`railway=platform`, `public_transport=platform`, ...).
#[derive(Debug, Clone)]
pub(super) struct Platform {
    pub element: ElementRef,
    /// Outline rings or lines in Web Mercator.
    pub parts: Vec<Vec<(f64, f64)>>,
    pub is_area: bool,
    pub refs: Vec<String>,
    /// Level from the feature's own tags; `None` when it carries none.
    pub vertical: Option<Vertical>,
    pub modes: Modes,
    pub names: Names,
}

/// A `railway=platform_edge` line.
#[derive(Debug, Clone)]
pub(super) struct PlatformEdge {
    pub element: ElementRef,
    pub line: Vec<(f64, f64)>,
    pub refs: Vec<String>,
    pub vertical: Option<Vertical>,
}

/// A stop position or stop marker point.
#[derive(Debug, Clone)]
pub(super) struct StopPoint {
    pub element: ElementRef,
    pub pos: (f64, f64),
    /// The stop lies on a railway way (a node of the track).
    pub on_track: bool,
    pub length_m: Option<f64>,
    pub vertical: Option<Vertical>,
    pub modes: Modes,
    pub names: Names,
}

/// A named station or halt, used to name nameless platforms.
#[derive(Debug, Clone)]
pub(super) struct StationNode {
    pub pos: (f64, f64),
    pub modes: Modes,
    pub names: Names,
    /// Level from the node's tags (e.g. an underground station's `tunnel=yes`).
    pub vertical: Option<Vertical>,
}

#[derive(Debug, Clone)]
pub(super) struct StopArea {
    pub members: Vec<ElementRef>,
    pub names: Names,
}

/// What a new track may not run into.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum ObstacleKind {
    Road,
    Water,
}

/// A road, waterway or the shore of a water area at ground level.
#[derive(Debug, Clone)]
pub(super) struct Obstacle {
    pub kind: ObstacleKind,
    /// Its OSM value, e.g. `footway` or `ditch`.
    pub what: String,
    pub line: Vec<(f64, f64)>,
}

/// A `railway=signal` with its facing relative to the way it sits on.
#[derive(Debug, Clone)]
pub(super) struct OsmSignal {
    pub node: u64,
    /// 1 forward, -1 backward, 0 both, relative to `way_next`.
    pub facing: i8,
    /// The next node along the way the signal sits on.
    pub way_next: Option<u64>,
}

#[derive(Debug, Default)]
pub(super) struct Features {
    pub node_attrs: HashMap<u64, NodeAttrs>,
    pub platforms: Vec<Platform>,
    pub edges: Vec<PlatformEdge>,
    pub stops: Vec<StopPoint>,
    pub stations: Vec<StationNode>,
    pub stop_areas: Vec<StopArea>,
    pub signals: Vec<OsmSignal>,
    pub crossings: HashSet<u64>,
    /// Directed node pairs a train should run along (`railway:preferred_direction`).
    pub preferred_edges: HashSet<(u64, u64)>,
    /// Node pairs, as the way runs, of track tagged to be worked both ways.
    pub two_way_edges: HashSet<(u64, u64)>,
    /// Node pairs, as the way runs, of yards, sidings and spurs.
    pub service_edges: HashSet<(u64, u64)>,
    /// Roads and water at ground level, when the data holds them.
    pub obstacles: Vec<Obstacle>,
}

/// `service` values of track off the running lines.
const SERVICE_TRACK: &[&str] = &["yard", "siding", "spur"];

/// `highway` values that are no road on the ground.
const NOT_ROADS: &[&str] = &["platform", "proposed", "construction", "abandoned", "razed", "disused"];

/// Railway values that describe track; anything else on a way is not a track.
const NON_TRACK_RAILWAY: &[&str] = &["platform", "platform_edge", "station", "halt", "stop", "tram_stop"];

#[must_use]
pub(super) fn is_track_way(tags: &serde_json::Value) -> bool {
    tags.get("railway").and_then(|v| v.as_str())
        .is_some_and(|r| !NON_TRACK_RAILWAY.contains(&r))
}

fn tag<'a>(tags: &'a serde_json::Value, key: &str) -> Option<&'a str> {
    tags.get(key).and_then(|v| v.as_str())
}

fn split_refs(value: Option<&str>) -> Vec<String> {
    value.map(|v| v.split(';').map(|s| s.trim().to_string()).filter(|s| !s.is_empty()).collect())
        .unwrap_or_default()
}

fn first_int(value: Option<&str>) -> Option<i32> {
    let first = value?.split(';').next()?.trim();
    first.parse::<f64>().ok().map(|v| v.round() as i32)
}

pub(super) fn vertical_of(tags: &serde_json::Value) -> Vertical {
    let value = first_int(tag(tags, "layer")).or_else(|| first_int(tag(tags, "level")));
    let tunnel = matches!(tag(tags, "tunnel"), Some(t) if t != "no")
        || tag(tags, "location") == Some("underground");
    let bridge = matches!(tag(tags, "bridge"), Some(b) if b != "no");
    Vertical::new(value, tunnel, bridge)
}

/// Level of a platform, edge or stop, or `None` when no level tag is set: such
/// features take the level of the tracks they run along.
fn feature_vertical(tags: &serde_json::Value) -> Option<Vertical> {
    const LEVEL_KEYS: [&str; 5] = ["layer", "level", "tunnel", "bridge", "location"];
    LEVEL_KEYS.iter().any(|k| tag(tags, k).is_some()).then(|| vertical_of(tags))
}

fn parse_length(value: Option<&str>) -> Option<f64> {
    let v = value?.trim();
    let v = v.strip_suffix('m').unwrap_or(v).trim();
    v.parse::<f64>().ok().filter(|l| *l > 0.0)
}

fn is_platform_tags(tags: &serde_json::Value) -> bool {
    let railway = tag(tags, "railway") == Some("platform");
    let pt = tag(tags, "public_transport") == Some("platform") || tag(tags, "highway") == Some("platform");
    (railway || (pt && Modes::from_tags(tags).is_rail())) && !closed_to_public(tags)
}

/// A platform passengers may not use: a closed station's, a service stop's or
/// one on a construction site (`access=no` or `private`).
fn closed_to_public(tags: &serde_json::Value) -> bool {
    matches!(tag(tags, "access"), Some("no" | "private"))
}

struct Raw<'a> {
    nodes: HashMap<u64, (f64, f64)>,
    node_tags: HashMap<u64, &'a serde_json::Value>,
    ways: HashMap<u64, (&'a Vec<serde_json::Value>, &'a serde_json::Value)>,
    /// Tagged nodes and ways in the order of the response, so features are
    /// listed the same way on every run.
    tagged_node_order: Vec<u64>,
    way_order: Vec<u64>,
}

impl Raw<'_> {
    fn way_coords(&self, way: u64) -> Vec<(f64, f64)> {
        self.ways.get(&way).map(|(nodes, _)| {
            nodes.iter().filter_map(serde_json::Value::as_u64)
                .filter_map(|n| self.nodes.get(&n).copied()).collect()
        }).unwrap_or_default()
    }
}

/// Collect the station-related features of an Overpass response. `railway_types`
/// selects the track ways, as in the main import.
pub(super) fn parse_features(json: &serde_json::Value, railway_types: &[String]) -> Features {
    let Some(elements) = json["elements"].as_array() else { return Features::default() };
    let raw = index_elements(elements);
    let mut f = Features::default();
    let track_nodes = collect_track_ways(&raw, railway_types, &mut f);

    for &id in &raw.tagged_node_order {
        let (Some(&pos), Some(tags)) = (raw.nodes.get(&id), raw.node_tags.get(&id)) else { continue };
        add_node_feature(&mut f, id, pos, tags, track_nodes.contains(&id));
    }
    for &id in &raw.way_order {
        let (_, tags) = raw.ways[&id];
        let coords = raw.way_coords(id);
        if coords.len() < 2 { continue; }
        f.obstacles.extend(obstacle(tags, coords.clone()));
        if tag(tags, "railway") == Some("platform_edge") {
            f.edges.push(PlatformEdge {
                element: ('w', id),
                line: coords,
                refs: split_refs(tag(tags, "ref")),
                vertical: feature_vertical(tags),
            });
        } else if is_platform_tags(tags) {
            let is_area = coords.first() == coords.last() && coords.len() >= 4;
            f.platforms.push(platform(('w', id), vec![coords], is_area, tags));
        } else if is_station_tags(tags) {
            add_station(&mut f, centroid(&coords), tags);
        }
    }
    for e in elements.iter().filter(|e| e["type"].as_str() == Some("relation")) {
        add_relation(&mut f, &raw, e);
    }
    f
}

fn index_elements(elements: &[serde_json::Value]) -> Raw<'_> {
    let mut raw = Raw { nodes: HashMap::new(), node_tags: HashMap::new(), ways: HashMap::new(), tagged_node_order: Vec::new(), way_order: Vec::new() };
    for e in elements {
        let Some(id) = e["id"].as_u64() else { continue };
        match e["type"].as_str() {
            Some("node") => {
                let (Some(lat), Some(lon)) = (e["lat"].as_f64(), e["lon"].as_f64()) else { continue };
                raw.nodes.insert(id, latlon_to_mercator(lat, lon));
                if e.get("tags").is_some() && raw.node_tags.insert(id, &e["tags"]).is_none() {
                    raw.tagged_node_order.push(id);
                }
            }
            Some("way") => {
                if let Some(nodes) = e["nodes"].as_array() && raw.ways.insert(id, (nodes, &e["tags"])).is_none() {
                    raw.way_order.push(id);
                }
            }
            _ => {}
        }
    }
    raw
}

/// Record node attributes, preferred directions and signal facings of the
/// enabled track ways. Returns every node on an enabled track way.
fn collect_track_ways(raw: &Raw<'_>, railway_types: &[String], f: &mut Features) -> HashSet<u64> {
    let mut track_nodes = HashSet::new();
    let mut way_ids: Vec<u64> = raw.ways.keys().copied().collect();
    way_ids.sort_unstable();
    for id in way_ids {
        let (nodes, tags) = raw.ways[&id];
        if !is_track_way(tags) { continue; }
        let railway = tag(tags, "railway").unwrap_or("");
        if !railway_types.is_empty() && !railway_types.iter().any(|t| t == railway) { continue; }
        let nids: Vec<u64> = nodes.iter().filter_map(serde_json::Value::as_u64).collect();
        let attrs = NodeAttrs {
            category: Category::from_tags(tags, parse_maxspeed_tag(tags)),
            vertical: vertical_of(tags),
            track_ref: tag(tags, "railway:track_ref").map(str::to_string),
        };
        for &n in &nids {
            f.node_attrs.entry(n).or_insert_with(|| attrs.clone());
            track_nodes.insert(n);
        }
        record_direction(f, &nids, tag(tags, "railway:preferred_direction"));
        if tag(tags, "service").is_some_and(|s| SERVICE_TRACK.contains(&s)) {
            f.service_edges.extend(nids.windows(2).map(|pair| (pair[0], pair[1])));
        }
        record_signals(f, raw, &nids);
    }
    track_nodes
}

fn record_direction(f: &mut Features, nids: &[u64], preferred: Option<&str>) {
    let edges = nids.windows(2).map(|pair| (pair[0], pair[1]));
    match preferred {
        Some("forward") => f.preferred_edges.extend(edges),
        Some("backward") => f.preferred_edges.extend(edges.map(|(a, b)| (b, a))),
        Some("both") => f.two_way_edges.extend(edges),
        _ => {}
    }
}

fn record_signals(f: &mut Features, raw: &Raw<'_>, nids: &[u64]) {
    for (i, &n) in nids.iter().enumerate() {
        let Some(tags) = raw.node_tags.get(&n) else { continue };
        if tag(tags, "railway") == Some("railway_crossing") {
            f.crossings.insert(n);
        }
        if tag(tags, "railway") != Some("signal") || !is_main_signal(tags) { continue; }
        if f.signals.iter().any(|s| s.node == n) { continue; }
        let facing = match tag(tags, "railway:signal:direction") {
            Some("backward") => -1,
            Some("both") => 0,
            _ => 1,
        };
        f.signals.push(OsmSignal { node: n, facing, way_next: nids.get(i + 1).copied() });
    }
}

/// Main and combined signals: the ones that protect a block in the real world.
fn is_main_signal(tags: &serde_json::Value) -> bool {
    tags.as_object().is_some_and(|o| o.keys().any(|k| {
        k == "railway:signal:main" || k == "railway:signal:combined"
    }))
}

/// Whether a way is a road or water at ground level: one on a bridge, in a
/// tunnel or culvert, or on another layer passes a new track.
fn obstacle(tags: &serde_json::Value, line: Vec<(f64, f64)>) -> Option<Obstacle> {
    if vertical_of(tags).class != 0 { return None; }
    let (kind, what) = match tag(tags, "highway") {
        Some(h) if !NOT_ROADS.contains(&h) => (ObstacleKind::Road, h),
        _ => (ObstacleKind::Water, water(tags)?),
    };
    Some(Obstacle { kind, what: what.to_string(), line })
}

/// The kind of water a way or relation is, if it is water.
fn water(tags: &serde_json::Value) -> Option<&str> {
    let area = || (tag(tags, "natural") == Some("water")).then(|| tag(tags, "water").unwrap_or("water"));
    tag(tags, "waterway").or_else(area)
}

fn is_station_tags(tags: &serde_json::Value) -> bool {
    matches!(tag(tags, "railway"), Some("station" | "halt" | "tram_stop"))
        || tag(tags, "public_transport") == Some("station")
}

fn add_node_feature(f: &mut Features, id: u64, pos: (f64, f64), tags: &serde_json::Value, on_track: bool) {
    let railway = tag(tags, "railway");
    let pt = tag(tags, "public_transport");
    let modes = Modes::from_tags(tags);
    let is_stop = pt == Some("stop_position") && (on_track || modes.is_rail())
        || matches!(railway, Some("tram_stop" | "stop"))
        || (matches!(railway, Some("halt" | "station")) && on_track)
        || (pt == Some("platform") && modes.is_rail() && !closed_to_public(tags));
    if is_stop {
        f.stops.push(StopPoint {
            element: ('n', id),
            pos,
            on_track: on_track && pt != Some("platform"),
            length_m: parse_length(tag(tags, "length")),
            vertical: feature_vertical(tags),
            modes: modes.clone(),
            names: Names::from_tags(tags),
        });
    }
    if is_station_tags(tags) {
        add_station(f, pos, tags);
    }
}

fn add_station(f: &mut Features, pos: (f64, f64), tags: &serde_json::Value) {
    let names = Names::from_tags(tags);
    if names.name().is_none() { return; }
    let mut modes = Modes::from_tags(tags);
    if !modes.is_rail() {
        modes = match tag(tags, "station") {
            Some("subway" | "light_rail") => Modes::of(&[Category::Metro]),
            Some("train") => Modes::of(&[Category::Rail, Category::HighSpeed]),
            _ => modes,
        };
    }
    // Without a rail mode only a railway station tag makes it a rail station,
    // not a bus station or a `railway=site` marker.
    let railway_station = matches!(tag(tags, "railway"), Some("station" | "halt" | "tram_stop"));
    if !modes.is_rail() && !railway_station { return; }
    f.stations.push(StationNode { pos, modes, names, vertical: feature_vertical(tags) });
}

fn platform(element: ElementRef, parts: Vec<Vec<(f64, f64)>>, is_area: bool, tags: &serde_json::Value) -> Platform {
    let mut refs = split_refs(tag(tags, "ref"));
    if refs.is_empty() { refs = split_refs(tag(tags, "local_ref")); }
    Platform {
        element,
        parts,
        is_area,
        refs,
        vertical: feature_vertical(tags),
        modes: Modes::from_tags(tags),
        names: Names::from_tags(tags),
    }
}

fn add_relation(f: &mut Features, raw: &Raw<'_>, e: &serde_json::Value) {
    let Some(id) = e["id"].as_u64() else { return };
    let tags = &e["tags"];
    let members: Vec<(char, u64, &str)> = e["members"].as_array().map(|ms| {
        ms.iter().filter_map(|m| {
            let kind = m["type"].as_str()?.chars().next()?;
            Some((kind, m["ref"].as_u64()?, m["role"].as_str().unwrap_or("")))
        }).collect()
    }).unwrap_or_default();

    if tag(tags, "public_transport") == Some("stop_area") {
        f.stop_areas.push(StopArea {
            members: members.iter().map(|&(k, r, _)| (k, r)).collect(),
            names: Names::from_tags(tags),
        });
    } else if is_platform_tags(tags) {
        let parts: Vec<Vec<(f64, f64)>> = members.iter()
            .filter(|(k, _, role)| *k == 'w' && *role != "inner")
            .map(|&(_, r, _)| raw.way_coords(r))
            .filter(|c| c.len() >= 2)
            .collect();
        if !parts.is_empty() {
            f.platforms.push(platform(('r', id), parts, true, tags));
        }
    } else if water(tags).is_some() {
        // The shores of a water area: its member ways, outer and inner.
        f.obstacles.extend(members.iter()
            .filter(|(k, _, _)| *k == 'w')
            .map(|&(_, r, _)| raw.way_coords(r))
            .filter(|c| c.len() >= 2)
            .filter_map(|line| obstacle(tags, line)));
    }
}

pub(super) fn centroid(points: &[(f64, f64)]) -> (f64, f64) {
    let n = points.len().max(1) as f64;
    let (sx, sy) = points.iter().fold((0.0, 0.0), |(ax, ay), &(x, y)| (ax + x, ay + y));
    (sx / n, sy / n)
}
