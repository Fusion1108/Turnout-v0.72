//! Stage 3: where a passing loop goes at a single-track station that has
//! none, and where a passing siding goes for each direction of a
//! double-track station that cannot overtake. Either runs beside the main
//! track as far as a train stopping there needs, bent along the real track,
//! and leaves and rejoins it by S-curves gentler than the template's
//! switches. A siding lies on the outer side of its main track, just past an
//! outer platform there (which then serves both, as an island) or else with a
//! new platform of its own. Nothing existing moves: the two switches are new
//! points on straight parts of the main track. Where the main track crosses
//! a bridge, the new track gets a bridge of its own beside it. A plan is
//! refused, with the reason, where other tracks or platforms leave no room.

use super::super::catalog::Category;
use super::super::features::Features;
use super::super::geometry::{bbox, dist, point_in_ring, point_polyline_dist, RouteGeom};
use super::super::network::{Network, PointAttrs, RouteInfo};
use super::super::platforms::{Source, Stretch};
use super::super::signals::keep_right;
use super::super::MIN_SEGMENT;
use super::graph::dot;
use super::{inside, lat_lon, Inputs};

/// Distance (m) of the loop from the main track: 2-Bypass's 2.5 m and 7.7 m tracks.
const LOOP_OFFSET: f64 = 5.2;
/// Length (m) of the S-curve between the main track and the loop. As in
/// 2-Bypass, the game draws it from the switch through one point on it, at
/// least half the offset aside, so no point lies within the game's overlap
/// distance (2 m) of the main track.
const TRANSITION: f64 = 150.0;
/// The S-curve's point lies halfway along it, but no farther (m) from the
/// switch: the import adds a point of its own on a longer first stretch,
/// close to the main track.
const CURVE_POINT_MAX: f64 = 90.0;
/// The straight part of the loop runs this much (m) past the stopping length at each end.
const STRAIGHT_PAD: f64 = 20.0;
/// Step (m) between the points of the new loop and platform.
const SAMPLE_STEP: f64 = 20.0;
/// A switch may move this far (m) outward to where the main track runs straightest.
const SWITCH_SLACK: f64 = 60.0;
const SWITCH_STEP: f64 = 5.0;
/// How straight the main track runs at a switch is read this far (m) to either side.
const STRAIGHT_REACH: f64 = 50.0;
/// The most the main track may turn (degrees) across `2 × STRAIGHT_REACH`
/// at a new switch (a radius of about 950 m, as wide as the template's
/// switch curve). Whether its speed holds is checked on the built tracks.
const MAX_BEND_DEG: f64 = 6.0;
/// A new switch keeps this far (m), where it can, from a point where the
/// main track bends by more than `NODE_TURN_DEG`: the game draws the track
/// as a curve through its points, and a new point close to a bend sharpens
/// it.
const NODE_GAP: f64 = 20.0;
const NODE_TURN_DEG: f64 = 0.5;
/// The main track's curves are compared this far (m) past the switches.
const CORRIDOR_PAD: f64 = 100.0;
/// Junctions already on the main track keep this far (m) from the new
/// switches; one between them leads to a track the new one must clear.
const JUNCTION_CLEAR: f64 = 30.0;
/// The other main track of a double-track line runs within this far (m),
/// and so does a station's platform beside the main track.
const OTHER_MAIN_REACH: f64 = 15.0;
/// Other tracks at ground level keep this far (m) from the loop's centre line.
const TRACK_CLEAR: f64 = 4.0;
/// From a track's centre line to its platform's edge (m), and the new platform's width.
const PLATFORM_GAP: f64 = 1.7;
const PLATFORM_WIDTH: f64 = 3.0;
/// Width (m) taken for a platform OSM draws only by its edge: a wide side platform.
const EDGE_PLATFORM_WIDTH: f64 = 5.0;
/// A point of the new track closer than this (m) to where a bridge starts or
/// ends gives way to a point there.
const BRIDGE_END_GAP: f64 = 5.0;
/// Platforms keep this far (m) from the loop's centre line, and tracks from the new platform.
const PLATFORM_CLEAR: f64 = 1.5;
/// 2-Bypass's switch curve: its loop moves this far (m) aside over this
/// length (m), with a tightest radius of this (m) measured as the import does.
const TEMPLATE_RISE: f64 = 4.7;
const TEMPLATE_RUN: f64 = 99.0;
const TEMPLATE_RADIUS: f64 = 1040.0;
/// Tight radius of the S-curve (m), for the report: the template's, as a
/// curve of the same shape tightens with its rise over the square of its run.
pub(super) const LOOP_RADIUS: f64 = TEMPLATE_RADIUS * (TRANSITION / TEMPLATE_RUN) * (TRANSITION / TEMPLATE_RUN) * TEMPLATE_RISE / LOOP_OFFSET;
const _: () = assert!(LOOP_RADIUS > TEMPLATE_RADIUS);

