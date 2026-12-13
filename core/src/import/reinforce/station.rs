//! The analysis of one station: its shape and section from the tracks around
//! it, then one row per direction (double track), one for passing (single
//! track) and one for its stub-end part.

use crate::types::StationGroup;

use super::super::catalog::Category;
use super::super::network::{Network, PointAttrs};
use super::super::platforms::Stretch;
use super::super::signals::{direction_conflict, local_directions};
use super::graph::{dot, Graph, Leg, Pos};
use super::passing::{check, middle, platform_end, point, Check};
use super::report::{DirectionRow, StationAnalysis};
use super::{ground_gap, inside, lat_lon, on_main_line, Inputs, STATUS_NO_LOOP, STATUS_NO_OVERTAKING, STATUS_OVERTAKING, STATUS_PASSING, UNNAMED};

pub(super) const SECTION_DOUBLE: &str = "복선";
pub(super) const SECTION_SINGLE: &str = "단선";
pub(super) const SECTION_UNCERTAIN: &str = "불확실";
/// Double track on one side, single on the other: the double track works as
/// the passing loop of the single track.
const SECTION_BORDER: &str = "복선·단선 경계";
const BORDER_RULE: &str = "(4) 단선 구간의 역 — 복선 끝이 교행선 역할";
const BORDER_MEETING: &str = "맞은편 열차: 복선의 다른 선로로 들어옴";
const NO_STOP_THIS_WAY: &str = "이 방향 정차 승강장 없음";
/// The stub-end tracks only take lines the through platforms take too.
const STUB_SERVED: &str = "두단식 기준 충족 (통과 승강장과 같은 방면)";
/// A line from the stub-end tracks leaves the area before its next station.
const STUB_LINES_CUT: &str = "경계 걸림 (두단식 방면 수를 셀 수 없음)";
/// Why a station's section could not be told from its sides.
const SECTION_UNKNOWN_REASON: &str = "구조 불확실 (역 밖 선로의 운행 방향을 알 수 없음)";
const SHAPE_THROUGH: &str = "통과식";
const SHAPE_STUB: &str = "두단식";
const SHAPE_MIXED: &str = "혼합형";
pub(super) const SHAPE_UNKNOWN: &str = "판정 불가";
/// The line around a station is read this far (m) past its platforms.
const PROBE_BEYOND: f64 = 500.0;
/// Where the first probes cannot tell the line's kind, as among the switches
/// of a junction, it is read again this far (m) out.
const PROBE_FURTHER: [f64; 2] = [750.0, 1000.0];
/// A side read as one double-track line is read on for single track short of
/// the next station, this many steps past the first probes (to 3 km): a
/// station's loop may run on past its platforms. Lines parting at a junction
/// are not, as one may be single.
const NARROW_STEPS: u32 = 10;
/// Step (m) between those readings; two single ones in a row make the side single.
const NARROW_STEP: f64 = 250.0;
/// Tracks this far (m) to either side of a probe belong to the line there.
const PROBE_HALF_WIDTH: f64 = 30.0;
/// Tracks this aligned with a probe's heading run along the line.
const ALIGNED_COS: f64 = 0.9;
/// Tracks closer than this (m) belong to one line.
const LINE_GAP: f64 = 15.0;
/// New loops and their switches reach this far (m) past the platform, as in 2-Bypass.
const TEMPLATE_REACH: f64 = 250.0;
/// How far (m) along the tracks the next station in a direction is looked for.
const TOWARD_REACH: f64 = 15_000.0;
/// Shown when no other station lies along the tracks within `TOWARD_REACH`.
const NO_NEXT_STATION: &str = "(지도 안에 다음 역 없음)";
/// At most this many next stations are named where the tracks part.
const MAX_TOWARD_NAMES: usize = 3;
/// Platforms this much (m) shorter than L still count as L long.
const LENGTH_TOLERANCE: f64 = 1.0;
/// Unresolved single track this close (m) belongs to the station.
const UNRESOLVED_NEAR: f64 = 500.0;
const BRANCH_SPEED: &str = "추정 ≈110 km/h (템플릿 Medium speed 분기 곡선반경 ≈970–1040 m, 실제 선로 종류에서도 반경 같음) — 미검증";
/// New tracks would run past the end of the data.
const REASON_EDGE: &str = "경계 걸림";
const SPACE_UNCHECKED: &str = "미검증 (도로·물 조회 전)";
const BUILDINGS_UNCHECKED: &str = "건물 충돌 미검사";
/// Where an undecided row points: no direction could be told.
const UNKNOWN_TOWARD: &str = "방향 미상";
/// Tracks of a line with a second double track beside the first.
const FOUR_TRACKS: usize = 4;
/// The second double track must run on this far (m) past both platform ends.
const PARALLEL_BEYOND: f64 = 1000.0;
/// Status of a direction whose faster trains have a track of their own.
const STATUS_OWN_TRACK: &str = "추월 가능 (옆 선로로 통과)";
/// Where a faster train stops when its way passes no platform.
const NO_FAST_STOP: &str = "통과 경로에 승강장 없음 — RB와 같은 승강장";
const LATER_NO_STOP: &str = "이 방향 정차 승강장 없음 — 이 단계에서 만들지 않음";
const NEW_SIGNALS: &str = "새 분기 앞 진입 신호·새 선로 출발 신호·일방통행 신호 추가, 이어지는 본선 신호 재배치 필요 (3단계에서 계산)";

