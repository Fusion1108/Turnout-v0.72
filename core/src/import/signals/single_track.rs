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
//! at one end is a passing point worked both ways.

use std::collections::HashSet;
use std::ops::Range;

use super::super::network::CUT_SNAP;

use super::{keep_right, dedupe, Kind, Lines, Neighbour, Placement, Sample, Span, BOTH_DIRECTIONS,
    PARALLEL_SAMPLE_STEP, PAST_THROAT, THROAT_REACH};

/// Fewest samples beside a parallel track that make a second track.
const MIN_ZONE_SAMPLES: usize = 2;
/// Parallel stretches closer than this (m) belong to one passing point.
const ZONE_MERGE_GAP: f64 = 2.0 * PARALLEL_SAMPLE_STEP;

/// A passing point on a two-way route: `start..end` between its outermost
/// switches (or the route's dead end), the one direction the route's own
/// track there is worked in (`None` at a stub-end station), and the routes of
/// its other tracks.
#[derive(Debug, Clone, PartialEq)]
pub(super) struct Zone {
    pub start: f64,
    pub end: f64,
    pub dir: Option<i8>,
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

/// Passing points of two-way route `ri`, or the distance along it of the
/// first parallel stretch that cannot be told to be one or not.
pub(super) fn passing_points(lines: &Lines, ri: usize) -> Result<Vec<Zone>, f64> {
    let samples = &lines.samples[ri];
    runs(samples).into_iter()
        .filter_map(|run| zone(lines, ri, &samples[run]).transpose())
        .collect()
}

/// `(loop, line)` pairs: the other tracks of each one-way passing point and
/// the two-way route they run beside.
pub(super) fn loops(zones: &[Option<Result<Vec<Zone>, f64>>]) -> HashSet<(usize, usize)> {
    zones.iter().enumerate()
        .filter_map(|(ri, z)| Some((ri, z.as_ref()?.as_ref().ok()?)))
        .flat_map(|(ri, zs)| zs.iter().filter(|z| z.dir.is_some()).flat_map(move |z| z.others.iter().map(move |&o| (o, ri))))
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

/// The passing point a run of samples belongs to, `Ok(None)` when it is none.
fn zone(lines: &Lines, ri: usize, run: &[Sample]) -> Result<Option<Zone>, f64> {
    let near: Vec<Neighbour> = run.iter().filter_map(|s| s.near).collect();
    let (first, last) = (run[0], run[run.len() - 1]);
    let middle = (first.d + last.d) / 2.0;
    let side = near[0].side;
    // Tracks on both sides (a middle track) are left as they were.
    if near.iter().any(|n| n.side != side) {
        return Err(middle);
    }
    let mut others: Vec<usize> = near.iter().map(|n| n.route).collect();
    others.sort_unstable();
    others.dedup();
    match (edge(lines, ri, &others, first, -1), edge(lines, ri, &others, last, 1)) {
        (Edge::Uncertain, _) | (_, Edge::Uncertain) => Err(middle),
        (Edge::Switch(start), Edge::Switch(end)) => {
            let dir = keep_right(side, lines.left_hand);
            if opposite(lines, ri, dir, run) {
                Ok(Some(Zone { start, end, dir: Some(dir), others }))
            } else {
                Err(middle)
            }
        }
        (Edge::Switch(start), Edge::DeadEnd(end)) | (Edge::DeadEnd(start), Edge::Switch(end)) => {
            Ok(Some(Zone { start, end, dir: None, others }))
        }
        _ => Ok(None),
    }
}

/// How the parallel stretch ends past sample `at`, looking in direction `out`
/// (+1/-1 along the route), where its neighbours are the routes `others`.
fn edge(lines: &Lines, ri: usize, others: &[usize], at: Sample, out: i8) -> Edge {
    let sign = f64::from(out);
    let ahead = |d: f64| (d - at.d) * sign;
    let reach = |d: f64| (-PARALLEL_SAMPLE_STEP..=THROAT_REACH).contains(&ahead(d));
    let near: Vec<_> = lines.switches(ri).iter().filter(|s| reach(s.d)).collect();
    let joining = near.iter()
        .filter(|s| s.other.is_some_and(|o| others.contains(&o)))
        .max_by(|a, b| ahead(a.d).total_cmp(&ahead(b.d)));
    if let Some(sw) = joining {
        return Edge::Switch(sw.d);
    }
    if !near.is_empty() {
        return Edge::Uncertain;
    }
    let route_end = if out > 0 { lines.net.routes[ri].geom.len() } else { 0.0 };
    if reach(route_end) {
        return Edge::DeadEnd(route_end);
    }
    let Some(n) = at.near else { return Edge::Open };
    let neighbour_joins = lines.switches(n.route).iter().any(|s| (s.d - n.along).abs() <= THROAT_REACH);
    if neighbour_joins { Edge::Uncertain } else { Edge::Open }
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
        let zone = Zone { start: 100.0, end: 700.0, dir: Some(1), others: vec![1] };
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
        let zone = Zone { start: 0.0, end: 400.0, dir: None, others: vec![1] };
        assert!(zone.one_way().is_empty());
        assert_eq!(zone.spans().len(), 2);
    }

    #[test]
    fn loops_are_the_other_tracks_of_one_way_zones() {
        let one_way = Zone { start: 0.0, end: 1.0, dir: Some(1), others: vec![4, 5] };
        let stub = Zone { start: 0.0, end: 1.0, dir: None, others: vec![6] };
        let zones = vec![Some(Ok(vec![one_way])), None, Some(Ok(vec![stub])), Some(Err(0.0))];
        let mut found: Vec<(usize, usize)> = loops(&zones).into_iter().collect();
        found.sort_unstable();
        assert_eq!(found, vec![(4, 0), (5, 0)]);
    }
}