/// Points in Mercator.
pub(super) type Line = Vec<(f64, f64)>;

pub(super) const NO_ROOM_TRACKS: &str = "공간 부족 (다른 선로)";
pub(super) const NO_ROOM_PLATFORMS: &str = "공간 부족 (기존 승강장)";
const NO_SWITCH_PLACE: &str = "본선 급곡선 구간이라 분기 자리 없음";
const NEAR_JUNCTION: &str = "기존 분기와 겹침";
const UNDERGROUND: &str = "터널·지하 구간";
const PLATFORM_RAISED: &str = "새 승강장 자리가 다리 위";
const AT_EDGE: &str = "지도 경계에 걸림";
const SEVERAL_TRACKS: &str = "승강장 선로가 둘 이상 — 이 단계에서 만들지 않음";

/// A new switch: a point added between two consecutive OSM nodes of the main track.
#[derive(Debug, Clone, Copy)]
pub(super) struct Switch {
    /// The OSM nodes it lies between, in the main track's order.
    pub edge: (u64, u64),
    /// Distance along the main track (m), ordering switches on one edge.
    pub d: f64,
    pub at: (f64, f64),
}

/// A passing loop and its platform, ready to be added to the OSM data.
#[derive(Debug, Clone)]
pub(super) struct Plan {
    pub station: String,
    /// `(lat, lon)` of the station, to find it again once built.
    pub at: (f64, f64),
    /// For a passing siding at a double-track station, where the trains it
    /// serves head; none for a passing loop.
    pub toward: Option<String>,
    pub switches: [Switch; 2],
    /// Points of the loop between the switches.
    pub track: Line,
    /// For each stretch of the loop from switch to switch through `track`,
    /// the layer of the bridge it crosses beside the main track's, if any.
    pub bridges: Vec<Option<i32>>,
    /// The ground it takes, S-curves included.
    pub path: Line,
    /// Closed outline of the new platform, none where it shares the
    /// station's platform beside it.
    pub platform: Option<Line>,
    /// Trains run on the loop the way the main track's points are ordered.
    pub forward: bool,
    /// Box (Mercator) the new loop and platform take, with room around.
    pub bounds: (f64, f64, f64, f64),
    /// The main track from before the first switch to past the second,
    /// where its speed must hold.
    pub main: Line,
    /// Mercator distances shrink by this to ground there.
    pub scale: f64,
}

impl Plan {
    /// The plans take some of the same ground.
    pub fn overlaps(&self, other: &Self) -> bool {
        let (a, b) = (self.bounds, other.bounds);
        let boxes = a.0 < b.2 && b.0 < a.2 && a.1 < b.3 && b.1 < a.3;
        let near = |x: &Plan, y: &Plan| x.ground().any(|line| line.iter().any(|&p| y.ground().any(|other| point_polyline_dist(p, other) * x.scale < TRACK_CLEAR)));
        boxes && (near(self, other) || near(other, self))
    }

    /// The lines of ground the new track and platform take.
    fn ground(&self) -> impl Iterator<Item = &[(f64, f64)]> {
        std::iter::once(self.path.as_slice()).chain(self.platform.as_deref())
    }
}

