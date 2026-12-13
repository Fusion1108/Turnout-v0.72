//! Single track worked both ways.
//!
//! Path signals in the middle of such track let two opposing trains each take
//! a block and meet nose to nose, with no way back. So a two-way route keeps
//! signals only inside its passing points, where a parallel track joins it at
//! both ends: a train leaving one reserves the whole single track up to its
//! own track of the next, and an opposing train waits clear of the switch
//! until it has arrived. Inside a passing point each track is worked one way
//! (keep right, or left), with one-way signals so opposing trains never wait
//! for the same track. A stop with a single platform track is no passing
//! point and gets no signals. A stub-end station whose tracks join the line
//! at one end is a passing point worked both ways, and so is a middle track
//! with loops on both sides, whose loops are each worked one way. A parallel
//! stretch that cannot be told to be a passing point or not keeps its
//! signals both ways, and only there.
//!
//! A route of a double line can also run alone where its parallel track ends
//! by joining it. Its double stretches keep their one direction, and its
//! single stretches are worked both ways with no signals inside them.

use std::collections::HashSet;
use std::ops::Range;

use super::super::network::CUT_SNAP;

use super::{keep_right, dedupe, Kind, Lines, Neighbour, Placement, Sample, Span, Switch, BOTH_DIRECTIONS,
    PARALLEL_SAMPLE_STEP, PAST_THROAT, THROAT_REACH};

/// Fewest samples beside a parallel track that make a second track.
const MIN_ZONE_SAMPLES: usize = 2;
/// Parallel stretches closer than this (m) belong to one passing point.
const ZONE_MERGE_GAP: f64 = 2.0 * PARALLEL_SAMPLE_STEP;
/// Shortest stretch (m) without a parallel track that makes a route of a
/// double line single track there.
const MIN_SINGLE_TRACK: f64 = 200.0;

/// A passing point on a two-way route: `start..end` between its outermost
/// switches (or the route's dead end), the one direction the route's own
/// track there is worked in (`None` at a stub-end station or on a middle
/// track), whether its other tracks join the route at both ends, as loops
/// worked one way, and the routes of those tracks. An unclear zone is a
/// parallel stretch that cannot be told to be a passing point or not, left
/// with its signals both ways.
#[derive(Debug, Clone, PartialEq)]
pub(super) struct Zone {
    pub start: f64,
    pub end: f64,
    pub dir: Option<i8>,
    pub through: bool,
    pub unclear: bool,
    pub others: Vec<usize>,
}

impl Zone {
    fn admits(&self, p: &Placement) -> bool {
        p.d > self.start && p.d < self.end && self.dir.is_none_or(|dir| dir == p.dir)
    }

    fn dirs(&self) -> Vec<i8> {
        self.dir.map_or(BOTH_DIRECTIONS.to_vec(), |dir| vec![dir])
    }

    /// The stretches to fill with path signals: the zone, for each direction.
    pub fn spans(&self) -> Vec<Span> {
        self.dirs().into_iter().map(|dir| Span { from: self.start, to: self.end, dir }).collect()
    }

    /// One-way signals just inside both switches, stopping wrong-way trains.
    fn one_way(&self) -> Vec<Placement> {
        self.dir.into_iter()
            .flat_map(|dir| [self.start + PAST_THROAT, self.end - PAST_THROAT].map(|d| Placement::one_way(d, -dir)))
            .collect()
    }
}

/// Where a route of a double line runs alone: `from..to`, and the switches at
/// its ends where its parallel track ends by joining it.
#[derive(Debug, Clone, PartialEq)]
pub(super) struct Alone {
    pub from: f64,
    pub to: f64,
    pub merges: Vec<Merge>,
}

/// A switch where a parallel track ends by joining a route: where it sits on
/// the route, the direction (+1/-1 along it) into the double track, and the
/// joining route.
#[derive(Debug, Clone, Copy, PartialEq)]
pub(super) struct Merge {
    pub d: f64,
    pub inward: i8,
    pub other: usize,
}

/// How a run of parallel samples ends towards one side.
#[derive(Debug, Clone, Copy, PartialEq)]
enum Edge {
    /// A switch joining the parallel track, at this distance.
    Switch(f64),
    /// The route's buffer end, at this distance.
    DeadEnd(f64),
    /// The parallel track leaves or ends without joining: no passing point.
    Open,
    /// Some other switch is near: it cannot be told which.
    Uncertain,
}

/// Passing points of two-way route `ri`, with its unclear zones.
pub(super) fn passing_points(lines: &Lines, ri: usize) -> Vec<Zone> {
    let samples = &lines.samples[ri];
    runs(samples).into_iter()
        .filter_map(|run| zone(lines, ri, &samples[run]))
        .collect()
}

