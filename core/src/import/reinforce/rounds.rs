//! Building the plans and checking them: the OSM data with the planned
//! facilities is imported again, and each station is analysed afresh. A
//! station or direction that does not come out as planned (passing or
//! overtaking possible, one more platform track, no more unresolved single
//! track around it, the main track's curves as wide as before in the game)
//! loses its plan as a whole, and the rest are imported again without it.

use serde_json::Value;

use crate::error::{CoreError, Result};
use crate::geo::latlon_to_mercator;
use crate::nrc1::NrclipFile;

use super::super::geometry::{bbox, dist, point_polyline_dist};
use super::super::join::blueprint_lines;
use super::super::ImportOutput;
use super::construction::{Line, Plan, Stop, LOOP_RADIUS};
use super::report::ReinforcementReport;
use super::synthesis::with_plans;
use super::report::DirectionRow;
use super::{ground_gap, STATUS_NO_LOOP, STATUS_NO_OVERTAKING, STATUS_OVERTAKING, STATUS_PASSING, UNNAMED};

/// Imports with the plans at most this many times, dropping the failed ones each time.
const MAX_ROUNDS: usize = 3;
/// A station found again after building lies this close (m) to where it was.
const SAME_STATION: f64 = 300.0;
/// Unresolved single track this close (m) to a station counts against its plan.
const CHECK_RADIUS: f64 = 1000.0;
/// The game's track this close (m) to the main track's line is on it.
const ON_MAIN: f64 = 0.5;
/// A run of linked tracks along this share of the line is the main track
/// (the new loop runs that close to it only by its switches).
const MAIN_SHARE: f64 = 0.25;
/// Points per curve where the game's track is read.
const CURVE_SAMPLES: u32 = 16;
/// Curves at least this wide (m) are as fast as straight track: at about 1 m/s² of
/// lateral acceleration they allow over 350 km/h, so the track kind, not the curve,
/// limits the speed.
const STRAIGHT_RADIUS: f64 = 10_000.0;
/// Share of the main track's tightest radius lost to rounding that still counts as kept.
const RADIUS_TOLERANCE: f64 = 0.01;
const BASIS_INPUT: &str = "입력 데이터";
const BASIS_MODE: &str = "모드";
const NOT_FOUND: &str = "건설 후 역을 다시 찾지 못함";
const PLATFORM_ELSEWHERE: &str = "새 승강장이 이 역에 붙지 않음";
const STILL_NO_PASSING: &str = "건설 후 다시 분석해도 교행 불가";
const STILL_NO_OVERTAKING: &str = "건설 후 다시 분석해도 이 방향 추월 불가";
const MORE_UNRESOLVED: &str = "건설 후 단선 교착 방지 미해결 구간이 늘어남";
const MAIN_LOST: &str = "건설 후 본선을 다시 찾지 못함";
const MAIN_SLOWER: &str = "본선 곡선이 급해져 속도가 떨어짐";
const MORE_SLOWED: &str = "건설 후 평면교차 감속 구간이 늘어남";
const IMPORT_FAILED: &str = "건설한 데이터를 가져오지 못함";
const TOO_MANY_ROUNDS: &str = "검증 반복 한도 초과";
const OVERLAPS: &str = "다른 역의 새 시설과 겹침";
const BUILT_PLAN: &str = "교행선 1선·분기 2개·승강장 1개 자동 건설 (건설 후 다시 분석: 교행 가능)";
const BUILT_TEMPLATE: &str = "Standard Island 간격 + 양끝 단선↔2선 분기 (2-Bypass 분기 모양 차용, 실제 선로 따라 휨)";
const BUILT_SIDING: &str = "대피선 1선·분기 2개 자동 건설 (건설 후 다시 분석: 이 방향 추월 가능)";
const BUILT_SIDING_PLATFORM: &str = " — 새 승강장 1개";
const BUILT_SIDING_SHARED: &str = " — 바깥 기존 승강장을 섬식으로 함께 씀";
const BUILT_SIDING_TEMPLATE: &str = "2-Bypass — 이 방향 부본선 1선과 분기 2개만 (실제 선로 따라 휨, 본선 바깥쪽)";
const BUILT_JOINT: &str = "이웃 역과 함께 쓰는 연속 대피선 1선·분기 2개 자동 건설 (건설 후 다시 분석: 이 방향 추월 가능)";
const BUILT_JOINT_TEMPLATE: &str = "4-Bypass 부분 적용 — 이 방향 연속 대피선만 (연속 4선, 실제 선로 따라 휨, 본선 바깥쪽)";
const UNCHECKED: &str = "도로·물·건물 미검사 — 게임에서 건설 가능 여부 미확인";
const LOOP_DIRECTION: &str = "본선은 단선 그대로라 방향 태그 없음 (교행선에만 방향 태그)";
const SIDING_DIRECTION: &str = "대피선은 이 방향 본선의 진행 방향을 이어받음 (방향 태그)";
const MODE: &str = "자동 건설 (단선 역 교행선·복선 역 대피선)";