/// What a station wants built.
pub(super) enum Want<'a> {
    /// A passing loop beside its through platforms (single track).
    Loop(Vec<&'a Stretch>),
    /// A passing siding for trains stopping at `stop` on their way `dir`
    /// along its track towards `toward` (double track), shared with the
    /// station `joined` (an index) next that way when they are close.
    Siding { toward: String, stop: Stretch, dir: i8, joined: Option<usize> },
    /// Something this stage does not build, and why.
    Later { toward: String, reason: &'static str },
}

/// A station of the import as the analysis sees it.
pub(super) struct Station {
    pub name: String,
    pub members: Vec<usize>,
    pub centre: (f64, f64),
}

impl Station {
    /// A station without an OSM name is named by its place, so rows and
    /// neighbours can still point at it.
    pub fn new(group: &StationGroup, members: Vec<usize>) -> Self {
        let centre = group.position.unwrap_or_default();
        let name = if group.name.trim().is_empty() {
            let (lat, lon) = lat_lon(centre);
            format!("{UNNAMED} ({lat:.5}, {lon:.5})")
        } else {
            group.name.clone()
        };
        Self { name, members, centre }
    }
}

/// How a platform track continues past one end.
#[derive(Debug, Clone, Copy)]
enum End {
    Open(Pos),
    Dead,
    Boundary,
}

/// A track of the line beside a probe, and the ways trains may run on it
/// (away from the station, towards it).
#[derive(Debug, Clone, Copy)]
struct Approach {
    route: usize,
    along: f64,
    point: (f64, f64),
    outward: bool,
    inward: bool,
}

/// The lines past one side of some platforms.
#[derive(Default)]
struct Reach {
    /// The stations first reached, one per line.
    stations: Vec<usize>,
    /// The tracks (routes) that run off the area before reaching a station.
    exits: Vec<usize>,
}

struct Look<'a> {
    inputs: &'a Inputs<'a>,
    g: &'a Graph<'a>,
    /// The tracks worked both ways but where OSM tags a running direction,
    /// for passing on single track.
    two_way: &'a Graph<'a>,
    stations: &'a [Station],
    index: usize,
    platforms: Vec<&'a Stretch>,
    axis: (f64, f64),
    /// The kind of track the station's platforms are on.
    category: Category,
    /// A full train at the station's kind of platform.
    length: f64,
    need: f64,
    /// The next station along the tracks on side +1 and -1.
    towards: [String; 2],
    /// How far (m) past the platforms the nearest of them is on each side.
    next_gap: [f64; 2],
}

/// The analysis of station `index`, and its through platforms when it is a
/// single-track station that wants a passing loop.
pub(super) fn analyse<'a>(inputs: &'a Inputs<'a>, [g, two_way]: [&'a Graph<'a>; 2], stations: &'a [Station], index: usize) -> (StationAnalysis, Vec<Want<'a>>) {
    let platforms: Vec<&Stretch> = stations[index].members.iter().map(|&i| &inputs.stretches[i])
        .filter(|s| on_main_line(inputs.net, s))
        .collect();
    let longest = platforms.iter().max_by(|a, b| (a.end - a.start).total_cmp(&(b.end - b.start))).expect("a rail platform");
    let axis = inputs.net.routes[longest.route].geom.heading_at((longest.start + longest.end) / 2.0);
    let s = &inputs.extras.settings;
    let (category, length) = (longest.category, s.platform_length(longest.category));
    let mut look = Look { inputs, g, two_way, stations, index, platforms, axis, category, length, need: length + 2.0 * s.stop_margin_m, towards: Default::default(), next_gap: [f64::INFINITY; 2] };
    let next = [1, -1].map(|side| look.next_along(side));
    look.next_gap = next.each_ref().map(|n| n.1);
    look.towards = next.map(|n| n.0);
    look.run()
}