/// Where one-way route `ri` runs alone, beside no parallel track for at least
/// `MIN_SINGLE_TRACK` next to a switch where its parallel track ends by
/// joining it (a crossover leaves the parallel track running on).
pub(super) fn alone_stretches(lines: &Lines, ri: usize) -> Vec<Alone> {
    let samples = &lines.samples[ri];
    let runs: Vec<&[Sample]> = runs(samples).into_iter().map(|r| &samples[r]).collect();
    (0..=runs.len())
        .filter_map(|i| alone(lines, ri, i.checked_sub(1).map(|p| runs[p]), runs.get(i).copied()))
        .collect()
}

/// The single stretch of route `ri` between two runs of parallel samples, or
/// between one and the route's end.
fn alone(lines: &Lines, ri: usize, below: Option<&[Sample]>, above: Option<&[Sample]>) -> Option<Alone> {
    let low = below.map(|run| (run[run.len() - 1].d, merge(lines, ri, run, 1)));
    let high = above.map(|run| (run[0].d, merge(lines, ri, run, -1)));
    let from = low.map_or(0.0, |(d, m)| m.map_or(d, |m| m.d));
    let to = high.map_or(lines.net.routes[ri].geom.len(), |(d, m)| m.map_or(d, |m| m.d));
    let merges: Vec<Merge> = [low, high].into_iter().flatten().filter_map(|(_, m)| m).collect();
    (to - from >= MIN_SINGLE_TRACK && !merges.is_empty()).then_some(Alone { from, to, merges })
}

/// The switch past the end of `run` looking `out` (+1/-1 along route `ri`)
/// where its parallel track ends by joining the route.
fn merge(lines: &Lines, ri: usize, run: &[Sample], out: i8) -> Option<Merge> {
    let at = if out > 0 { run[run.len() - 1] } else { run[0] };
    let sw = joining(lines, ri, &neighbours(run), at, out, PARALLEL_SAMPLE_STEP)?;
    let other = sw.other?;
    let len = lines.net.routes[other].geom.len();
    let ends_there = lines.switches(other).iter().any(|s| s.other == Some(ri) && (s.d <= CUT_SNAP || s.d >= len - CUT_SNAP));
    ends_there.then_some(Merge { d: sw.d, inward: -out, other })
}

/// `placed` with nothing left inside the single stretches `alone` of a route
/// worked `dir` on its double stretches, and one-way signals just inside the
/// double track at each merge, so opposing trains never meet on the single
/// track between signals and keep to their own track on the double one.
pub(super) fn clear_alone(placed: Vec<Placement>, alone: &[Alone], dir: i8) -> Vec<Placement> {
    let inside = |d: f64| alone.iter().any(|a| d > a.from && d < a.to);
    let guards = alone.iter().flat_map(|a| &a.merges)
        .map(|m| Placement::one_way(m.d + f64::from(m.inward) * PAST_THROAT, -dir));
    placed.into_iter().filter(|p| !inside(p.d)).chain(guards).collect()
}

/// The stretches of a route of length `len` worked `dir` outside its single
/// stretches `alone`.
pub(super) fn double_spans(len: f64, dir: i8, alone: &[Alone]) -> Vec<Span> {
    let cuts: Vec<f64> = alone.iter().flat_map(|a| [a.from, a.to]).collect();
    [0.0].into_iter().chain(cuts).chain([len]).collect::<Vec<f64>>()
        .chunks(2)
        .filter(|w| w[1] > w[0])
        .map(|w| Span { from: w[0], to: w[1], dir })
        .collect()
}

/// `(loop, line)` pairs: the other tracks of each passing point they join at
/// both ends and the two-way route they run beside.
pub(super) fn loops(zones: &[Option<Vec<Zone>>]) -> HashSet<(usize, usize)> {
    zones.iter().enumerate()
        .filter_map(|(ri, z)| Some((ri, z.as_ref()?)))
        .flat_map(|(ri, zs)| zs.iter().filter(|z| z.through).flat_map(move |z| z.others.iter().map(move |&o| (o, ri))))
        .collect()
}

/// One-way signals at the ends of a passing loop where it joins its line,
/// stopping trains that would run it against its direction `dir`.
pub(super) fn loop_ends(lines: &Lines, ri: usize, dir: i8, loops: &HashSet<(usize, usize)>) -> Vec<Placement> {
    let len = lines.net.routes[ri].geom.len();
    lines.switches(ri).iter()
        .filter(|s| s.other.is_some_and(|o| loops.contains(&(ri, o))))
        .filter_map(|s| {
            let inward = if s.d <= CUT_SNAP { 1.0 } else if s.d >= len - CUT_SNAP { -1.0 } else { return None };
            Some(Placement::one_way(s.d + inward * PAST_THROAT, -dir))
        })
        .collect()
}

