//! Wider spacing of parallel tracks. OSM maps double track at its real centre
//! distance (often 3.5–4.5 m), closer than the game lays its own double track
//! (5 m in `sample_D_double`), so trains on neighbouring tracks conflict.
//! Each bundle of parallel tracks on one level is spread about its centre
//! line by a factor, and every node near it (platforms, stops, crossovers)
//! moves with it, so stations still line up. Single tracks stay in place.

use std::borrow::Cow;
use std::cmp::Reverse;
use std::collections::{BinaryHeap, HashMap, HashSet};

use serde_json::Value;

use super::catalog::Vertical;
use super::features::{is_track_way, vertical_of};

const M_PER_DEG: f64 = 111_320.0;
/// Nodes this close to a track move with its bundle (m).
const NODE_REACH: f64 = 15.0;
/// Neighbouring tracks at most this far apart belong to one bundle (m);
/// tracks farther apart have room enough already.
const BUNDLE_GAP: f64 = 6.5;
/// How far to each side a bundle is searched (m).
const BUNDLE_SPAN: f64 = 60.0;
/// Tracks whose directions agree this well (cosine) run parallel.
const ALIGNMENT: f64 = 0.95;
/// Offsets this close belong to the same track (m).
const SAME_TRACK: f64 = 0.5;
/// Grid cell size of the segment index (m).
const CELL: f64 = 20.0;
/// Displacements along a track are averaged over this distance each way (m).
const SMOOTHING: f64 = 40.0;
/// Largest shift of a node (m): enough for quadruple track, while wide yards
/// and station throats, whose bundles change at every switch, are spread
/// only this much so their tracks stay smooth.
const MAX_SHIFT: f64 = 2.0;
/// Factors this close to 1 leave the data untouched.
const NO_CHANGE: f64 = 1e-6;

type Point = (f64, f64);

struct Segment {
    a: Point,
    b: Point,
    vertical: Vertical,
}

/// Track segments in a local metric frame, indexed by grid cell.
struct Tracks {
    segments: Vec<Segment>,
    grid: HashMap<(i64, i64), Vec<usize>>,
}

/// Local equirectangular frame around the first node (metres east, north).
struct Frame {
    lat0: f64,
    lon0: f64,
    cos0: f64,
}

impl Frame {
    fn to_local(&self, (lat, lon): Point) -> Point {
        ((lon - self.lon0) * self.cos0 * M_PER_DEG, (lat - self.lat0) * M_PER_DEG)
    }

    fn shift(&self, (lat, lon): Point, (dx, dy): Point) -> Point {
        (lat + dy / M_PER_DEG, lon + dx / (self.cos0 * M_PER_DEG))
    }
}

/// The OSM JSON with parallel tracks of the selected `railway_types` spread
/// apart by `factor`. Returned unchanged for a factor of 1 or unreadable data
/// (which the import then reports).
pub(super) fn widen_parallel_tracks<'a>(json: &'a str, railway_types: &[String], factor: f64) -> Cow<'a, str> {
    if (factor - 1.0).abs() < NO_CHANGE {
        return Cow::Borrowed(json);
    }
    let Ok(mut data) = serde_json::from_str::<Value>(json) else { return Cow::Borrowed(json) };
    let Some(elements) = data["elements"].as_array_mut() else { return Cow::Borrowed(json) };
    let nodes: HashMap<u64, Point> = elements.iter()
        .filter(|e| e["type"] == "node")
        .filter_map(|e| Some((e["id"].as_u64()?, (e["lat"].as_f64()?, e["lon"].as_f64()?))))
        .collect();
    // The frame's origin is the first node of the response, the same on every run.
    let first = elements.iter().find(|e| e["type"] == "node").and_then(|e| nodes.get(&e["id"].as_u64()?));
    let Some(&(lat0, lon0)) = first else { return Cow::Borrowed(json) };
    let frame = Frame { lat0, lon0, cos0: lat0.to_radians().cos() };
    let local: HashMap<u64, Point> = nodes.iter().map(|(&id, &p)| (id, frame.to_local(p))).collect();
    let ways = track_ways(elements, railway_types);
    let tracks = index_tracks(&ways, &local);
    let own = own_directions(&ways, &local);
    let raw: HashMap<u64, Point> = local.iter()
        .filter_map(|(&id, &p)| displacement(&tracks, p, own.get(&id).copied(), factor).map(|d| (id, d)))
        .collect();
    let moved = smooth_over_network(&ways, &local, raw);
    for e in elements.iter_mut().filter(|e| e["type"] == "node") {
        let Some(id) = e["id"].as_u64() else { continue };
        let (Some(&d), Some(&p)) = (moved.get(&id), nodes.get(&id)) else { continue };
        let (lat, lon) = frame.shift(p, d);
        e["lat"] = lat.into();
        e["lon"] = lon.into();
    }
    Cow::Owned(data.to_string())
}

