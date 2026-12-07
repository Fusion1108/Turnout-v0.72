//! Platform stretches on the imported tracks, found (in priority order) from
//! platform areas/lines, their `ref` against `railway:track_ref`, platform
//! edges, and finally stop positions with a length.

use std::collections::HashMap;

use super::catalog::{Category, Vertical};
use super::features::{Features, Modes};
use super::geometry::{bbox, point_in_ring, point_polyline_dist, Projection};
use super::network::{Network, RouteInfo, CUT_SNAP};
use super::settings::{PlatformLengths, StationImportSettings};

/// Reach from a platform area's outline to the centre of a track it serves (m).
const AREA_REACH: f64 = 6.0;
/// Reach from a platform drawn as a line, which is often its centre line (m).
const LINE_REACH: f64 = 8.0;
/// Reach from a platform edge line to its track's centre (m).
const EDGE_REACH: f64 = 4.0;
/// Reach from a stop point beside the track (m).
const STOP_REACH: f64 = 15.0;
/// Tracks this much farther than the nearest one still share a stop point (m).
const STOP_TIE: f64 = 1.5;
/// A stop node this close to a track lies on it (m).
const ON_TRACK: f64 = 0.5;
/// Sampling step along tracks (m).
const SAMPLE_STEP: f64 = 2.0;
/// Gaps up to this long inside a platform stretch are bridged (m).
const RUN_GAP: f64 = 8.0;
/// Shorter stretches are dropped (m).
const MIN_PLATFORM: f64 = 10.0;
/// Overlap share above which two stretches on one side are the same platform face.
const SAME_FACE_OVERLAP: f64 = 0.5;
/// A stop is skipped when a platform already lies within this distance (m).
const STOP_COVERED: f64 = 50.0;
/// Half the gap left around a switch that splits a platform (m).
const SWITCH_HALF_GAP: f64 = 3.0;
/// A track must run along at least this share of a platform's length; tracks
/// that only touch it (crossing lines, other levels' tracks) are not served.
const MIN_COVER: f64 = 0.5;
/// Pieces of a platform split at a switch shorter than this share are dropped:
/// they are stubs past a crossover at the platform's end.
const MIN_PIECE_SHARE: f64 = 0.3;
/// Level classes tried for an untagged feature, preferred first on a tie.
const LEVEL_CLASSES: [i8; 3] = [0, -1, 1];

/// Where a platform stretch came from.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Source {
    Platform(usize),
    Edge(usize),
    Stop(usize),
}

/// How the stretch's extent was decided (the report's methods 1–4).
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub(super) enum Method {
    Outline = 1,
    TrackRef = 2,
    Edge = 3,
    StopLength = 4,
}

#[derive(Debug, Clone)]
pub(super) struct Stretch {
    pub route: usize,
    pub start: f64,
    pub end: f64,
    pub source: Source,
    pub method: Method,
    pub category: Category,
    /// A stop-based stretch fell back to the per-category default length.
    pub default_length: bool,
}

/// A candidate run of a track along a platform.
struct Run {
    route: usize,
    start: f64,
    end: f64,
    offset: f64,
    side: f64,
    /// Extent of the run projected on the platform's main axis (Mercator).
    span: (f64, f64),
}