impl<'a> Look<'a> {
    fn run(&self) -> (StationAnalysis, Vec<Want<'a>>) {
        let station = &self.stations[self.index];
        let (lat, lon) = lat_lon(station.centre);
        let ends: Vec<[End; 2]> = self.platforms.iter().map(|p| [1, -1].map(|s| self.end(p, s, PROBE_BEYOND))).collect();
        let open = |e: &End| !matches!(e, End::Dead);
        let through: Vec<&Stretch> = self.platforms.iter().zip(&ends).filter(|(_, e)| open(&e[0]) && open(&e[1])).map(|(p, _)| *p).collect();
        let stubs: Vec<(&Stretch, i8)> = self.platforms.iter().zip(&ends).filter_map(|(p, e)| match (open(&e[0]), open(&e[1])) {
            (true, false) => Some((*p, 1)),
            (false, true) => Some((*p, -1)),
            _ => None,
        }).collect();
        // A side where a track runs off the data cannot be read.
        let cut = [0, 1].map(|k| ends.iter().any(|e| matches!(e[k], End::Boundary)));
        let shape = match (through.len(), stubs.len()) {
            (t, 0) if t == self.platforms.len() => SHAPE_THROUGH,
            (0, n) if n == self.platforms.len() => SHAPE_STUB,
            (t, n) if t + n == self.platforms.len() => SHAPE_MIXED,
            _ => SHAPE_UNKNOWN,
        };
        let sides = [1i8, -1].map(|s| self.approaches(ends.iter().map(|e| e[usize::from(s < 0)])));
        let open_sides: Vec<usize> = (0..2).filter(|&k| !sides[k].is_empty() || cut[k]).collect();
        let side_kinds: Vec<&'static str> = open_sides.iter().map(|&k| self.side_kind(&sides[k], [1, -1][k])).collect();
        let section = match side_kinds.as_slice() {
            _ if open_sides.iter().any(|&k| cut[k]) => SECTION_UNCERTAIN,
            [a, b] => joined(a, b),
            [a] => a,
            _ => SECTION_UNCERTAIN,
        };
        let double_side = open_sides.iter().zip(&side_kinds).find(|(_, kind)| **kind == SECTION_DOUBLE).map(|(&k, _)| [1i8, -1][k]);
        let (rows, mut wants) = if shape == SHAPE_UNKNOWN {
            (vec![self.unknown_row("데이터 부족 (양끝이 막힌 승강장 선로)")], Vec::new())
        } else {
            let (mut rows, wants) = if through.is_empty() { (Vec::new(), Vec::new()) } else if cut.contains(&true) {
                (vec![self.unknown_row("경계 걸림 (선로가 받은 지도 밖으로 이어짐)")], Vec::new())
            } else {
                self.through_rows(&through, section, double_side)
            };
            if let Some(stub_side) = stubs.first().map(|s| s.1) {
                let k = usize::from(stub_side < 0);
                let parts: Vec<&Stretch> = stubs.iter().map(|s| s.0).collect();
                rows.push(if cut[k] {
                    self.unknown_row("경계 걸림 (방면 수를 셀 수 없음)")
                } else {
                    self.stub_row(&parts, &through, stub_side, &sides[k])
                });
            }
            (rows, wants)
        };
        if rows.iter().any(|r| r.status == STATUS_NO_LOOP && !at_edge(r)) {
            wants.push(Want::Loop(through));
        }
        let analysis = StationAnalysis {
            name: station.name.clone(),
            lat,
            lon,
            section: section.to_string(),
            shape: shape.to_string(),
            approaches: open_sides.iter().filter(|&&k| !cut[k]).map(|&k| line_count(self.inputs.net, &sides[k])).sum(),
            platform_tracks: self.platforms.len(),
            lengths_m: self.platforms.iter().map(|p| (p.end - p.start).round()).collect(),
            conflict: self.conflict(),
            rows,
        };
        (analysis, wants)
    }

    /// The way along platform `p`'s route that points to side `s` of the station.
    fn route_dir(&self, p: &Stretch, s: i8) -> i8 {
        let h = self.inputs.net.routes[p.route].geom.heading_at((p.start + p.end) / 2.0);
        if dot(h, self.axis) * f64::from(s) >= 0.0 { 1 } else { -1 }
    }

    fn end(&self, p: &Stretch, s: i8, beyond: f64) -> End {
        let start = platform_end(p, self.route_dir(p, s), true);
        let (reached, ended) = self.g.straight_ahead(start, beyond);
        if !ended {
            return End::Open(reached);
        }
        if !self.inside(point(self.inputs.net, reached)) {
            return End::Boundary;
        }
        self.way_out(start, beyond).map_or(End::Dead, End::Open)
    }

    /// Where a way on from `start` other than straight ahead is `beyond`
    /// metres on, if one runs that far: a switch short of a buffer stop
    /// that leads out to the line.
    fn way_out(&self, start: Pos, beyond: f64) -> Option<Pos> {
        let found = self.g.search(&[start], 1, beyond, None);
        found.legs.iter().find(|l| l.start + (l.to - l.from).abs() >= beyond)
            .map(|l| Pos { route: l.route, d: l.from + f64::from(l.dir) * (beyond - l.start), dir: l.dir })
    }

    /// The point lies inside the selected area, clear of its edge.
    fn inside(&self, p: (f64, f64)) -> bool {
        inside(self.inputs.extras.area, p)
    }

