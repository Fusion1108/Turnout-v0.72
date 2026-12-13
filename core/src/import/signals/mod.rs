//! Automatic placement of the game's built-in signals, laid out as in a
//! hand-signalled double-track station (fixture `sample_D_double`):
//! a starting signal at each platform end for trains leaving in either
//! direction, a home signal just before each facing switch, path signals at a
//! fixed spacing on long stretches, and on double track one-way signals past
//! the station's outermost switches so trains keep to their own track. Double
//! track gets one running direction per track; single track worked both ways
//! is signalled only at its passing points (see `single_track`).

mod single_track;

use std::collections::{HashMap, HashSet};

use crate::geo::mercator_to_latlon;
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
pub(super) const THROAT_REACH: f64 = 150.0;
/// A train waiting before a trailing switch stands where the joining track is
/// at least this far (center to center, m) from its own, clear of its trains.
pub(super) const FOULING_CLEARANCE: f64 = 3.5;
/// Step (m) of the search for that point, up to `THROAT_REACH` from the switch.
pub(super) const FOULING_STEP: f64 = 5.0;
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
/// Share of a route's length an OSM running direction must cover to set the
/// whole route's: a route joins ways, and a tagged station track must not
/// turn the single track it continues into one-way.
const PREFERRED_SHARE: f64 = 0.5;
/// Projections this close (m) to a route's end fall on the end itself.
const END_EPS: f64 = 1e-6;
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

    fn one_way(d: f64, dir: i8) -> Self {
        Self { d, dir, kind: Kind::OneWay, priority: 0 }
    }
}

/// A switch on a route: where it sits, the direction (+1/-1 along the route)
/// in which trains reach it from its common end and can take the branch, and
/// the route on its other side when that route was imported too.
#[derive(Debug, Clone, Copy)]
struct Switch {
    d: f64,
    facing: i8,
    other: Option<usize>,
}

/// The nearest parallel track of the same category beside a point of a route:
/// its route, the distance along it, and its side (+1 left of travel along
/// the route's node chain, -1 right).
#[derive(Debug, Clone, Copy)]
struct Neighbour {
    route: usize,
    along: f64,
    side: i8,
}

/// A point every `PARALLEL_SAMPLE_STEP` along a route and its neighbour there.
#[derive(Debug, Clone, Copy)]
struct Sample {
    d: f64,
    near: Option<Neighbour>,
}

/// Passing points of a two-way route, and its unclear zones.
type Zones = Vec<single_track::Zone>;

/// What the planner knows about every route before placing signals.
pub(super) struct Lines<'a> {
    net: &'a Network,
    samples: Vec<Vec<Sample>>,
    switches: HashMap<usize, Vec<Switch>>,
    /// Running directions of each route: +1, -1 along its node chain, or both.
    pub dirs: Vec<Vec<i8>>,
    /// Where one-way routes of a double line run alone, worked both ways.
    alone: HashMap<usize, Vec<single_track::Alone>>,
    left_hand: bool,
}

impl<'a> Lines<'a> {
    pub fn new(net: &'a Network, tracks: &[Track], offsets: &[usize], f: &Features, s: &StationImportSettings) -> Self {
        let samples: Vec<Vec<Sample>> = (0..net.routes.len()).map(|ri| samples(net, ri)).collect();
        let dirs = net.routes.iter().zip(&samples).map(|(route, smp)| directions(route, smp, f, s)).collect();
        let switches = switch_positions(net, tracks, offsets);
        let mut lines = Self { net, samples, switches, dirs, alone: HashMap::new(), left_hand: s.left_hand_traffic };
        lines.alone = (0..net.routes.len())
            .filter(|&ri| lines.dirs[ri].len() == 1)
            .map(|ri| (ri, single_track::alone_stretches(&lines, ri)))
            .filter(|(_, alone)| !alone.is_empty())
            .collect();
        lines
    }

    /// Running directions of each route from OSM tags alone, both where
    /// untagged: how the tracks of a single-track station are worked, whatever
    /// side of the main track a loop lies on.
    pub fn tagged_dirs(&self, f: &Features) -> Vec<Vec<i8>> {
        self.net.routes.iter().map(|route| preferred_direction(route, f).map_or_else(|| BOTH_DIRECTIONS.to_vec(), |dir| vec![dir])).collect()
    }

    fn switches(&self, ri: usize) -> &[Switch] {
        self.switches.get(&ri).map_or(&[][..], Vec::as_slice)
    }