/// The plan for a passing loop beside the through platforms of station
/// `name` at `centre`, or why there is none.
pub(super) fn plan_loop(inputs: &Inputs, name: &str, centre: (f64, f64), through: &[&Stretch]) -> Result<Plan, String> {
    let ri = through[0].route;
    if through.iter().any(|p| p.route != ri) {
        return Err(SEVERAL_TRACKS.into());
    }
    let extent = through.iter().fold((f64::INFINITY, f64::NEG_INFINITY), |(a, b), p| (a.min(p.start), b.max(p.end)));
    let site = Site { inputs, name, centre, main: ri, extent, toward: None };
    let left = inputs.extras.settings.left_hand_traffic;
    let mut reasons: Vec<String> = Vec::new();
    for side in sides(inputs, &inputs.net.routes[ri], through) {
        match site.plan(Beside { side, offset: LOOP_OFFSET, new_platform: true, forward: keep_right(-side, left) == 1 }) {
            Ok(plan) => return Ok(plan),
            Err(reason) if !reasons.contains(&reason) => reasons.push(reason),
            Err(_) => {}
        }
    }
    Err(reasons.join(" / "))
}

/// The plan for a passing siding at double-track station `name` for trains
/// stopping at `stop` on their way `dir` along its track towards `toward`.
/// The siding runs on the far side of the main track from the other one,
/// past the station's platform there, which then serves both tracks; where
/// none lies there, it gets a platform of its own.
pub(super) fn plan_siding(inputs: &Inputs, name: &str, centre: (f64, f64), toward: &str, stop: &Stretch, dir: i8, platforms: &[&Stretch]) -> Result<Plan, String> {
    let main = &inputs.net.routes[stop.route];
    let middle = (stop.start + stop.end) / 2.0;
    let outer = -inner_side(inputs.net, stop.route, middle).unwrap_or_else(|| keep_right(dir, inputs.extras.settings.left_hand_traffic));
    let beyond = platform_beyond(inputs, main, outer, platforms);
    let (offset, new_platform, extent) = match beyond {
        Some(Beyond { edge, span: (a, b) }) => (edge + PLATFORM_GAP, false, (stop.start.min(a), stop.end.max(b))),
        None => (LOOP_OFFSET, true, (stop.start, stop.end)),
    };
    let site = Site { inputs, name, centre, main: stop.route, extent, toward: Some(toward.to_string()) };
    site.plan(Beside { side: outer, offset, new_platform, forward: dir == 1 })
}

/// Where on the main track a new track goes, for which station.
struct Site<'a> {
    inputs: &'a Inputs<'a>,
    name: &'a str,
    centre: (f64, f64),
    main: usize,
    /// Distances (m) along the main track the stopping place must cover.
    extent: (f64, f64),
    toward: Option<String>,
}

/// How a new track runs beside the main track.
#[derive(Debug, Clone, Copy)]
struct Beside {
    side: i8,
    /// Distance (m) from the main track.
    offset: f64,
    /// It gets a platform of its own, else shares the one it runs past.
    new_platform: bool,
    /// Trains run on it the way the main track's points are ordered.
    forward: bool,
}

