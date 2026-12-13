//! What the station reinforcement analysis found, shown after an import and
//! saved as CSV next to the blueprint.

use serde::{Deserialize, Serialize};

/// Excel reads a UTF-8 CSV with Korean text only after this mark.
const BYTE_ORDER_MARK: &str = "\u{feff}";
const CSV_HEADER: [&str; 23] = [
    "역", "위도", "경도", "방향(인접 역)", "구간 종류", "역 모양", "방면 수", "승강장 선로 수", "승강장 길이(m)",
    "현재 상태", "유효 대기 길이(m)", "부족 항목", "적용 규칙", "템플릿·적용 부분", "보강 계획",
    "분기 경로 제한속도", "기존 신호 조정", "미충족 사유", "RB 정차 승강장·위치·방향", "빠른 열차 통과 경로",
    "빠른 열차 정차 시 승강장", "두단식(방면/필요/현재)", "통행 방향 충돌",
];

/// The analysis of every station of an import.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct ReinforcementReport {
    /// What the analysis was based on (input, settings, template), `(label, value)`.
    pub basis: Vec<(String, String)>,
    pub stations: Vec<StationAnalysis>,
    /// Stations where a fast train cannot overtake in some direction, with that direction.
    pub unmet: Vec<String>,
    /// Longest single track between passing stations, per single-track line.
    pub bottlenecks: Vec<Bottleneck>,
    /// Stations whose section or shape could not be told.
    pub uncertain: usize,
    /// Whether only the analysis ran, with nothing built.
    pub analysis_only: bool,
    /// Stations that got a passing loop built.
    pub built: Vec<String>,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct StationAnalysis {
    pub name: String,
    pub lat: f64,
    pub lon: f64,
    /// 복선, 단선 or 불확실.
    pub section: String,
    /// 통과식, 두단식, 혼합형 or 판정 불가.
    pub shape: String,
    /// Lines reaching the station, each double or single track counted once.
    pub approaches: usize,
    pub platform_tracks: usize,
    pub lengths_m: Vec<f64>,
    /// The OSM running direction disagrees with the traffic side setting.
    pub conflict: Option<String>,
    pub rows: Vec<DirectionRow>,
}

/// One direction (double track), both directions (single track) or the
/// stub-end part of a station.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct DirectionRow {
    /// The neighbouring station the direction leads to.
    pub toward: String,
    pub status: String,
    pub waiting_m: Option<f64>,
    pub shortfalls: Vec<String>,
    pub rule: String,
    pub template: String,
    pub plan: String,
    pub branch_speed: String,
    pub signals: String,
    pub reasons: Vec<String>,
    pub rb_stop: String,
    pub fast_path: String,
    pub fast_stop: String,
    /// Stub-end stations: lines, platform tracks needed and present.
    pub terminus: Option<(usize, usize, usize)>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Bottleneck {
    pub from: String,
    pub to: String,
    pub length_m: f64,
}

impl ReinforcementReport {
    /// The report as CSV: the basis as `#` lines, then one row per station and direction.
    #[must_use]
    pub fn csv(&self) -> String {
        let basis = self.basis.iter().map(|(k, v)| format!("# {k}: {v}\n"));
        let header = std::iter::once(csv_line(&CSV_HEADER.map(str::to_string)));
        let rows = self.stations.iter().flat_map(|s| s.rows.iter().map(move |r| csv_line(&row_fields(s, r))));
        std::iter::once(BYTE_ORDER_MARK.to_string()).chain(basis).chain(header).chain(rows).collect()
    }
}

fn row_fields(s: &StationAnalysis, r: &DirectionRow) -> [String; 23] {
    let lengths = s.lengths_m.iter().map(|l| format!("{l:.0}")).collect::<Vec<_>>().join("/");
    [
        s.name.clone(), format!("{:.6}", s.lat), format!("{:.6}", s.lon), r.toward.clone(), s.section.clone(),
        s.shape.clone(), s.approaches.to_string(), s.platform_tracks.to_string(), lengths, r.status.clone(),
        r.waiting_m.map_or_else(String::new, |w| format!("{w:.0}")), r.shortfalls.join("; "), r.rule.clone(),
        r.template.clone(), r.plan.clone(), r.branch_speed.clone(), r.signals.clone(), r.reasons.join("; "),
        r.rb_stop.clone(), r.fast_path.clone(), r.fast_stop.clone(),
        r.terminus.map_or_else(String::new, |(a, n, c)| format!("{a}/{n}/{c}")),
        s.conflict.clone().unwrap_or_default(),
    ]
}

fn csv_line(fields: &[String]) -> String {
    let quoted: Vec<String> = fields.iter().map(|f| {
        if f.contains([',', '"', '\n']) { format!("\"{}\"", f.replace('"', "\"\"")) } else { f.clone() }
    }).collect();
    format!("{}\n", quoted.join(","))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn csv_quotes_fields_with_commas_and_keeps_one_line_per_row() {
        let report = ReinforcementReport {
            basis: vec![("기준 길이 L".into(), "362 m".into())],
            stations: vec![StationAnalysis {
                name: "Darmstadt, Hbf".into(),
                rows: vec![DirectionRow { status: "추월 가능".into(), ..DirectionRow::default() }],
                ..StationAnalysis::default()
            }],
            ..ReinforcementReport::default()
        };
        let csv = report.csv();
        let lines: Vec<&str> = csv.lines().collect();
        assert!(lines[0].starts_with(BYTE_ORDER_MARK));
        assert_eq!(lines.len(), 3);
        assert!(lines[2].starts_with("\"Darmstadt, Hbf\","), "{}", lines[2]);
        assert!(lines[2].contains(",추월 가능,"));
    }
}