    fn alone(&self, ri: usize) -> &[single_track::Alone] {
        self.alone.get(&ri).map_or(&[], Vec::as_slice)
    }
}

/// Signals for an import, with what was done on single track worked both ways.
#[derive(Debug, Default)]
pub(super) struct SignalPlan {
    pub signals: Vec<Signal>,
    /// Two-way routes signalled only at their passing points.
    pub protected_routes: usize,
    /// Stretches of two-way routes left with signals both ways, `(lat, lon)`
    /// of each, that could not be told to be a passing point or not.
    pub unresolved: Vec<(f64, f64)>,
}

/// Running directions of a route: +1, -1, or both.
fn directions(route: &RouteInfo, samples: &[Sample], f: &Features, s: &StationImportSettings) -> Vec<i8> {
    if let Some(dir) = preferred_direction(route, f) {
        return vec![dir];
    }
    match parallel_side(samples) {
        Some(side) => vec![keep_right(side, s.left_hand_traffic)],
        None => vec![1, -1],
    }
}

/// The running direction of a track whose neighbour lies on `side`: with
/// right-hand running the other track lies on the left of travel.
pub(super) fn keep_right(side: i8, left_hand: bool) -> i8 {
    if left_hand { -side } else { side }
}

/// The OSM running direction of route `ri` when it differs from the one the
/// traffic side setting gives its double track.
pub(super) fn direction_conflict(lines: &Lines, ri: usize, f: &Features) -> Option<i8> {
    let preferred = preferred_direction(&lines.net.routes[ri], f)?;
    let side = parallel_side(&lines.samples[ri])?;
    (keep_right(side, lines.left_hand) != preferred).then_some(preferred)
}

/// The running directions of route `ri` at `d` alone: the OSM running
/// direction of the way there, else the one its parallel track there gives
/// it, else, on an untagged way, the OSM direction of most of the route, or
/// both. A long route can be one track of a double line in one place and the
/// other track, or single track, elsewhere.
pub(super) fn local_directions(lines: &Lines, ri: usize, d: f64, f: &Features) -> Vec<i8> {
    let route = &lines.net.routes[ri];
    let tagged = tagged_at(route, d, f);
    if let Tagged::OneWay(dir) = tagged {
        return vec![dir];
    }
    if let Some(n) = neighbour_at(lines.net, ri, d) {
        return vec![beside(lines, ri, d, n, f)];
    }
    match (tagged, preferred_direction(route, f)) {
        (Tagged::Untagged, Some(dir)) => vec![dir],
        _ => BOTH_DIRECTIONS.to_vec(),
    }
}

/// The running direction of route `ri` at `d` beside its parallel track `n`:
/// against the OSM direction of that track there where it has one, as on a
/// double line where only one track is tagged, else keep right (or left).
fn beside(lines: &Lines, ri: usize, d: f64, n: Neighbour, f: &Features) -> i8 {
    let routes = &lines.net.routes;
    let Tagged::OneWay(other) = tagged_at(&routes[n.route], n.along, f) else { return keep_right(n.side, lines.left_hand) };
    let (h, oh) = (routes[ri].geom.heading_at(d), routes[n.route].geom.heading_at(n.along));
    if h.0 * oh.0 + h.1 * oh.1 > 0.0 { -other } else { other }
}

/// How OSM tags the running direction of a way.
enum Tagged {
    Untagged,
    BothWays,
    /// One way, +1/-1 along the route.
    OneWay(i8),
}

/// The OSM running direction of the way at `d` along a route.
fn tagged_at(route: &RouteInfo, d: f64, f: &Features) -> Tagged {
    let i = route.geom.cum.partition_point(|&c| c <= d).saturating_sub(1);
    let (Some(&a), Some(&b)) = (route.nodes.get(i), route.nodes.get(i + 1)) else { return Tagged::Untagged };
    if f.preferred_edges.contains(&(a, b)) {
        Tagged::OneWay(1)
    } else if f.preferred_edges.contains(&(b, a)) {
        Tagged::OneWay(-1)
    } else if f.two_way_edges.contains(&(a, b)) || f.two_way_edges.contains(&(b, a)) {
        Tagged::BothWays
    } else {
        Tagged::Untagged
    }
}

