//! Joining an import onto blueprints that are already built. Track parts an
//! existing blueprint already covers are cut away, so the new tracks begin
//! where the old ones end, a few meters short of them, ready for the player
//! to link in game. The cut ends are reported as joints.

use std::collections::{HashMap, HashSet};

use crate::geo::{forward_geodesic, latlon_to_mercator, merc_y_to_lat_rad, EARTH_RADIUS};
use crate::hobby::{bezier_point, hobby_spline};
use crate::nrc1::NrclipFile;
use crate::types::Track;

use super::geometry::bbox;
use super::OsmData;

/// A new track closer than this to an existing one (ground meters) is covered.
const COVER_DIST: f64 = 4.0;
/// Least |cos| between the headings of a new track and the existing one covering it.
const ALIGNMENT: f64 = 0.9;
/// Spacing of the coverage tests along a track, ground meters.
const SAMPLE_STEP: f64 = 2.0;
/// Bisection steps refining a cut between two samples (2 m / 2^10 ≈ 2 mm).
const REFINE_STEPS: u32 = 10;
/// A piece cut on both ends and shorter than this (ground meters) is a sliver
/// running alongside an existing track, and is dropped.
const MIN_PIECE: f64 = 25.0;
/// Straight pieces per curve between two blueprint nodes.
const CURVE_SAMPLES: u32 = 8;
/// Grid cell of the existing-track index, Mercator meters.
const CELL: f64 = 50.0;
/// Synthetic node ids for cut ends, above those the bbox clip hands out.
const FIRST_CUT_ID: u64 = 0xFFFF_FFFF_8000_0000;

/// A straight piece of an existing blueprint's track, Web Mercator.
pub type Segment = ((f64, f64), (f64, f64));

/// The tracks of every clip in a blueprint file as Web Mercator segments,
/// placed where the game places them about the clip center and following the
/// game's curves between the nodes.
#[must_use]
pub fn blueprint_segments(file: &NrclipFile) -> Vec<Segment> {
    blueprint_lines(file, CURVE_SAMPLES).iter()
        .flat_map(|line| line.windows(2).map(|w| (latlon_to_mercator(w[0].0, w[0].1), latlon_to_mercator(w[1].0, w[1].1))))
        .collect()
}

/// Each run of linked tracks in a blueprint file as `(lat, lon)` degrees,
/// placed where the game places them about the clip center, with `samples`
/// points per curve between two nodes.
#[must_use]
pub fn blueprint_lines(file: &NrclipFile, samples: u32) -> Vec<Vec<(f64, f64)>> {
    file.collections.iter().flat_map(|c| &c.clips).flat_map(|clip| {
        let lat = merc_y_to_lat_rad(clip.center_y);
        let lon = clip.center_x / EARTH_RADIUS;
        chains(&clip.tracks).into_iter().map(move |chain| {
            curve(&chain, samples).into_iter().map(|(dx, dy)| {
                let (lat2, lon2) = forward_geodesic(lat, lon, dx, dy);
                (lat2.to_degrees(), lon2.to_degrees())
            }).collect()
        }).collect::<Vec<_>>()
    }).collect()
}

/// Node positions along each run of tracks linked by `next_node`.
fn chains(tracks: &[Track]) -> Vec<Vec<(f64, f64)>> {
    let by_id: HashMap<i64, &Track> = tracks.iter().map(|t| (t.node_id, t)).collect();
    let mut seen = HashSet::new();
    let heads = tracks.iter().filter(|t| !by_id.contains_key(&t.prev_node));
    // Closed loops have no head; any unseen node starts them.
    heads.chain(tracks.iter()).filter_map(|head| {
        let mut chain = Vec::new();
        let mut at = Some(head);
        while let Some(t) = at.filter(|t| seen.insert(t.node_id)) {
            chain.push((t.x, t.y));
            at = by_id.get(&t.next_node).copied();
        }
        (chain.len() >= 2).then_some(chain)
    }).collect()
}

/// Points along the game's curve through `points`, `samples` per curve.
fn curve(points: &[(f64, f64)], samples: u32) -> Vec<(f64, f64)> {
    let segs = hobby_spline(points);
    let inner = segs.iter().flat_map(|seg| (0..samples).map(move |i| bezier_point(seg, f64::from(i) / f64::from(samples))));
    inner.chain(points.last().copied()).collect()
}

/// Existing segments indexed by grid cell.
struct Coverage<'a> {
    segments: &'a [Segment],
    cells: HashMap<(i64, i64), Vec<usize>>,
}

fn cell(v: f64) -> i64 {
    (v / CELL).floor() as i64
}

impl<'a> Coverage<'a> {
    fn new(segments: &'a [Segment]) -> Self {
        let mut cells: HashMap<(i64, i64), Vec<usize>> = HashMap::new();
        for (i, &(a, b)) in segments.iter().enumerate() {
            for cx in cell(a.0.min(b.0))..=cell(a.0.max(b.0)) {
                for cy in cell(a.1.min(b.1))..=cell(a.1.max(b.1)) {
                    cells.entry((cx, cy)).or_default().push(i);
                }
            }
        }
        Self { segments, cells }
    }

