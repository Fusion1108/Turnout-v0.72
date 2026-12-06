//! Automatic placement of the game's built-in signals, laid out as in a
//! hand-signalled double-track station (fixture `sample_D_double`):
//! a starting signal at each platform end for trains leaving in either
//! direction, a home signal just before each facing switch, path signals at a
//! fixed spacing on long stretches, and on double track one-way signals past
//! the station's outermost switches so trains keep to their own track. Double
//! track gets one running direction per track; single track is signalled both
//! ways.

use std::collections::HashMap;

use crate::types::{Signal, Track};

use super::catalog::Category;
use super::features::Features;
use super::network::{Network, RouteInfo};
use super::platforms::Stretch;
use super::settings::StationImportSettings;

pub(super) const SIGNAL_ID_BASE: i64 = 8 << 48;
/// `Signal::kind` of the game's path signal and one-way signal (from saved blueprints).
const PATH_SIGNAL: i32 = 4;
const ONE_WAY_SIGNAL: i32 = 0;
pub(super) const SIGNAL_LABEL: &str = "경로 신호(Path) + 일방통행 신호(One-way)";
/// Fields the game writes on a fresh signal.
const SIGNAL_KIND_ENUM: u8 = 1;
const ALERT_WAIT: i32 = 1800;
/// Side of the track the post stands on, as the game writes it for every
/// signal of the sample station.
const SIGNAL_SIDE: i32 = 1;
/// Placement distances (m).
const AFTER_PLATFORM: f64 = 0.5;
/// Before a switch that trains can take either way, as in the sample station.
const BEFORE_FACING_SWITCH: f64 = 2.5;
/// Before a switch where a branch joins.
const BEFORE_TRAILING_SWITCH: f64 = 30.0;
/// One-way signals stand this far past a station's outermost switch.
const PAST_THROAT: f64 = 5.0;
/// Switches this close to the previous one (or to the platform end) belong to
/// the station's throat (m).
const THROAT_REACH: f64 = 150.0;
const MIN_SIGNAL_GAP: f64 = 25.0;
const ROUTE_END_MARGIN: f64 = 2.0;
/// Routes shorter than this (crossovers, short links) get no signals (m).
const MIN_SIGNALLED_ROUTE: f64 = 80.0;
/// Parallel-track detection.
const PARALLEL_SAMPLE_STEP: f64 = 50.0;
const PARALLEL_MIN: f64 = 2.5;
/// Wide enough for OSM double track spread apart by the spacing factor.
const PARALLEL_MAX: f64 = 10.0;
const PARALLEL_ALIGNMENT: f64 = 0.95;
const PARALLEL_SHARE: f64 = 0.5;
const BOTH_DIRECTIONS: [i8; 2] = [1, -1];

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Kind {
    Path,
    OneWay,
}

/// A signal position along a route, read by trains moving in `dir` (+1 along
/// the route's node chain, -1 against it).
#[derive(Debug, Clone, Copy)]
struct Placement {
    d: f64,
    dir: i8,
    kind: Kind,
    priority: u8,
}

impl Placement {
    fn path(d: f64, dir: i8, priority: u8) -> Self {
        Self { d, dir, kind: Kind::Path, priority }
    }
}

