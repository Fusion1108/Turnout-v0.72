//! The imported track network as the station and signal planners see it:
//! each merged route with its OSM geometry, per-point attributes, junctions
//! and the ground distance of every game track node along it.

use std::collections::HashMap;

use super::catalog::{Category, Vertical};
use super::features::{Features, NodeAttrs};
use super::geometry::{RouteGeom, SegmentGrid};
use super::RouteData;

/// Nodes closer than this (meters) to a cut are reused instead of adding one,
/// so a node this close to a platform or slowed stretch's end is that end,
/// and a cut never leaves a curve shorter than the game accepts.
pub(super) const CUT_SNAP: f64 = super::MIN_SEGMENT;
/// The game gives a station each of its track nodes with half the curve to
/// either neighbour, so a platform end is marked by a node this far (m)
/// inside it and one as far outside: halfway between them is the end. At
/// least `CUT_SNAP`, so a reused nearby node stays on its side of the end.
pub(super) const PLATFORM_GUARD: f64 = 3.0;
/// How many segments ahead a synthetic node is searched for on its route.
const KNOT_SEARCH_SEGMENTS: usize = 64;

#[derive(Debug, Clone)]
pub(super) struct PointAttrs {
    pub category: Category,
    pub vertical: Vertical,
    pub track_ref: Option<String>,
    pub main_network: bool,
}

impl PointAttrs {
    /// Ordinary rail, or a metro-type track (an S-Bahn mapped as
    /// `light_rail`) in the main-line network: where trains work as on a
    /// main line, and a station may get passing tracks.
    pub fn is_main_line(&self) -> bool {
        self.category == Category::Rail || (self.category == Category::Metro && self.main_network)
    }
}

pub(super) struct RouteInfo {
    pub geom: RouteGeom,
    /// OSM node ids of the route's points.
    pub nodes: Vec<u64>,
    /// Attributes per point (inherited by points without their own).
    pub attrs: Vec<PointAttrs>,
    /// Distances of junction nodes along the route.
    pub junctions: Vec<f64>,
    /// Distance of each game track node (simplified knot) along the route.
    pub knot_d: Vec<f64>,
}

impl RouteInfo {
    /// Attributes of the segment containing distance `d`.
    pub fn attrs_at(&self, d: f64) -> &PointAttrs {
        let i = self.geom.cum.partition_point(|&c| c <= d).saturating_sub(1);
        &self.attrs[i.min(self.attrs.len() - 1)]
    }

    /// Index of the knot whose curve to the next knot contains `d`.
    pub fn knot_segment(&self, d: f64) -> usize {
        let k = self.knot_d.partition_point(|&kd| kd <= d).saturating_sub(1);
        k.min(self.knot_d.len().saturating_sub(2))
    }
}

pub(super) struct Network {
    pub routes: Vec<RouteInfo>,
    pub grid: SegmentGrid,
}

impl Network {
    pub fn new(rd: &RouteData, simplified: &[Vec<(usize, f64, f64)>], features: &Features) -> Self {
        let routes: Vec<RouteInfo> = rd.routes.iter().zip(&rd.route_coords).zip(simplified)
            .map(|((nodes, coords), simp)| {
                let geom = RouteGeom::new(coords.clone());
                let attrs = inherit_attrs(nodes, &features.node_attrs);
                let junctions = nodes.iter().enumerate()
                    .filter(|(_, n)| rd.junction_nodes.contains(n))
                    .map(|(i, _)| geom.cum[i])
                    .collect();
                let knot_d = knot_distances(&geom, simp);
                RouteInfo { geom, nodes: nodes.clone(), attrs, junctions, knot_d }
            })
            .collect();
        let geoms: Vec<RouteGeom> = routes.iter().map(|r| r.geom.clone()).collect();
        let grid = SegmentGrid::new(&geoms);
        Self { routes, grid }
    }

    /// Insert game track nodes at the given cut distances (per route) and
    /// refresh the node distances.
    pub fn insert_cuts(&mut self, simplified: &mut [Vec<(usize, f64, f64)>], cuts: &HashMap<usize, Vec<f64>>) {
        for (&ri, ds) in cuts {
            let route = &mut self.routes[ri];
            let mut ds = ds.clone();
            ds.sort_by(f64::total_cmp);
            for d in ds {
                if d <= CUT_SNAP || d >= route.geom.len() - CUT_SNAP { continue; }
                let k = route.knot_d.partition_point(|&kd| kd < d);
                let near = |i: usize| route.knot_d.get(i).is_some_and(|&kd| (kd - d).abs() < CUT_SNAP);
                if near(k) || (k > 0 && near(k - 1)) { continue; }
                let (x, y) = route.geom.point_at(d);
                simplified[ri].insert(k, (usize::MAX, x, y));
                route.knot_d.insert(k, d);
            }
        }
    }
}

fn inherit_attrs(nodes: &[u64], node_attrs: &HashMap<u64, NodeAttrs>) -> Vec<PointAttrs> {
    let first = nodes.iter().find_map(|n| node_attrs.get(n)).map_or(
        PointAttrs { category: Category::Rail, vertical: Vertical::default(), track_ref: None, main_network: false },
        to_point,
    );
    let mut last = first;
    nodes.iter().map(|n| {
        if let Some(a) = node_attrs.get(n) { last = to_point(a); }
        last.clone()
    }).collect()
}

fn to_point(a: &NodeAttrs) -> PointAttrs {
    PointAttrs { category: a.category, vertical: a.vertical, track_ref: a.track_ref.clone(), main_network: a.main_network }
}

fn knot_distances(geom: &RouteGeom, simp: &[(usize, f64, f64)]) -> Vec<f64> {
    let mut seg = 0;
    simp.iter().map(|&(idx, x, y)| {
        if idx != usize::MAX {
            seg = idx.min(geom.pts.len().saturating_sub(2));
            return geom.cum[idx];
        }
        geom.project_range((x, y), seg, seg + KNOT_SEARCH_SEGMENTS)
            .map_or(geom.cum[seg], |p| { seg = p.seg; p.along })
    }).collect()
}
