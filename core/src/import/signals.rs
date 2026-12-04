//! Automatic placement of the game's built-in path signals: just past each
//! platform end in the running direction, ahead of switches and merges, and
//! at a fixed spacing on long stretches. Double track gets one running
//! direction per track; single track is signalled both ways.

use std::collections::HashMap;

use crate::types::{Signal, Track};

use super::catalog::Category;
use super::features::Features;
use super::network::{Network, RouteInfo};
use super::platforms::Stretch;
use super::settings::StationImportSettings;

pub(super) const SIGNAL_ID_BASE: i64 = 8 << 48;
/// `Signal::kind` of the game's path signal (from a saved blueprint).
const PATH_SIGNAL: i32 = 4;
pub(super) const PATH_SIGNAL_LABEL: &str = "Path signal (경로 신호)";
/// Fields the game writes on a fresh signal.
const SIGNAL_KIND_ENUM: u8 = 1;
const ALERT_WAIT: i32 = 1800;
/// Placement distances (m).
const AFTER_PLATFORM: f64 = 8.0;
const BEFORE_SWITCH: f64 = 30.0;
const MIN_SIGNAL_GAP: f64 = 25.0;
const ROUTE_END_MARGIN: f64 = 2.0;
/// Routes shorter than this (crossovers, short links) get no signals (m).
const MIN_SIGNALLED_ROUTE: f64 = 80.0;
/// Parallel-track detection.
const PARALLEL_SAMPLE_STEP: f64 = 50.0;
const PARALLEL_MIN: f64 = 2.5;
const PARALLEL_MAX: f64 = 8.0;
const PARALLEL_ALIGNMENT: f64 = 0.95;
const PARALLEL_SHARE: f64 = 0.5;

/// A signal position along a route, facing trains moving in `dir` (+1 along
/// the route's node chain, -1 against it).
#[derive(Debug, Clone, Copy)]
struct Placement {
    d: f64,
    dir: i8,
    priority: u8,
}

/// Running directions of a route: +1, -1, or both.
fn directions(net: &Network, ri: usize, f: &Features, s: &StationImportSettings) -> Vec<i8> {
    let route = &net.routes[ri];
    if let Some(dir) = preferred_direction(route, f) {
        return vec![dir];
    }
    match parallel_side(net, ri) {
        Some(side) => {
            // Right-hand running: the other track lies on the left of travel.
            let keep_right = if s.left_hand_traffic { -side } else { side };
            vec![keep_right]
        }
        None => vec![1, -1],
    }
}

fn preferred_direction(route: &RouteInfo, f: &Features) -> Option<i8> {
    let (mut fwd, mut bwd) = (0usize, 0usize);
    for w in route.nodes.windows(2) {
        if f.preferred_edges.contains(&(w[0], w[1])) { fwd += 1; }
        if f.preferred_edges.contains(&(w[1], w[0])) { bwd += 1; }
    }
    match fwd.cmp(&bwd) {
        std::cmp::Ordering::Greater => Some(1),
        std::cmp::Ordering::Less => Some(-1),
        std::cmp::Ordering::Equal => None,
    }
}

/// +1 when a parallel track of the same category runs on the route's left,
/// -1 when on its right, `None` for single track or tracks on both sides.
fn parallel_side(net: &Network, ri: usize) -> Option<i8> {
    let route = &net.routes[ri];
    let len = route.geom.len();
    let samples = (len / PARALLEL_SAMPLE_STEP).floor().max(1.0) as usize;
    let (mut left, mut right) = (0usize, 0usize);
    for i in 0..samples {
        let d = (i as f64 + 0.5) * len / samples as f64;
        let p = route.geom.point_at(d);
        let h = route.geom.heading_at(d);
        let category = route.attrs_at(d).category;
        let pad = PARALLEL_MAX / route.geom.scale;
        let side = net.grid.query((p.0 - pad, p.1 - pad, p.0 + pad, p.1 + pad)).into_iter()
            .filter(|(oi, _)| *oi != ri)
            .filter_map(|(oi, si)| {
                let other = &net.routes[oi];
                let proj = other.geom.project_seg(p, si);
                let oh = other.geom.heading_at(proj.along);
                let aligned = (h.0 * oh.0 + h.1 * oh.1).abs() >= PARALLEL_ALIGNMENT;
                let ok = aligned && (PARALLEL_MIN..=PARALLEL_MAX).contains(&proj.offset)
                    && other.attrs_at(proj.along).category == category;
                ok.then(|| {
                    let q = other.geom.point_at(proj.along);
                    let cross = h.0 * (q.1 - p.1) - h.1 * (q.0 - p.0);
                    (proj.offset, cross.signum())
                })
            })
            .min_by(|a, b| a.0.total_cmp(&b.0))
            .map(|(_, side)| side);
        match side {
            Some(s) if s > 0.0 => left += 1,
            Some(_) => right += 1,
            None => {}
        }
    }
    let share = |n: usize| n as f64 / samples as f64;
    match (share(left) >= PARALLEL_SHARE, share(right) >= PARALLEL_SHARE) {
        (true, false) => Some(1),
        (false, true) => Some(-1),
        _ => None,
    }
}