    /// Whether an existing track runs within reach of `p` along `dir` (unit).
    fn covers(&self, p: (f64, f64), dir: (f64, f64)) -> bool {
        let reach = COVER_DIST / merc_y_to_lat_rad(p.1).cos();
        let (cx0, cx1) = (cell(p.0 - reach), cell(p.0 + reach));
        let (cy0, cy1) = (cell(p.1 - reach), cell(p.1 + reach));
        (cx0..=cx1).flat_map(|cx| (cy0..=cy1).map(move |cy| (cx, cy)))
            .filter_map(|c| self.cells.get(&c))
            .flatten()
            .any(|&i| {
                let (a, b) = self.segments[i];
                aligned(dir, (b.0 - a.0, b.1 - a.1)) && point_segment_dist(p, a, b) <= reach
            })
    }

    /// Parameter intervals of segment `a → b` that no existing track covers.
    fn uncovered(&self, a: (f64, f64), b: (f64, f64), ground_len: f64) -> Vec<(f64, f64)> {
        let len = (b.0 - a.0).hypot(b.1 - a.1);
        if len == 0.0 { return Vec::new(); }
        let dir = ((b.0 - a.0) / len, (b.1 - a.1) / len);
        let free = |t: f64| !self.covers((a.0 + (b.0 - a.0) * t, a.1 + (b.1 - a.1) * t), dir);
        let n = (ground_len / SAMPLE_STEP).ceil().max(1.0) as usize;
        let samples: Vec<(f64, bool)> = (0..=n).map(|i| { let t = i as f64 / n as f64; (t, free(t)) }).collect();
        let mut out = Vec::new();
        let mut start = samples[0].1.then_some(0.0);
        for w in samples.windows(2) {
            let ((t0, f0), (t1, f1)) = (w[0], w[1]);
            match (f0, f1) {
                (false, true) => start = Some(edge(t1, t0, &free)),
                (true, false) => out.extend(start.take().map(|s| (s, edge(t0, t1, &free)))),
                _ => {}
            }
        }
        out.extend(start.map(|s| (s, 1.0)));
        out
    }
}

/// The boundary between a free parameter and a covered one, by bisection.
fn edge(free: f64, covered: f64, is_free: &dyn Fn(f64) -> bool) -> f64 {
    let (mut f, mut c) = (free, covered);
    for _ in 0..REFINE_STEPS {
        let mid = f64::midpoint(f, c);
        if is_free(mid) { f = mid } else { c = mid }
    }
    f
}

fn aligned(u: (f64, f64), v: (f64, f64)) -> bool {
    let len = v.0.hypot(v.1);
    len > 0.0 && (u.0 * v.0 + u.1 * v.1).abs() / len >= ALIGNMENT
}

fn point_segment_dist(p: (f64, f64), a: (f64, f64), b: (f64, f64)) -> f64 {
    let (dx, dy) = (b.0 - a.0, b.1 - a.1);
    let len2 = dx * dx + dy * dy;
    let t = if len2 > 0.0 { (((p.0 - a.0) * dx + (p.1 - a.1) * dy) / len2).clamp(0.0, 1.0) } else { 0.0 };
    (p.0 - a.0 - dx * t).hypot(p.1 - a.1 - dy * t)
}

/// A kept run of a way, and whether each of its ends was cut.
struct Piece {
    nodes: Vec<u64>,
    cut_start: bool,
    cut_end: bool,
}

/// Cuts every part of the OSM ways that an existing track already covers.
/// Returns the cut ends that remain, as `(lat, lon)`: where the new tracks
/// meet the old ones.
pub(super) fn cut_covered(osm: &mut OsmData, existing: &[Segment]) -> Vec<(f64, f64)> {
    if existing.is_empty() { return Vec::new(); }
    let nearby = near_area(osm, existing);
    let coverage = Coverage::new(&nearby);
    let mut cutter = Cutter { osm, next_id: FIRST_CUT_ID };
    let ways = std::mem::take(&mut cutter.osm.ways);
    let layers = std::mem::take(&mut cutter.osm.way_layers);
    let types = std::mem::take(&mut cutter.osm.way_track_types);
    let mut joints = Vec::new();
    for (wi, way) in ways.iter().enumerate() {
        for piece in cutter.cut_way(way, &coverage) {
            if piece.cut_start { joints.push(cutter.osm.nodes[&piece.nodes[0]]); }
            if piece.cut_end { joints.push(cutter.osm.nodes[&piece.nodes[piece.nodes.len() - 1]]); }
            cutter.osm.ways.push(piece.nodes);
            cutter.osm.way_layers.extend(layers.get(wi));
            cutter.osm.way_track_types.extend(types.get(wi));
        }
    }
    joints
}

