//! Whether a train waiting at a platform can be passed: by a faster train
//! the same way (overtaking on double track) or by one coming the other way
//! (passing on single track), and how much room the waiting trains have.

use super::super::network::Network;
use super::super::platforms::Stretch;
use super::super::signals::{gap_to, FOULING_CLEARANCE, FOULING_STEP, THROAT_REACH};
use super::graph::{dot, Blocked, Graph, Leg, Pos};

/// How far (m) from a platform its line's switches are looked for.
const APPROACH_REACH: f64 = 1500.0;
/// A way around a waiting train may be this much (m) longer than its own way.
const DETOUR_SLACK: f64 = 400.0;
/// Switches behind a platform tried as the place the ways part.
const MAX_ORIGINS: usize = 8;
/// Headings this close are the same way of travel.
const SAME_WAY_COS: f64 = 0.5;

/// What one platform offers a train waiting there heading `dir`.
#[derive(Debug, Clone)]
pub(super) struct Check {
    /// Room (m) between the clearance points of the nearest switches.
    pub waiting: f64,
    /// The other train's way past the waiting one, and its own room.
    pub bypass: Option<(Vec<Leg>, f64)>,
}

/// The position along a platform heading `dir` at the end it leaves (`ahead`) or enters.
pub(super) fn platform_end(p: &Stretch, dir: i8, ahead: bool) -> Pos {
    let leaving_end = if dir > 0 { p.end } else { p.start };
    let entering_end = if dir > 0 { p.start } else { p.end };
    if ahead {
        Pos { route: p.route, d: leaving_end, dir }
    } else {
        Pos { route: p.route, d: entering_end, dir: -dir }
    }
}

/// Room for a train standing at `at`: to the clearance point of the nearest
/// switch on either side, each at most `APPROACH_REACH`.
pub(super) fn standing_room(g: &Graph, at: Pos) -> f64 {
    [at, Pos { dir: -at.dir, ..at }].into_iter().map(|p| match g.to_switch(p, APPROACH_REACH) {
        Some((gone, v, there)) => (gone - clearance(g, v, there)).max(0.0),
        None => APPROACH_REACH,
    }).sum()
}

/// How far back from switch `v` (reached at `there`) a train must stop to
/// keep clear of every other track meeting there.
fn clearance(g: &Graph, v: usize, there: Pos) -> f64 {
    let steps = (THROAT_REACH / FOULING_STEP) as usize;
    g.places(v).iter().filter(|(route, _)| *route != there.route).map(|&(other, _)| {
        (0..=steps).map(|i| i as f64 * FOULING_STEP)
            .find(|&x| gap_to(g.net, there.route, there.d - f64::from(there.dir) * x, other) >= FOULING_CLEARANCE)
            .unwrap_or(THROAT_REACH)
    }).fold(0.0, f64::max)
}

/// Check platform `p` for a train waiting there heading `dir` (+1/-1 along
/// its route): `opposing` looks for a way for a train coming the other way
/// (passing), else for a faster train the same way (overtaking).
pub(super) fn check(g: &Graph, p: &Stretch, dir: i8, opposing: bool) -> Check {
    let mid = Pos { route: p.route, d: (p.start + p.end) / 2.0, dir };
    let waiting = standing_room(g, mid);
    let behind = g.search(&[platform_end(p, dir, false)], -1, APPROACH_REACH, None);
    let ahead = g.search(&[platform_end(p, dir, true)], 1, APPROACH_REACH, None);
    let (origins, targets) = if opposing { (&ahead, &behind) } else { (&behind, &ahead) };
    let blocked = Blocked { route: p.route, from: p.start, to: p.end };
    let length = p.end - p.start;
    let bypass = origins.hits.iter().filter(|h| g.is_switch(h.vertex)).take(MAX_ORIGINS).find_map(|o| {
        let heading = (-o.heading.0, -o.heading.1);
        let starts = g.exits(o.vertex, heading);
        let budget = o.dist + length + APPROACH_REACH + DETOUR_SLACK;
        let found = g.search(&starts, 1, budget, Some(blocked));
        found.hits.iter().find(|h| targets.hits.iter().any(|t| {
            t.vertex == h.vertex && dot(t.heading, h.heading) >= SAME_WAY_COS
                && h.dist <= o.dist + length + t.dist + DETOUR_SLACK
        })).map(|h| found.path(h.leg))
    });
    Check { waiting, bypass: bypass.map(|legs| { let room = path_room(g, &legs); (legs, room) }) }
}

/// Room for a train standing halfway along a way.
fn path_room(g: &Graph, legs: &[Leg]) -> f64 {
    middle(legs).map_or(0.0, |at| standing_room(g, at))
}

/// The position halfway along a way.
pub(super) fn middle(legs: &[Leg]) -> Option<Pos> {
    let total: f64 = legs.iter().map(|l| (l.to - l.from).abs()).sum();
    let mut left = total / 2.0;
    legs.iter().find_map(|l| {
        let span = (l.to - l.from).abs();
        if span < left { left -= span; return None; }
        let dir = if l.to >= l.from { 1 } else { -1 };
        Some(Pos { route: l.route, d: l.from + f64::from(dir) * left, dir })
    })
}

/// Map point of a position.
pub(super) fn point(net: &Network, p: Pos) -> (f64, f64) {
    net.routes[p.route].geom.point_at(p.d)
}