impl Site<'_> {
    /// The new track `how` beside the main track, if there is room.
    fn plan(&self, how: Beside) -> Result<Plan, String> {
        let main = &self.inputs.net.routes[self.main];
        let geom = &main.geom;
        let s = &self.inputs.extras.settings;
        let (start, end) = self.extent;
        let middle = (start + end) / 2.0;
        let half = ((end - start) / 2.0).max(s.rail_platform_length_m / 2.0 + s.stop_margin_m) + STRAIGHT_PAD;
        let run = transition(how.offset);
        let switches = [
            switch_near(main, middle - half - run, -1.0).ok_or(NO_SWITCH_PLACE)?,
            switch_near(main, middle + half + run, 1.0).ok_or(NO_SWITCH_PLACE)?,
        ];
        let (s0, s1) = (switches[0].d, switches[1].d);
        if main.junctions.iter().any(|&j| switches.iter().any(|sw| (j - sw.d).abs() < JUNCTION_CLEAR)) {
            return Err(NEAR_JUNCTION.into());
        }
        if !along(s0, s1).all(|d| buildable(main, d)) {
            return Err(UNDERGROUND.into());
        }
        let length = s.rail_platform_length_m / 2.0;
        if how.new_platform && along(middle - length, middle + length).any(|d| bridge(main, d).is_some()) {
            return Err(PLATFORM_RAISED.into());
        }
        let offset = |d: f64| how.offset * ease((d - s0) / run) * ease((s1 - d) / run);
        let place = |d: f64| beside(geom, d, how.side, offset(d));
        let inner = || along(s0, s1).filter(|&d| d > s0 && d < s1);
        let path: Line = inner().map(place).collect();
        // Other tracks and platforms may pass under the new track's bridges.
        let on_ground: Line = inner().filter(|&d| bridge(main, d).is_none()).map(place).collect();
        // A point on each S-curve keeps the straight line the import sees
        // from the switch on the main track's side of it.
        let into = (run / 2.0).min(CURVE_POINT_MAX);
        let ends = bridge_ends(main, s0, s1);
        let spots = with_ends(std::iter::once(s0 + into).chain(along(s0 + run, s1 - run)).chain([s1 - into]), &ends);
        let track: Line = spots.iter().map(|&d| place(d)).collect();
        let bridges = std::iter::once(s0).chain(spots).chain([s1]).collect::<Vec<f64>>()
            .windows(2).map(|w| bridge(main, (w[0] + w[1]) / 2.0)).collect();
        let platform = how.new_platform.then(|| {
            let edge = |gap: f64| along(middle - length, middle + length).map(move |d| beside(geom, d, how.side, how.offset + gap));
            let mut ring: Line = edge(PLATFORM_GAP).collect();
            ring.extend(edge(PLATFORM_GAP + PLATFORM_WIDTH).collect::<Line>().into_iter().rev());
            ring.push(ring[0]);
            ring
        });
        let ring = platform.as_deref().unwrap_or_default();
        if !path.iter().chain(ring).all(|&p| inside(self.inputs.extras.area, p)) {
            return Err(AT_EDGE.into());
        }
        let net = self.inputs.net;
        if !clear_of_tracks(net, Some(self.main), &on_ground, TRACK_CLEAR, geom.scale) || !clear_of_tracks(net, None, ring, PLATFORM_CLEAR, geom.scale) {
            return Err(NO_ROOM_TRACKS.into());
        }
        if !clear_of_platforms(self.inputs.features, &on_ground, ring, geom.scale) {
            return Err(NO_ROOM_PLATFORMS.into());
        }
        let corridor = along(s0 - CORRIDOR_PAD, s1 + CORRIDOR_PAD).map(|d| geom.point_at(d)).collect();
        Ok(Plan {
            station: self.name.to_string(),
            at: lat_lon(self.centre),
            toward: self.toward.clone(),
            switches,
            bounds: bbox(path.iter().chain(ring).copied(), TRACK_CLEAR / geom.scale),
            track,
            bridges,
            path,
            platform,
            forward: how.forward,
            main: corridor,
            scale: geom.scale,
        })
    }
}

/// Length (m) of the S-curve to a track `offset` (m) aside: as long as the
/// curve stays as wide as `LOOP_RADIUS`.
fn transition(offset: f64) -> f64 {
    TRANSITION * (offset / LOOP_OFFSET).max(1.0).sqrt()
}