/// Node lists and levels of the track ways the import will lay.
fn track_ways(elements: &[Value], railway_types: &[String]) -> Vec<(Vec<u64>, Vertical)> {
    elements.iter()
        .filter(|e| e["type"] == "way" && is_track_way(&e["tags"]))
        .filter(|e| {
            let railway = e["tags"]["railway"].as_str().unwrap_or("");
            railway_types.is_empty() || railway_types.iter().any(|t| t == railway)
        })
        .map(|e| {
            let ids = e["nodes"].as_array().map(|a| a.iter().filter_map(Value::as_u64).collect()).unwrap_or_default();
            (ids, vertical_of(&e["tags"]))
        })
        .collect()
}

fn cell((x, y): Point) -> (i64, i64) {
    ((x / CELL).floor() as i64, (y / CELL).floor() as i64)
}

fn index_tracks(ways: &[(Vec<u64>, Vertical)], local: &HashMap<u64, Point>) -> Tracks {
    let segments: Vec<Segment> = ways.iter().flat_map(|(ids, vertical)| {
        ids.windows(2).filter_map(|w| Some(Segment { a: *local.get(&w[0])?, b: *local.get(&w[1])?, vertical: *vertical }))
    }).collect();
    let mut grid: HashMap<(i64, i64), Vec<usize>> = HashMap::new();
    for (i, s) in segments.iter().enumerate() {
        for c in cells_between(s.a, s.b) {
            grid.entry(c).or_default().push(i);
        }
    }
    Tracks { segments, grid }
}

/// Grid cells of the bounding box of two points.
fn cells_between(a: Point, b: Point) -> impl Iterator<Item = (i64, i64)> {
    let (c0, c1) = (cell((a.0.min(b.0), a.1.min(b.1))), cell((a.0.max(b.0), a.1.max(b.1))));
    (c0.0..=c1.0).flat_map(move |x| (c0.1..=c1.1).map(move |y| (x, y)))
}

impl Tracks {
    fn near(&self, a: Point, b: Point) -> HashSet<usize> {
        cells_between(a, b).filter_map(|c| self.grid.get(&c)).flatten().copied().collect()
    }
}

fn sub(a: Point, b: Point) -> Point {
    (a.0 - b.0, a.1 - b.1)
}

fn dot(a: Point, b: Point) -> f64 {
    a.0 * b.0 + a.1 * b.1
}

fn unit(v: Point) -> Option<Point> {
    let len = dot(v, v).sqrt();
    (len > 0.0).then(|| (v.0 / len, v.1 / len))
}

fn distance_to_segment(p: Point, s: &Segment) -> f64 {
    let ab = sub(s.b, s.a);
    let t = (dot(sub(p, s.a), ab) / dot(ab, ab).max(f64::EPSILON)).clamp(0.0, 1.0);
    let q = (s.a.0 + t * ab.0, s.a.1 + t * ab.1);
    dot(sub(p, q), sub(p, q)).sqrt()
}

/// Where the line `p + t·n` crosses segment `s`: its `t`, if it does.
fn crossing(p: Point, n: Point, s: &Segment) -> Option<f64> {
    let d = sub(s.b, s.a);
    let denom = n.0 * d.1 - n.1 * d.0;
    if denom.abs() < f64::EPSILON { return None; }
    let ap = sub(s.a, p);
    let t = (ap.0 * d.1 - ap.1 * d.0) / denom;
    let u = (ap.0 * n.1 - ap.1 * n.0) / denom;
    (0.0..=1.0).contains(&u).then_some(t)
}

/// Direction and level of each track node along its own way (the first way
/// listing it), from its neighbouring nodes.
fn own_directions(ways: &[(Vec<u64>, Vertical)], local: &HashMap<u64, Point>) -> HashMap<u64, (Point, Vertical)> {
    let mut out = HashMap::new();
    for (ids, vertical) in ways {
        for (k, id) in ids.iter().enumerate() {
            let before = ids[k.saturating_sub(1)];
            let after = ids[(k + 1).min(ids.len() - 1)];
            let (Some(&a), Some(&b)) = (local.get(&before), local.get(&after)) else { continue };
            if let Some(h) = unit(sub(b, a)) {
                out.entry(*id).or_insert((h, *vertical));
            }
        }
    }
    out
}