/// Where switches sit along each route, from the branch attachments.
fn switch_positions(net: &Network, tracks: &[Track], offsets: &[usize]) -> HashMap<usize, Vec<f64>> {
    let locate: HashMap<i64, (usize, usize)> = offsets.iter().enumerate().flat_map(|(ri, &base)| {
        (0..net.routes[ri].knot_d.len()).map(move |k| (base + k, (ri, k)))
    }).map(|(ti, rk)| (tracks[ti].node_id, rk)).collect();
    let mut out: HashMap<usize, Vec<f64>> = HashMap::new();
    for t in tracks.iter().filter(|t| t.attached_to_id != 0) {
        let Some(&(pr, pk)) = locate.get(&t.attached_to_id) else { continue };
        let kd = &net.routes[pr].knot_d;
        let tt = t.attached_to_t;
        let d = if pk + 1 < kd.len() { kd[pk] + tt * (kd[pk + 1] - kd[pk]) } else { kd[pk - 1] + tt * (kd[pk] - kd[pk - 1]) };
        out.entry(pr).or_default().push(d);
        if let Some(&(br, bk)) = locate.get(&t.node_id) {
            out.entry(br).or_default().push(net.routes[br].knot_d[bk]);
        }
    }
    out
}

fn automatic_placements(
    route: &RouteInfo,
    dirs: &[i8],
    platforms: &[&Stretch],
    switches: &[f64],
    spacing: f64,
) -> Vec<Placement> {
    let len = route.geom.len();
    let mut cands = Vec::new();
    for &dir in dirs {
        let sign = f64::from(dir);
        for p in platforms {
            let d = if dir > 0 { p.end + AFTER_PLATFORM } else { p.start - AFTER_PLATFORM };
            cands.push(Placement { d, dir, priority: 0 });
        }
        for &sw in switches {
            cands.push(Placement { d: sw - sign * BEFORE_SWITCH, dir, priority: 1 });
        }
    }
    let inside = |d: f64| d > ROUTE_END_MARGIN && d < len - ROUTE_END_MARGIN;
    let in_platform = |d: f64| platforms.iter().any(|p| d > p.start - ROUTE_END_MARGIN && d < p.end + ROUTE_END_MARGIN);
    cands.retain(|c| inside(c.d) && (c.priority == 0 || !in_platform(c.d)));
    let mut placed = dedupe(cands);
    for &dir in dirs {
        let fill = fill_gaps(&placed, dir, len, spacing, &in_platform);
        placed.extend(fill);
    }
    placed
}

/// Keep the most important signal of each cluster per direction.
fn dedupe(mut cands: Vec<Placement>) -> Vec<Placement> {
    cands.sort_by(|a, b| a.priority.cmp(&b.priority).then(a.d.total_cmp(&b.d)));
    let mut kept: Vec<Placement> = Vec::new();
    for c in cands {
        if !kept.iter().any(|k| k.dir == c.dir && (k.d - c.d).abs() < MIN_SIGNAL_GAP) {
            kept.push(c);
        }
    }
    kept
}

