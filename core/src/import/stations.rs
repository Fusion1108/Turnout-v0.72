//! Group platform stretches into stations, name them, and write the game's
//! station objects: platform tracks carry the station id, the station lists
//! its platform tracks, and each platform track gets the built-in concrete
//! floor the game adds to platforms.

use std::collections::HashMap;

use crate::types::{Building, StationGroup, Track};

use super::catalog::Category;
use super::features::{ElementRef, Features, Names};
use super::geometry::dist;
use super::network::Network;
use super::platforms::{Source, Stretch};
use super::settings::{StationImportSettings, StationReport};

/// Game object ids carry their type in the top bits (from saved blueprints).
pub(super) const STATION_ID_BASE: i64 = 2 << 48;
pub(super) const BUILDING_ID_BASE: i64 = 3 << 48;
/// Station fields copied from stations the game saves.
const WALK_FACTOR: f32 = 0.347_826_1;
const TRANSFER_OVERFLOW_INTO_HALL: u32 = 25_000;
const LABEL_MODE_AUTO: i32 = -1;
/// Concrete floor appearance, as the game creates it.
const FLOOR_WIDTH: f32 = 10.0;
const FLOOR_COLOR: u32 = 4_291_611_852;
const FLOOR_DECAL_COLOR: u32 = 0xFFFF_FFFF;
const SECONDS_PER_DAY: u64 = 86_400;
/// The Korean word for station that ends a station's name, alone or before
/// a qualifier such as a line's name.
const STATION_WORD: &str = "역";
const STATION_WORD_THEN: &str = "역 ";

/// One station to write: its stretches and name tags.
struct StationPlan {
    stretches: Vec<usize>,
    names: Option<Names>,
    category: Category,
}

/// Output of the station step.
pub(super) struct StationOutput {
    pub groups: Vec<StationGroup>,
    pub buildings: Vec<Building>,
    pub reports: Vec<StationReport>,
    /// The stretches of each station, in the order of `groups`.
    pub members: Vec<Vec<usize>>,
}

/// Inputs shared by the station writer.
pub(super) struct TrackIndex<'a> {
    pub net: &'a Network,
    /// Index of each route's first track node in the track list.
    pub offsets: &'a [usize],
}

pub(super) fn build_stations(
    stretches: &[Stretch],
    idx: &TrackIndex<'_>,
    tracks: &mut [Track],
    f: &Features,
    s: &StationImportSettings,
    floor_kind: i32,
) -> StationOutput {
    let plans: Vec<StationPlan> = merge_same_stations(group(stretches, idx.net, f, s), stretches, idx.net, s)
        .into_iter()
        .filter(|plan| plan.names.is_some() || !plan.stretches.iter().all(|&i| on_service_track(&stretches[i], idx.net, f)))
        .collect();
    let mut out = StationOutput { groups: Vec::new(), buildings: Vec::new(), reports: Vec::new(), members: Vec::new() };
    for (pi, plan) in plans.iter().enumerate() {
        let id = STATION_ID_BASE + pi as i64 + 1;
        let mut track_ids = Vec::new();
        let mut points = Vec::new();
        for &si in &plan.stretches {
            let knots = stretch_knots(&stretches[si], idx);
            for &ti in &knots.inner {
                tracks[ti].station_group_id = id;
                track_ids.push(tracks[ti].node_id);
                points.push((tracks[ti].x, tracks[ti].y));
            }
            add_floors(&knots, tracks, floor_kind, &mut out.buildings);
        }
        let name = plan.names.as_ref().map(|n| format_name(n, &s.station_name_format));
        out.reports.push(report(plan, stretches, name.clone().unwrap_or_default()));
        out.groups.push(station_group(id, name, track_ids, super::features::centroid(&points)));
        out.members.push(plan.stretches.clone());
    }
    out
}

