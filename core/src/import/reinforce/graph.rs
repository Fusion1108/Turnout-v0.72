//! The imported tracks as a network trains run on: places where routes meet
//! (switches, joints, buffer ends) and the moves a train can make between
//! them without reversing, kept to each route's running directions.

use std::cmp::Reverse;
use std::collections::{BinaryHeap, HashMap, HashSet};

use super::super::network::Network;

/// Positions closer than this (m) are one place.
const SAME_PLACE: f64 = 1e-3;
/// A train may go on from one track to another at a junction when their
/// headings there differ by less than about 60°.
const CONTINUE_COS: f64 = 0.5;
/// Distances are compared in millimetres in the search queue.
const MM_PER_M: f64 = 1000.0;

/// A position on a route and the way (+1/-1 along its node chain) it is
/// being travelled.
#[derive(Debug, Clone, Copy, PartialEq)]
pub(super) struct Pos {
    pub route: usize,
    pub d: f64,
    pub dir: i8,
}

/// A stretch of one route passed by a search: `from..to` in the order travelled.
#[derive(Debug, Clone, Copy)]
pub(super) struct Leg {
    pub route: usize,
    pub from: f64,
    pub to: f64,
    /// The way along the route the leg runs, which a leg of no length
    /// cannot show by `from` and `to`.
    pub dir: i8,
    /// Distance travelled before the leg.
    pub start: f64,
    /// The leg before this one, as an index into the search's legs.
    pub parent: Option<usize>,
}

/// A place reached by a search: the vertex, how far, the heading of travel
/// on arrival and the leg that arrived.
#[derive(Debug, Clone, Copy)]
pub(super) struct Hit {
    pub vertex: usize,
    pub dist: f64,
    pub heading: (f64, f64),
    pub leg: usize,
}

/// A stretch of one route a search may not enter (a waiting train).
#[derive(Debug, Clone, Copy)]
pub(super) struct Blocked {
    pub route: usize,
    pub from: f64,
    pub to: f64,
}

/// Everything one search found.
#[derive(Debug, Default)]
pub(super) struct Found {
    pub legs: Vec<Leg>,
    pub hits: Vec<Hit>,
}

impl Found {
    /// The legs leading to `leg`, first one first.
    pub fn path(&self, leg: usize) -> Vec<Leg> {
        let mut out: Vec<Leg> = std::iter::successors(Some(leg), |&i| self.legs[i].parent).map(|i| self.legs[i]).collect();
        out.reverse();
        out
    }
}

pub(super) struct Graph<'a> {
    pub net: &'a Network,
    dirs: &'a [Vec<i8>],
    /// Vertices along each route: `(d, vertex)` sorted by `d`.
    stops: Vec<Vec<(f64, usize)>>,
    /// The places of each vertex: `(route, d)`.
    places: Vec<Vec<(usize, f64)>>,
}

impl<'a> Graph<'a> {
    pub fn new(net: &'a Network, dirs: &'a [Vec<i8>]) -> Self {
        // Each OSM node's places, and whether one of them is a route's end.
        let mut at: HashMap<u64, (Vec<(usize, f64)>, bool)> = HashMap::new();
        for (ri, route) in net.routes.iter().enumerate() {
            let last = route.nodes.len().saturating_sub(1);
            for (i, &n) in route.nodes.iter().enumerate() {
                let entry = at.entry(n).or_default();
                entry.0.push((ri, route.geom.cum[i]));
                entry.1 |= i == 0 || i == last;
            }
        }
        let mut places: Vec<Vec<(usize, f64)>> = Vec::new();
        let mut stops: Vec<Vec<(f64, usize)>> = vec![Vec::new(); net.routes.len()];
        let mut keys: Vec<u64> = at.keys().copied().collect();
        keys.sort_unstable();
        for n in keys {
            let (found, is_end) = &at[&n];
            if found.len() < 2 && !is_end { continue; }
            let v = places.len();
            for &(ri, d) in found { stops[ri].push((d, v)); }
            places.push(found.clone());
        }
        for s in &mut stops { s.sort_by(|a, b| a.0.total_cmp(&b.0)); }
        Self { net, dirs, stops, places }
    }

    /// The same tracks worked in the running directions `dirs`.
    pub fn with_dirs(&self, dirs: &'a [Vec<i8>]) -> Self {
        Self { net: self.net, dirs, stops: self.stops.clone(), places: self.places.clone() }
    }

    fn len(&self, route: usize) -> f64 {
        self.net.routes[route].geom.len()
    }

    pub fn heading(&self, p: Pos) -> (f64, f64) {
        let h = self.net.routes[p.route].geom.heading_at(p.d);
        let s = f64::from(p.dir);
        (h.0 * s, h.1 * s)
    }

    /// Trains may run `dir` on `route`.
    pub fn allows(&self, route: usize, dir: i8) -> bool {
        self.dirs[route].contains(&dir)
    }

    /// Track ends meeting at a vertex: 3 or more make a switch.
    pub fn degree(&self, v: usize) -> usize {
        self.places[v].iter().map(|&(ri, d)| if d <= SAME_PLACE || d >= self.len(ri) - SAME_PLACE { 1 } else { 2 }).sum()
    }

    pub fn is_switch(&self, v: usize) -> bool {
        self.degree(v) >= 3
    }

    pub fn places(&self, v: usize) -> &[(usize, f64)] {
        &self.places[v]
    }