/// The side (±1, as `beside` takes it) of route `ri` at `d` where the
/// nearest other ground-level rail track runs alongside, if one does.
fn inner_side(net: &Network, ri: usize, d: f64) -> Option<i8> {
    let geom = &net.routes[ri].geom;
    let p = geom.point_at(d);
    let pad = OTHER_MAIN_REACH / geom.scale;
    net.grid.query((p.0 - pad, p.1 - pad, p.0 + pad, p.1 + pad)).into_iter()
        .filter(|&(oi, _)| oi != ri)
        .map(|(oi, seg)| (oi, net.routes[oi].geom.project_seg(p, seg)))
        .filter(|(oi, proj)| proj.offset < OTHER_MAIN_REACH && at_ground(&net.routes[*oi], proj.along))
        .min_by(|a, b| a.1.offset.total_cmp(&b.1.offset))
        .map(|(oi, proj)| side_of(geom, d, net.routes[oi].geom.point_at(proj.along)))
}

/// The side (±1) of the route at `d` that point `q` lies on.
fn side_of(geom: &RouteGeom, d: f64, q: (f64, f64)) -> i8 {
    let (p, h) = (geom.point_at(d), geom.heading_at(d));
    if h.0 * (q.1 - p.1) - h.1 * (q.0 - p.0) > 0.0 { 1 } else { -1 }
}

/// A station's platform beside the main track on one side.
#[derive(Debug, Clone, Copy)]
struct Beyond {
    /// How far (m) its far edge lies from the track.
    edge: f64,
    /// The distances (m) along the track it covers.
    span: (f64, f64),
}

/// The station's platform beside the main track on `side`, if any. A
/// platform known only by its edge is taken as wide as a wide side platform.
fn platform_beyond(inputs: &Inputs, main: &RouteInfo, side: i8, platforms: &[&Stretch]) -> Option<Beyond> {
    let geom = &main.geom;
    let place = |q: (f64, f64)| geom.project_range(q, 0, geom.pts.len()).map(|p| (p.along, f64::from(side_of(geom, p.along, q) * side) * p.offset));
    let mut found: Option<Beyond> = None;
    for p in platforms {
        let (pts, width): (Vec<(f64, f64)>, f64) = match p.source {
            Source::Platform(i) => {
                let f = &inputs.features.platforms[i];
                (f.parts.iter().flatten().copied().collect(), if f.is_area { 0.0 } else { PLATFORM_WIDTH / 2.0 })
            }
            Source::Edge(i) => (inputs.features.edges[i].line.clone(), EDGE_PLATFORM_WIDTH),
            Source::Stop(_) => continue,
        };
        let placed: Vec<(f64, f64)> = pts.into_iter().filter_map(place).collect();
        let mean = placed.iter().map(|q| q.1).sum::<f64>() / placed.len().max(1) as f64;
        if mean <= 0.0 || mean > OTHER_MAIN_REACH { continue; }
        let edge = placed.iter().map(|q| q.1).fold(0.0, f64::max) + width;
        let span = placed.iter().fold((f64::INFINITY, f64::NEG_INFINITY), |(a, b), q| (a.min(q.0), b.max(q.0)));
        found = Some(found.map_or(Beyond { edge, span }, |f| Beyond { edge: f.edge.max(edge), span: (f.span.0.min(span.0), f.span.1.max(span.1)) }));
    }
    found
}

/// Distances from `a` to `b`, `SAMPLE_STEP` apart, both ends included.
fn along(a: f64, b: f64) -> impl Iterator<Item = f64> {
    let n = ((b - a) / SAMPLE_STEP).ceil().max(1.0) as usize;
    (0..=n).map(move |k| a + (b - a) * k as f64 / n as f64)
}

/// Smooth step from 0 to 1 over `u` in 0..1: two parabolas, flat at both
/// ends, so the loop leaves the main track along it.
fn ease(u: f64) -> f64 {
    let u = u.clamp(0.0, 1.0);
    if u < 0.5 { 2.0 * u * u } else { 1.0 - 2.0 * (1.0 - u) * (1.0 - u) }
}

/// The point `offset` (m) to `side` of the route at `d`.
fn beside(geom: &RouteGeom, d: f64, side: i8, offset: f64) -> (f64, f64) {
    let (p, h) = (geom.point_at(d), geom.heading_at(d));
    let k = f64::from(side) * offset / geom.scale;
    (p.0 - h.1 * k, p.1 + h.0 * k)
}