fn report(plan: &StationPlan, stretches: &[Stretch], name: String) -> StationReport {
    let members: Vec<&Stretch> = plan.stretches.iter().map(|&i| &stretches[i]).collect();
    let mut methods: Vec<u8> = members.iter().map(|s| s.method as u8).collect();
    methods.sort_unstable();
    methods.dedup();
    StationReport {
        name,
        category: plan.category.label().to_string(),
        platforms: members.len(),
        methods,
        default_length: members.iter().any(|s| s.default_length),
        lengths_m: members.iter().map(|s| ((s.end - s.start) * 10.0).round() / 10.0).collect(),
    }
}

fn station_group(id: i64, name: Option<String>, track_ids: Vec<i64>, position: (f64, f64)) -> StationGroup {
    let days = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |d| d.as_secs() / SECONDS_PER_DAY);
    StationGroup {
        id,
        created_on: Some(i32::try_from(days).unwrap_or(0)),
        use_automatic_point: Some(1),
        position: Some(position),
        use_automatic_name: u8::from(name.is_none()),
        name: name.unwrap_or_default(),
        geo_name_pick: Some(0),
        tags: Some(Vec::new()),
        track_ids,
        building_ids: Some(Vec::new()),
        extra_ids: Some(Vec::new()),
        size_factor: Some(1.0),
        walk_factor: Some(WALK_FACTOR),
        max_platform_pax: Some(0),
        transfer_overflow_into_hall: Some(TRANSFER_OVERFLOW_INTO_HALL),
        label_mode: Some(LABEL_MODE_AUTO),
        scripts: Some(0),
    }
}

/// Track list indices of the knots of a platform: those inside it in chain
/// order, and its neighbours just outside each end, when there are any.
struct PlatformKnots {
    inner: Vec<usize>,
    before: Option<usize>,
    after: Option<usize>,
}

fn stretch_knots(st: &Stretch, idx: &TrackIndex<'_>) -> PlatformKnots {
    let base = idx.offsets[st.route];
    let knot_d = &idx.net.routes[st.route].knot_d;
    let first = knot_d.partition_point(|&d| d < st.start);
    let end = knot_d.partition_point(|&d| d <= st.end);
    PlatformKnots {
        inner: (first..end).map(|k| base + k).collect(),
        before: first.checked_sub(1).map(|k| base + k),
        after: (end < knot_d.len()).then_some(base + end),
    }
}

/// One concrete floor per platform track over its share of the curve, half
/// way to each neighbour, as the game counts it to the station.
fn add_floors(knots: &PlatformKnots, tracks: &mut [Track], kind: i32, out: &mut Vec<Building>) {
    let at = |i: usize| (tracks[i].x, tracks[i].y);
    let pos: Vec<(f64, f64)> = knots.inner.iter().map(|&i| at(i)).collect();
    let (before, after) = (knots.before.map(at), knots.after.map(at));
    for (j, &ti) in knots.inner.iter().enumerate() {
        let prev = if j == 0 { before } else { Some(pos[j - 1]) };
        let next = pos.get(j + 1).copied().or(after);
        let from = prev.map_or(pos[j], |p| mid(p, pos[j]));
        let to = next.map_or(pos[j], |n| mid(pos[j], n));
        if dist(from, to) < 1e-6 { continue; }
        let id = BUILDING_ID_BASE + out.len() as i64 + 1;
        tracks[ti].building_attached_by.get_or_insert_with(Vec::new).push(id);
        out.push(floor(id, ti, tracks, from, to, kind));
    }
}

fn floor(id: i64, ti: usize, tracks: &[Track], from: (f64, f64), to: (f64, f64), kind: i32) -> Building {
    let len = dist(from, to);
    let (dx, dy) = ((to.0 - from.0) / len, (to.1 - from.1) / len);
    let centre = mid(from, to);
    let scale = crate::geo::merc_y_to_lat_rad(centre.1).cos();
    Building {
        id,
        kind_idx: kind,
        kind_decal_idx: Some(0),
        owner: 0,
        created_on: 0,
        layer: tracks[ti].layer,
        draw_layer: Some(0),
        blueprint: 1,
        x: centre.0,
        y: centre.1,
        rotation_sin: -dy as f32,
        rotation_cos: dx as f32,
        size_x: (len * scale) as f32,
        size_y: FLOOR_WIDTH,
        color: FLOOR_COLOR,
        decal_color: Some(FLOOR_DECAL_COLOR),
        poi: None,
        attached_to_track_id: tracks[ti].node_id,
        start_t: 0.0,
        end_t: 1.0,
        bottom_side: -FLOOR_WIDTH / 2.0,
        top_side: FLOOR_WIDTH / 2.0,
        attached_curved: 1,
    }
}

