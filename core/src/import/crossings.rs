//! Level crossings between tracks. Kinds of 220 km/h and up cannot form the
//! diamond the game builds where two tracks cross at the same level, so a
//! short stretch around each such crossing is laid with a slower kind.

use std::collections::HashSet;

use super::catalog::TrackCatalog;
use super::features::Features;
use super::geometry::{lerp, segment_intersection};
use super::network::Network;

/// Half the length of the slower stretch around a crossing (m).
const CROSSING_HALF_LENGTH: f64 = 25.0;
/// Crossings this close (m) to a node shared by both tracks are that node.
const SHARED_NODE_SNAP: f64 = 0.5;

/// A stretch of a route to lay with the slower crossing kind.
#[derive(Debug, Clone, Copy)]
pub(super) struct Downgrade {
    pub route: usize,
    pub start: f64,
    pub end: f64,
    pub at: (f64, f64),
    pub from_key: i32,
}

/// Find same-level crossings on routes whose kind refuses diamonds.
pub(super) fn find_downgrades(
    net: &Network,
    f: &Features,
    catalog: &TrackCatalog,
    kind_of: &dyn Fn(usize, f64) -> i32,
) -> Vec<Downgrade> {
    let mut hits: Vec<(usize, f64, (f64, f64))> = Vec::new();
    let mut seen: HashSet<(usize, usize, usize, usize)> = HashSet::new();
    for (ri, route) in net.routes.iter().enumerate() {
        for si in 0..route.geom.pts.len().saturating_sub(1) {
            let (a0, a1) = (route.geom.pts[si], route.geom.pts[si + 1]);
            let pad = 1.0;
            let bb = (a0.0.min(a1.0) - pad, a0.1.min(a1.1) - pad, a0.0.max(a1.0) + pad, a0.1.max(a1.1) + pad);
            for (rj, sj) in net.grid.query(bb) {
                if rj <= ri || !seen.insert((ri, si, rj, sj)) { continue; }
                let other = &net.routes[rj];
                let (b0, b1) = (other.geom.pts[sj], other.geom.pts[sj + 1]);
                let Some((t, u)) = segment_intersection(a0, a1, b0, b1) else { continue };
                let p = lerp(a0, a1, t);
                if !is_level_crossing(net, f, (ri, si, t), (rj, sj, u), p) { continue; }
                let da = route.geom.cum[si] + t * (route.geom.cum[si + 1] - route.geom.cum[si]);
                let db = other.geom.cum[sj] + u * (other.geom.cum[sj + 1] - other.geom.cum[sj]);
                hits.push((ri, da, p));
                hits.push((rj, db, p));
            }
        }
    }
    merge(hits.into_iter().filter_map(|(ri, d, at)| {
        let key = kind_of(ri, d);
        catalog.no_diamond(key).then(|| {
            let len = net.routes[ri].geom.len();
            Downgrade {
                route: ri,
                start: (d - CROSSING_HALF_LENGTH).max(0.0),
                end: (d + CROSSING_HALF_LENGTH).min(len),
                at,
                from_key: key,
            }
        })
    }).collect())
}

/// Two tracks crossing at a point form a diamond when they are at the same
/// level and the point is not a switch they share.
fn is_level_crossing(
    net: &Network,
    f: &Features,
    (ri, si, t): (usize, usize, f64),
    (rj, sj, u): (usize, usize, f64),
    p: (f64, f64),
) -> bool {
    let (a, b) = (&net.routes[ri], &net.routes[rj]);
    let shared = |idx: usize, route: &super::network::RouteInfo| route.nodes[idx];
    let node_a = if t < 0.5 { shared(si, a) } else { shared(si + 1, a) };
    let node_b = if u < 0.5 { shared(sj, b) } else { shared(sj + 1, b) };
    let near_a = super::geometry::dist(p, a.geom.pts[if t < 0.5 { si } else { si + 1 }]) * a.geom.scale;
    if node_a == node_b && near_a < SHARED_NODE_SNAP {
        return f.crossings.contains(&node_a);
    }
    a.attrs[si].vertical.class == b.attrs[sj].vertical.class
}

fn merge(mut downs: Vec<Downgrade>) -> Vec<Downgrade> {
    downs.sort_by(|a, b| a.route.cmp(&b.route).then(a.start.total_cmp(&b.start)));
    let mut out: Vec<Downgrade> = Vec::new();
    for d in downs {
        match out.last_mut() {
            Some(last) if last.route == d.route && d.start <= last.end => last.end = last.end.max(d.end),
            _ => out.push(d),
        }
    }
    out
}