/// The existing segments within reach of the OSM data: the mods folder holds
/// blueprints from all over the world.
fn near_area(osm: &OsmData, existing: &[Segment]) -> Vec<Segment> {
    let (x0, y0, x1, y1) = bbox(osm.nodes.values().map(|&(lat, lon)| latlon_to_mercator(lat, lon)), CELL);
    existing.iter().copied()
        .filter(|&(a, b)| a.0.max(b.0) >= x0 && a.0.min(b.0) <= x1 && a.1.max(b.1) >= y0 && a.1.min(b.1) <= y1)
        .collect()
}

struct Cutter<'a> {
    osm: &'a mut OsmData,
    next_id: u64,
}

impl Cutter<'_> {
    fn merc(&self, id: u64) -> (f64, f64) {
        let (lat, lon) = self.osm.nodes[&id];
        latlon_to_mercator(lat, lon)
    }

    fn ground_len(&self, a: u64, b: u64) -> f64 {
        let ((ax, ay), (bx, by)) = (self.merc(a), self.merc(b));
        (bx - ax).hypot(by - ay) * merc_y_to_lat_rad(f64::midpoint(ay, by)).cos()
    }

    /// The kept pieces of one way, sliver pieces left out.
    fn cut_way(&mut self, way: &[u64], coverage: &Coverage) -> Vec<Piece> {
        let way: Vec<u64> = way.iter().copied().filter(|id| self.osm.nodes.contains_key(id)).collect();
        let mut pieces = Vec::new();
        let mut open: Option<Piece> = None;
        for (si, w) in way.windows(2).enumerate() {
            let (a, b) = (w[0], w[1]);
            let intervals = coverage.uncovered(self.merc(a), self.merc(b), self.ground_len(a, b));
            if intervals.first().is_none_or(|&(t0, _)| t0 > 0.0) {
                pieces.extend(open.take().map(|p| Piece { cut_end: true, ..p }));
            }
            for (t0, t1) in intervals {
                let mut piece = open.take().unwrap_or_else(|| Piece {
                    nodes: vec![if t0 > 0.0 { self.node_between(a, b, t0) } else { a }],
                    cut_start: t0 > 0.0 || si > 0,
                    cut_end: false,
                });
                if t1 < 1.0 {
                    piece.nodes.push(self.node_between(a, b, t1));
                    pieces.push(Piece { cut_end: true, ..piece });
                } else {
                    piece.nodes.push(b);
                    open = Some(piece);
                }
            }
        }
        pieces.extend(open);
        pieces.retain(|p| p.nodes.len() >= 2 && !(p.cut_start && p.cut_end && self.piece_len(p) < MIN_PIECE));
        pieces
    }

    fn piece_len(&self, p: &Piece) -> f64 {
        p.nodes.windows(2).map(|w| self.ground_len(w[0], w[1])).sum()
    }

    /// A new node at parameter `t` of `a → b`, with `a`'s track attributes.
    fn node_between(&mut self, a: u64, b: u64, t: f64) -> u64 {
        let id = self.next_id;
        self.next_id += 1;
        let ((alat, alon), (blat, blon)) = (self.osm.nodes[&a], self.osm.nodes[&b]);
        self.osm.nodes.insert(id, (alat + (blat - alat) * t, alon + (blon - alon) * t));
        copy_attr(&mut self.osm.node_layer, a, id);
        copy_attr(&mut self.osm.node_track_type, a, id);
        copy_attr(&mut self.osm.node_maxspeed, a, id);
        copy_attr(&mut self.osm.node_railway_type, a, id);
        id
    }
}

fn copy_attr<T: Clone>(map: &mut HashMap<u64, T>, from: u64, to: u64) {
    if let Some(v) = map.get(&from).cloned() {
        map.insert(to, v);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const LAT: f64 = 50.0;

    /// Mercator point `east` ground meters east of a fixed origin.
    fn east(m: f64) -> (f64, f64) {
        let (x, y) = latlon_to_mercator(LAT, 8.0);
        (x + m / LAT.to_radians().cos(), y)
    }

    #[test]
    fn a_track_is_cut_where_an_existing_one_ends() {
        let existing = [(east(-500.0), east(0.0))];
        let coverage = Coverage::new(&existing);
        let intervals = coverage.uncovered(east(-200.0), east(300.0), 500.0);
        assert_eq!(intervals.len(), 1);
        let (t0, t1) = intervals[0];
        let start = -200.0 + 500.0 * t0;
        assert!((start - COVER_DIST).abs() < 0.1, "new track starts {start} m past the old end");
        assert!((t1 - 1.0).abs() < 1e-12);
    }

    #[test]
    fn crossing_and_parallel_tracks_are_not_covered() {
        let (x, y) = east(0.0);
        let reach = 1.0 / LAT.to_radians().cos();
        let crossing = [((x, y - 300.0 * reach), (x, y + 300.0 * reach))];
        assert_eq!(Coverage::new(&crossing).uncovered(east(-100.0), east(100.0), 200.0), vec![(0.0, 1.0)]);
        let parallel = [((x - 100.0 * reach, y + 5.0 * reach), (x + 100.0 * reach, y + 5.0 * reach))];
        let beside = Coverage::new(&parallel);
        assert_eq!(beside.uncovered(east(-50.0), east(50.0), 100.0), vec![(0.0, 1.0)]);
    }
}