fn mid(a: (f64, f64), b: (f64, f64)) -> (f64, f64) {
    ((a.0 + b.0) / 2.0, (a.1 + b.1) / 2.0)
}

/// Group key: a `stop_area` or a name, split by category unless merging.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
enum Key {
    Area(usize),
    Name(String),
    Unnamed,
}

fn group(stretches: &[Stretch], net: &Network, f: &Features, s: &StationImportSettings) -> Vec<StationPlan> {
    let area_of = stop_area_index(f);
    let mut buckets: HashMap<(Key, Option<Category>), Vec<usize>> = HashMap::new();
    for (i, st) in stretches.iter().enumerate() {
        let element = source_element(st.source, f);
        let key = match area_of.get(&element) {
            Some(&a) => Key::Area(a),
            None => resolve_names(st, net, f, s).and_then(|n| n.name().map(str::to_lowercase)).map_or(Key::Unnamed, Key::Name),
        };
        let cat = (!s.merge_categories).then_some(st.category);
        buckets.entry((key, cat)).or_default().push(i);
    }
    let mut keys: Vec<_> = buckets.keys().cloned().collect();
    keys.sort_by_key(|(k, c)| (format!("{k:?}"), *c));
    keys.into_iter().flat_map(|key| {
        let members = &buckets[&key];
        let clusters = match key.0 {
            Key::Area(_) => vec![members.clone()],
            _ => cluster(members, stretches, net, s.station_merge_distance_m),
        };
        clusters.into_iter().map(|c| {
            let names = match key.0 {
                Key::Area(a) => area_names(a, &c, stretches, net, f, s),
                _ => c.iter().find_map(|&i| resolve_names(&stretches[i], net, f, s)),
            };
            StationPlan { category: stretches[c[0]].category, stretches: c, names }
        }).collect::<Vec<_>>()
    }).collect()
}

/// Join stations of one category that are the same place under two names
/// ("Hauptwache" and "Frankfurt Hauptwache") or one name split between a
/// `stop_area` and loose platforms, then give unnamed platforms (e.g. bare
/// platform edges) to the nearest station. The larger station's name is kept.
fn merge_same_stations(plans: Vec<StationPlan>, stretches: &[Stretch], net: &Network, s: &StationImportSettings) -> Vec<StationPlan> {
    let (named, unnamed): (Vec<_>, Vec<_>) = plans.into_iter().partition(|p| p.names.is_some());
    let mut out: Vec<StationPlan> = Vec::new();
    for plan in named {
        // A plan can join several stations into one, e.g. the plain
        // "Zoologischer Garten" between its S-Bahn and U-Bahn halves.
        let mut same: Vec<usize> = out.iter().enumerate()
            .filter(|(_, o)| {
                (s.merge_categories || o.category == plan.category)
                    && same_station_name(o.names.as_ref(), plan.names.as_ref())
                    && nearest_gap(&o.stretches, &plan.stretches, stretches, net) <= s.station_merge_distance_m
            })
            .map(|(i, _)| i)
            .collect();
        let Some(first) = same.first().copied() else { out.push(plan); continue };
        // Later matches leave the list from the back, so `first` stays put.
        let joined = same.drain(1..).rev().map(|i| out.remove(i)).fold(plan, join_plans);
        let kept = out.remove(first);
        out.insert(first, join_plans(kept, joined));
    }
    for plan in unnamed {
        let nearest = out.iter_mut()
            .filter(|o| s.merge_categories || o.category == plan.category)
            .map(|o| (nearest_gap(&o.stretches, &plan.stretches, stretches, net), o))
            .filter(|(gap, _)| *gap <= s.station_merge_distance_m)
            .min_by(|a, b| a.0.total_cmp(&b.0));
        match nearest {
            Some((_, o)) => o.stretches.extend(plan.stretches),
            None => out.push(plan),
        }
    }
    out
}