/// Direction and level of the track nearest to `p` within `NODE_REACH`, with
/// the signed offset of that track along the direction's normal.
fn nearest_track(tracks: &Tracks, p: Point) -> Option<(Point, Vertical, f64)> {
    let reach = (NODE_REACH, NODE_REACH);
    let (_, i) = tracks.near(sub(p, reach), (p.0 + reach.0, p.1 + reach.1)).into_iter()
        .map(|i| (distance_to_segment(p, &tracks.segments[i]), i))
        .filter(|(d, _)| *d <= NODE_REACH)
        .min_by(|a, b| a.0.total_cmp(&b.0))?;
    let s = &tracks.segments[i];
    let h = unit(sub(s.b, s.a))?;
    Some((h, s.vertical, dot(sub(s.a, p), (-h.1, h.0))))
}

/// How far `p` moves: away from the centre line of the bundle of parallel
/// tracks it lies in, by `factor - 1` times its distance from that line. A
/// track node goes by its own track (`own`), any other node by the nearest.
fn displacement(tracks: &Tracks, p: Point, own: Option<(Point, Vertical)>, factor: f64) -> Option<Point> {
    let (heading, vertical, own_offset) = match own {
        Some((h, v)) => (h, v, 0.0),
        None => nearest_track(tracks, p)?,
    };
    let n = (-heading.1, heading.0);
    let span = (n.0 * BUNDLE_SPAN, n.1 * BUNDLE_SPAN);
    let mut offsets: Vec<f64> = tracks.near(sub(p, span), (p.0 + span.0, p.1 + span.1)).into_iter()
        .map(|i| &tracks.segments[i])
        .filter(|s| s.vertical.same_level(vertical))
        .filter(|s| unit(sub(s.b, s.a)).is_some_and(|h| dot(h, heading).abs() >= ALIGNMENT))
        .filter_map(|s| crossing(p, n, s))
        .filter(|t| t.abs() <= BUNDLE_SPAN)
        .collect();
    offsets.push(own_offset);
    offsets.sort_by(f64::total_cmp);
    offsets.dedup_by(|a, b| (*a - *b).abs() < SAME_TRACK);
    let bundle = bundle_around(&offsets, own_offset);
    if bundle.len() < 2 { return None; }
    let centre = bundle.iter().sum::<f64>() / bundle.len() as f64;
    let shift = (-(factor - 1.0) * centre).clamp(-MAX_SHIFT, MAX_SHIFT);
    Some((n.0 * shift, n.1 * shift))
}

/// The run of sorted `offsets` around `own` whose neighbours are at most
/// `BUNDLE_GAP` apart.
fn bundle_around(offsets: &[f64], own: f64) -> &[f64] {
    let Some(i) = offsets.iter().position(|o| (o - own).abs() < SAME_TRACK) else { return &[] };
    let close = |w: &[f64]| w[1] - w[0] <= BUNDLE_GAP;
    let start = i - offsets[..=i].windows(2).rev().take_while(|w| close(w)).count();
    let end = i + offsets[i..].windows(2).take_while(|w| close(w)).count();
    &offsets[start..=end]
}

/// Track nodes take the distance-weighted mean of the displacements of the
/// track nodes within `SMOOTHING` along the network (across switches too), so
/// a bundle widens gradually where tracks join or leave it; nodes off the
/// tracks keep their own displacement.
fn smooth_over_network(ways: &[(Vec<u64>, Vertical)], local: &HashMap<u64, Point>, raw: HashMap<u64, Point>) -> HashMap<u64, Point> {
    let mut links: HashMap<u64, Vec<(u64, f64)>> = HashMap::new();
    for (ids, _) in ways {
        for w in ids.windows(2) {
            let (Some(&a), Some(&b)) = (local.get(&w[0]), local.get(&w[1])) else { continue };
            let len = dot(sub(b, a), sub(b, a)).sqrt();
            links.entry(w[0]).or_default().push((w[1], len));
            links.entry(w[1]).or_default().push((w[0], len));
        }
    }
    let smoothed: Vec<(u64, Point)> = links.keys().map(|&id| {
        let (mut acc, mut weight) = ((0.0, 0.0), 0.0);
        for (other, d) in within(&links, id, SMOOTHING) {
            let w = 1.0 - d / SMOOTHING;
            let v = raw.get(&other).copied().unwrap_or_default();
            acc = (acc.0 + w * v.0, acc.1 + w * v.1);
            weight += w;
        }
        (id, (acc.0 / weight, acc.1 / weight))
    }).collect();
    let mut out = raw;
    out.extend(smoothed);
    out
}