pub(super) fn find_stretches(net: &Network, f: &Features, s: &StationImportSettings) -> Vec<Stretch> {
    let mut out = Vec::new();
    for (pi, p) in f.platforms.iter().enumerate() {
        let reach = if p.is_area { AREA_REACH } else { LINE_REACH };
        let dist = |q: (f64, f64), scale: f64| platform_distance(q, &p.parts, p.is_area) * scale;
        let pts: Vec<(f64, f64)> = p.parts.iter().flatten().copied().collect();
        let vertical = p.vertical.unwrap_or_else(|| infer_vertical(net, &pts, reach));
        let runs = runs_near(net, &pts, reach, vertical, &p.modes, &dist);
        let (runs, by_ref) = filter_by_ref(net, runs, &p.refs);
        let method = if by_ref { Method::TrackRef } else { Method::Outline };
        for run in one_track_per_face(runs) {
            push_unique(&mut out, stretch(net, &run, Source::Platform(pi), method));
        }
    }
    for (ei, e) in f.edges.iter().enumerate() {
        let dist = |q: (f64, f64), scale: f64| point_polyline_dist(q, &e.line) * scale;
        let vertical = e.vertical.unwrap_or_else(|| infer_vertical(net, &e.line, EDGE_REACH));
        let runs = runs_near(net, &e.line, EDGE_REACH, vertical, &Modes::default(), &dist);
        let (runs, _) = filter_by_ref(net, runs, &e.refs);
        if let Some(run) = runs.into_iter().min_by(|a, b| a.offset.total_cmp(&b.offset)) {
            push_unique(&mut out, stretch(net, &run, Source::Edge(ei), Method::Edge));
        }
    }
    add_stop_stretches(net, f, s, &mut out);
    let stretches = split_at_switches(net, out);
    let sized = match s.platform_lengths {
        PlatformLengths::Uniform => uniform_lengths(net, &stretches, s),
        PlatformLengths::Mapped => stretches,
    };
    drop_overlaps(sized)
}

/// One platform per piece of track: where stretches on a route still overlap
/// once their lengths are set (a mapped platform and a stop on the same
/// track), the game would count the shared part once, so keep only the one
/// found the surest way.
fn drop_overlaps(mut stretches: Vec<Stretch>) -> Vec<Stretch> {
    stretches.sort_by_key(|s| s.method);
    let mut kept: Vec<Stretch> = Vec::with_capacity(stretches.len());
    for s in stretches {
        let shared = |k: &Stretch| s.end.min(k.end) - s.start.max(k.start);
        if !kept.iter().any(|k| k.route == s.route && shared(k) > CUT_SNAP) {
            kept.push(s);
        }
    }
    kept
}

fn stretch(net: &Network, run: &Run, source: Source, method: Method) -> Stretch {
    let category = net.routes[run.route].attrs_at((run.start + run.end) / 2.0).category;
    Stretch { route: run.route, start: run.start, end: run.end, source, method, category, default_length: false }
}

/// Keep a stretch unless one on the same route already covers most of it.
fn push_unique(out: &mut Vec<Stretch>, s: Stretch) {
    let covered = out.iter().any(|o| o.route == s.route && overlap(o.start, o.end, s.start, s.end) > SAME_FACE_OVERLAP);
    if !covered { out.push(s); }
}

fn overlap(a0: f64, a1: f64, b0: f64, b1: f64) -> f64 {
    let shared = (a1.min(b1) - a0.max(b0)).max(0.0);
    shared / (b1 - b0).min(a1 - a0).max(1e-9)
}

fn platform_distance(q: (f64, f64), parts: &[Vec<(f64, f64)>], is_area: bool) -> f64 {
    if is_area && parts.iter().any(|ring| point_in_ring(q, ring)) {
        return 0.0;
    }
    parts.iter().map(|line| point_polyline_dist(q, line)).fold(f64::MAX, f64::min)
}