/// Where from `desired` outward (`out` = ±1 along the route) a switch fits
/// on the main track's line, choosing away from its bends where the track
/// runs straightest.
fn switch_near(main: &RouteInfo, desired: f64, out: f64) -> Option<Switch> {
    let steps = (SWITCH_SLACK / SWITCH_STEP) as usize;
    (0..=steps).map(|k| desired + out * SWITCH_STEP * k as f64)
        .filter_map(|d| switch_at(main, d))
        // Off bends, then the straightest, nearest `desired` among equals.
        .min_by(|a, b| b.0.0.cmp(&a.0.0).then(b.0.1.total_cmp(&a.0.1)))
        .map(|(_, sw)| sw)
}

/// A switch at `d`, whether it keeps clear of the main track's bends, and
/// how straight (cosine of the turn) the main track runs there.
fn switch_at(main: &RouteInfo, d: f64) -> Option<((bool, f64), Switch)> {
    let geom = &main.geom;
    if d - STRAIGHT_REACH <= 0.0 || d + STRAIGHT_REACH >= geom.len() { return None; }
    let straightness = dot(geom.heading_at(d - STRAIGHT_REACH), geom.heading_at(d + STRAIGHT_REACH));
    let i = geom.cum.partition_point(|&c| c <= d).checked_sub(1)?;
    let (&a, &b) = (main.nodes.get(i)?, main.nodes.get(i + 1)?);
    let room = d - geom.cum[i] >= MIN_SEGMENT && geom.cum[i + 1] - d >= MIN_SEGMENT;
    let real = a < super::synthesis::FIRST_ID && b < super::synthesis::FIRST_ID;
    let off_bends = [i, i + 1].iter().all(|&k| (d - geom.cum[k]).abs() >= NODE_GAP || !bends(geom, k));
    (straightness >= MAX_BEND_DEG.to_radians().cos() && room && real).then(|| ((off_bends, straightness), Switch { edge: (a, b), d, at: geom.point_at(d) }))
}

/// The route turns by more than `NODE_TURN_DEG` at its point `k`.
fn bends(geom: &RouteGeom, k: usize) -> bool {
    let (Some(&a), Some(&b), Some(&c)) = (k.checked_sub(1).and_then(|j| geom.pts.get(j)), geom.pts.get(k), geom.pts.get(k + 1)) else { return false };
    let unit = |p: (f64, f64), q: (f64, f64)| { let l = dist(p, q).max(f64::EPSILON); ((q.0 - p.0) / l, (q.1 - p.1) / l) };
    dot(unit(a, b), unit(b, c)) < NODE_TURN_DEG.to_radians().cos()
}

fn at_ground(route: &RouteInfo, d: f64) -> bool {
    let attrs = route.attrs_at(d);
    attrs.vertical.class == 0 && attrs.category == Category::Rail
}

/// A new track may run beside the route at `d`: it is a railway on the
/// ground or on a bridge.
fn buildable(route: &RouteInfo, d: f64) -> bool {
    let attrs = route.attrs_at(d);
    attrs.vertical.class >= 0 && attrs.category == Category::Rail
}

/// The layer of the bridge the route crosses at `d`, if it does.
fn bridge(route: &RouteInfo, d: f64) -> Option<i32> {
    raised(route.attrs_at(d))
}

/// The layer of the bridge a stretch of track with `attrs` lies on, if any.
fn raised(attrs: &PointAttrs) -> Option<i32> {
    (attrs.vertical.class > 0).then(|| attrs.vertical.value.unwrap_or(1))
}

/// Distances (m) between `a` and `b` where the route goes onto or off a bridge.
fn bridge_ends(route: &RouteInfo, a: f64, b: f64) -> Vec<f64> {
    let cum = &route.geom.cum;
    route.attrs.windows(2).enumerate()
        .filter(|(_, w)| raised(&w[0]) != raised(&w[1]))
        .filter_map(|(i, _)| cum.get(i + 1).copied())
        .filter(|&d| d > a && d < b)
        .collect()
}

