//! Route polylines measured in ground meters, projection of points onto them,
//! and a grid index over their segments.

use std::collections::HashMap;

use crate::geo::merc_y_to_lat_rad;

/// Side of a grid cell, in Mercator meters.
const GRID_CELL: f64 = 100.0;

/// A route's original OSM polyline (Web Mercator) with cumulative ground
/// distances. Mercator distances shrink by `scale` (cos latitude) to ground.
#[derive(Debug, Clone)]
pub(super) struct RouteGeom {
    pub pts: Vec<(f64, f64)>,
    pub cum: Vec<f64>,
    pub scale: f64,
}

/// A point projected onto a route.
#[derive(Debug, Clone, Copy)]
pub(super) struct Projection {
    /// Distance along the route, ground meters.
    pub along: f64,
    /// Distance from the route, ground meters.
    pub offset: f64,
    /// Index of the segment the projection falls on.
    pub seg: usize,
}

impl RouteGeom {
    pub fn new(pts: Vec<(f64, f64)>) -> Self {
        let mean_y = pts.iter().map(|p| p.1).sum::<f64>() / pts.len().max(1) as f64;
        let scale = merc_y_to_lat_rad(mean_y).cos();
        let mut cum = Vec::with_capacity(pts.len());
        let mut d = 0.0;
        for (i, p) in pts.iter().enumerate() {
            if i > 0 { d += dist(pts[i - 1], *p) * scale; }
            cum.push(d);
        }
        Self { pts, cum, scale }
    }

    pub fn len(&self) -> f64 {
        self.cum.last().copied().unwrap_or(0.0)
    }

    fn seg_at(&self, d: f64) -> usize {
        let i = self.cum.partition_point(|&c| c <= d);
        i.clamp(1, self.pts.len().max(2) - 1) - 1
    }

    /// Point at a ground distance along the route.
    pub fn point_at(&self, d: f64) -> (f64, f64) {
        if self.pts.len() < 2 { return self.pts.first().copied().unwrap_or_default(); }
        let i = self.seg_at(d);
        let seg_len = self.cum[i + 1] - self.cum[i];
        let t = if seg_len > 0.0 { ((d - self.cum[i]) / seg_len).clamp(0.0, 1.0) } else { 0.0 };
        lerp(self.pts[i], self.pts[i + 1], t)
    }

    /// Unit direction (Mercator) of the route at a distance.
    pub fn heading_at(&self, d: f64) -> (f64, f64) {
        if self.pts.len() < 2 { return (1.0, 0.0); }
        let i = self.seg_at(d);
        unit(self.pts[i], self.pts[i + 1])
    }

    /// Project onto segment `i`.
    pub fn project_seg(&self, p: (f64, f64), i: usize) -> Projection {
        let (a, b) = (self.pts[i], self.pts[i + 1]);
        let (dx, dy) = (b.0 - a.0, b.1 - a.1);
        let len2 = dx * dx + dy * dy;
        let t = if len2 > 0.0 { (((p.0 - a.0) * dx + (p.1 - a.1) * dy) / len2).clamp(0.0, 1.0) } else { 0.0 };
        Projection {
            along: self.cum[i] + t * (self.cum[i + 1] - self.cum[i]),
            offset: dist(p, lerp(a, b, t)) * self.scale,
            seg: i,
        }
    }

    /// Nearest projection over segments `from..to`.
    pub fn project_range(&self, p: (f64, f64), from: usize, to: usize) -> Option<Projection> {
        (from..to.min(self.pts.len().saturating_sub(1)))
            .map(|i| self.project_seg(p, i))
            .min_by(|a, b| a.offset.total_cmp(&b.offset))
    }
}

pub(super) fn dist(a: (f64, f64), b: (f64, f64)) -> f64 {
    ((a.0 - b.0).powi(2) + (a.1 - b.1).powi(2)).sqrt()
}

pub(super) fn lerp(a: (f64, f64), b: (f64, f64), t: f64) -> (f64, f64) {
    (a.0 + (b.0 - a.0) * t, a.1 + (b.1 - a.1) * t)
}

pub(super) fn unit(a: (f64, f64), b: (f64, f64)) -> (f64, f64) {
    let l = dist(a, b).max(1e-9);
    ((b.0 - a.0) / l, (b.1 - a.1) / l)
}

/// Distance (Mercator) from a point to a polyline.
pub(super) fn point_polyline_dist(p: (f64, f64), line: &[(f64, f64)]) -> f64 {
    line.windows(2).map(|w| point_segment_dist(p, w[0], w[1])).fold(f64::MAX, f64::min)
}

pub(super) fn point_segment_dist(p: (f64, f64), a: (f64, f64), b: (f64, f64)) -> f64 {
    dist(p, lerp(a, b, segment_param(p, a, b)))
}

/// Where along segment `a→b` (0 at `a`, 1 at `b`) the point nearest `p` lies.
pub(super) fn segment_param(p: (f64, f64), a: (f64, f64), b: (f64, f64)) -> f64 {
    let (dx, dy) = (b.0 - a.0, b.1 - a.1);
    let len2 = dx * dx + dy * dy;
    if len2 > 0.0 { (((p.0 - a.0) * dx + (p.1 - a.1) * dy) / len2).clamp(0.0, 1.0) } else { 0.0 }
}