/// Runs of tracks within `reach` of a feature, at a compatible level and mode.
fn runs_near(
    net: &Network,
    pts: &[(f64, f64)],
    reach: f64,
    vertical: Vertical,
    modes: &Modes,
    dist: &dyn Fn((f64, f64), f64) -> f64,
) -> Vec<Run> {
    if pts.is_empty() { return Vec::new(); }
    let scale = net.routes.first().map_or(1.0, |r| r.geom.scale);
    let pad = reach / scale;
    let axis = principal_axis(pts);
    let centre = super::features::centroid(pts);
    let along_axis = |p: (f64, f64)| (p.0 - centre.0) * axis.0 + (p.1 - centre.1) * axis.1;
    let (lo, hi) = pts.iter().map(|&p| along_axis(p)).fold((f64::MAX, f64::MIN), |(lo, hi), a| (lo.min(a), hi.max(a)));
    let min_span = MIN_COVER * (hi - lo);
    let mut segs_by_route: HashMap<usize, (usize, usize)> = HashMap::new();
    for (ri, si) in net.grid.query(bbox(pts.iter().copied(), pad)) {
        let e = segs_by_route.entry(ri).or_insert((si, si));
        e.0 = e.0.min(si);
        e.1 = e.1.max(si);
    }
    let mut routes: Vec<_> = segs_by_route.into_iter().collect();
    routes.sort_unstable_by_key(|(ri, _)| *ri);
    routes.into_iter().flat_map(|(ri, (s0, s1))| {
        let route = &net.routes[ri];
        let from = route.geom.cum[s0];
        let to = route.geom.cum[s1 + 1];
        let extent = projected_extent(route, pts, s0, s1 + 1);
        sample_runs(route, from, to, reach, &|q| dist(q, route.geom.scale), &|d| {
            let a = route.attrs_at(d);
            vertical.compatible(a.vertical) && modes.allows(a.category)
        })
        .into_iter()
        .map(|(start, end, offset)| {
            let (start, end) = snap_to_extent((start, end), extent, reach + SAMPLE_STEP);
            let m = route.geom.point_at((start + end) / 2.0);
            let mid = (m.0 - centre.0, m.1 - centre.1);
            let side = (axis.0 * mid.1 - axis.1 * mid.0).signum();
            let (a, b) = (along_axis(route.geom.point_at(start)), along_axis(route.geom.point_at(end)));
            Run { route: ri, start, end, offset, side, span: (a.min(b), a.max(b)) }
        })
        .filter(|run| run.span.1 - run.span.0 >= min_span)
        .collect::<Vec<_>>()
    }).collect()
}

/// Level of a feature without level tags: the class of the tracks that run
/// closest along its points (the summed nearest distance per class is lowest).
fn infer_vertical(net: &Network, pts: &[(f64, f64)], reach: f64) -> Vertical {
    let scale = net.routes.first().map_or(1.0, |r| r.geom.scale);
    let nearest = |p: (f64, f64), class: i8| net.grid.query(bbox(std::iter::once(p), reach / scale)).into_iter()
        .map(|(ri, si)| (ri, net.routes[ri].geom.project_seg(p, si)))
        .filter(|(ri, pr)| net.routes[*ri].attrs_at(pr.along).vertical.class == class)
        .map(|(_, pr)| pr.offset.min(2.0 * reach))
        .fold(2.0 * reach, f64::min);
    let class = LEVEL_CLASSES.into_iter()
        .map(|c| (c, pts.iter().map(|&p| nearest(p, c)).sum::<f64>()))
        .min_by(|a, b| a.1.total_cmp(&b.1))
        .map_or(0, |(c, _)| c);
    Vertical::new(None, class < 0, class > 0)
}

/// Range along a route (segments `from..to`) covered by a feature's points.
fn projected_extent(route: &RouteInfo, pts: &[(f64, f64)], from: usize, to: usize) -> Option<(f64, f64)> {
    pts.iter()
        .filter_map(|&p| route.geom.project_range(p, from, to))
        .map(|pr| pr.along)
        .fold(None, |acc, a| Some(acc.map_or((a, a), |(lo, hi): (f64, f64)| (lo.min(a), hi.max(a)))))
}

/// Move run ends that lie within `slack` of the feature's own ends onto them,
/// so the reach and the sample step do not lengthen or shorten a platform.
fn snap_to_extent((start, end): (f64, f64), extent: Option<(f64, f64)>, slack: f64) -> (f64, f64) {
    let Some((lo, hi)) = extent else { return (start, end) };
    let snap = |d: f64, target: f64| if (d - target).abs() <= slack { target } else { d };
    (snap(start, lo), snap(end, hi))
}

/// Sample a route between `from` and `to`; return `(start, end, median offset)`
/// of stretches within `reach` that pass `ok`.
fn sample_runs(
    route: &RouteInfo,
    from: f64,
    to: f64,
    reach: f64,
    dist: &dyn Fn((f64, f64)) -> f64,
    ok: &dyn Fn(f64) -> bool,
) -> Vec<(f64, f64, f64)> {
    let steps = ((to - from) / SAMPLE_STEP).ceil().max(1.0) as usize;
    let mut runs: Vec<(f64, f64, Vec<f64>)> = Vec::new();
    for i in 0..=steps {
        let d = (from + i as f64 * SAMPLE_STEP).min(to);
        let off = dist(route.geom.point_at(d));
        if off > reach || !ok(d) { continue; }
        match runs.last_mut() {
            Some(run) if d - run.1 <= RUN_GAP => { run.1 = d; run.2.push(off); }
            _ => runs.push((d, d, vec![off])),
        }
    }
    runs.into_iter()
        .filter(|(a, b, _)| b - a >= MIN_PLATFORM)
        .map(|(a, b, mut offs)| {
            offs.sort_by(f64::total_cmp);
            (a, b, offs[offs.len() / 2])
        })
        .collect()
}