/// The distances `spots` with `ends` among them, dropping the spots too close to an end.
fn with_ends(spots: impl Iterator<Item = f64>, ends: &[f64]) -> Vec<f64> {
    let mut all: Vec<f64> = spots.filter(|&d| ends.iter().all(|&e| (d - e).abs() >= BRIDGE_END_GAP)).chain(ends.iter().copied()).collect();
    all.sort_by(f64::total_cmp);
    all
}

/// Sides to try: away from the station's own platform first.
fn sides(inputs: &Inputs, main: &RouteInfo, through: &[&Stretch]) -> [i8; 2] {
    let outline: Vec<(f64, f64)> = through.iter().filter_map(|p| match p.source {
        Source::Platform(i) => Some(&inputs.features.platforms[i]),
        _ => None,
    }).flat_map(|f| f.parts.iter().flatten().copied()).collect();
    if outline.is_empty() { return [1, -1]; }
    let n = outline.len() as f64;
    let c = (outline.iter().map(|p| p.0).sum::<f64>() / n, outline.iter().map(|p| p.1).sum::<f64>() / n);
    let d = main.geom.project_range(c, 0, main.geom.pts.len()).map_or(0.0, |p| p.along);
    let platform_side = side_of(&main.geom, d, c);
    [-platform_side, platform_side]
}

/// No ground-level track but `skip` comes within `clear` (m) of the points,
/// where Mercator distances shrink by `scale` to ground.
fn clear_of_tracks(net: &Network, skip: Option<usize>, pts: &[(f64, f64)], clear: f64, scale: f64) -> bool {
    pts.iter().all(|&p| {
        let pad = clear / scale;
        net.grid.query((p.0 - pad, p.1 - pad, p.0 + pad, p.1 + pad)).into_iter().all(|(oi, seg)| {
            let route = &net.routes[oi];
            let proj = route.geom.project_seg(p, seg);
            Some(oi) == skip || proj.offset >= clear || route.attrs_at(proj.along).vertical.class != 0
        })
    })
}

/// No platform at ground level touches the new loop or overlaps the new platform.
fn clear_of_platforms(features: &Features, track: &[(f64, f64)], platform: &[(f64, f64)], scale: f64) -> bool {
    let area = bbox(track.iter().chain(platform).copied(), TRACK_CLEAR / scale);
    let near = |part: &[(f64, f64)]| part.iter().any(|q| q.0 > area.0 && q.0 < area.2 && q.1 > area.1 && q.1 < area.3);
    features.platforms.iter()
        .filter(|f| f.vertical.is_none_or(|v| v.class == 0))
        .flat_map(|f| f.parts.iter().map(move |part| (f.is_area, part)))
        .filter(|(_, part)| near(part))
        .all(|(is_area, part)| {
            let touches = track.iter().any(|&p| (is_area && point_in_ring(p, part)) || point_polyline_dist(p, part) * scale < PLATFORM_CLEAR);
            let overlaps = part.iter().any(|&q| point_in_ring(q, platform))
                || (is_area && platform.iter().any(|&p| point_in_ring(p, part)));
            !touches && !overlaps
        })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_s_curve_is_flat_at_both_ends_and_symmetric() {
        assert_eq!(ease(0.0), 0.0);
        assert_eq!(ease(1.0), 1.0);
        assert!((ease(0.5) - 0.5).abs() < 1e-12);
        assert!((ease(0.25) + ease(0.75) - 1.0).abs() < 1e-12);
        assert!(ease(0.01) < 0.001);
    }

    #[test]
    fn samples_cover_both_ends() {
        let d: Vec<f64> = along(0.0, 50.0).collect();
        assert_eq!(d.first(), Some(&0.0));
        assert_eq!(d.last(), Some(&50.0));
        assert!(d.windows(2).all(|w| w[1] - w[0] <= SAMPLE_STEP));
    }
}