fn preferred_direction(route: &RouteInfo, f: &Features) -> Option<i8> {
    let (mut fwd, mut bwd) = (0.0, 0.0);
    for (w, c) in route.nodes.windows(2).zip(route.geom.cum.windows(2)) {
        let length = c[1] - c[0];
        if f.preferred_edges.contains(&(w[0], w[1])) { fwd += length; }
        if f.preferred_edges.contains(&(w[1], w[0])) { bwd += length; }
    }
    let covers = |tagged: f64| tagged >= route.geom.len() * PREFERRED_SHARE;
    if fwd > bwd && covers(fwd) {
        Some(1)
    } else if bwd > fwd && covers(bwd) {
        Some(-1)
    } else {
        None
    }
}

/// +1 when a parallel track of the same category runs on the route's left,
/// -1 when on its right, `None` for single track or tracks on both sides.
fn parallel_side(samples: &[Sample]) -> Option<i8> {
    let share = |side: i8| {
        let n = samples.iter().filter(|s| s.near.is_some_and(|n| n.side == side)).count();
        n as f64 / samples.len() as f64 >= PARALLEL_SHARE
    };
    match (share(1), share(-1)) {
        (true, false) => Some(1),
        (false, true) => Some(-1),
        _ => None,
    }
}

fn samples(net: &Network, ri: usize) -> Vec<Sample> {
    let len = net.routes[ri].geom.len();
    let n = (len / PARALLEL_SAMPLE_STEP).floor().max(1.0) as usize;
    (0..n).map(|i| {
        let d = (i as f64 + 0.5) * len / n as f64;
        Sample { d, near: neighbour_at(net, ri, d) }
    }).collect()
}

fn neighbour_at(net: &Network, ri: usize, d: f64) -> Option<Neighbour> {
    let route = &net.routes[ri];
    let p = route.geom.point_at(d);
    let h = route.geom.heading_at(d);
    let category = route.attrs_at(d).category;
    let pad = PARALLEL_MAX / route.geom.scale;
    net.grid.query((p.0 - pad, p.1 - pad, p.0 + pad, p.1 + pad)).into_iter()
        .filter(|(oi, _)| *oi != ri)
        .filter_map(|(oi, si)| {
            let other = &net.routes[oi];
            let proj = other.geom.project_seg(p, si);
            // A point past the other route's end is not beside it.
            let beside = proj.along > END_EPS && proj.along < other.geom.len() - END_EPS;
            let oh = other.geom.heading_at(proj.along);
            let aligned = (h.0 * oh.0 + h.1 * oh.1).abs() >= PARALLEL_ALIGNMENT;
            let ok = beside && aligned && (PARALLEL_MIN..=PARALLEL_MAX).contains(&proj.offset)
                && other.attrs_at(proj.along).category == category;
            ok.then(|| {
                let q = other.geom.point_at(proj.along);
                let cross = h.0 * (q.1 - p.1) - h.1 * (q.0 - p.0);
                let side = if cross > 0.0 { 1 } else { -1 };
                (proj.offset, Neighbour { route: oi, along: proj.along, side })
            })
        })
        .min_by(|a, b| a.0.total_cmp(&b.0))
        .map(|(_, n)| n)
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
        // The game measures `attached_to_t` along the parent's curve to its
        // next node, or from its previous one at the end of its chain.
        let tt = t.attached_to_t;
        let has_next = pk + 1 < kd.len();
        let d = if has_next { kd[pk] + tt * (kd[pk + 1] - kd[pk]) } else { kd[pk - 1] + tt * (kd[pk] - kd[pk - 1]) };
        // The attachment direction is taken along the parent's next segment,
        // or its previous one at the end of its chain.
        let branch_dir = t.attached_to_direction.map_or(1, |d| if d < 0 { -1 } else { 1 });
        let branch = locate.get(&t.node_id).copied();
        let facing = if has_next { branch_dir } else { -branch_dir };
        out.entry(pr).or_default().push(Switch { d, facing, other: branch.map(|(br, _)| br) });
        if let Some((br, bk)) = branch {
            // On the branch, trains only meet the switch's trailing side.
            let facing = if bk == 0 { 1 } else { -1 };
            out.entry(br).or_default().push(Switch { d: net.routes[br].knot_d[bk], facing, other: Some(pr) });
        }
    }
    out
}