/// One station of both, named as the one with more platforms.
fn join_plans(mut a: StationPlan, b: StationPlan) -> StationPlan {
    if b.stretches.len() > a.stretches.len() { a.names = b.names; }
    a.stretches.extend(b.stretches);
    a
}

/// Names of one station: equal, or one is the other with a leading word such
/// as a city name ("Frankfurt Hauptwache"), with a trailing qualifier in
/// brackets ("Berlin Ostkreuz (Ostbahn)", "Hauptbahnhof (Tief)") or after a
/// comma ("Berlin Friedrichstraße, Bahnhof"). Two names that only share what
/// comes before a comma ("Berlin, Antonplatz" and "Berlin, Monbijouplatz")
/// are different stations.
fn same_station_name(a: Option<&Names>, b: Option<&Names>) -> bool {
    let (Some(a), Some(b)) = (a.and_then(Names::name), b.and_then(Names::name)) else { return false };
    let (a, b) = (a.to_lowercase(), b.to_lowercase());
    let (forms_a, forms_b) = (name_forms(&a), name_forms(&b));
    forms_a.iter().any(|x| forms_b.iter().any(|y| related(x, y)))
        || before_comma(&a).is_some_and(|c| forms_b.iter().any(|y| related(c, y)))
        || before_comma(&b).is_some_and(|c| forms_a.iter().any(|x| related(x, c)))
}

/// A name with and without its trailing qualifier in brackets, each also
/// without a Korean word for station and what follows it ("수원역 수인분당선").
fn name_forms(name: &str) -> Vec<&str> {
    let bare = name.strip_suffix(')').and_then(|n| n.rfind(" (").map(|i| &name[..i]));
    let forms: Vec<&str> = std::iter::once(name).chain(bare).collect();
    let without_station = forms.iter().filter_map(|&n| {
        let stem = n.find(STATION_WORD_THEN).map(|i| &n[..i]).or_else(|| n.strip_suffix(STATION_WORD));
        stem.filter(|s| !s.is_empty())
    });
    forms.iter().copied().chain(without_station).collect()
}

fn before_comma(name: &str) -> Option<&str> {
    name.rfind(", ").map(|i| &name[..i])
}

/// Equal, or one is the other with leading words.
fn related(a: &str, b: &str) -> bool {
    a == b || a.ends_with(&format!(" {b}")) || b.ends_with(&format!(" {a}"))
}

/// Smallest distance (m) between the ends and midpoints of two sets of
/// stretches, so a long platform is near a station it reaches with one end.
fn nearest_gap(a: &[usize], b: &[usize], stretches: &[Stretch], net: &Network) -> f64 {
    a.iter().flat_map(|&i| b.iter().map(move |&j| (i, j)))
        .flat_map(|(i, j)| {
            let scale = net.routes[stretches[i].route].geom.scale;
            let near = stretch_points(&stretches[j], net);
            stretch_points(&stretches[i], net).into_iter().flat_map(move |p| near.map(|q| dist(p, q) * scale))
        })
        .fold(f64::MAX, f64::min)
}

fn stretch_points(st: &Stretch, net: &Network) -> [(f64, f64); 3] {
    let geom = &net.routes[st.route].geom;
    [geom.point_at(st.start), stretch_mid(st, net), geom.point_at(st.end)]
}

fn stop_area_index(f: &Features) -> HashMap<ElementRef, usize> {
    f.stop_areas.iter().enumerate()
        .flat_map(|(a, sa)| sa.members.iter().map(move |m| (*m, a)))
        .collect()
}

fn source_element(source: Source, f: &Features) -> ElementRef {
    match source {
        Source::Platform(i) => f.platforms[i].element,
        Source::Edge(i) => f.edges[i].element,
        Source::Stop(i) => f.stops[i].element,
    }
}

