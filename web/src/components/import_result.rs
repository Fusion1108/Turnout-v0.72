//! The result list shown after an import: stations and how their platforms
//! were found, slowed crossing sections, signals and the mods the blueprint needs.

use leptos::{component, view, IntoView, CollectView};
use turnout_core::import::{DowngradeReport, ImportReport, StationReport};

/// Labels of the platform methods 1–4, in order.
const METHOD_LABELS: [&str; 4] = ["승강장 윤곽", "선로 번호(ref)", "승강장 가장자리", "정차 위치 + 길이"];
/// The method that guesses the length; such stations are flagged for checking.
const GUESSED_METHOD: u8 = 4;

fn method_label(m: u8) -> String {
    let label = METHOD_LABELS.get(usize::from(m).saturating_sub(1)).copied().unwrap_or("?");
    format!("{m}. {label}")
}

fn lengths(report: &StationReport) -> String {
    report.lengths_m.iter().map(|l| format!("{l:.0}")).collect::<Vec<_>>().join(" / ")
}

fn station_item(report: &StationReport) -> impl IntoView {
    let flagged = report.methods.contains(&GUESSED_METHOD);
    let methods = report.methods.iter().map(|&m| method_label(m)).collect::<Vec<_>>().join(", ");
    let note = if report.default_length { " · 기본 길이 사용" } else { "" };
    view! {
        <li class:flagged=flagged>
            <strong>{report.name.clone()}</strong>
            {format!(" ({}) · 승강장 {}개 · {} m", report.category, report.platforms, lengths(report))}
            <br/>
            <small>{format!("방법: {methods}{note}")}</small>
        </li>
    }
}

fn downgrade_item(d: &DowngradeReport) -> impl IntoView {
    view! {
        <li>{format!("{:.5}, {:.5} · {:.0} m · {} → {} km/h", d.lat, d.lon, d.length_m, d.from_kmh, d.to_kmh)}</li>
    }
}

#[component]
pub fn ImportResult(report: ImportReport) -> impl IntoView {
    let ImportReport {
        stations, downgrades, signal_count, signal_kind, protected_single_track, unresolved_single_track, required_mods, track_kinds, joints, reinforcement,
    } = report;
    let flagged = stations.iter().filter(|s| s.methods.contains(&GUESSED_METHOD)).count();
    view! {
        <section id="import-result">
            {(!stations.is_empty()).then(|| view! {
                <h3>{format!("역 {}개", stations.len())}</h3>
                {(flagged > 0).then(|| view! {
                    <p class="hint">{format!("⚠ 표시된 {flagged}개 역은 OSM에 승강장이 없어 정차 위치와 길이로 만들었습니다. 게임에서 확인하세요.")}</p>
                })}
                <ul class="station-list">{stations.iter().map(station_item).collect_view()}</ul>
            })}
            {(!joints.is_empty()).then(|| view! {
                <h3>{format!("기존 블루프린트와 이어지는 곳 {}곳", joints.len())}</h3>
                <p class="hint">"겹치는 선로는 빼고, 기존 선로 끝에서 몇 m 떨어진 곳에서 시작합니다. 게임에서 블루프린트를 지도에 맞춰 놓은 뒤, 각 지점을 짧은 선로로 이어 주세요."</p>
                <ul>{joints.iter().map(|&(lat, lon)| view! { <li>{format!("{lat:.5}, {lon:.5}")}</li> }).collect_view()}</ul>
            })}
            {(!downgrades.is_empty()).then(|| view! {
                <h3>{format!("평면 교차로 감속 구간 {}곳", downgrades.len())}</h3>
                <ul>{downgrades.iter().map(downgrade_item).collect_view()}</ul>
            })}
            {(signal_count > 0).then(|| view! {
                <h3>"신호"</h3>
                <p>{format!("{signal_kind} × {signal_count}")}</p>
            })}
            {(protected_single_track > 0).then(|| view! {
                <p class="hint">{format!("양방향 단선 {protected_single_track}개 구간: 교행 지점 사이 단선에는 신호를 두지 않아 마주 오는 열차가 같은 단선에 함께 들어가지 않습니다.")}</p>
            })}
            {(!unresolved_single_track.is_empty()).then(|| view! {
                <h3>{format!("단선 교착 방지 미해결 구간 {}곳", unresolved_single_track.len())}</h3>
                <p class="hint">"교행 지점인지 판단하지 못한 이 구간에만 예전처럼 양방향 신호를 그대로 두었습니다. 선로의 나머지 부분은 교착 방지가 적용됩니다. 마주 오는 열차가 이 구간에서 멈출 수 있으니 게임에서 확인하세요."</p>
                <ul>{unresolved_single_track.iter().map(|&(lat, lon)| view! { <li>{format!("{lat:.5}, {lon:.5}")}</li> }).collect_view()}</ul>
            })}
            {(!track_kinds.is_empty()).then(|| view! {
                <h3>"트랙 종류"</h3>
                <ul>{track_kinds.into_iter().map(|k| view! { <li>{k}</li> }).collect_view()}</ul>
            })}
            {reinforcement.map(|r| view! { <super::reinforcement_result::ReinforcementResult report=r /> })}
            <h3>"필요한 모드"</h3>
            {if required_mods.is_empty() {
                view! { <p>"없음 (게임 기본 트랙)"</p> }.into_view()
            } else {
                view! {
                    <ul>{required_mods.into_iter().map(|m| view! {
                        <li>{format!("{} (Steam 창작마당 {})", m.name, m.workshop_id)}</li>
                    }).collect_view()}</ul>
                }.into_view()
            }}
        </section>
    }
}