/// Starting, home and one-way signals of a route, before the gaps are filled.
fn automatic_placements(lines: &Lines, ri: usize, platforms: &[&Stretch]) -> Vec<Placement> {
    let route = &lines.net.routes[ri];
    let (dirs, switches) = (&lines.dirs[ri], lines.switches(ri));
    let len = route.geom.len();
    let inside = |d: f64| d > ROUTE_END_MARGIN && d < len - ROUTE_END_MARGIN;
    let starting = platforms.iter().flat_map(|p| BOTH_DIRECTIONS.map(|dir| {
        let d = if dir > 0 { p.end + AFTER_PLATFORM } else { p.start - AFTER_PLATFORM };
        Placement::path(d, dir, 0)
    }));
    let home = dirs.iter().flat_map(|&dir| switches.iter().map(move |sw| {
        let gap = if sw.facing == dir { BEFORE_FACING_SWITCH } else { clear_of(lines, ri, sw, dir) };
        Placement::path(sw.d - f64::from(dir) * gap, dir, 1)
    })).filter(|c| !in_platform(platforms, c.d));
    let one_way = match dirs.as_slice() {
        [dir] => one_way_placements(platforms, switches, *dir),
        _ => Vec::new(),
    };
    let one_way = one_way.into_iter().filter(|c| !in_platform(platforms, c.d));
    dedupe(starting.chain(home).chain(one_way).filter(|c| inside(c.d)).collect())
}

fn in_platform(platforms: &[&Stretch], d: f64) -> bool {
    platforms.iter().any(|p| d > p.start - ROUTE_END_MARGIN && d < p.end + ROUTE_END_MARGIN)
}

/// How far before a trailing switch a train heading `dir` waits: the first
/// point from `BEFORE_TRAILING_SWITCH` on where the joining track is
/// `FOULING_CLEARANCE` away, so a train passing on it does not touch the
/// waiting one.
fn clear_of(lines: &Lines, ri: usize, sw: &Switch, dir: i8) -> f64 {
    let Some(other) = sw.other else { return BEFORE_TRAILING_SWITCH };
    let steps = ((THROAT_REACH - BEFORE_TRAILING_SWITCH) / FOULING_STEP) as usize;
    (0..=steps).map(|i| BEFORE_TRAILING_SWITCH + i as f64 * FOULING_STEP)
        .find(|&x| gap_to(lines.net, ri, sw.d - f64::from(dir) * x, other) >= FOULING_CLEARANCE)
        .unwrap_or(BEFORE_TRAILING_SWITCH)
}

/// Distance (m) from the point `d` along route `ri` to route `other`, or
/// infinity when it is more than `FOULING_CLEARANCE` away.
pub(super) fn gap_to(net: &Network, ri: usize, d: f64, other: usize) -> f64 {
    let route = &net.routes[ri];
    let p = route.geom.point_at(d);
    let pad = FOULING_CLEARANCE / route.geom.scale;
    net.grid.query((p.0 - pad, p.1 - pad, p.0 + pad, p.1 + pad)).into_iter()
        .filter(|(oi, _)| *oi == other)
        .map(|(oi, si)| net.routes[oi].geom.project_seg(p, si).offset)
        .fold(f64::INFINITY, f64::min)
}

