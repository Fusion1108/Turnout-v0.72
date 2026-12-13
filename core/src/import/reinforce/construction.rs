//! Stage 3, first part: where a passing loop goes at a single-track station
//! that has none. The loop runs beside the main track as far as a train
//! stopping there needs, bent along the real track, and leaves and rejoins it
//! by S-curves gentler than the template's switches. Nothing existing moves:
//! the two switches are new points on straight parts of the main track. A
//! plan is refused, with the reason, where the room is not there: other
//! tracks, platforms, roads and water, or no data on roads and water.

use super::super::catalog::Category;
use super::super::features::{Features, Obstacle, ObstacleKind};
use super::super::geometry::{bbox, dist, lerp, point_in_ring, point_polyline_dist, point_segment_dist, segment_dist, segment_intersection, RouteGeom};
use super::super::network::{Network, RouteInfo};
use super::super::platforms::{Source, Stretch};
use super::super::signals::keep_right;
use super::super::MIN_SEGMENT;
use super::graph::dot;
use super::{inside, lat_lon, Inputs};

/// Distance (m) of the loop from the main track: 2-Bypass's 2.5 m and 7.7 m tracks.
const LOOP_OFFSET: f64 = 5.2;
/// Length (m) of the S-curve between the main track and the loop. As in
/// 2-Bypass, the loop has no point on it: the game draws it from the switch
/// to the loop's first point, and no point lies within the game's overlap
/// distance (2 m) of the main track.
const TRANSITION: f64 = 150.0;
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
/// at a new switch (a radius of about 1900 m). Whether its speed holds is
/// checked on the built tracks.
const MAX_BEND_DEG: f64 = 3.0;
/// The main track's curves are compared this far (m) past the switches.
const CORRIDOR_PAD: f64 = 100.0;
/// Junctions already on the main track keep this far (m) from the new switches.
const JUNCTION_CLEAR: f64 = 30.0;
/// Other tracks at ground level keep this far (m) from the loop's centre line.
const TRACK_CLEAR: f64 = 4.0;
/// From a track's centre line to its platform's edge (m), and the new platform's width.
const PLATFORM_GAP: f64 = 1.7;
const PLATFORM_WIDTH: f64 = 3.0;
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
/// How far (m) the centre lines of roads and of waterways or shores keep from the new track's.
const ROAD_CLEAR: f64 = 6.0;
const WATER_CLEAR: f64 = 3.0;
/// A road or waterway the main track crosses may cross the loop this near (m)
/// that crossing, as the level crossing or culvert is lengthened; the
/// switches keep this far from it.
const CROSSING_REACH: f64 = 20.0;
/// A road or waterway ending this near (m) the main track meets it: OSM
/// splits a way at a level crossing.
const MEETING_SLACK: f64 = 1.0;

/// Points in Mercator.
pub(super) type Line = Vec<(f64, f64)>;

pub(super) const NO_ROOM_TRACKS: &str = "공간 부족 (다른 선로)";
pub(super) const NO_ROOM_PLATFORMS: &str = "공간 부족 (기존 승강장)";
const NO_SWITCH_PLACE: &str = "본선 급곡선 구간이라 분기 자리 없음";
const NEAR_JUNCTION: &str = "기존 분기와 겹침";
const NOT_AT_GROUND: &str = "다리·터널 구간 (구조물 폭이 넓다고 가정하지 않음)";
const AT_EDGE: &str = "지도 경계에 걸림";
const SEVERAL_TRACKS: &str = "승강장 선로가 둘 이상 — 이 단계에서 만들지 않음";
const SWITCH_AT_CROSSING: &str = "분기가 건널목·물길에 걸림";
const NO_OBSTACLE_DATA: &str = "도로·물 자료 없음 (없는 자료를 빈 땅으로 보지 않음)";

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
    pub switches: [Switch; 2],
    /// Points of the loop between the switches.
    pub track: Line,
    /// Roads and waterways the loop crosses beside the main track's crossing.
    pub crossings: usize,
    /// Closed outline of the new platform.
    pub platform: Line,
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
        a.0 < b.2 && b.0 < a.2 && a.1 < b.3 && b.1 < a.3
    }
}