/// `base` cut down to the passing points: path signals for each zone's
/// direction inside it, and its one-way signals.
pub(super) fn protect(base: Vec<Placement>, zones: &[Zone]) -> Vec<Placement> {
    let kept = base.into_iter().filter(|p| p.kind == Kind::Path && zones.iter().any(|z| z.admits(p)));
    dedupe(kept.chain(zones.iter().flat_map(Zone::one_way)).collect())
}

/// Index ranges of samples beside a parallel track, merged across short gaps.
fn runs(samples: &[Sample]) -> Vec<Range<usize>> {
    let hits = samples.iter().enumerate().filter(|(_, s)| s.near.is_some()).map(|(i, _)| i);
    let mut out: Vec<Range<usize>> = Vec::new();
    for i in hits {
        match out.last_mut() {
            Some(r) if samples[i].d - samples[r.end - 1].d <= ZONE_MERGE_GAP => r.end = i + 1,
            _ => out.push(i..i + 1),
        }
    }
    out.retain(|r| samples[r.clone()].iter().filter(|s| s.near.is_some()).count() >= MIN_ZONE_SAMPLES);
    out
}

/// The passing point or unclear zone a run of samples belongs to, `None`
/// when it is neither.
fn zone(lines: &Lines, ri: usize, run: &[Sample]) -> Option<Zone> {
    let near: Vec<Neighbour> = run.iter().filter_map(|s| s.near).collect();
    let side = near[0].side;
    let middle_track = near.iter().any(|n| n.side != side);
    let others = neighbours(run);
    let passing = |start, end, dir, through| Some(Zone { start, end, dir, through, unclear: false, others: others.clone() });
    match (edge(lines, ri, &others, run, -1), edge(lines, ri, &others, run, 1)) {
        (Edge::Uncertain, _) | (_, Edge::Uncertain) => Some(unclear(lines, ri, run, &others)),
        (Edge::Switch(start), Edge::Switch(end)) if middle_track => passing(start, end, None, true),
        (Edge::Switch(start), Edge::Switch(end)) => {
            let dir = keep_right(side, lines.left_hand);
            if opposite(lines, ri, dir, run) { passing(start, end, Some(dir), true) } else { Some(unclear(lines, ri, run, &others)) }
        }
        (Edge::Switch(start), Edge::DeadEnd(end)) | (Edge::DeadEnd(start), Edge::Switch(end)) => passing(start, end, None, false),
        _ => None,
    }
}

/// The unclear zone of a run of samples, reaching to the switches past it.
fn unclear(lines: &Lines, ri: usize, run: &[Sample], others: &[usize]) -> Zone {
    let len = lines.net.routes[ri].geom.len();
    let start = (run[0].d - THROAT_REACH).max(0.0);
    let end = (run[run.len() - 1].d + THROAT_REACH).min(len);
    Zone { start, end, dir: None, through: false, unclear: true, others: others.to_vec() }
}

/// How the parallel stretch of `run` ends looking in direction `out` (+1/-1
/// along the route), where its neighbours are the routes `others`.
fn edge(lines: &Lines, ri: usize, others: &[usize], run: &[Sample], out: i8) -> Edge {
    let at = if out > 0 { run[run.len() - 1] } else { run[0] };
    let reach = |d: f64| reaches((d - at.d) * f64::from(out));
    let half = (run[run.len() - 1].d - run[0].d) / 2.0;
    if let Some(sw) = joining(lines, ri, others, at, out, half) {
        return Edge::Switch(sw.d);
    }
    if lines.switches(ri).iter().any(|s| reach(s.d) && leads_on(lines, ri, s)) {
        return Edge::Uncertain;
    }
    let route_end = if out > 0 { lines.net.routes[ri].geom.len() } else { 0.0 };
    if reach(route_end) {
        return Edge::DeadEnd(route_end);
    }
    let Some(n) = at.near else { return Edge::Open };
    let neighbour_joins = lines.switches(n.route).iter().any(|s| (s.d - n.along).abs() <= THROAT_REACH && leads_on(lines, n.route, s));
    if neighbour_joins { Edge::Uncertain } else { Edge::Open }
}

/// Whether switch `sw` on route `ri` leads anywhere but a dead-end spur that
/// joins only `ri`, which no train can pass another on.
fn leads_on(lines: &Lines, ri: usize, sw: &Switch) -> bool {
    sw.other.is_none_or(|o| lines.switches(o).iter().any(|t| t.other != Some(ri)))
}