/// One-way signals against the running direction `dir`, just past the
/// outermost switch of the throat at each end of each platform, so trains may
/// change tracks inside the station but never run the wrong way on the line.
fn one_way_placements(platforms: &[&Stretch], switches: &[Switch], dir: i8) -> Vec<Placement> {
    platforms.iter().flat_map(|p| BOTH_DIRECTIONS.map(|out| {
        let edge = if out > 0 { p.end } else { p.start };
        let d = throat_end(edge, out, switches) + f64::from(out) * PAST_THROAT;
        Placement::one_way(d, -dir)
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

/// A stretch `from..to` of a route signalled for trains heading `dir`.
#[derive(Debug, Clone, Copy)]
struct Span {
    from: f64,
    to: f64,
    dir: i8,
}

/// `placed` with evenly spaced path signals in each span's gaps longer than
/// `spacing` (none when signals follow OSM).
fn filled(mut placed: Vec<Placement>, spans: &[Span], spacing: Option<f64>, platforms: &[&Stretch]) -> Vec<Placement> {
    let Some(spacing) = spacing else { return placed };
    let fill: Vec<Placement> = spans.iter().flat_map(|span| fill_gaps(&placed, *span, spacing, platforms)).collect();
    placed.extend(fill);
    placed
}

fn fill_gaps(placed: &[Placement], span: Span, spacing: f64, platforms: &[&Stretch]) -> Vec<Placement> {
    let within = |d: f64| d > span.from && d < span.to;
    let mut marks: Vec<f64> = placed.iter()
        .filter(|p| p.dir == span.dir && p.kind == Kind::Path && within(p.d))
        .map(|p| p.d)
        .chain([span.from, span.to])
        .collect();
    marks.sort_by(f64::total_cmp);
    marks.windows(2).flat_map(|w| {
        let gap = w[1] - w[0];
        let n = (gap / spacing).ceil() as usize;
        (1..n).map(move |i| w[0] + gap * i as f64 / n as f64)
    })
    .filter(|&d| !in_platform(platforms, d))
    .map(|d| Placement::path(d, span.dir, 2))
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
    lines: &Lines,
    tracks: &mut [Track],
    offsets: &[usize],
    stretches: &[Stretch],
    f: &Features,
    s: &StationImportSettings,
) -> SignalPlan {
    let net = lines.net;
    let zones: Vec<Option<Zones>> = net.routes.iter().enumerate()
        .map(|(ri, route)| (signalled(route) && lines.dirs[ri].len() == 2).then(|| single_track::passing_points(lines, ri)))
        .collect();
    let mut loops = single_track::loops(&zones);
    loops.extend(lines.alone.iter().flat_map(|(&ri, alone)| alone.iter().flat_map(|a| &a.merges).map(move |m| (m.other, ri))));
    let mut plan = SignalPlan::default();
    for (ri, route) in net.routes.iter().enumerate() {
        if !signalled(route) { continue; }
        let placements = route_placements(lines, ri, zones[ri].as_ref(), &loops, stretches, f, s);
        if let Some(found) = &zones[ri] {
            let unclear: Vec<(f64, f64)> = found.iter().filter(|z| z.unclear).map(|z| route.geom.point_at((z.start + z.end) / 2.0)).collect();
            plan.protected_routes += usize::from(unclear.is_empty());
            plan.unresolved.extend(unclear.into_iter().map(|(x, y)| mercator_to_latlon(x, y)));
        }
        for p in placements {
            let id = SIGNAL_ID_BASE + plan.signals.len() as i64 + 1;
            let k = route.knot_segment(p.d);
            let (d0, d1) = (route.knot_d[k], route.knot_d[k + 1]);
            let t = if d1 > d0 { ((p.d - d0) / (d1 - d0)).clamp(0.0, 1.0) } else { 0.0 };
            let track = &mut tracks[offsets[ri] + k];
            track.signal_ids.get_or_insert_with(Vec::new).push(id);
            plan.signals.push(signal(id, track.node_id, t, p));
        }
    }
    plan
}

/// Routes shorter than `MIN_SIGNALLED_ROUTE` or without a curve get no signals.
fn signalled(route: &RouteInfo) -> bool {
    route.geom.len() >= MIN_SIGNALLED_ROUTE && route.knot_d.len() >= 2
}

/// Signal positions on one route. Two-way single track keeps signals only at
/// its passing points (`zones`), unless one of them is unclear; the loops of
/// those passing points are kept to their one direction.
fn route_placements(
    lines: &Lines,
    ri: usize,
    zones: Option<&Zones>,
    loops: &HashSet<(usize, usize)>,
    stretches: &[Stretch],
    f: &Features,
    s: &StationImportSettings,
) -> Vec<Placement> {
    let route = &lines.net.routes[ri];
    let len = route.geom.len();
    let platforms: Vec<&Stretch> = stretches.iter().filter(|p| p.route == ri).collect();
    let (base, spacing) = if s.follow_osm_signals {
        (osm_placements(route, f), None)
    } else {
        let category = route.attrs_at(len / 2.0).category;
        (automatic_placements(lines, ri, &platforms), Some(spacing(s, category)))
    };
    let whole: Vec<Span> = lines.dirs[ri].iter().map(|&dir| Span { from: 0.0, to: len, dir }).collect();
    match (zones, lines.dirs[ri].as_slice()) {
        (Some(zones), _) => {
            let spans: Vec<Span> = zones.iter().flat_map(single_track::Zone::spans).collect();
            filled(single_track::protect(base, zones), &spans, spacing, &platforms)
        }
        (None, &[dir]) => {
            let ends = single_track::loop_ends(lines, ri, dir, loops);
            let alone = lines.alone(ri);
            let placed = single_track::clear_alone(base.into_iter().chain(ends).collect(), alone, dir);
            filled(placed, &single_track::double_spans(len, dir, alone), spacing, &platforms)
        }
        _ => filled(base, &whole, spacing, &platforms),
    }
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
        ds.iter().map(|&d| Switch { d, facing: 1, other: None }).collect()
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