fn source_names(source: Source, f: &Features) -> Option<&Names> {
    let names = match source {
        Source::Platform(i) => &f.platforms[i].names,
        Source::Stop(i) => &f.stops[i].names,
        Source::Edge(_) => return None,
    };
    names.name().is_some().then_some(names)
}

/// Whether the middle of `st` is on a yard, siding or spur. An unnamed
/// platform there, away from any station, is not one passengers use (e.g. a
/// museum's or a works' loading platform).
fn on_service_track(st: &Stretch, net: &Network, f: &Features) -> bool {
    let route = &net.routes[st.route];
    let i = route.geom.cum.partition_point(|&c| c <= (st.start + st.end) / 2.0).saturating_sub(1);
    let (Some(&a), Some(&b)) = (route.nodes.get(i), route.nodes.get(i + 1)) else { return false };
    f.service_edges.contains(&(a, b)) || f.service_edges.contains(&(b, a))
}

fn stretch_mid(st: &Stretch, net: &Network) -> (f64, f64) {
    net.routes[st.route].geom.point_at((st.start + st.end) / 2.0)
}

/// Station name tags for a stretch: the nearest named station of its mode
/// within reach, on its level when one is (a station node's `level` can be a
/// floor of its building), else the platform's or stop's own name, else the
/// nearest named stop of its mode within reach (a platform added at the end of
/// a long station can lie farther from the station node than its stops do).
fn resolve_names(st: &Stretch, net: &Network, f: &Features, s: &StationImportSettings) -> Option<Names> {
    let at = stretch_mid(st, net);
    let scale = net.routes[st.route].geom.scale;
    let level = net.routes[st.route].attrs_at((st.start + st.end) / 2.0).vertical.class;
    let nearest = f.stations.iter()
        .filter(|n| n.modes.allows(st.category))
        .map(|n| (dist(n.pos, at) * scale, n.vertical.is_none_or(|v| v.class == level), n))
        .filter(|(d, _, _)| *d <= s.station_merge_distance_m)
        .min_by(|a, b| b.1.cmp(&a.1).then(a.0.total_cmp(&b.0)))
        .map(|(_, _, n)| n.names.clone());
    let own = source_names(st.source, f);
    match nearest {
        Some(names) => Some(fill_names(names, own)),
        None => own.cloned().or_else(|| nearest_stop_names(at, scale, st.category, f, s.station_merge_distance_m)),
    }
}

fn nearest_stop_names(at: (f64, f64), scale: f64, category: Category, f: &Features, reach: f64) -> Option<Names> {
    f.stops.iter()
        .filter(|p| p.modes.allows(category) && p.names.name().is_some())
        .map(|p| (dist(p.pos, at) * scale, p))
        .filter(|(d, _)| *d <= reach)
        .min_by(|a, b| a.0.total_cmp(&b.0))
        .map(|(_, p)| p.names.clone())
}

/// `names` with the tags it lacks (such as `name:en`) taken from `other`, when
/// both name the same station.
fn fill_names(names: Names, other: Option<&Names>) -> Names {
    let Some(other) = other.filter(|o| same_station_name(Some(&names), Some(o))) else { return names };
    let mut tags = other.tags.clone();
    tags.extend(names.tags);
    Names { tags }
}

fn area_names(area: usize, members: &[usize], stretches: &[Stretch], net: &Network, f: &Features, s: &StationImportSettings) -> Option<Names> {
    let sa = &f.stop_areas[area];
    let resolved = members.iter().find_map(|&i| resolve_names(&stretches[i], net, f, s));
    if sa.names.name().is_none() {
        return resolved;
    }
    Some(fill_names(sa.names.clone(), resolved.as_ref()))
}