/// Keep runs whose track ref matches the platform's refs. Returns whether any
/// ref matched (method 2).
fn filter_by_ref(net: &Network, runs: Vec<Run>, refs: &[String]) -> (Vec<Run>, bool) {
    if refs.is_empty() { return (runs, false); }
    let track_ref = |r: &Run| net.routes[r.route].attrs_at((r.start + r.end) / 2.0).track_ref.clone();
    let matched = runs.iter().any(|r| track_ref(r).is_some_and(|t| refs.contains(&t)));
    if !matched { return (runs, false); }
    let kept = runs.into_iter()
        .filter(|r| track_ref(r).is_none_or(|t| refs.contains(&t)))
        .collect();
    (kept, true)
}

/// A platform face serves one track: on each side, keep the nearest track of
/// any stretch of overlapping tracks.
fn one_track_per_face(mut runs: Vec<Run>) -> Vec<Run> {
    runs.sort_by(|a, b| a.offset.total_cmp(&b.offset));
    let mut kept: Vec<Run> = Vec::new();
    for run in runs {
        let clash = kept.iter().any(|k| {
            k.side == run.side && k.route != run.route
                && overlap(k.span.0, k.span.1, run.span.0, run.span.1) > SAME_FACE_OVERLAP
        });
        if !clash { kept.push(run); }
    }
    kept
}

fn principal_axis(pts: &[(f64, f64)]) -> (f64, f64) {
    let (cx, cy) = super::features::centroid(pts);
    let (mut sxx, mut sxy, mut syy) = (0.0, 0.0, 0.0);
    for &(x, y) in pts {
        let (dx, dy) = (x - cx, y - cy);
        sxx += dx * dx; sxy += dx * dy; syy += dy * dy;
    }
    let angle = 0.5 * (2.0 * sxy).atan2(sxx - syy);
    (angle.cos(), angle.sin())
}

fn add_stop_stretches(net: &Network, f: &Features, s: &StationImportSettings, out: &mut Vec<Stretch>) {
    let mut order: Vec<usize> = (0..f.stops.len()).collect();
    order.sort_by_key(|&i| (!f.stops[i].on_track, f.stops[i].element.1));
    for si in order {
        let stop = &f.stops[si];
        let reach = if stop.on_track { ON_TRACK } else { STOP_REACH };
        let vertical = stop.vertical.unwrap_or_else(|| infer_vertical(net, &[stop.pos], reach));
        for (ri, proj) in stop_tracks(net, stop.pos, stop.on_track, vertical, &stop.modes) {
            let route = &net.routes[ri];
            if out.iter().any(|o| o.route == ri && proj.along > o.start - STOP_COVERED && proj.along < o.end + STOP_COVERED) {
                continue;
            }
            let category = route.attrs_at(proj.along).category;
            let length = stop.length_m.unwrap_or_else(|| s.platform_length(category));
            let (start, end) = centred(proj.along, length, route.geom.len());
            if end - start < MIN_PLATFORM { continue; }
            out.push(Stretch {
                route: ri, start, end, source: Source::Stop(si), method: Method::StopLength,
                category, default_length: stop.length_m.is_none(),
            });
        }
    }
}