    /// The next vertex ahead of `p`.
    fn next_stop(&self, p: Pos) -> Option<(f64, usize)> {
        let stops = &self.stops[p.route];
        if p.dir > 0 {
            stops.iter().find(|s| s.0 > p.d + SAME_PLACE).copied()
        } else {
            stops.iter().rev().find(|s| s.0 < p.d - SAME_PLACE).copied()
        }
    }

    /// The ways on from vertex `v` for travel arriving with `heading`.
    pub fn exits(&self, v: usize, heading: (f64, f64)) -> Vec<Pos> {
        self.places[v].iter()
            .flat_map(|&(route, d)| [1i8, -1].map(|dir| Pos { route, d, dir }))
            .filter(|p| if p.dir > 0 { p.d < self.len(p.route) - SAME_PLACE } else { p.d > SAME_PLACE })
            .filter(|&p| { let h = self.heading(p); h.0 * heading.0 + h.1 * heading.1 >= CONTINUE_COS })
            .collect()
    }

    /// Every place reached from `starts` within `reach` metres. `forward`
    /// searches the way trains run (+1) or back against it (-1); `blocked`
    /// stretches are not entered.
    pub fn search(&self, starts: &[Pos], forward: i8, reach: f64, blocked: Option<Blocked>) -> Found {
        let mut found = Found::default();
        let mut queue: BinaryHeap<Reverse<(u64, usize)>> = BinaryHeap::new();
        let mut seen: HashSet<(usize, usize, i8)> = HashSet::new();
        let mut pending: Vec<(Pos, f64, Option<usize>)> = starts.iter().map(|&p| (p, 0.0, None)).collect();
        loop {
            for (p, start, parent) in pending.drain(..) {
                if let Some(leg) = self.leg(p, start, parent, forward, blocked) {
                    queue.push(Reverse((to_mm(leg.start + (leg.to - leg.from).abs()), found.legs.len())));
                    found.legs.push(leg);
                }
            }
            let Some(Reverse((_, li))) = queue.pop() else { break };
            let leg = found.legs[li];
            let dist = leg.start + (leg.to - leg.from).abs();
            let Some(v) = self.vertex_at(leg.route, leg.to) else { continue };
            let dir = leg.dir;
            if !seen.insert((v, leg.route, dir)) { continue; }
            let heading = self.heading(Pos { route: leg.route, d: leg.to, dir });
            found.hits.push(Hit { vertex: v, dist, heading, leg: li });
            if dist >= reach { continue; }
            pending.extend(self.exits(v, heading).into_iter()
                .filter(|e| !(e.route == leg.route && e.dir == -dir))
                .map(|e| (e, dist, Some(li))));
        }
        found
    }

    /// The leg from `p` to the next vertex, when trains may use it.
    fn leg(&self, p: Pos, start: f64, parent: Option<usize>, forward: i8, blocked: Option<Blocked>) -> Option<Leg> {
        if !self.allows(p.route, p.dir * forward) { return None; }
        let to = self.next_stop(p).map_or(if p.dir > 0 { self.len(p.route) } else { 0.0 }, |s| s.0);
        let (lo, hi) = (p.d.min(to), p.d.max(to));
        if blocked.is_some_and(|b| b.route == p.route && lo < b.to && hi > b.from) { return None; }
        Some(Leg { route: p.route, from: p.d, to, dir: p.dir, start, parent })
    }

    fn vertex_at(&self, route: usize, d: f64) -> Option<usize> {
        self.stops[route].iter().find(|s| (s.0 - d).abs() <= SAME_PLACE).map(|s| s.1)
    }

    /// Follow the track from `p` past joints, taking the straightest way at
    /// switches, until `dist` metres or the track's end: the position reached
    /// and whether the track ended first.
    pub fn straight_ahead(&self, mut p: Pos, dist: f64) -> (Pos, bool) {
        let mut left = dist;
        loop {
            // A route's own end may be a vertex `next_stop` passes over when
            // `p` already stands on it.
            let (to, v) = self.next_stop(p).map_or_else(|| {
                let end = if p.dir > 0 { self.len(p.route) } else { 0.0 };
                (end, self.vertex_at(p.route, end))
            }, |(d, v)| (d, Some(v)));
            let span = (to - p.d).abs();
            if span >= left {
                return (Pos { d: p.d + f64::from(p.dir) * left, ..p }, false);
            }
            left -= span;
            let here = Pos { d: to, ..p };
            let heading = self.heading(here);
            let next = v.and_then(|v| self.exits(v, heading).into_iter()
                .filter(|e| !(e.route == p.route && e.dir == -p.dir))
                .max_by(|a, b| dot(self.heading(*a), heading).total_cmp(&dot(self.heading(*b), heading))));
            match next {
                Some(n) => p = n,
                None => return (here, true),
            }
        }
    }

    /// Ground distance (m) from `p` along its route to the first switch ahead
    /// through joints, with that switch and the position there, or `None`
    /// within `reach` (a buffer end counts as none).
    pub fn to_switch(&self, mut p: Pos, reach: f64) -> Option<(f64, usize, Pos)> {
        let mut gone = 0.0;
        while gone < reach {
            let (d, v) = self.next_stop(p)?;
            gone += (d - p.d).abs();
            let here = Pos { d, ..p };
            if self.is_switch(v) { return Some((gone, v, here)); }
            let heading = self.heading(here);
            p = self.exits(v, heading).into_iter().find(|e| !(e.route == p.route && e.dir == -p.dir))?;
        }
        None
    }
}

pub(super) fn dot(a: (f64, f64), b: (f64, f64)) -> f64 {
    a.0 * b.0 + a.1 * b.1
}

fn to_mm(d: f64) -> u64 {
    (d * MM_PER_M).max(0.0) as u64
}