    /// The kind of line on side `s` from its tracks `first` beside the
    /// first probes, else from those further out.
    fn side_kind(&self, first: &[Approach], s: i8) -> &'static str {
        let further = PROBE_FURTHER.iter().map(|&beyond| {
            side_section(&self.approaches(self.platforms.iter().map(|p| self.end(p, s, beyond))))
        });
        let kind = std::iter::once(side_section(first)).chain(further)
            .find(|&kind| kind != SECTION_UNCERTAIN)
            .unwrap_or(SECTION_UNCERTAIN);
        let one_line = line_count(self.inputs.net, first) == 1;
        if kind == SECTION_DOUBLE && one_line && self.narrows(s) { SECTION_SINGLE } else { kind }
    }

    /// Whether the line on side `s` turns single track before the next
    /// station, read twice in a row.
    fn narrows(&self, s: i8) -> bool {
        let reach = self.next_gap[usize::from(s < 0)];
        let kinds: Vec<&str> = (1..=NARROW_STEPS)
            .map(|k| PROBE_BEYOND + NARROW_STEP * f64::from(k))
            .take_while(|&beyond| beyond < reach)
            .map(|beyond| side_section(&self.approaches(self.platforms.iter().map(|p| self.end(p, s, beyond)))))
            .collect();
        kinds.windows(2).any(|w| w.iter().all(|&k| k == SECTION_SINGLE))
    }

    /// The tracks of the line beside the probes `ends` on one side.
    fn approaches(&self, ends: impl Iterator<Item = End>) -> Vec<Approach> {
        let mut found: Vec<Approach> = Vec::new();
        for e in ends {
            let End::Open(pos) = e else { continue };
            for a in self.beside(pos) {
                if !found.iter().any(|f| f.route == a.route) {
                    found.push(a);
                }
            }
        }
        found
    }

    fn beside(&self, pos: Pos) -> Vec<Approach> {
        let net = self.inputs.net;
        let p0 = point(net, pos);
        let heading = self.g.heading(pos);
        let pad = PROBE_HALF_WIDTH / net.routes[pos.route].geom.scale;
        net.grid.query((p0.0 - pad, p0.1 - pad, p0.0 + pad, p0.1 + pad)).into_iter().filter_map(|(oi, seg)| {
            let route = &net.routes[oi];
            let proj = route.geom.project_seg(p0, seg);
            let along = dot(route.geom.heading_at(proj.along), heading);
            let fits = proj.offset <= PROBE_HALF_WIDTH && along.abs() >= ALIGNED_COS && self.same_kind(route.attrs_at(proj.along));
            fits.then(|| {
                let sign = if along > 0.0 { 1 } else { -1 };
                let (outward, inward) = self.running(oi, proj.along, sign);
                Approach { route: oi, along: proj.along, point: route.geom.point_at(proj.along), outward, inward }
            })
        }).collect()
    }

    /// Whether trains run outward and inward on route `oi` at `along`, where
    /// `sign` is the way along it that leads outward, judged from the tracks
    /// there rather than the whole route.
    fn running(&self, oi: usize, along: f64, sign: i8) -> (bool, bool) {
        let dirs = local_directions(self.inputs.lines, oi, along, self.inputs.features);
        (dirs.contains(&sign), dirs.contains(&-sign))
    }

    /// A track of a second double line beside platform `p`, there and past
    /// both of its ends, as the other pair of a four-track line: faster
    /// trains pass on it without a loop. Read from the number of tracks, as
    /// the ways four untagged tracks are worked cannot be told.
    fn parallel_track(&self, p: &Stretch, dir: i8) -> Option<Approach> {
        let mid = Pos { route: p.route, d: (p.start + p.end) / 2.0, dir };
        let (ahead, ended_ahead) = self.g.straight_ahead(platform_end(p, dir, true), PARALLEL_BEYOND);
        let (behind, ended_behind) = self.g.straight_ahead(platform_end(p, dir, false), PARALLEL_BEYOND);
        if ended_ahead || ended_behind { return None; }
        let four = [ahead, behind].into_iter().all(|at| self.tracks_beside(at).len() >= FOUR_TRACKS);
        let beside = self.tracks_beside(mid);
        if !four || beside.len() < FOUR_TRACKS { return None; }
        let other = beside.iter().filter(|a| a.route != p.route);
        let unserved = other.clone().find(|a| self.platforms.iter().all(|q| q.route != a.route));
        unserved.or_else(|| other.clone().next()).copied()
    }

    /// The tracks beside a position, one per route.
    fn tracks_beside(&self, at: Pos) -> Vec<Approach> {
        let mut found = self.beside(at);
        found.sort_unstable_by_key(|a| a.route);
        found.dedup_by_key(|a| a.route);
        found
    }

    /// Rows of the through platforms. Where double track meets single, trains
    /// heading to the double side are checked for overtaking, and those
    /// heading to the single side for passing opposing trains.
    fn through_rows(&self, through: &[&Stretch], section: &str, double_side: Option<i8>) -> (Vec<DirectionRow>, Vec<Want<'a>>) {
        let rows = match (section, double_side) {
            (SECTION_DOUBLE, _) => [1, -1].map(|s| self.overtaking_row(through, s)).into_iter().collect(),
            (SECTION_SINGLE, _) => vec![(self.passing_row(through), None)],
            (SECTION_BORDER, Some(s)) => vec![self.overtaking_row(through, s), (self.border_row(through, -s), None)],
            _ => vec![(self.unknown_row(SECTION_UNKNOWN_REASON), None)],
        };
        let (rows, wants): (Vec<DirectionRow>, Vec<Option<Want<'a>>>) = rows.into_iter().unzip();
        (rows, wants.into_iter().flatten().collect())
    }

    /// Platforms of `through` trains running as `g` has them can stop at
    /// heading to side `s`, with their way along the route.
    fn stopping(&self, g: &Graph, through: &[&Stretch], s: Option<i8>) -> Vec<(Stretch, i8)> {
        through.iter().flat_map(|p| [1i8, -1].into_iter().filter_map(move |s2| {
            let dir = self.route_dir(p, s2);
            (s.is_none_or(|s| s == s2) && g.allows(p.route, dir)).then_some(((*p).clone(), dir))
        })).collect()
    }

    /// The row of trains heading to side `s`, and the siding it wants.
    fn overtaking_row(&self, through: &[&Stretch], s: i8) -> (DirectionRow, Option<Want<'a>>) {
        let toward = self.toward(s);
        let candidates = self.stopping(self.g, through, Some(s));
        let checks: Vec<(Stretch, i8, Check)> = candidates.into_iter().map(|(p, dir)| { let c = check(self.g, &p, dir, false); (p, dir, c) }).collect();
        let fits = |p: &Stretch, c: &Check| p.end - p.start >= self.length - LENGTH_TOLERANCE && c.waiting >= self.need;
        let base = DirectionRow { toward: toward.clone(), waiting_m: waiting_on_loops(&checks), rule: "(2) 복선 통과식 역".into(), ..DirectionRow::default() };
        if let Some((p, dir, c)) = checks.iter().find(|(p, _, c)| c.bypass.is_some() && fits(p, c)) {
            let legs = &c.bypass.as_ref().expect("checked").0;
            return (self.kept(DirectionRow {
                status: STATUS_OVERTAKING.into(),
                waiting_m: Some(c.waiting.round()),
                rb_stop: self.stop_text(p, *dir, &toward),
                fast_path: self.way_text(legs),
                fast_stop: self.fast_stop(legs),
                ..base
            }), None);
        }
        if let Some((p, dir, track)) = checks.iter().filter(|(p, _, c)| fits(p, c))
            .find_map(|(p, dir, _)| self.parallel_track(p, *dir).map(|t| (p, dir, t)))
        {
            let at = Pos { route: track.route, d: track.along, dir: 1 };
            return (self.kept(DirectionRow {
                status: STATUS_OWN_TRACK.into(),
                rb_stop: self.stop_text(p, *dir, &toward),
                fast_path: self.place_text(at),
                fast_stop: self.platforms.iter().find(|q| q.route == track.route).map_or_else(|| NO_FAST_STOP.into(), |q| self.label(q)),
                ..base
            }), None);
        }
        if checks.iter().any(|c| c.2.bypass.is_some()) {
            return (self.too_short(DirectionRow { status: format!("{STATUS_NO_OVERTAKING} (유효 길이 부족)"), ..base }), None);
        }
        let status = if checks.is_empty() { "(이 방향 정차 승강장 없음)" } else { "(대피선 없음)" };
        let joint = checks.first().and_then(|(p, dir, _)| self.joint(p, *dir));
        let partner = joint.as_ref().map(|j| j.1);
        let joint = joint.map(|j| j.0);
        let template = if joint.is_some() { "4-Bypass 부분 적용 — 이 방향 연속 대피선만 (연속 4선)" } else { "2-Bypass — 이 방향 부본선 1선과 분기 2개만" };
        let mut row = DirectionRow {
            status: format!("{STATUS_NO_OVERTAKING} {status}"),
            shortfalls: vec!["선로 수 부족".into()],
            template: template.into(),
            plan: "이 방향에 부본선 1선 추가 (3단계에서 건설)".into(),
            ..base
        };
        if let Some(j) = &joint {
            row.rule = "(2) 복선 통과식 역 + (3) 이웃 역 공동 설계".into();
            row.plan = format!("{} — {j}", row.plan);
        }
        let row = self.planned(row, through);
        let want = match (checks.first(), joint) {
            _ if at_edge(&row) => None,
            (None, _) => Some(Want::Later { toward, reason: LATER_NO_STOP }),
            (Some((p, dir, _)), _) => Some(Want::Siding { toward, stop: p.clone(), dir: *dir, joined: partner }),
        };
        (row, want)
    }

    fn passing_row(&self, through: &[&Stretch]) -> DirectionRow {
        let checks: Vec<(Stretch, i8, Check)> = self.stopping(self.two_way, through, None).into_iter().map(|(p, dir)| { let c = check(self.two_way, &p, dir, true); (p, dir, c) }).collect();
        let fits = |p: &Stretch, c: &Check| {
            let room = c.bypass.as_ref().map_or(0.0, |b| b.1);
            p.end - p.start >= self.length - LENGTH_TOLERANCE && c.waiting >= self.need && room >= self.need
        };
        let base = DirectionRow { toward: "양방향".into(), rule: "(4) 단선 구간의 역".into(), ..DirectionRow::default() };
        if let Some((p, dir, c)) = checks.iter().find(|(p, _, c)| c.bypass.is_some() && fits(p, c)) {
            let legs = &c.bypass.as_ref().expect("checked").0;
            return self.kept(DirectionRow {
                status: STATUS_PASSING.into(),
                waiting_m: Some(c.waiting.round()),
                rb_stop: self.stop_text(p, *dir, &self.toward(self.side_of(p, *dir))),
                fast_path: format!("맞은편 열차: {}", self.way_text(legs)),
                fast_stop: "-".into(),
                ..base
            });
        }
        if checks.iter().any(|c| c.2.bypass.is_some()) {
            return self.too_short(DirectionRow { status: "교행 불가 (유효 길이 부족)".into(), waiting_m: waiting_on_loops(&checks), ..base });
        }
        self.planned(DirectionRow {
            status: STATUS_NO_LOOP.into(),
            shortfalls: vec!["선로 수 부족".into()],
            template: "Standard Island + 양끝 단선↔2선 분기 (2-Bypass 분기 모양 차용)".into(),
            plan: "교행선 1선과 분기 2개 추가해 2선 교행역으로 (3단계에서 건설)".into(),
            ..base
        }, through)
    }

    /// Trains heading to side `s`, where the double track ends: each direction
    /// keeps its own track up to the switch where the line becomes single, so
    /// opposing trains meet there with no loop to add. Only a platform too
    /// short for a full train stopping that way falls short.
    fn border_row(&self, through: &[&Stretch], s: i8) -> DirectionRow {
        let toward = self.toward(s);
        let base = DirectionRow { toward: toward.clone(), rule: BORDER_RULE.into(), fast_path: BORDER_MEETING.into(), fast_stop: "-".into(), ..DirectionRow::default() };
        let stops = self.stopping(self.g, through, Some(s));
        let full = stops.iter().find(|(p, _)| p.end - p.start >= self.length - LENGTH_TOLERANCE);
        match (full, stops.is_empty()) {
            (Some((p, dir)), _) => self.kept(DirectionRow { status: STATUS_PASSING.into(), rb_stop: self.stop_text(p, *dir, &toward), ..base }),
            (None, false) => self.too_short(DirectionRow { status: "교행 불가 (유효 길이 부족)".into(), ..base }),
            (None, true) => self.kept(DirectionRow { status: STATUS_PASSING.into(), rb_stop: NO_STOP_THIS_WAY.into(), ..base }),
        }
    }

    /// The stub-end part, open to side `open`: only the lines that reach its
    /// tracks and none of the `through` platforms count.
    fn stub_row(&self, stubs: &[&Stretch], through: &[&Stretch], open: i8, approaches: &[Approach]) -> DirectionRow {
        let (reach, served) = (self.reach(stubs, open), self.reach(through, open));
        let own = |of: &[usize], by: &[usize]| of.iter().filter(|j| !by.contains(j)).count();
        let own_exits = own(&reach.exits, &served.exits);
        let lines = own(&reach.stations, &served.stations).max(usize::from(through.is_empty()));
        let per = self.inputs.extras.settings.tracks_per_direction as usize;
        let (needed, current) = (lines * per, stubs.len());
        let base = DirectionRow { toward: self.toward(open), terminus: Some((lines, needed, current)), rule: "(5) 두단식 역".into(), ..DirectionRow::default() };
        if side_section(approaches) == SECTION_SINGLE {
            return self.kept(DirectionRow { status: "두단식 (단선 종착역)".into(), rule: "(1) 단선 종착역은 선로를 늘리지 않음".into(), plan: "증설 안 함 (단선 보호 신호 조정만 허용)".into(), ..base });
        }
        if own_exits > 0 {
            return self.unknown_row(STUB_LINES_CUT);
        }
        if lines == 0 {
            return self.kept(DirectionRow { status: STUB_SERVED.into(), ..base });
        }
        if current >= needed {
            return self.kept(DirectionRow { status: "두단식 기준 충족".into(), ..base });
        }
        let row = DirectionRow {
            status: "두단식 승강장 선로 부족".into(),
            shortfalls: vec!["선로 수 부족".into()],
            template: "템플릿 없음 — 2-Bypass 분기 모양과 선로 간격으로 생성".into(),
            plan: format!("승강장 선로 {}선 추가, 해당 방면 본선에 다른 방면과 교차 없이 연결 (3단계에서 연결 가능 여부 확인)", needed - current),
            ..base
        };
        self.planned(row, stubs)
    }

    fn unknown_row(&self, reason: &str) -> DirectionRow {
        DirectionRow {
            toward: UNKNOWN_TOWARD.into(),
            status: "판정 불가".into(),
            rule: "분석만 (자동 건설 안 함)".into(),
            plan: "만들지 않음".into(),
            reasons: vec![reason.to_string()],
            signals: self.signals().0,
            ..DirectionRow::default()
        }
    }

    /// A row whose station stays as it is.
    fn kept(&self, mut row: DirectionRow) -> DirectionRow {
        let (signals, short) = self.signals();
        row.signals = signals;
        if short { row.shortfalls.push("신호 구성 부족".into()); }
        if row.plan.is_empty() { row.plan = "그대로".into(); }
        if row.template.is_empty() { row.template = "-".into(); }
        row.branch_speed = "-".into();
        row
    }

    /// A row of a station whose tracks suffice but are too short: kept as it is.
    fn too_short(&self, row: DirectionRow) -> DirectionRow {
        self.kept(DirectionRow {
            shortfalls: vec!["유효 길이 부족".into()],
            rule: "(1) 보존 — 선로 수는 충분, 길이만 부족".into(),
            plan: "그대로 (선로를 늘리지 않음)".into(),
            reasons: vec!["기존 시설 길이 부족".into()],
            ..row
        })
    }

    /// A row with something to build: the checks it still needs.
    fn planned(&self, mut row: DirectionRow, platforms: &[&Stretch]) -> DirectionRow {
        row.branch_speed = BRANCH_SPEED.into();
        row.signals = NEW_SIGNALS.into();
        row.reasons.extend([SPACE_UNCHECKED.to_string(), BUILDINGS_UNCHECKED.to_string()]);
        if platforms.iter().any(|p| self.reaches_edge(p)) {
            row.reasons.insert(0, REASON_EDGE.into());
            row.plan = "만들지 않음 (지도 경계에 걸림)".into();
        }
        row
    }

    /// New tracks beside `p` would run past the end of the data.
    fn reaches_edge(&self, p: &Stretch) -> bool {
        [1, -1].into_iter().any(|s| {
            let (reached, ended) = self.g.straight_ahead(platform_end(p, self.route_dir(p, s), true), TEMPLATE_REACH);
            ended || !self.inside(point(self.inputs.net, reached))
        })
    }

    /// Why a new loop beside `p` (trains heading `dir`) must be planned with
    /// the next station, and which station (an index): their switches would
    /// overlap, or (when chosen) they are close.
    fn joint(&self, p: &Stretch, dir: i8) -> Option<(String, usize)> {
        let s = &self.inputs.extras.settings;
        let close = if self.inputs.extras.reinforce.is_some_and(|r| r.join_close_stations) { s.joint_distance_m } else { 0.0 };
        let reach = close.max(2.0 * TEMPLATE_REACH);
        let found = self.g.search(&[platform_end(p, dir, true)], 1, reach, None);
        let (gap, next) = found.legs.iter().filter_map(|l| self.station_entered(l)).min_by(|a, b| a.0.total_cmp(&b.0))?;
        let name = &self.stations[next].name;
        let why = if gap < 2.0 * TEMPLATE_REACH {
            format!("{name}까지 {gap:.0} m: 새 분기부가 겹쳐 연속 대피선으로 함께 만들어 봄 (안 되면 역마다 따로)")
        } else if gap < close {
            format!("{name}까지 {gap:.0} m: 연속 4선화 옵션으로 연속 대피선을 함께 만들어 봄 (안 되면 역마다 따로)")
        } else {
            return None;
        };
        Some((why, next))
    }

    /// The station side a train on `p` heading `dir` leaves towards.
    fn side_of(&self, p: &Stretch, dir: i8) -> i8 {
        if self.route_dir(p, 1) == dir { 1 } else { -1 }
    }

    /// The nearest station on side `s`, roughly along the station's axis.
    fn toward(&self, s: i8) -> String {
        self.towards[usize::from(s < 0)].clone()
    }

    /// The first other station on each way the tracks leaving side `s` part
    /// into, nearest first, on tracks worked either way, and how far the
    /// nearest is.
    fn next_along(&self, s: i8) -> (String, f64) {
        let mut found = self.first_stations_from(&self.platforms, s).0;
        found.sort_by(|a, b| a.0.total_cmp(&b.0));
        let gap = found.first().map_or(f64::INFINITY, |f| f.0);
        let mut names: Vec<&str> = Vec::new();
        for (_, j) in found {
            let name = self.stations[j].name.as_str();
            if !names.contains(&name) { names.push(name); }
        }
        let text = if names.is_empty() { NO_NEXT_STATION.into() } else { names.iter().take(MAX_TOWARD_NAMES).copied().collect::<Vec<_>>().join(" / ") };
        (text, gap)
    }

    /// The stations first reached past side `s` of `platforms`, each way
    /// trains may run, and the tracks that leave the area before any.
    fn first_stations_from(&self, platforms: &[&Stretch], s: i8) -> (Vec<(f64, usize)>, Vec<usize>) {
        let starts: Vec<Pos> = platforms.iter().map(|p| platform_end(p, self.route_dir(p, s), true)).collect();
        [1, -1].into_iter()
            .map(|forward| self.first_stations(&self.g.search(&starts, forward, TOWARD_REACH, None).legs))
            .fold((Vec::new(), Vec::new()), |(mut all, mut out), (found, left)| {
                all.extend(found);
                out.extend(left);
                (all, out)
            })
    }

    /// The lines past side `s` of `platforms`, told apart by the station each
    /// reaches first.
    fn reach(&self, platforms: &[&Stretch], s: i8) -> Reach {
        if platforms.is_empty() { return Reach::default(); }
        let (found, mut exits) = self.first_stations_from(platforms, s);
        let mut stations: Vec<usize> = found.into_iter().map(|f| f.1).collect();
        for v in [&mut stations, &mut exits] {
            v.sort_unstable();
            v.dedup();
        }
        Reach { stations, exits }
    }

    /// Other stations a search reaches with no other station before them on
    /// the way and how far, and the tracks that run off the area first.
    fn first_stations(&self, legs: &[Leg]) -> (Vec<(f64, usize)>, Vec<usize>) {
        let entered: Vec<Option<(f64, usize)>> = legs.iter().map(|l| self.station_entered(l)).collect();
        let clear_before = |mut parent: Option<usize>| {
            while let Some(i) = parent {
                if entered[i].is_some() { return false; }
                parent = legs[i].parent;
            }
            true
        };
        let stations = legs.iter().zip(&entered).filter_map(|(l, e)| e.filter(|_| clear_before(l.parent))).collect();
        let exits = legs.iter().zip(&entered)
            .filter(|(l, e)| e.is_none() && clear_before(l.parent) && !self.inside(point(self.inputs.net, Pos { route: l.route, d: l.to, dir: 1 })))
            .map(|(l, _)| l.route)
            .collect();
        (stations, exits)
    }

    /// The nearest other station whose platform a leg runs onto, and how far.
    fn station_entered(&self, l: &Leg) -> Option<(f64, usize)> {
        let (lo, hi) = (l.from.min(l.to), l.from.max(l.to));
        self.stations.iter().enumerate().filter(|(j, _)| *j != self.index).flat_map(|(j, st)| {
            st.members.iter().map(|&i| &self.inputs.stretches[i])
                .filter(move |pl| pl.route == l.route && hi >= pl.start && lo <= pl.end)
                .map(move |pl| {
                    let entry = if l.dir > 0 { l.from.max(pl.start) } else { l.from.min(pl.end) };
                    (l.start + (entry - l.from).abs(), j)
                })
        }).min_by(|a, b| a.0.total_cmp(&b.0))
    }

    fn label(&self, p: &Stretch) -> String {
        let k = self.platforms.iter().position(|q| q.route == p.route && q.start == p.start).map_or(0, |k| k + 1);
        match &self.inputs.net.routes[p.route].attrs_at((p.start + p.end) / 2.0).track_ref {
            Some(r) => format!("{k}번 승강장 (선로 {r})"),
            None => format!("{k}번 승강장"),
        }
    }

    fn stop_text(&self, p: &Stretch, dir: i8, toward: &str) -> String {
        let (lat, lon) = lat_lon(point(self.inputs.net, platform_end(p, dir, true)));
        format!("{} · {lat:.5}, {lon:.5}에 정차 · {toward} 방향", self.label(p))
    }

    fn way_text(&self, legs: &[Leg]) -> String {
        middle(legs).map_or_else(|| "-".into(), |at| self.place_text(at))
    }

    fn place_text(&self, at: Pos) -> String {
        let (lat, lon) = lat_lon(point(self.inputs.net, at));
        match &self.inputs.net.routes[at.route].attrs_at(at.d).track_ref {
            Some(r) => format!("선로 {r} ({lat:.5}, {lon:.5})"),
            None => format!("옆 선로 ({lat:.5}, {lon:.5})"),
        }
    }

    /// Where a fast train stopping here would stop: a platform on its own way, if any.
    fn fast_stop(&self, legs: &[Leg]) -> String {
        self.platforms.iter().find(|p| legs.iter().any(|l| l.route == p.route && l.from.min(l.to) < p.end && l.from.max(l.to) > p.start))
            .map_or_else(|| NO_FAST_STOP.into(), |p| self.label(p))
    }

    /// The signal state, and whether it falls short.
    fn signals(&self) -> (String, bool) {
        if !self.inputs.extras.place_signals {
            return ("신호 자동 배치 꺼짐 — 신호 없음".into(), true);
        }
        let at = lat_lon(self.stations[self.index].centre);
        let near = self.inputs.unresolved.iter().any(|&p| ground_gap(p, at) <= UNRESOLVED_NEAR);
        if near {
            ("단선 교착 방지 미해결 — 예전 양방향 신호 유지".into(), true)
        } else {
            ("자동 배치 신호 그대로 (조정 없음)".into(), false)
        }
    }

    fn conflict(&self) -> Option<String> {
        self.platforms.iter().find_map(|p| direction_conflict(self.inputs.lines, p.route, self.inputs.features))
            .map(|_| "OSM 진행 방향(railway:preferred_direction)이 통행 방향 설정과 다름 — 지금 신호는 OSM 방향을 따름".into())
    }

    /// A main-line track of the station's own kind: an S-Bahn's tracks do
    /// not count as more tracks of the main line beside it, nor the reverse.
    fn same_kind(&self, attrs: &PointAttrs) -> bool {
        attrs.category == self.category && attrs.is_main_line()
    }
}

