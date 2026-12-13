//! The station reinforcement part of the import result: per station and
//! direction whether trains can overtake, pass or turn back, what would be
//! built, and what was built when building is on.

use leptos::{component, view, IntoView, CollectView};
use turnout_core::import::{DirectionRow, ReinforcementReport, StationAnalysis};

const PERCENT: f64 = 100.0;
const ANALYSIS_HINT: &str = "분석만 했습니다. 블루프린트의 선로·승강장·신호는 바뀌지 않았고, 결과는 CSV로 블루프린트 폴더에 저장했습니다.";
const BUILD_HINT: &str = "자동 건설(1차: 단선 역 교행선만)을 켜고 만들었습니다. 기존 선로·승강장은 옮기지 않았고, 도로·물(설정과 상관없이 함께 받음)과 겹치는 곳은 짓지 않았습니다. 결과는 CSV로 블루프린트 폴더에 저장했습니다.";

fn row_item(row: &DirectionRow) -> impl IntoView {
    let flagged = !row.shortfalls.is_empty() || !row.reasons.is_empty();
    let waiting = row.waiting_m.map_or(String::new(), |w| format!(" · 유효 대기 {w:.0} m"));
    let terminus = row.terminus.map_or(String::new(), |(lines, needed, current)| format!(" · 방면 {lines}, 필요 {needed}선, 현재 {current}선"));
    let details = [
        (!row.shortfalls.is_empty()).then(|| format!("부족: {}", row.shortfalls.join(", "))),
        (!row.reasons.is_empty()).then(|| format!("사유: {}", row.reasons.join(", "))),
        (!row.rb_stop.is_empty()).then(|| format!("RB 정차: {}", row.rb_stop)),
        (!row.fast_path.is_empty()).then(|| format!("빠른 열차: {} · 정차 시 {}", row.fast_path, row.fast_stop)),
        (row.template != "-" && !row.template.is_empty()).then(|| format!("템플릿: {} · 분기 속도 {}", row.template, row.branch_speed)),
        Some(format!("신호: {}", row.signals)),
    ];
    view! {
        <li class:flagged=flagged>
            {format!("→ {}: {}{waiting}{terminus}", row.toward, row.status)}
            <br/>
            <small>{format!("{} · {}", row.rule, row.plan)}</small>
            {details.into_iter().flatten().map(|d| view! { <br/><small>{d}</small> }).collect_view()}
        </li>
    }
}

fn station_item(s: &StationAnalysis) -> impl IntoView {
    let conflict = s.conflict.clone().map(|c| view! { <br/><small class="hint">{format!("⚠ {c}")}</small> });
    view! {
        <li>
            <strong>{s.name.clone()}</strong>
            {format!(" · {} · {} · 방면 {} · 승강장 선로 {}", s.section, s.shape, s.approaches, s.platform_tracks)}
            {conflict}
            <ul>{s.rows.iter().map(row_item).collect_view()}</ul>
        </li>
    }
}

#[component]
pub fn ReinforcementResult(report: ReinforcementReport) -> impl IntoView {
    let ReinforcementReport { basis, stations, unmet, bottlenecks, uncertain, analysis_only, built } = report;
    let count = stations.len();
    let share = if count == 0 { 0.0 } else { uncertain as f64 / count as f64 * PERCENT };
    view! {
        <section id="reinforcement-result">
            <h3>{format!("역 보강 분석: 일반철도 역 {count}개")}</h3>
            <p class="hint">{if analysis_only { ANALYSIS_HINT } else { BUILD_HINT }}</p>
            {(!analysis_only).then(|| view! {
                <h4>{format!("교행선을 만든 역 {}곳", built.len())}</h4>
                <ul>{built.into_iter().map(|b| view! { <li>{b}</li> }).collect_view()}</ul>
            })}
            <p>{format!("구간 불확실·판정 불가 {uncertain} 역 ({share:.0}%)")}</p>
            {(!unmet.is_empty()).then(|| view! {
                <h4>{format!("추월 기능 미충족 {}곳", unmet.len())}</h4>
                <ul>{unmet.into_iter().map(|u| view! { <li>{u}</li> }).collect_view()}</ul>
            })}
            {(!bottlenecks.is_empty()).then(|| view! {
                <h4>"단선 교행역 사이 최장 구간 (병목 확인용 참고값)"</h4>
                <ul>{bottlenecks.into_iter().map(|b| view! { <li>{format!("{} – {}: {:.0} m", b.from, b.to, b.length_m)}</li> }).collect_view()}</ul>
            })}
            <ul class="station-list">{stations.iter().map(station_item).collect_view()}</ul>
            <details>
                <summary>"분석 기준"</summary>
                <ul>{basis.into_iter().map(|(k, v)| view! { <li>{format!("{k}: {v}")}</li> }).collect_view()}</ul>
            </details>
        </section>
    }
}