/// A station whose loop is not built, and why.
#[derive(Debug, Clone)]
pub(super) struct Refusal {
    pub station: String,
    pub at: (f64, f64),
    /// Where the trains a refused siding was for head; none for a loop.
    pub toward: Option<String>,
    pub reason: String,
}

/// What the first import planned.
#[derive(Debug, Default)]
pub(in super::super) struct Plans {
    pub(super) planned: Vec<Plan>,
    pub(super) refused: Vec<Refusal>,
}

impl Plans {
    /// Plans one after another, refusing one that takes ground an earlier one took.
    pub(super) fn add(&mut self, plan: std::result::Result<Plan, Vec<Refusal>>) {
        match plan {
            Ok(p) if self.planned.iter().any(|q| q.overlaps(&p)) => self.refused.extend(refusals(&p, OVERLAPS)),
            Ok(p) => self.planned.push(p),
            Err(r) => self.refused.extend(r),
        }
    }
}

/// A refusal for each station `p` serves.
fn refusals<'a>(p: &'a Plan, reason: &'a str) -> impl Iterator<Item = Refusal> + 'a {
    p.stops.iter().map(move |s| Refusal { station: s.station.clone(), at: s.at, toward: s.toward.clone(), reason: reason.to_string() })
}

/// Build what `first`, the import of `json`, planned and check it, importing
/// again with `run`. Returns the import with every plan that holds, or
/// `first` when none does, with the outcome in its report.
pub(in super::super) fn build(
    json: &str,
    first: ImportOutput,
    plans: Plans,
    run: &dyn Fn(&str) -> Result<ImportOutput>,
    on_progress: &dyn Fn(&str),
) -> Result<ImportOutput> {
    let Plans { mut planned, mut refused } = plans;
    let data: Value = serde_json::from_str(json).map_err(|e| CoreError::Parse { format: "osm", detail: e.to_string() })?;
    let before = first.report.reinforcement.clone().unwrap_or_default();
    let first_lines = game_lines(&first);
    for _ in 0..MAX_ROUNDS {
        if planned.is_empty() { break; }
        on_progress("Building passing loops and sidings...");
        let out = match run(&with_plans(&data, &planned).to_string()) {
            Ok(out) => out,
            Err(e) => {
                let reason = format!("{IMPORT_FAILED}: {e}");
                refused.extend(planned.iter().flat_map(|p| refusals(p, &reason)));
                planned.clear();
                break;
            }
        };
        let after = Pass { report: out.report.reinforcement.clone().unwrap_or_default(), unresolved: &out.report.unresolved_single_track, slowed: slowed(&out), lines: game_lines(&out) };
        let was = Pass { report: before.clone(), unresolved: &first.report.unresolved_single_track, slowed: slowed(&first), lines: first_lines.clone() };
        let added = |s: &Stop| planned.iter().flat_map(|q| &q.stops).filter(|t| t.station == s.station && t.at == s.at).count();
        let checked: Vec<_> = planned.iter().map(|p| check(&was, &after, p, &added)).collect();
        let (held, failed): (Vec<_>, Vec<_>) = planned.into_iter().zip(checked)
            .partition(|(_, r)| r.is_ok());
        if failed.is_empty() {
            let built: Vec<(Plan, [f64; 2])> = held.into_iter().filter_map(|(p, r)| Some((p, r.ok()?))).collect();
            return Ok(finished(out, &built, &refused, &before));
        }
        planned = held.into_iter().map(|(p, _)| p).collect();
        refused.extend(failed.iter().flat_map(|(p, r)| refusals(p, r.as_ref().err().map_or("", String::as_str))));
    }
    refused.extend(planned.iter().flat_map(|p| refusals(p, TOO_MANY_ROUNDS)));
    Ok(finished(first, &[], &refused, &before))
}

/// One import as the checks read it.
struct Pass<'a> {
    report: ReinforcementReport,
    unresolved: &'a [(f64, f64)],
    /// `(lat, lon)` of the stretches slowed where tracks cross level.
    slowed: Vec<(f64, f64)>,
    /// The game's tracks, each run of linked tracks a line (Mercator).
    lines: Vec<Line>,
}