/// The plan for a passing loop beside the through platforms of station
/// `name` at `centre`, or why there is none.
pub(super) fn plan_loop(inputs: &Inputs, name: &str, centre: (f64, f64), through: &[&Stretch]) -> Result<Plan, String> {
    let ri = through[0].route;
    if through.iter().any(|p| p.route != ri) {
        return Err(SEVERAL_TRACKS.into());
    }
    let main = &inputs.net.routes[ri];
    let s = &inputs.extras.settings;
    let (start, end) = through.iter().fold((f64::INFINITY, f64::NEG_INFINITY), |(a, b), p| (a.min(p.start), b.max(p.end)));
    let middle = (start + end) / 2.0;
    let half = ((end - start) / 2.0).max(s.rail_platform_length_m / 2.0 + s.stop_margin_m) + STRAIGHT_PAD;
    let switches = [
        switch_near(main, middle - half - TRANSITION, -1.0).ok_or(NO_SWITCH_PLACE)?,
        switch_near(main, middle + half + TRANSITION, 1.0).ok_or(NO_SWITCH_PLACE)?,
    ];
    let span = (switches[0].d, switches[1].d);
    if main.junctions.iter().any(|&j| j > span.0 - JUNCTION_CLEAR && j < span.1 + JUNCTION_CLEAR) {
        return Err(NEAR_JUNCTION.into());
    }
    if !along(span.0, span.1).all(|d| at_ground(main, d)) {
        return Err(NOT_AT_GROUND.into());
    }
    let corridor: Line = along(span.0 - CORRIDOR_PAD, span.1 + CORRIDOR_PAD).map(|d| main.geom.point_at(d)).collect();
    let layout = Layout { inputs, main: ri, span, middle, corridor: &corridor, switches: &switches };
    let mut reasons: Vec<String> = Vec::new();
    for side in sides(inputs, main, through) {
        match layout.lay(side) {
            Ok(laid) => {
                let bounds = bbox(laid.path.iter().chain(&laid.platform).copied(), TRACK_CLEAR / main.geom.scale);
                let forward = keep_right(-side, s.left_hand_traffic) == 1;
                let Laid { track, platform, crossings, .. } = laid;
                return Ok(Plan { station: name.to_string(), at: lat_lon(centre), switches, track, crossings, platform, forward, bounds, main: corridor, scale: main.geom.scale });
            }
            Err(reason) if !reasons.contains(&reason) => reasons.push(reason),
            Err(_) => {}
        }
    }
    Err(reasons.join(" / "))
}

/// A loop laid beside the main track.
struct Laid {
    /// Its points.
    track: Line,
    /// The ground it takes, S-curves included.
    path: Line,
    platform: Line,
    crossings: usize,
}

/// The new loop's place beside one main track.
struct Layout<'a> {
    inputs: &'a Inputs<'a>,
    main: usize,
    /// Distances (m) of the two switches along the main track.
    span: (f64, f64),
    /// Middle (m) of the stopping place along the main track.
    middle: f64,
    /// The main track around the switches.
    corridor: &'a [(f64, f64)],
    switches: &'a [Switch; 2],
}

impl Layout<'_> {
    /// The loop and platform on `side` of the main track, if there is room.
    fn lay(&self, side: i8) -> Result<Laid, String> {
        let geom = &self.inputs.net.routes[self.main].geom;
        let (s0, s1) = self.span;
        let offset = |d: f64| LOOP_OFFSET * ease((d - s0) / TRANSITION) * ease((s1 - d) / TRANSITION);
        let path: Line = along(s0, s1).filter(|&d| d > s0 && d < s1).map(|d| beside(geom, d, side, offset(d))).collect();
        let track: Line = along(s0 + TRANSITION, s1 - TRANSITION).map(|d| beside(geom, d, side, LOOP_OFFSET)).collect();
        let half = self.inputs.extras.settings.rail_platform_length_m / 2.0;
        let edge = |gap: f64| along(self.middle - half, self.middle + half).map(move |d| beside(geom, d, side, LOOP_OFFSET + gap));
        let mut platform: Vec<(f64, f64)> = edge(PLATFORM_GAP).collect();
        let outer: Vec<(f64, f64)> = edge(PLATFORM_GAP + PLATFORM_WIDTH).collect();
        platform.extend(outer.into_iter().rev());
        platform.push(platform[0]);
        if !path.iter().chain(&platform).all(|&p| inside(self.inputs.extras.area, p)) {
            return Err(AT_EDGE.into());
        }
        let net = self.inputs.net;
        if !clear_of_tracks(net, Some(self.main), &path, TRACK_CLEAR, geom.scale) || !clear_of_tracks(net, None, &platform, PLATFORM_CLEAR, geom.scale) {
            return Err(NO_ROOM_TRACKS.into());
        }
        if !clear_of_platforms(self.inputs.features, &path, &platform, geom.scale) {
            return Err(NO_ROOM_PLATFORMS.into());
        }
        if !self.inputs.extras.reinforce.is_some_and(|r| r.roads_and_water) {
            return Err(NO_OBSTACLE_DATA.into());
        }
        let crossings = self.crossings(&path, &platform, geom.scale)?;
        Ok(Laid { track, path, platform, crossings })
    }

    /// At how many places the loop crosses roads and waterways where the
    /// main track crosses them too, or what it runs into.
    fn crossings(&self, path: &[(f64, f64)], platform: &[(f64, f64)], scale: f64) -> Result<usize, String> {
        let area = bbox(path.iter().chain(platform).copied(), CROSSING_REACH / scale);
        let near = |&(a, b): &Segment| a.0.max(b.0) > area.0 && a.0.min(b.0) < area.2 && a.1.max(b.1) > area.1 && a.1.min(b.1) < area.3;
        self.inputs.features.obstacles.iter()
            .map(|o| (o, segments(&o.line).filter(near).collect::<Vec<_>>()))
            .filter(|(_, segs)| !segs.is_empty())
            .map(|(o, segs)| self.meets(o, &segs, path, platform, scale))
            .try_fold(Vec::new(), |mut places: Line, met| {
                let reach = CROSSING_REACH / scale;
                for x in met? {
                    if !places.iter().any(|&p| dist(p, x) < reach) { places.push(x); }
                }
                Ok(places)
            })
            .map(|places| places.len())
    }

    /// Where the main track crosses the segments `segs` of a road or
    /// waterway that the loop crosses there too, or what it runs into.
    fn meets(&self, o: &Obstacle, segs: &[Segment], path: &[(f64, f64)], platform: &[(f64, f64)], scale: f64) -> Result<Line, String> {
        let (clear, kind) = match o.kind {
            ObstacleKind::Road => (ROAD_CLEAR / scale, "도로"),
            ObstacleKind::Water => (WATER_CLEAR / scale, "물·수로"),
        };
        let blocked = || format!("공간 부족 ({kind} {})", o.what);
        let on_platform = segs.iter().any(|&(a, b)| point_in_ring(a, platform) || segments(platform).any(|(c, d)| segment_dist(a, b, c, d) < clear / 2.0));
        if on_platform { return Err(format!("새 승강장 자리에 {kind} {}", o.what)); }
        let hits: Vec<Segment> = segs.iter().flat_map(|&(a, b)| segments(path).filter(move |&(c, d)| segment_dist(a, b, c, d) < clear)).collect();
        if hits.is_empty() { return Ok(Vec::new()); }
        let slack = MEETING_SLACK / scale;
        let level: Vec<(f64, f64)> = segs.iter()
            .flat_map(|&(a, b)| segments(self.corridor).filter_map(move |(c, d)| meeting((a, b), (c, d), slack)))
            .collect();
        let reach = CROSSING_REACH / scale;
        if level.iter().any(|&x| self.switches.iter().any(|sw| dist(x, sw.at) < reach)) {
            return Err(SWITCH_AT_CROSSING.into());
        }
        if !hits.iter().all(|&(c, d)| level.iter().any(|&x| point_segment_dist(x, c, d) <= reach)) {
            return Err(blocked());
        }
        Ok(level)
    }
}