/// Whether a point lies inside a closed ring (even-odd rule).
pub(super) fn point_in_ring(p: (f64, f64), ring: &[(f64, f64)]) -> bool {
    let mut inside = false;
    for w in ring.windows(2) {
        let (a, b) = (w[0], w[1]);
        if (a.1 > p.1) != (b.1 > p.1) && p.0 < (b.0 - a.0) * (p.1 - a.1) / (b.1 - a.1) + a.0 {
            inside = !inside;
        }
    }
    inside
}

/// Intersection parameters `(t, u)` of segments `a0→a1` and `b0→b1`.
pub(super) fn segment_intersection(
    a0: (f64, f64), a1: (f64, f64), b0: (f64, f64), b1: (f64, f64),
) -> Option<(f64, f64)> {
    let r = (a1.0 - a0.0, a1.1 - a0.1);
    let s = (b1.0 - b0.0, b1.1 - b0.1);
    let denom = r.0 * s.1 - r.1 * s.0;
    if denom.abs() < 1e-12 { return None; }
    let q = (b0.0 - a0.0, b0.1 - a0.1);
    let t = (q.0 * s.1 - q.1 * s.0) / denom;
    let u = (q.0 * r.1 - q.1 * r.0) / denom;
    ((0.0..=1.0).contains(&t) && (0.0..=1.0).contains(&u)).then_some((t, u))
}

/// Distance between segments `a0→a1` and `b0→b1`: 0 where they cross.
pub(super) fn segment_dist(a0: (f64, f64), a1: (f64, f64), b0: (f64, f64), b1: (f64, f64)) -> f64 {
    if segment_intersection(a0, a1, b0, b1).is_some() { return 0.0; }
    [point_segment_dist(a0, b0, b1), point_segment_dist(a1, b0, b1), point_segment_dist(b0, a0, a1), point_segment_dist(b1, a0, a1)]
        .into_iter().fold(f64::MAX, f64::min)
}

/// Bounding box `(min_x, min_y, max_x, max_y)` of points, grown by `pad`.
pub(super) fn bbox(points: impl Iterator<Item = (f64, f64)>, pad: f64) -> (f64, f64, f64, f64) {
    let (mut x0, mut y0, mut x1, mut y1) = (f64::MAX, f64::MAX, f64::MIN, f64::MIN);
    for (x, y) in points {
        x0 = x0.min(x); y0 = y0.min(y); x1 = x1.max(x); y1 = y1.max(y);
    }
    (x0 - pad, y0 - pad, x1 + pad, y1 + pad)
}

/// Grid index of route segments: cell → `(route, segment)`.
pub(super) struct SegmentGrid {
    cells: HashMap<(i64, i64), Vec<(usize, usize)>>,
}

impl SegmentGrid {
    pub fn new(routes: &[RouteGeom]) -> Self {
        let mut cells: HashMap<(i64, i64), Vec<(usize, usize)>> = HashMap::new();
        for (ri, r) in routes.iter().enumerate() {
            for si in 0..r.pts.len().saturating_sub(1) {
                let (x0, y0, x1, y1) = bbox([r.pts[si], r.pts[si + 1]].into_iter(), 0.0);
                for cx in cell(x0)..=cell(x1) {
                    for cy in cell(y0)..=cell(y1) {
                        cells.entry((cx, cy)).or_default().push((ri, si));
                    }
                }
            }
        }
        Self { cells }
    }

    /// Segments whose cells overlap a bounding box, deduplicated and sorted.
    pub fn query(&self, (x0, y0, x1, y1): (f64, f64, f64, f64)) -> Vec<(usize, usize)> {
        let mut out: Vec<(usize, usize)> = (cell(x0)..=cell(x1))
            .flat_map(|cx| (cell(y0)..=cell(y1)).map(move |cy| (cx, cy)))
            .filter_map(|c| self.cells.get(&c))
            .flatten()
            .copied()
            .collect();
        out.sort_unstable();
        out.dedup();
        out
    }
}

fn cell(v: f64) -> i64 {
    (v / GRID_CELL).floor() as i64
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn route_measures_and_projects_in_ground_meters() {
        let r = RouteGeom::new(vec![(0.0, 0.0), (100.0, 0.0), (100.0, 100.0)]);
        assert!((r.len() - 200.0).abs() < 1e-3);
        let p = r.project_range((50.0, 5.0), 0, 2).expect("projection");
        assert!((p.along - 50.0).abs() < 1e-3);
        assert!((p.offset - 5.0).abs() < 1e-3);
        let q = r.point_at(150.0);
        assert!((q.0 - 100.0).abs() < 1e-3 && (q.1 - 50.0).abs() < 1e-3);
    }

    #[test]
    fn segments_cross_only_inside_both() {
        assert!(segment_intersection((0.0, 0.0), (2.0, 2.0), (0.0, 2.0), (2.0, 0.0)).is_some());
        assert!(segment_intersection((0.0, 0.0), (1.0, 1.0), (3.0, 0.0), (3.0, 5.0)).is_none());
    }
}
