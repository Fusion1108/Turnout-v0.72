//! Station reinforcement: for every rail station of an import, whether a
//! faster train can overtake a stopping one in each direction (double
//! track), whether trains can pass each other (single track), whether a
//! stub-end station has enough platform tracks, and what would have to be
//! built. Judged on the tracks about to be written, from how they connect,
//! not from station importance. Analysis only unless building is chosen;
//! then, for now, single-track stations without a passing loop get one, and
//! each direction of a double-track station without a passing siding one.

mod construction;
mod graph;
mod passing;
mod report;
mod rounds;
mod station;
mod synthesis;

pub use report::{Bottleneck, DirectionRow, ReinforcementReport, StationAnalysis};
pub(super) use rounds::{build, Plans};

use std::collections::hash_map::DefaultHasher;
use std::hash::{Hash, Hasher};

use crate::geo::mercator_to_latlon;
use crate::types::StationGroup;

use super::catalog::Category;
use super::features::Features;
use super::geometry::dist;
use super::network::Network;
use super::platforms::Stretch;
use super::settings::ImportExtras;
use super::signals::Lines;
use graph::Graph;
use station::{Station, Want};

/// Stations this close (m) to a single-track line lie on it.
const ON_LINE: f64 = 100.0;
/// Single-track lines shorter than this (m) are not listed as bottlenecks.
const MIN_BOTTLENECK_LINE: f64 = 1000.0;
const TEMPLATE_NAME: &str = "Lagcom's Standard Stations (Right Hand), 파일 버전 71";
const STATUS_PASSING: &str = "교행 가능";
const STATUS_OVERTAKING: &str = "추월 가능";
const STATUS_NO_OVERTAKING: &str = "추월 불가";
/// Single track station that has no loop to pass on.
const STATUS_NO_LOOP: &str = "교행 불가 (교행선 없음)";
/// Name of a station OSM gives no name.
const UNNAMED: &str = "이름 없는 역";
/// Track ends closer than this (m) to the selected area's edge are where the data stops.
const BOUNDARY_MARGIN: f64 = 50.0;
const METERS_PER_DEGREE: f64 = 111_320.0;

/// Everything the analysis reads.
pub(super) struct Inputs<'a> {
    pub net: &'a Network,
    pub lines: &'a Lines<'a>,
    pub features: &'a Features,
    pub stretches: &'a [Stretch],
    pub groups: &'a [StationGroup],
    pub members: &'a [Vec<usize>],
    pub extras: &'a ImportExtras,
    pub unresolved: &'a [(f64, f64)],
    /// Size and fingerprint of the OSM data.
    pub digest: &'a str,
    /// Plan what is to be built.
    pub build: bool,
}

/// The analysis, and in building mode what is to be built.
pub(super) fn analyse(inputs: &Inputs) -> (ReinforcementReport, Plans) {
    let graph = Graph::new(inputs.net, &inputs.lines.dirs);
    let tagged = inputs.lines.tagged_dirs(inputs.features);
    let two_way = graph.with_dirs(&tagged);
    let stations: Vec<Station> = inputs.groups.iter().zip(inputs.members)
        .filter(|(_, m)| m.iter().any(|&i| inputs.stretches[i].category == Category::Rail))
        .map(|(g, m)| Station::new(g, m.clone()))
        .collect();
    let (analysed, wanted): (Vec<StationAnalysis>, Vec<_>) = (0..stations.len())
        .map(|i| station::analyse(inputs, [&graph, &two_way], &stations, i))
        .unzip();
    let mut plans = Plans::default();
    if inputs.build {
        for (station, want) in stations.iter().zip(&wanted).flat_map(|(s, wants)| wants.iter().map(move |w| (s, w))) {
            plans.add(plan(inputs, station, want));
        }
    }
    let unmet = analysed.iter().flat_map(|s| s.rows.iter()
        .filter(|r| r.status.starts_with(STATUS_NO_OVERTAKING))
        .map(move |r| format!("{} → {}", s.name, r.toward)))
        .collect();
    let uncertain = analysed.iter().filter(|s| s.section == station::SECTION_UNCERTAIN || s.shape == station::SHAPE_UNKNOWN).count();
    let report = ReinforcementReport {
        basis: basis(inputs),
        bottlenecks: bottlenecks(inputs, &stations, &analysed),
        stations: analysed,
        unmet,
        uncertain,
        analysis_only: !inputs.build,
        built: Vec::new(),
    };
    (report, plans)
}

/// The plan for what `station` wants, or why there is none.
fn plan(inputs: &Inputs, station: &Station, want: &Want) -> Result<construction::Plan, rounds::Refusal> {
    let refusal = |toward: Option<&String>, reason: String| rounds::Refusal { station: station.name.clone(), at: lat_lon(station.centre), toward: toward.cloned(), reason };
    match want {
        Want::Loop(through) => construction::plan_loop(inputs, &station.name, station.centre, through).map_err(|r| refusal(None, r)),
        Want::Siding { toward, stop, dir } => {
            let platforms: Vec<&Stretch> = station.members.iter().map(|&i| &inputs.stretches[i]).filter(|p| p.category == Category::Rail).collect();
            construction::plan_siding(inputs, &station.name, station.centre, toward, stop, *dir, &platforms).map_err(|r| refusal(Some(toward), r))
        }
        Want::Later { toward, reason } => Err(refusal(Some(toward), (*reason).to_string())),
    }
}