/// Evenly spaced signals in gaps longer than `spacing`.
fn fill_gaps(placed: &[Placement], dir: i8, len: f64, spacing: f64, in_platform: &dyn Fn(f64) -> bool) -> Vec<Placement> {
    let mut marks: Vec<f64> = placed.iter().filter(|p| p.dir == dir).map(|p| p.d).collect();
    marks.push(0.0);
    marks.push(len);
    marks.sort_by(f64::total_cmp);
    marks.windows(2).flat_map(|w| {
        let gap = w[1] - w[0];
        let n = (gap / spacing).ceil() as usize;
        (1..n).map(move |i| w[0] + gap * i as f64 / n as f64)
    })
    .filter(|&d| !in_platform(d))
    .map(|d| Placement { d, dir, priority: 2 })
    .collect()
}

/// OSM `railway=signal` positions on a route, facing as mapped.
fn osm_placements(route: &RouteInfo, f: &Features) -> Vec<Placement> {
    let index: HashMap<u64, usize> = route.nodes.iter().enumerate().map(|(i, &n)| (n, i)).collect();
    f.signals.iter().filter_map(|sig| {
        let &i = index.get(&sig.node)?;
        let along_route = sig.way_next.is_some_and(|n| route.nodes.get(i + 1) == Some(&n));
        let way_dir: i8 = if along_route || sig.way_next.is_none() { 1 } else { -1 };
        let d = route.geom.cum[i];
        let dirs: Vec<i8> = if sig.facing == 0 { vec![1, -1] } else { vec![sig.facing * way_dir] };
        Some(dirs.into_iter().map(move |dir| Placement { d, dir, priority: 0 }))
    }).flatten().collect()
}

/// Place signals on every route and attach them to their track nodes.
pub(super) fn place_signals(
    net: &Network,
    tracks: &mut [Track],
    offsets: &[usize],
    stretches: &[Stretch],
    f: &Features,
    s: &StationImportSettings,
) -> Vec<Signal> {
    let switches = switch_positions(net, tracks, offsets);
    let mut signals = Vec::new();
    for (ri, route) in net.routes.iter().enumerate() {
        if route.geom.len() < MIN_SIGNALLED_ROUTE || route.knot_d.len() < 2 { continue; }
        let placements = if s.follow_osm_signals {
            osm_placements(route, f)
        } else {
            let platforms: Vec<&Stretch> = stretches.iter().filter(|p| p.route == ri).collect();
            let category = route.attrs_at(route.geom.len() / 2.0).category;
            let dirs = directions(net, ri, f, s);
            let sw = switches.get(&ri).map_or(&[][..], Vec::as_slice);
            automatic_placements(route, &dirs, &platforms, sw, spacing(s, category))
        };
        for p in placements {
            let id = SIGNAL_ID_BASE + signals.len() as i64 + 1;
            let k = route.knot_segment(p.d);
            let (d0, d1) = (route.knot_d[k], route.knot_d[k + 1]);
            let t = if d1 > d0 { ((p.d - d0) / (d1 - d0)).clamp(0.0, 1.0) } else { 0.0 };
            let track = &mut tracks[offsets[ri] + k];
            track.signal_ids.get_or_insert_with(Vec::new).push(id);
            signals.push(path_signal(id, track.node_id, t, p.dir));
        }
    }
    signals
}

fn spacing(s: &StationImportSettings, c: Category) -> f64 {
    s.signal_spacing(c).max(MIN_SIGNAL_GAP)
}

fn path_signal(id: i64, track_id: i64, t: f64, dir: i8) -> Signal {
    Signal {
        id,
        kind_enum: Some(SIGNAL_KIND_ENUM),
        name: Some(String::new()),
        kind: PATH_SIGNAL,
        signal_textures_hash: Some(0),
        pos_track_id: track_id,
        pos_t: t,
        dir_a: Some(dir),
        dir_b: Some(1),
        side: i32::from(dir),
        size: Some(0),
        rotate: Some(0),
        custom_alert_wait: Some(0),
        alert_wait: Some(ALERT_WAIT),
        match_block_facing: Some(1),
        check_beyond_stops: Some(1),
        filter: Some(0),
        filter_exception_tags: Some(Vec::new()),
        scripts: Some(0),
    }
}