/// Nodes reachable from `start` along `links` within `limit`, with their
/// network distance (Dijkstra).
fn within(links: &HashMap<u64, Vec<(u64, f64)>>, start: u64, limit: f64) -> HashMap<u64, f64> {
    let mut best: HashMap<u64, f64> = HashMap::from([(start, 0.0)]);
    let mut queue = BinaryHeap::from([Reverse((Distance(0.0), start))]);
    while let Some(Reverse((Distance(d), id))) = queue.pop() {
        if best.get(&id).is_some_and(|&b| d > b) { continue; }
        for &(next, len) in links.get(&id).into_iter().flatten() {
            let nd = d + len;
            if nd < limit && best.get(&next).is_none_or(|&b| nd < b) {
                best.insert(next, nd);
                queue.push(Reverse((Distance(nd), next)));
            }
        }
    }
    best
}

/// A distance ordered for the Dijkstra queue.
#[derive(Debug, Clone, Copy, PartialEq)]
struct Distance(f64);

impl Eq for Distance {}

impl PartialOrd for Distance {
    fn partial_cmp(&self, other: &Self) -> Option<std::cmp::Ordering> {
        Some(self.cmp(other))
    }
}

impl Ord for Distance {
    fn cmp(&self, other: &Self) -> std::cmp::Ordering {
        self.0.total_cmp(&other.0)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn bundle_is_the_run_of_close_tracks() {
        let offsets = [-20.0, -4.0, 0.0, 4.0, 11.0, 20.0];
        assert_eq!(bundle_around(&offsets, 0.0), &[-4.0, 0.0, 4.0]);
        assert_eq!(bundle_around(&offsets, 20.0), &[20.0]);
    }

    fn line(id: u64, nodes: &[u64], railway: &str) -> Value {
        serde_json::json!({"type": "way", "id": id, "nodes": nodes, "tags": {"railway": railway}})
    }

    fn node(id: u64, east: f64, north: f64) -> Value {
        serde_json::json!({"type": "node", "id": id, "lat": 50.0 + north / M_PER_DEG, "lon": 8.0 + east / (M_PER_DEG * 50f64.to_radians().cos())})
    }

    fn north_of(json: &str, id: u64) -> f64 {
        let v: Value = serde_json::from_str(json).expect("json");
        let n = v["elements"].as_array().expect("elements").iter().find(|e| e["id"] == id && e["type"] == "node").expect("node");
        (n["lat"].as_f64().expect("lat") - 50.0) * M_PER_DEG
    }

    #[test]
    fn double_track_spreads_about_its_centre_and_single_track_stays() {
        let types = vec!["rail".to_string()];
        let mut el: Vec<Value> = (0..=10u32).flat_map(|i| {
            let x = f64::from(i) * 50.0;
            [node(100 + u64::from(i), x, 0.0), node(200 + u64::from(i), x, 4.0), node(300 + u64::from(i), x, 100.0)]
        }).collect();
        el.push(node(400, 250.0, 2.0));
        el.push(line(1, &(100..=110).collect::<Vec<_>>(), "rail"));
        el.push(line(2, &(200..=210).collect::<Vec<_>>(), "rail"));
        el.push(line(3, &(300..=310).collect::<Vec<_>>(), "rail"));
        let json = serde_json::json!({"elements": el}).to_string();
        let out = widen_parallel_tracks(&json, &types, 1.25);
        let gap = north_of(&out, 205) - north_of(&out, 105);
        assert!((gap - 5.0).abs() < 0.01, "4 m double track becomes 5 m, got {gap}");
        assert!((north_of(&out, 400) - 2.0).abs() < 0.01, "a node on the centre line stays");
        assert!((north_of(&out, 305) - 100.0).abs() < 1e-6, "a lone track stays");
        assert!(matches!(widen_parallel_tracks(&json, &types, 1.0), Cow::Borrowed(_)));
    }
}
