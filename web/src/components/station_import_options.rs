//! Settings-window section for the station, track-kind and signal steps of
//! the OSM import.

use leptos::{component, view, IntoView, ReadSignal, WriteSignal, SignalGet, SignalUpdate, CollectView, event_target_value, event_target_checked};
use turnout_core::import::{PlatformLengths, StationImportSettings, TrackSource, TRACKPACK_SPEEDS_KMH};

type Settings = StationImportSettings;
/// A labelled settings field: its label, getter and setter.
type Field<T> = (&'static str, fn(&Settings) -> T, fn(&mut Settings, T));

const TRACK_SPEED_FIELDS: &[Field<u32>] = &[
    ("트램 (tram)", |s| s.tram_track_kmh, |s, v| s.tram_track_kmh = v),
    ("지하철·경전철 (subway, light rail)", |s| s.metro_track_kmh, |s, v| s.metro_track_kmh = v),
    ("일반 철도 (rail)", |s| s.rail_track_kmh, |s, v| s.rail_track_kmh = v),
    ("고속철도 (high-speed)", |s| s.highspeed_track_kmh, |s, v| s.highspeed_track_kmh = v),
    ("평면 교차 구간 (level crossing)", |s| s.crossing_track_kmh, |s, v| s.crossing_track_kmh = v),
];

const PLATFORM_LENGTH_FIELDS: &[Field<f64>] = &[
    ("트램", |s| s.tram_platform_length_m, |s, v| s.tram_platform_length_m = v),
    ("지하철·경전철", |s| s.metro_platform_length_m, |s, v| s.metro_platform_length_m = v),
    ("일반 철도", |s| s.rail_platform_length_m, |s, v| s.rail_platform_length_m = v),
    ("고속철도", |s| s.highspeed_platform_length_m, |s, v| s.highspeed_platform_length_m = v),
];

const SIGNAL_SPACING_FIELDS: &[Field<f64>] = &[
    ("트램", |s| s.tram_signal_spacing_m, |s, v| s.tram_signal_spacing_m = v),
    ("지하철·경전철", |s| s.metro_signal_spacing_m, |s, v| s.metro_signal_spacing_m = v),
    ("일반 철도", |s| s.rail_signal_spacing_m, |s, v| s.rail_signal_spacing_m = v),
    ("고속철도", |s| s.highspeed_signal_spacing_m, |s, v| s.highspeed_signal_spacing_m = v),
];

const FLAG_FIELDS: &[Field<bool>] = &[
    ("같은 이름의 다른 종류 역 합치기 (예: 트램+지하철)", |s| s.merge_categories, |s, v| s.merge_categories = v),
    ("OSM 신호 위치 따르기", |s| s.follow_osm_signals, |s, v| s.follow_osm_signals = v),
    ("좌측 통행 (영국·일본 등)", |s| s.left_hand_traffic, |s, v| s.left_hand_traffic = v),
];

const UNIFORM_LENGTH_FIELD: Field<bool> =
    ("모든 승강장을 이 길이로 통일", |s| s.platform_lengths == PlatformLengths::Uniform, |s, v| {
        s.platform_lengths = if v { PlatformLengths::Uniform } else { PlatformLengths::Mapped };
    });

const TRACK_SOURCES: &[(TrackSource, &str)] = &[
    (TrackSource::Trackpack, "Trackpack: Rail 모드"),
    (TrackSource::Vanilla, "게임 기본 트랙"),
];

const TRACK_SPACING_FIELD: Field<f64> =
    ("평행 선로 간격 배율", |s| s.track_spacing_factor, |s, v| s.track_spacing_factor = v);

const REINFORCE_FIELDS: &[(Field<f64>, (f64, f64))] = &[
    (("앞뒤 정차 여유 (각각)", |s| s.stop_margin_m, |s, v| s.stop_margin_m = v), (0.0, 200.0)),
    (("연속 4선화 역간 거리", |s| s.joint_distance_m, |s, v| s.joint_distance_m = v), (500.0, 20_000.0)),
];

const TRACKS_PER_DIRECTION_RANGE: (f64, f64) = (1.0, 6.0);

const LENGTH_RANGE: (f64, f64) = (10.0, 1000.0);
const SPACING_FACTOR_RANGE: (f64, f64) = (1.0, 2.0);
const SPACING_RANGE: (f64, f64) = (100.0, 10_000.0);
const MERGE_RANGE: (f64, f64) = (10.0, 2000.0);

/// A number input bound to one settings field, clamped to `range`.
fn number_row(field: Field<f64>, unit: &'static str, range: (f64, f64), settings: ReadSignal<Settings>, set_settings: WriteSignal<Settings>) -> impl IntoView {
    let (label, get, put) = field;
    view! {
        <label class="station-option-row">
            <span>{label}</span>
            <input
                type="number"
                step="any"
                min=range.0
                max=range.1
                prop:value=move || get(&settings.get()).to_string()
                on:change=move |ev| {
                    if let Ok(v) = event_target_value(&ev).parse::<f64>() {
                        set_settings.update(|s| put(s, v.clamp(range.0, range.1)));
                    }
                }
            />
            <span class="speed-unit">{unit}</span>
        </label>
    }
}

fn speed_row(field: Field<u32>, settings: ReadSignal<Settings>, set_settings: WriteSignal<Settings>) -> impl IntoView {
    let (label, get, put) = field;
    view! {
        <label class="station-option-row">
            <span>{label}</span>
            <select
                disabled=move || settings.get().track_source == TrackSource::Vanilla
                prop:value=move || get(&settings.get()).to_string()
                on:change=move |ev| {
                    if let Ok(v) = event_target_value(&ev).parse::<u32>() {
                        set_settings.update(|s| put(s, v));
                    }
                }
            >
                {TRACKPACK_SPEEDS_KMH.iter().map(|kmh| view! { <option value=kmh.to_string()>{format!("{kmh} km/h")}</option> }).collect_view()}
            </select>
        </label>
    }
}

fn flag_row(field: Field<bool>, settings: ReadSignal<Settings>, set_settings: WriteSignal<Settings>) -> impl IntoView {
    let (label, get, put) = field;
    view! {
        <label class="station-option-flag">
            <input
                type="checkbox"
                prop:checked=move || get(&settings.get())
                on:change=move |ev| set_settings.update(|s| put(s, event_target_checked(&ev)))
            />
            " "{label}
        </label>
    }
}

#[component]
pub fn StationImportOptions(settings: ReadSignal<Settings>, set_settings: WriteSignal<Settings>) -> impl IntoView {
    view! {
        <fieldset id="station-import-options">
            <legend>"역·트랙·신호 가져오기"</legend>

            <h4>"트랙 종류"</h4>
            <nav class="theme-options">
                {TRACK_SOURCES.iter().map(|&(source, label)| view! {
                    <button
                        type="button"
                        class:active=move || settings.get().track_source == source
                        on:click=move |_| set_settings.update(|s| s.track_source = source)
                    >{label}</button>
                }).collect_view()}
            </nav>
            <p class="hint">"Trackpack: Rail (Steam 창작마당 2567506978) 모드가 없다면 \"게임 기본 트랙\"을 고르세요."</p>

            <h4>"종류별 트랙 속도 (Trackpack)"</h4>
            {TRACK_SPEED_FIELDS.iter().map(|&f| speed_row(f, settings, set_settings)).collect_view()}
            <p class="hint">"OSM 제한속도가 있으면 이 속도를 넘지 않게 적용합니다. 220 km/h 이상 트랙은 평면 교차 구간에서 \"평면 교차 구간\" 속도로 바뀝니다."</p>

            <h4>"선로 간격"</h4>
            {number_row(TRACK_SPACING_FIELD, "배", SPACING_FACTOR_RANGE, settings, set_settings)}
            <p class="hint">"복선 이상으로 나란한 선로 사이를 이 배율만큼 넓힙니다 (4 m → 1.25배면 5 m). 승강장도 함께 움직입니다. 1이면 OSM 그대로이고, 선로 하나는 최대 2 m까지만 옮깁니다."</p>

            <h4>"승강장 길이"</h4>
            {PLATFORM_LENGTH_FIELDS.iter().map(|&f| number_row(f, "m", LENGTH_RANGE, settings, set_settings)).collect_view()}
            {flag_row(UNIFORM_LENGTH_FIELD, settings, set_settings)}
            <p class="hint">"통일을 끄면 OSM 승강장 길이를 따르고, 정차 위치만 있는 역에만 이 길이를 씁니다. 통일해도 선로 분기 전까지만 늘어납니다."</p>

            <h4>"역 묶기와 이름"</h4>
            {number_row(("같은 이름 승강장 묶기 거리", |s| s.station_merge_distance_m, |s, v| s.station_merge_distance_m = v), "m", MERGE_RANGE, settings, set_settings)}
            <label class="station-option-row">
                <span>"역 이름 형식"</span>
                <input
                    type="text"
                    prop:value=move || settings.get().station_name_format
                    on:change=move |ev| {
                        let v = event_target_value(&ev);
                        set_settings.update(|s| s.station_name_format = v);
                    }
                />
            </label>
            <p class="hint">"{태그}는 OSM 태그 값으로 바뀝니다. 예: {name} ({name:en}). name:en이 없거나 name과 같으면 {name}만 씁니다."</p>

            <h4>"신호 간격"</h4>
            {SIGNAL_SPACING_FIELDS.iter().map(|&f| number_row(f, "m", SPACING_RANGE, settings, set_settings)).collect_view()}

            {FLAG_FIELDS.iter().map(|&f| flag_row(f, settings, set_settings)).collect_view()}

            <h4>"역 보강(추월·교행·회차) 기준"</h4>
            {REINFORCE_FIELDS.iter().map(|&(f, range)| number_row(f, "m", range, settings, set_settings)).collect_view()}
            {number_row(("두단식 방면당 승강장 선로", |s| f64::from(s.tracks_per_direction), |s, v| s.tracks_per_direction = v.round() as u32), "선", TRACKS_PER_DIRECTION_RANGE, settings, set_settings)}
            <p class="hint">"기준 길이 L은 위의 일반 철도 승강장 길이를 씁니다. 열차가 기다리려면 L + 앞뒤 정차 여유만큼 다른 선로와 간섭 없는 구간이 있어야 합니다."</p>
        </fieldset>
    }
}