/// The row is not built for running past the end of the data.
fn at_edge(row: &DirectionRow) -> bool {
    row.reasons.first().is_some_and(|r| r == REASON_EDGE)
}

/// The longest room to wait on a platform track another train can get
/// past. A platform on the only track has none: the train there blocks the
/// line, however far the next switch is.
fn waiting_on_loops(checks: &[(Stretch, i8, Check)]) -> Option<f64> {
    checks.iter().filter(|c| c.2.bypass.is_some()).map(|c| c.2.waiting).reduce(f64::max).map(f64::round)
}

/// The section a side's tracks make: one two-way track, or one-way tracks
/// for each direction, however many tracks and lines there are (a junction
/// or a four-track line counts as double track).
fn side_section(tracks: &[Approach]) -> &'static str {
    let one_way = |out: bool| tracks.iter().any(|t| t.outward == out && t.inward != out);
    match tracks {
        _ if one_way(true) && one_way(false) => SECTION_DOUBLE,
        [a] if a.outward && a.inward => SECTION_SINGLE,
        _ => SECTION_UNCERTAIN,
    }
}

/// The section of a station from those of its two sides.
fn joined(a: &'static str, b: &'static str) -> &'static str {
    match (a, b) {
        _ if a == b => a,
        (SECTION_DOUBLE, SECTION_SINGLE) | (SECTION_SINGLE, SECTION_DOUBLE) => SECTION_BORDER,
        _ => SECTION_UNCERTAIN,
    }
}

/// Lines on one side: tracks within `LINE_GAP` of each other form one.
fn line_count(net: &Network, tracks: &[Approach]) -> usize {
    let gap = |a: &Approach, b: &Approach| {
        let geom = &net.routes[b.route].geom;
        geom.project_range(a.point, 0, geom.pts.len()).map_or(f64::INFINITY, |p| p.offset)
    };
    let mut label: Vec<usize> = (0..tracks.len()).collect();
    for a in 0..tracks.len() {
        for b in a + 1..tracks.len() {
            if gap(&tracks[a], &tracks[b]) > LINE_GAP { continue; }
            let (la, lb) = (label[a], label[b]);
            label.iter_mut().filter(|l| **l == lb).for_each(|l| *l = la);
        }
    }
    label.sort_unstable();
    label.dedup();
    label.len()
}