/// Tracks a stop point belongs to: the track it sits on, or the nearest tracks.
fn stop_tracks(net: &Network, pos: (f64, f64), on_track: bool, vertical: Vertical, modes: &Modes) -> Vec<(usize, Projection)> {
    let scale = net.routes.first().map_or(1.0, |r| r.geom.scale);
    let reach = if on_track { ON_TRACK } else { STOP_REACH };
    let mut found: Vec<(usize, Projection)> = Vec::new();
    for (ri, si) in net.grid.query(bbox(std::iter::once(pos), reach / scale)) {
        let route = &net.routes[ri];
        let p = route.geom.project_seg(pos, si);
        let a = route.attrs_at(p.along);
        if p.offset > reach || !vertical.compatible(a.vertical) || !modes.allows(a.category) { continue; }
        match found.iter_mut().find(|(r, _)| *r == ri) {
            Some((_, best)) if p.offset < best.offset => *best = p,
            Some(_) => {}
            None => found.push((ri, p)),
        }
    }
    let nearest = found.iter().map(|(_, p)| p.offset).fold(f64::MAX, f64::min);
    let tie = if on_track { 0.0 } else { STOP_TIE };
    found.retain(|(_, p)| p.offset <= nearest + tie);
    if on_track { found.truncate(1); }
    found
}

fn centred(at: f64, length: f64, route_len: f64) -> (f64, f64) {
    let start = (at - length / 2.0).max(0.0);
    let end = (start + length).min(route_len);
    ((end - length).max(0.0), end)
}

/// Platforms never span a switch: split each stretch around junctions inside it.
fn split_at_switches(net: &Network, stretches: Vec<Stretch>) -> Vec<Stretch> {
    stretches.into_iter().flat_map(|st| {
        let mut cuts: Vec<f64> = net.routes[st.route].junctions.iter().copied()
            .filter(|&j| j > st.start + SWITCH_HALF_GAP && j < st.end - SWITCH_HALF_GAP)
            .collect();
        cuts.sort_by(f64::total_cmp);
        let mut pieces = Vec::new();
        let mut start = st.start;
        let min_piece = MIN_PLATFORM.max(MIN_PIECE_SHARE * (st.end - st.start));
        for j in cuts.iter().copied().chain(std::iter::once(f64::MAX)) {
            let end = if j == f64::MAX { st.end } else { j - SWITCH_HALF_GAP };
            if end - start >= min_piece {
                pieces.push(Stretch { start, end, ..st.clone() });
            }
            start = j + SWITCH_HALF_GAP;
        }
        pieces
    }).collect()
}

/// Every platform at its category's length, centred on the mapped platform
/// where room allows: it stays clear of switches and route ends, and meets a
/// neighbouring platform on the same track halfway. Where there is less room,
/// it takes all there is.
fn uniform_lengths(net: &Network, stretches: &[Stretch], s: &StationImportSettings) -> Vec<Stretch> {
    stretches.iter().enumerate().map(|(i, st)| {
        let (lo, hi) = room(net, stretches, i);
        let length = s.platform_length(st.category).min(hi - lo);
        let half = length / 2.0;
        let centre = ((st.start + st.end) / 2.0).min(hi - half).max(lo + half);
        Stretch { start: centre - half, end: centre + half, ..st.clone() }
    }).collect()
}

/// The free interval around the `i`th stretch along its route, never
/// narrower than the stretch itself.
fn room(net: &Network, stretches: &[Stretch], i: usize) -> (f64, f64) {
    let st = &stretches[i];
    let route = &net.routes[st.route];
    let mid = (st.start + st.end) / 2.0;
    let switches = route.junctions.iter().map(|&j| (j - SWITCH_HALF_GAP, j + SWITCH_HALF_GAP));
    let neighbours = stretches.iter().enumerate()
        .filter(|&(j, o)| j != i && o.route == st.route)
        .map(|(_, o)| {
            let meet = if o.end <= mid { (o.end + st.start) / 2.0 } else { (st.end + o.start) / 2.0 };
            (meet - SWITCH_HALF_GAP, meet + SWITCH_HALF_GAP)
        });
    let ends = [(f64::MIN, SWITCH_HALF_GAP), (route.geom.len() - SWITCH_HALF_GAP, f64::MAX)];
    let (lo, hi) = switches.chain(neighbours).chain(ends).fold((f64::MIN, f64::MAX), |(lo, hi), (a, b)| {
        if (a + b) / 2.0 <= mid { (lo.max(b), hi) } else { (lo, hi.min(a)) }
    });
    (lo.min(st.start), hi.max(st.end))
}
