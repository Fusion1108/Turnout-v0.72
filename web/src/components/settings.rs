use leptos::{component, view, ReadSignal, WriteSignal, IntoView, SignalUpdate, SignalGet, SignalSet, Show};

#[component]
pub fn Settings(
    apply_speed_limits: ReadSignal<bool>,
    set_apply_speed_limits: WriteSignal<bool>,
    clip_to_selection: ReadSignal<bool>,
    set_clip_to_selection: WriteSignal<bool>,
    tangent_mode: ReadSignal<bool>,
    set_tangent_mode: WriteSignal<bool>,
    create_stations: ReadSignal<bool>,
    set_create_stations: WriteSignal<bool>,
    place_signals: ReadSignal<bool>,
    set_place_signals: WriteSignal<bool>,
    join_blueprints: ReadSignal<bool>,
    set_join_blueprints: WriteSignal<bool>,
    reinforce: ReadSignal<bool>,
    set_reinforce: WriteSignal<bool>,
    join_close_stations: ReadSignal<bool>,
    set_join_close_stations: WriteSignal<bool>,
    analysis_only: ReadSignal<bool>,
    set_analysis_only: WriteSignal<bool>,
) -> impl IntoView {
    let reinforce_on = move || reinforce.get() && create_stations.get();
    view! {
        <aside id="settings-panel">
            <header>
                <h3>"Settings"</h3>
            </header>
            <ul>
                <li on:click=move |_| set_apply_speed_limits.update(|v| *v = !*v)
                    title="Use real-world speed limits from OpenStreetMap"
                >
                    <i class=move || if apply_speed_limits.get() { "fa-solid fa-square-check" } else { "fa-regular fa-square" }></i>
                    <span class="label">"Apply speed limits"</span>
                </li>
                <li on:click=move |_| set_clip_to_selection.update(|v| *v = !*v)
                    title="Cut tracks at the selection boundary instead of including full ways"
                >
                    <i class=move || if clip_to_selection.get() { "fa-solid fa-square-check" } else { "fa-regular fa-square" }></i>
                    <span class="label">"Clip to selection"</span>
                </li>
                <li on:click=move |_| set_create_stations.update(|v| *v = !*v)
                    title="Create stations and platforms from OpenStreetMap platforms and stops"
                >
                    <i class=move || if create_stations.get() { "fa-solid fa-square-check" } else { "fa-regular fa-square" }></i>
                    <span class="label">"역/승강장 생성"</span>
                </li>
                <li on:click=move |_| set_place_signals.update(|v| *v = !*v)
                    title="Place the game's path signals after platforms, before switches and at intervals"
                >
                    <i class=move || if place_signals.get() { "fa-solid fa-square-check" } else { "fa-regular fa-square" }></i>
                    <span class="label">"신호 자동 배치"</span>
                </li>
                <li on:click=move |_| set_join_blueprints.update(|v| *v = !*v)
                    title="건설 완료로 표시한 블루프린트에 이미 있는 선로를 빼고, 그 끝에서 이어지게 만듭니다"
                >
                    <i class=move || if join_blueprints.get() { "fa-solid fa-square-check" } else { "fa-regular fa-square" }></i>
                    <span class="label">"건설 완료 부분 빼기"</span>
                </li>
                <li on:click=move |_| if create_stations.get() { set_reinforce.update(|v| *v = !*v) }
                    class:disabled=move || !create_stations.get()
                    title="일반철도 역마다 추월·교행·회차가 되는지 분석해 결과 목록과 CSV로 보여 줍니다 (역/승강장 생성이 켜져 있어야 합니다)"
                >
                    <i class=move || if reinforce_on() { "fa-solid fa-square-check" } else { "fa-regular fa-square" }></i>
                    <span class="label">"역 보강(추월·교행·회차)"</span>
                </li>
                <Show when=reinforce_on>
                    <li class="sub-option" on:click=move |_| set_analysis_only.update(|v| *v = !*v)
                        title="끄면 교행선이 없는 단선 역에 교행선과 승강장을 자동으로 만듭니다 (3단계 1차: 단선 역 교행선만). 이때 도로·물 자료를 함께 받아 겹치는 곳은 짓지 않습니다"
                    >
                        <i class=move || if analysis_only.get() { "fa-solid fa-square-check" } else { "fa-regular fa-square" }></i>
                        <span class="label">"분석만 하기(건설 안 함)"</span>
                    </li>
                    <li class="sub-option" on:click=move |_| set_join_close_stations.update(|v| *v = !*v)
                        title="같은 선로를 따라 잰 역 사이 거리가 설정값(기본 3km)보다 가까우면, 새 대피선이 겹치지 않아도 연속 4선으로 묶어 계획합니다"
                    >
                        <i class=move || if join_close_stations.get() { "fa-solid fa-square-check" } else { "fa-regular fa-square" }></i>
                        <span class="label">"가까운 역 사이 연속 4선화"</span>
                    </li>
                </Show>
            </ul>
            <nav class="mode-switch"
                title="Point: curves pass through nodes. Tangent: curves fit inside node corners"
            >
                <span class="mode-label">"Track mode"</span>
                <div class="segmented">
                    <button
                        class:active=move || !tangent_mode.get()
                        on:click=move |_| set_tangent_mode.set(false)
                    >"Point"</button>
                    <button
                        class:active=move || tangent_mode.get()
                        on:click=move |_| set_tangent_mode.set(true)
                    >"Tangent"</button>
                </div>
            </nav>
        </aside>
    }
}