/// Two points in Mercator.
type Segment = ((f64, f64), (f64, f64));

/// Where segment `o` crosses segment `m`, or ends within `slack` of it.
fn meeting((a, b): Segment, (c, d): Segment, slack: f64) -> Option<(f64, f64)> {
    segment_intersection(a, b, c, d).map(|(t, _)| lerp(a, b, t))
        .or_else(|| [a, b].into_iter().find(|&p| point_segment_dist(p, c, d) < slack))
}

/// The segments of a line.
fn segments(line: &[(f64, f64)]) -> impl Iterator<Item = Segment> + '_ {
    line.windows(2).map(|w| (w[0], w[1]))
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
/// on the main track's line, choosing where the track runs straightest.
fn switch_near(main: &RouteInfo, desired: f64, out: f64) -> Option<Switch> {
    let steps = (SWITCH_SLACK / SWITCH_STEP) as usize;
    (0..=steps).map(|k| desired + out * SWITCH_STEP * k as f64)
        .filter_map(|d| switch_at(main, d))
        // The straightest, nearest `desired` among equals.
        .min_by(|a, b| b.0.total_cmp(&a.0))
        .map(|(_, sw)| sw)
}

/// A switch at `d`, and how straight (cosine of the turn) the main track runs there.
fn switch_at(main: &RouteInfo, d: f64) -> Option<(f64, Switch)> {
    let geom = &main.geom;
    if d - STRAIGHT_REACH <= 0.0 || d + STRAIGHT_REACH >= geom.len() { return None; }
    let straightness = dot(geom.heading_at(d - STRAIGHT_REACH), geom.heading_at(d + STRAIGHT_REACH));
    let i = geom.cum.partition_point(|&c| c <= d).checked_sub(1)?;
    let (&a, &b) = (main.nodes.get(i)?, main.nodes.get(i + 1)?);
    let room = d - geom.cum[i] >= MIN_SEGMENT && geom.cum[i + 1] - d >= MIN_SEGMENT;
    let real = a < super::synthesis::FIRST_ID && b < super::synthesis::FIRST_ID;
    (straightness >= MAX_BEND_DEG.to_radians().cos() && room && real).then(|| (straightness, Switch { edge: (a, b), d, at: geom.point_at(d) }))
}

fn at_ground(route: &RouteInfo, d: f64) -> bool {
    let attrs = route.attrs_at(d);
    attrs.vertical.class == 0 && attrs.category == Category::Rail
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
    let (p, h) = (main.geom.point_at(d), main.geom.heading_at(d));
    let platform_side = if h.0 * (c.1 - p.1) - h.1 * (c.0 - p.0) > 0.0 { 1 } else { -1 };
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