/// Whether every station of `plan` came out as planned, each with `added`
/// new platform tracks in all, with the main track's tightest radius (m)
/// before and after, else why not.
fn check(before: &Pass, after: &Pass, plan: &Plan, added: &dyn Fn(&Stop) -> usize) -> std::result::Result<[f64; 2], String> {
    let (Some(r0), Some(r1)) = (main_radius(&before.lines, plan), main_radius(&after.lines, plan)) else { return Err(MAIN_LOST.into()) };
    plan.stops.iter().try_for_each(|stop| check_stop(before, after, stop, added(stop)))?;
    if r1 < r0.min(STRAIGHT_RADIUS) * (1.0 - RADIUS_TOLERANCE) {
        return Err(format!("{MAIN_SLOWER} (최소 곡선반경 {} → {})", radius_text(r0), radius_text(r1)));
    }
    Ok([r0, r1])
}

/// Whether station `stop` came out as planned, with `added` new platform
/// tracks in all, else why not.
fn check_stop(before: &Pass, after: &Pass, stop: &Stop, added: usize) -> std::result::Result<(), String> {
    let (Some(was), Some(now)) = (find(&before.report, &stop.station, stop.at), find(&after.report, &stop.station, stop.at)) else { return Err(NOT_FOUND.into()) };
    let (was, now) = (&before.report.stations[was], &after.report.stations[now]);
    let near = |list: &[(f64, f64)]| list.iter().filter(|&&p| ground_gap(p, stop.at) <= CHECK_RADIUS).count();
    if now.platform_tracks != was.platform_tracks + added {
        Err(PLATFORM_ELSEWHERE.into())
    } else if !now.rows.iter().any(|r| works(r, stop)) {
        Err(if stop.toward.is_some() { STILL_NO_OVERTAKING } else { STILL_NO_PASSING }.into())
    } else if near(after.unresolved) > near(before.unresolved) {
        Err(MORE_UNRESOLVED.into())
    } else if near(&after.slowed) > near(&before.slowed) {
        Err(MORE_SLOWED.into())
    } else {
        Ok(())
    }
}

/// The row is the one `stop` is for, and trains pass or overtake there.
fn works(row: &DirectionRow, stop: &Stop) -> bool {
    match &stop.toward {
        Some(toward) => &row.toward == toward && row.status.starts_with(STATUS_OVERTAKING),
        None => row.status == STATUS_PASSING,
    }
}

/// The row is the one `toward` names, with what it lacked.
fn lacked(row: &DirectionRow, toward: Option<&String>) -> bool {
    match toward {
        Some(toward) => &row.toward == toward && row.status.starts_with(STATUS_NO_OVERTAKING),
        None => row.status == STATUS_NO_LOOP,
    }
}

/// Where an import slows tracks down for level crossings.
fn slowed(out: &ImportOutput) -> Vec<(f64, f64)> {
    out.report.downgrades.iter().map(|d| (d.lat, d.lon)).collect()
}

/// The game's tracks of an import, each run of linked tracks a line.
fn game_lines(out: &ImportOutput) -> Vec<Line> {
    NrclipFile::from_bytes(&out.bytes).map(|file| {
        blueprint_lines(&file, CURVE_SAMPLES).into_iter()
            .map(|line| line.into_iter().map(|(lat, lon)| latlon_to_mercator(lat, lon)).collect())
            .collect()
    }).unwrap_or_default()
}

/// Tightest radius (m) of the game's main track along the plan's stretch of
/// it, `None` when no run of tracks follows it.
fn main_radius(lines: &[Line], plan: &Plan) -> Option<f64> {
    let reach = ON_MAIN / plan.scale;
    let area = bbox(plan.main.iter().copied(), reach);
    let inside = |p: &(f64, f64)| p.0 > area.0 && p.0 < area.2 && p.1 > area.1 && p.1 < area.3;
    let near = |p: (f64, f64), line: &[(f64, f64)]| point_polyline_dist(p, line) <= reach;
    let on_main: Vec<&Line> = lines.iter()
        .filter(|line| line.iter().any(inside))
        .filter(|line| plan.main.iter().filter(|&&p| near(p, line)).count() as f64 >= plan.main.len() as f64 * MAIN_SHARE)
        .collect();
    (!on_main.is_empty()).then(|| on_main.iter()
        .flat_map(|line| line.windows(3).filter(|w| inside(&w[1]) && near(w[1], &plan.main)).map(|w| circumradius(w[0], w[1], w[2]) * plan.scale))
        .fold(f64::INFINITY, f64::min))
}