/// The routes beside a run of samples.
fn neighbours(run: &[Sample]) -> Vec<usize> {
    let mut others: Vec<usize> = run.iter().filter_map(|s| s.near.map(|n| n.route)).collect();
    others.sort_unstable();
    others.dedup();
    others
}

/// The outermost switch within reach past sample `at`, looking `out` (+1/-1
/// along route `ri`), or up to `inside` (m) back from it, that joins one of
/// the routes `others` or a track joining them. A siding beside the loop can
/// run on past the switch, and a wide station's loop can leave the line on a
/// track of its own that only further in runs beside it.
fn joining<'a>(lines: &'a Lines, ri: usize, others: &[usize], at: Sample, out: i8, inside: f64) -> Option<&'a Switch> {
    let ahead = |d: f64| (d - at.d) * f64::from(out);
    let joins = |o: usize| others.contains(&o) || lines.switches(o).iter().any(|t| t.other.is_some_and(|x| others.contains(&x)));
    lines.switches(ri).iter()
        .filter(|s| (-inside..=THROAT_REACH).contains(&ahead(s.d)) && s.other.is_some_and(joins))
        .max_by(|a, b| ahead(a.d).total_cmp(&ahead(b.d)))
}

/// Whether a point `ahead` (m) of the last sample of a run lies at that end.
fn reaches(ahead: f64) -> bool {
    (-PARALLEL_SAMPLE_STEP..=THROAT_REACH).contains(&ahead)
}

/// The parallel tracks of a passing point are each worked one way, against
/// `dir` on route `ri`.
fn opposite(lines: &Lines, ri: usize, dir: i8, run: &[Sample]) -> bool {
    let route = &lines.net.routes[ri];
    run.iter().filter_map(|s| s.near.map(|n| (s.d, n))).all(|(d, n)| match lines.dirs[n.route].as_slice() {
        [other_dir] => {
            let (h, oh) = (route.geom.heading_at(d), lines.net.routes[n.route].geom.heading_at(n.along));
            (h.0 * oh.0 + h.1 * oh.1) * f64::from(dir) * f64::from(*other_dir) < 0.0
        }
        _ => false,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sample(d: f64, near: bool) -> Sample {
        Sample { d, near: near.then_some(Neighbour { route: 1, along: d, side: 1 }) }
    }

    #[test]
    fn runs_merge_short_gaps_and_drop_lone_samples() {
        let pattern = [false, true, true, false, true, true, false, false, false, true, false];
        let samples: Vec<Sample> = pattern.iter().enumerate().map(|(i, &n)| sample(i as f64 * PARALLEL_SAMPLE_STEP, n)).collect();
        assert_eq!(runs(&samples), vec![1..6]);
    }

    #[test]
    fn zones_keep_their_own_direction_and_stop_the_other() {
        let zone = Zone { start: 100.0, end: 700.0, dir: Some(1), through: true, unclear: false, others: vec![1] };
        let base = vec![
            Placement::path(97.5, 1, 1),   // home before the entry switch, on the single track
            Placement::path(400.0, 1, 0),  // starting signal at the platform end
            Placement::path(130.0, -1, 1), // exit of the other direction's track
            Placement::path(1500.0, 1, 2), // line signal between passing points
        ];
        let kept = protect(base, &[zone]);
        let paths: Vec<(f64, i8)> = kept.iter().filter(|p| p.kind == Kind::Path).map(|p| (p.d, p.dir)).collect();
        assert_eq!(paths, vec![(400.0, 1)]);
        let one_way: Vec<(f64, i8)> = kept.iter().filter(|p| p.kind == Kind::OneWay).map(|p| (p.d, p.dir)).collect();
        assert_eq!(one_way, vec![(105.0, -1), (695.0, -1)]);
    }

    #[test]
    fn stub_end_zones_are_worked_both_ways() {
        let zone = Zone { start: 0.0, end: 400.0, dir: None, through: false, unclear: false, others: vec![1] };
        assert!(zone.one_way().is_empty());
        assert_eq!(zone.spans().len(), 2);
    }

    #[test]
    fn loops_are_the_other_tracks_of_through_zones() {
        let zone = |dir, through, unclear, others| Zone { start: 0.0, end: 1.0, dir, through, unclear, others };
        let one_way = zone(Some(1), true, false, vec![4, 5]);
        let stub = zone(None, false, false, vec![6]);
        let unsure = zone(None, false, true, vec![9]);
        let middle = zone(None, true, false, vec![7, 8]);
        let zones = vec![Some(vec![one_way]), None, Some(vec![stub]), Some(vec![unsure]), Some(vec![middle])];
        let mut found: Vec<(usize, usize)> = loops(&zones).into_iter().collect();
        found.sort_unstable();
        assert_eq!(found, vec![(4, 0), (5, 0), (7, 4), (8, 4)]);
    }
}