/// Single-linkage clusters of stretches whose midpoints lie within `reach`.
fn cluster(members: &[usize], stretches: &[Stretch], net: &Network, reach: f64) -> Vec<Vec<usize>> {
    let mids: Vec<((f64, f64), f64)> = members.iter()
        .map(|&i| (stretch_mid(&stretches[i], net), net.routes[stretches[i].route].geom.scale))
        .collect();
    let mut label: Vec<usize> = (0..members.len()).collect();
    for a in 0..members.len() {
        for b in a + 1..members.len() {
            if dist(mids[a].0, mids[b].0) * mids[a].1 > reach { continue; }
            let (la, lb) = (label[a], label[b]);
            if la != lb {
                label.iter_mut().filter(|l| **l == lb).for_each(|l| *l = la);
            }
        }
    }
    let mut groups: Vec<(usize, Vec<usize>)> = Vec::new();
    for (j, &l) in label.iter().enumerate() {
        match groups.iter_mut().find(|(g, _)| *g == l) {
            Some((_, v)) => v.push(members[j]),
            None => groups.push((l, vec![members[j]])),
        }
    }
    groups.into_iter().map(|(_, v)| v).collect()
}

/// Apply the name template. A template key that is missing, or repeats the
/// plain name (e.g. an English name equal to the name), collapses to `{name}`.
#[must_use]
pub(super) fn format_name(names: &Names, template: &str) -> String {
    let name = names.name().unwrap_or_default().to_string();
    let mut out = String::new();
    let mut rest = template;
    while let Some(open) = rest.find('{') {
        let Some(close) = rest[open..].find('}') else { break };
        out.push_str(&rest[..open]);
        let key = &rest[open + 1..open + close];
        match names.tags.get(key).filter(|v| !v.is_empty()) {
            Some(v) if key == "name" || *v != name => out.push_str(v),
            _ => return name,
        }
        rest = &rest[open + close + 1..];
    }
    out.push_str(rest);
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn names(pairs: &[(&str, &str)]) -> Names {
        Names { tags: pairs.iter().map(|(k, v)| ((*k).to_string(), (*v).to_string())).collect() }
    }

    #[test]
    fn name_format_adds_english_only_when_different() {
        let fmt = "{name} ({name:en})";
        assert_eq!(
            format_name(&names(&[("name", "Praha hlavní nádraží"), ("name:en", "Prague Main Train Station")]), fmt),
            "Praha hlavní nádraží (Prague Main Train Station)",
        );
        assert_eq!(format_name(&names(&[("name", "신도림"), ("name:en", "Sindorim")]), fmt), "신도림 (Sindorim)");
        assert_eq!(format_name(&names(&[("name", "Hauptwache")]), fmt), "Hauptwache");
        assert_eq!(format_name(&names(&[("name", "Hauptwache"), ("name:en", "Hauptwache")]), fmt), "Hauptwache");
    }

    #[test]
    fn missing_english_name_is_filled_from_the_same_station() {
        let area = names(&[("name", "Hauptbahnhof")]);
        let node = names(&[("name", "Hauptbahnhof"), ("name:en", "Central Station")]);
        let filled = fill_names(area.clone(), Some(&node));
        assert_eq!(format_name(&filled, "{name} ({name:en})"), "Hauptbahnhof (Central Station)");
        let other = names(&[("name", "Hauptwache"), ("name:en", "Main Guard")]);
        assert_eq!(format_name(&fill_names(area, Some(&other)), "{name} ({name:en})"), "Hauptbahnhof");
    }

    fn same(a: &str, b: &str) -> bool {
        same_station_name(Some(&names(&[("name", a)])), Some(&names(&[("name", b)])))
    }

    #[test]
    fn name_variants_of_one_station_match() {
        assert!(same("Berlin Friedrichstraße, Bahnhof", "Berlin Friedrichstraße"));
        assert!(same("Kongens Nytorv (M1+M2)", "Kongens Nytorv (M3)"));
        assert!(same("S Gesundbrunnen", "Gesundbrunnen"));
        assert!(same("Laeva (ajutine)", "Laeva"));
        assert!(same("수원역 (지상)", "수원"));
        assert!(same("수원역 수인분당선", "수원역 (지상)"));
    }

    #[test]
    fn names_sharing_only_a_town_do_not_match() {
        assert!(!same("Berlin, Antonplatz", "Berlin, Monbijouplatz"));
        assert!(!same("Hauptwache", "Konstablerwache"));
        assert!(!same("수원시청역", "수원"));
        assert!(!same("역곡", "곡"));
    }
}