/// Radius of the circle through three points, infinite when they lie on a line.
fn circumradius(a: (f64, f64), b: (f64, f64), c: (f64, f64)) -> f64 {
    let cross = ((b.0 - a.0) * (c.1 - a.1) - (b.1 - a.1) * (c.0 - a.0)).abs();
    if cross == 0.0 { f64::INFINITY } else { dist(a, b) * dist(b, c) * dist(a, c) / (2.0 * cross) }
}

/// A radius for the report: wide curves read as straight.
fn radius_text(r: f64) -> String {
    if r >= STRAIGHT_RADIUS { "직선".into() } else { format!("{r:.0} m") }
}

/// Index of the station `name` near `at` in a report. A station without a
/// name is named by its place, which building may move a little.
fn find(report: &ReinforcementReport, name: &str, at: (f64, f64)) -> Option<usize> {
    let unnamed = name.starts_with(UNNAMED);
    report.stations.iter().enumerate()
        .filter(|(_, s)| s.name == name || (unnamed && s.name.starts_with(UNNAMED)))
        .map(|(i, s)| (ground_gap((s.lat, s.lon), at), i))
        .filter(|(gap, _)| *gap <= SAME_STATION)
        .min_by(|a, b| a.0.total_cmp(&b.0))
        .map(|(_, i)| i)
}

/// The import `out` with what was built, with the main track's tightest
/// radius before and after, and what was not, written into its report.
fn finished(mut out: ImportOutput, built: &[(Plan, [f64; 2])], refused: &[Refusal], first: &ReinforcementReport) -> ImportOutput {
    let Some(report) = out.report.reinforcement.as_mut() else { return out };
    let input = first.basis.iter().find(|(k, _)| k == BASIS_INPUT).map(|(_, v)| v.clone());
    for (k, v) in &mut report.basis {
        match k.as_str() {
            BASIS_INPUT => if let Some(input) = &input { v.clone_from(input); },
            BASIS_MODE => *v = format!("{MODE} — 건설 {}곳, 만들지 않음 {}곳", built.len(), refused.len()),
            _ => {}
        }
    }
    for (plan, radii) in built {
        let joint = plan.stops.len() > 1;
        for stop in &plan.stops {
            mark_built(report, stop, joint, *radii);
        }
    }
    for r in refused {
        let Some(i) = find(report, &r.station, r.at) else { continue };
        report.stations[i].rows.iter_mut().filter(|row| lacked(row, r.toward.as_ref())).for_each(|row| {
            row.plan = format!("만들지 않음 — {}", r.reason);
            row.reasons.insert(0, r.reason.clone());
        });
    }
    out
}

/// Write into `report` what was built for `stop`, on a siding shared with
/// other stations when `joint`, with the main track's tightest radius
/// before and after.
fn mark_built(report: &mut ReinforcementReport, stop: &Stop, joint: bool, [r0, r1]: [f64; 2]) {
    let Some(i) = find(report, &stop.station, stop.at) else { return };
    let speed = format!(
        "새 분기: 곡선반경 ≈{LOOP_RADIUS:.0} m (같은 방법으로 잰 템플릿 ≈970–1040 m보다 완만) → 추정 ≈110 km/h 이상, 게임 미검증 / 본선: 최소 곡선반경 {} → {} (선로 위치 그대로, 분기점만 추가) → 속도 유지",
        radius_text(r0), radius_text(r1),
    );
    let platform = if stop.platform.is_some() { BUILT_SIDING_PLATFORM } else { BUILT_SIDING_SHARED };
    let (text, template, direction) = match (&stop.toward, joint) {
        (None, _) => (BUILT_PLAN.to_string(), BUILT_TEMPLATE, LOOP_DIRECTION),
        (Some(_), false) => (format!("{BUILT_SIDING}{platform}"), BUILT_SIDING_TEMPLATE, SIDING_DIRECTION),
        (Some(_), true) => (format!("{BUILT_JOINT}{platform}"), BUILT_JOINT_TEMPLATE, SIDING_DIRECTION),
    };
    report.stations[i].rows.iter_mut().filter(|r| works(r, stop)).for_each(|row| {
        row.plan.clone_from(&text);
        row.template = template.into();
        row.branch_speed.clone_from(&speed);
        row.reasons = vec![UNCHECKED.into(), direction.into()];
    });
    report.built.push(stop.toward.as_ref().map_or_else(|| stop.station.clone(), |t| format!("{} → {t}", stop.station)));
}