/// A switch on a route: where it sits and the direction (+1/-1 along the
/// route) in which trains reach it from its common end and can take the branch.
#[derive(Debug, Clone, Copy)]
struct Switch {
    d: f64,
    facing: i8,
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
fn switch_positions(net: &Network, tracks: &[Track], offsets: &[usize]) -> HashMap<usize, Vec<Switch>> {
    let locate: HashMap<i64, (usize, usize)> = offsets.iter().enumerate().flat_map(|(ri, &base)| {
        (0..net.routes[ri].knot_d.len()).map(move |k| (base + k, (ri, k)))
    }).map(|(ti, rk)| (tracks[ti].node_id, rk)).collect();
    let mut out: HashMap<usize, Vec<Switch>> = HashMap::new();
    for t in tracks.iter().filter(|t| t.attached_to_id != 0) {
        let Some(&(pr, pk)) = locate.get(&t.attached_to_id) else { continue };
        let kd = &net.routes[pr].knot_d;
        let tt = t.attached_to_t;
        let has_next = pk + 1 < kd.len();
        let d = if has_next { kd[pk] + tt * (kd[pk + 1] - kd[pk]) } else { kd[pk - 1] + tt * (kd[pk] - kd[pk - 1]) };
        // The attachment direction is taken along the parent's next segment,
        // or its previous one at the end of its chain.
        let branch_dir = t.attached_to_direction.map_or(1, |d| if d < 0 { -1 } else { 1 });
        out.entry(pr).or_default().push(Switch { d, facing: if has_next { branch_dir } else { -branch_dir } });
        if let Some(&(br, bk)) = locate.get(&t.node_id) {
            // On the branch, trains only meet the switch's trailing side.
            let facing = if bk == 0 { 1 } else { -1 };
            out.entry(br).or_default().push(Switch { d: net.routes[br].knot_d[bk], facing });
        }
    }
    out
}

fn automatic_placements(
    route: &RouteInfo,
    dirs: &[i8],
    platforms: &[&Stretch],
    switches: &[Switch],
    spacing: f64,
) -> Vec<Placement> {
    let len = route.geom.len();
    let inside = |d: f64| d > ROUTE_END_MARGIN && d < len - ROUTE_END_MARGIN;
    let in_platform = |d: f64| platforms.iter().any(|p| d > p.start - ROUTE_END_MARGIN && d < p.end + ROUTE_END_MARGIN);
    let starting = platforms.iter().flat_map(|p| BOTH_DIRECTIONS.map(|dir| {
        let d = if dir > 0 { p.end + AFTER_PLATFORM } else { p.start - AFTER_PLATFORM };
        Placement::path(d, dir, 0)
    }));
    let home = dirs.iter().flat_map(|&dir| switches.iter().map(move |sw| {
        let gap = if sw.facing == dir { BEFORE_FACING_SWITCH } else { BEFORE_TRAILING_SWITCH };
        Placement::path(sw.d - f64::from(dir) * gap, dir, 1)
    })).filter(|c| !in_platform(c.d));
    let one_way = match dirs {
        [dir] => one_way_placements(platforms, switches, *dir),
        _ => Vec::new(),
    };
    let one_way = one_way.into_iter().filter(|c| !in_platform(c.d));
    let cands: Vec<Placement> = starting.chain(home).chain(one_way).filter(|c| inside(c.d)).collect();
    let mut placed = dedupe(cands);
    for &dir in dirs {
        let fill = fill_gaps(&placed, dir, len, spacing, &in_platform);
        placed.extend(fill);
    }
    placed
}

/// One-way signals against the running direction `dir`, just past the
/// outermost switch of the throat at each end of each platform, so trains may
/// change tracks inside the station but never run the wrong way on the line.
fn one_way_placements(platforms: &[&Stretch], switches: &[Switch], dir: i8) -> Vec<Placement> {
    platforms.iter().flat_map(|p| BOTH_DIRECTIONS.map(|out| {
        let edge = if out > 0 { p.end } else { p.start };
        let d = throat_end(edge, out, switches) + f64::from(out) * PAST_THROAT;
        Placement { d, dir: -dir, kind: Kind::OneWay, priority: 0 }
    })).collect()
}

/// Position of the last switch reached from `edge` going in `out`, stepping
/// from switch to switch while they lie within `THROAT_REACH` of each other.
fn throat_end(edge: f64, out: i8, switches: &[Switch]) -> f64 {
    let sign = f64::from(out);
    let mut ahead: Vec<f64> = switches.iter().map(|s| (s.d - edge) * sign).filter(|&x| x >= 0.0).collect();
    ahead.sort_by(f64::total_cmp);
    let reach = ahead.iter().try_fold(0.0, |last, &x| if x - last <= THROAT_REACH { Ok(x) } else { Err(last) });
    edge + sign * reach.unwrap_or_else(|last| last)
}

/// Keep the most important signal of each cluster per kind and direction.
fn dedupe(mut cands: Vec<Placement>) -> Vec<Placement> {
    cands.sort_by(|a, b| a.priority.cmp(&b.priority).then(a.d.total_cmp(&b.d)));
    let mut kept: Vec<Placement> = Vec::new();
    for c in cands {
        if !kept.iter().any(|k| k.dir == c.dir && k.kind == c.kind && (k.d - c.d).abs() < MIN_SIGNAL_GAP) {
            kept.push(c);
        }
    }
    kept
}

/// Evenly spaced path signals in gaps longer than `spacing`.
fn fill_gaps(placed: &[Placement], dir: i8, len: f64, spacing: f64, in_platform: &dyn Fn(f64) -> bool) -> Vec<Placement> {
    let mut marks: Vec<f64> = placed.iter().filter(|p| p.dir == dir && p.kind == Kind::Path).map(|p| p.d).collect();
    marks.push(0.0);
    marks.push(len);
    marks.sort_by(f64::total_cmp);
    marks.windows(2).flat_map(|w| {
        let gap = w[1] - w[0];
        let n = (gap / spacing).ceil() as usize;
        (1..n).map(move |i| w[0] + gap * i as f64 / n as f64)
    })
    .filter(|&d| !in_platform(d))
    .map(|d| Placement::path(d, dir, 2))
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
        let dirs: Vec<i8> = if sig.facing == 0 { BOTH_DIRECTIONS.to_vec() } else { vec![sig.facing * way_dir] };
        Some(dirs.into_iter().map(move |dir| Placement::path(d, dir, 0)))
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
            signals.push(signal(id, track.node_id, t, p));
        }
    }
    signals
}

fn spacing(s: &StationImportSettings, c: Category) -> f64 {
    s.signal_spacing(c).max(MIN_SIGNAL_GAP)
}

/// A fresh signal as the game writes it. The game's `dir_a` names the way the
/// signal faces, so it is read by trains moving the other way.
fn signal(id: i64, track_id: i64, t: f64, p: Placement) -> Signal {
    Signal {
        id,
        kind_enum: Some(SIGNAL_KIND_ENUM),
        name: Some(String::new()),
        kind: match p.kind { Kind::Path => PATH_SIGNAL, Kind::OneWay => ONE_WAY_SIGNAL },
        signal_textures_hash: Some(0),
        pos_track_id: track_id,
        pos_t: t,
        dir_a: Some(-p.dir),
        dir_b: Some(1),
        side: SIGNAL_SIDE,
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

#[cfg(test)]
mod tests {
    use super::*;

    fn switches(ds: &[f64]) -> Vec<Switch> {
        ds.iter().map(|&d| Switch { d, facing: 1 }).collect()
    }

    #[test]
    fn throat_ends_at_the_last_switch_within_reach() {
        // A scissors crossover 2–20 m past the platform end, as in the sample station.
        assert!((throat_end(1000.0, 1, &switches(&[1002.4, 1020.0, 1600.0])) - 1020.0).abs() < 1e-9);
        assert!((throat_end(1000.0, -1, &switches(&[997.6, 980.0, 400.0])) - 980.0).abs() < 1e-9);
        // No switch near the platform: the throat is the platform end itself.
        assert!((throat_end(1000.0, 1, &switches(&[1400.0, 900.0])) - 1000.0).abs() < 1e-9);
    }
}