/// What the analysis was based on, to tell later whether it still holds.
fn basis(inputs: &Inputs) -> Vec<(String, String)> {
    let s = &inputs.extras.settings;
    let side = if s.left_hand_traffic { "좌측 통행 (우측통행판을 좌우 반전해 적용)" } else { "우측 통행" };
    let area = inputs.extras.area.map_or("선택 영역 정보 없음".to_string(), |(a, b, c, d)| format!("{a:.5}, {b:.5} – {c:.5}, {d:.5}"));
    let joined = if inputs.extras.reinforce.is_some_and(|r| r.join_close_stations) { format!("켬 ({:.0} m 미만)", s.joint_distance_m) } else { "꺼짐 (분기부가 겹칠 때만)".into() };
    [
        ("입력 데이터", inputs.digest.to_string()),
        ("분석 영역", area),
        ("기준 길이 L (일반철도 승강장)", format!("{:.0} m", s.rail_platform_length_m)),
        ("앞뒤 정차 여유", format!("각 {:.0} m", s.stop_margin_m)),
        ("두단식 방면당 승강장 선로", format!("{}선 (최소 시설 기준, 수용량 계산 아님)", s.tracks_per_direction)),
        ("가까운 역 사이 연속 4선화", joined),
        ("통행 방향", side.to_string()),
        ("템플릿", TEMPLATE_NAME.to_string()),
        ("모드", if inputs.build { "자동 건설 (단선 역 교행선·복선 역 대피선)" } else { "분석만 (시설은 바꾸지 않음)" }.to_string()),
        ("건물", "건물 충돌 미검사".to_string()),
        ("도로·물", "조회 안 함 — 공간 미검증".to_string()),
        ("RB 종착 후보", "노선(route=train) 정보를 받지 않아 판정 안 함".to_string()),
        ("게임 버전", "미확인".to_string()),
    ].into_iter().map(|(k, v)| (k.to_string(), v)).collect()
}

/// Longest single track between passing stations on each two-way rail line.
fn bottlenecks(inputs: &Inputs, stations: &[Station], analysed: &[StationAnalysis]) -> Vec<Bottleneck> {
    let passing: Vec<usize> = (0..stations.len())
        .filter(|&i| analysed[i].rows.iter().any(|r| r.status == STATUS_PASSING))
        .collect();
    inputs.net.routes.iter().enumerate()
        .filter(|(ri, r)| inputs.lines.dirs[*ri].len() == 2 && r.geom.len() >= MIN_BOTTLENECK_LINE
            && r.attrs_at(r.geom.len() / 2.0).category == Category::Rail)
        .filter_map(|(_, route)| {
            let mut on: Vec<(f64, usize)> = passing.iter().filter_map(|&i| {
                let p = route.geom.project_range(stations[i].centre, 0, route.geom.pts.len())?;
                (p.offset <= ON_LINE).then_some((p.along, i))
            }).collect();
            on.sort_by(|a, b| a.0.total_cmp(&b.0));
            on.windows(2).max_by(|a, b| (a[1].0 - a[0].0).total_cmp(&(b[1].0 - b[0].0))).map(|w| Bottleneck {
                from: analysed[w[0].1].name.clone(),
                to: analysed[w[1].1].name.clone(),
                length_m: (w[1].0 - w[0].0).round(),
            })
        })
        .collect()
}

/// Size and fingerprint of the OSM data an analysis read.
pub(super) fn digest(json: &str) -> String {
    let mut hasher = DefaultHasher::new();
    json.hash(&mut hasher);
    format!("{} bytes, 지문 {:016x}", json.len(), hasher.finish())
}

/// `(lat, lon)` of a Mercator point.
fn lat_lon(p: (f64, f64)) -> (f64, f64) {
    mercator_to_latlon(p.0, p.1)
}

/// Ground distance (m) between two nearby `(lat, lon)` points.
fn ground_gap(a: (f64, f64), b: (f64, f64)) -> f64 {
    let cos = a.0.to_radians().cos();
    dist((a.0 * METERS_PER_DEGREE, a.1 * METERS_PER_DEGREE * cos), (b.0 * METERS_PER_DEGREE, b.1 * METERS_PER_DEGREE * cos))
}

/// The Mercator point lies inside the selected `area`, clear of its edge.
fn inside(area: Option<(f64, f64, f64, f64)>, p: (f64, f64)) -> bool {
    let Some((south, west, north, east)) = area else { return true };
    let (lat, lon) = lat_lon(p);
    let dlat = BOUNDARY_MARGIN / METERS_PER_DEGREE;
    let dlon = dlat / lat.to_radians().cos();
    lat > south + dlat && lat < north - dlat && lon > west + dlon && lon < east - dlon
}
