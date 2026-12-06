use leptos::{component, view, ReadSignal, WriteSignal, IntoView, SignalUpdate, SignalGet, SignalSet};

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
) -> impl IntoView {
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
                    title="Leave out tracks your blueprints in the mods folder already cover, so this one starts where they end"
                >
                    <i class=move || if join_blueprints.get() { "fa-solid fa-square-check" } else { "fa-regular fa-square" }></i>
                    <span class="label">"기존 블루프린트와 잇기"</span>
                </li>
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
