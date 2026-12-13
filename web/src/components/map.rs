use leptos::{wasm_bindgen, component, view, web_sys, WriteSignal, ReadSignal, IntoView, create_node_ref, html, create_signal, create_memo, store_value, create_effect, SignalGet, SignalGetUntracked, SignalSet, SignalUpdate, spawn_local, Callback, Show, CollectView, StoredValue};
use wasm_bindgen::prelude::*;
use wasm_bindgen::JsCast;

const ORM_DEFAULT_STYLE: &str = "orm";
const MAX_BBOX_AREA_DEG2: f64 = 1.0;
const BBOX_COLOR: &str = "#4a9eff";
const BBOX_ERROR_COLOR: &str = "#d32f2f";
const HANDLE_COLOR: &str = "#4a9eff";
const HANDLE_RADIUS: f64 = 6.0;
/// Purple: the gray base map hides gray, and the preview, selection and grid
/// are blue and orange.
const BUILT_COLOR: &str = "#8e24aa";
const BUILT_TRACK_WIDTH: f64 = 4.0;
const BUILT_OUTLINE_WIDTH: f64 = 2.0;
const BUILT_OUTLINE_OPACITY: f64 = 0.15;
const GRID_COLOR: &str = "#e65100";
const GRID_WIDTH: f64 = 1.0;
/// Most grid tiles drawn at once; zoomed out further, the grid asks to zoom in.
const GRID_LIMIT: usize = 400;
/// A press and release closer than this share of a tile's height is a click.
const CLICK_TOLERANCE: f64 = 0.02;
const TILE_SIZE_KEY: &str = "tile_size";
const IDLE_STATUS: &str = "Navigate to an area, then click Select Area or 타일 선택";

#[wasm_bindgen]
extern "C" {
    fn map_init(container: &web_sys::HtmlElement) -> JsValue;
    fn map_on_load(callback: &Closure<dyn Fn()>);
    fn map_add_raster_source(id: &str, url: &str, attribution: &str);
    fn map_add_raster_layer(id: &str, source: &str, opacity: f64);
    fn map_add_geojson_source(id: &str);
    fn map_add_fill_layer(id: &str, source: &str, color: &str, opacity: f64);
    fn map_add_line_layer(id: &str, source: &str, color: &str, width: f64);
    fn map_add_circle_layer(id: &str, source: &str, color: &str, radius: f64);
    fn map_set_geojson(source_id: &str, geojson_str: &str);
    fn map_set_cursor(cursor: &str);
    fn map_set_drag_pan(enabled: bool);
    fn map_set_rotate(enabled: bool);
    fn map_fly_to(lng: f64, lat: f64, zoom: f64);
    fn map_add_preview_layer();
    fn map_on_mousedown(callback: &Closure<dyn Fn(f64, f64)>);
    fn map_on_mousemove(callback: &Closure<dyn Fn(f64, f64)>);
    fn map_on_mouseup(callback: &Closure<dyn Fn(f64, f64)>);
    fn map_query_features(lng: f64, lat: f64, layer_id: &str) -> JsValue;
    fn map_set_bbox_color(color: &str);
    fn map_set_orm_style(style_name: &str);
    fn map_set_orm_port(port: u16);
    fn map_on_moveend(callback: &Closure<dyn Fn()>);
    fn map_get_bounds() -> Vec<f64>;
}

use crate::geo::{Handle, apply_handle_drag, bbox_geojson, empty_geojson, format_bbox, handles_geojson, rects_geojson};
use turnout_core::grid::{span, tiles_in, Tile, DEFAULT_SIZE, TILE_SIZES_KM};

// Interaction modes
#[derive(Clone, Copy, PartialEq)]
enum Mode {
    Idle,
    Drawing,
    Resizing(Handle),
}

fn update_bbox_display(s: f64, w: f64, n: f64, e: f64) {
    map_set_geojson("bbox", &bbox_geojson(w, s, e, n));
    map_set_geojson("handles", &handles_geojson(w, s, e, n));
}

fn clear_bbox_display() {
    map_set_geojson("bbox", empty_geojson());
    map_set_geojson("handles", empty_geojson());
}

/// Draw the built tracks and the areas the built blueprints were imported from.
fn load_built() {
    spawn_local(async move {
        if let Ok((tracks, outlines)) = crate::tauri::built_geojson().await {
            map_set_geojson("built", &tracks);
            map_set_geojson("built-outline", &outlines);
        }
    });
}

/// Draw the grid of `size` tiles over the visible map. Returns false when
/// there are too many tiles to draw.
fn draw_grid(size: usize) -> bool {
    let b = map_get_bounds();
    let [w, s, e, n] = b[..] else { return false };
    let tiles = tiles_in(size, (s, w, n, e), GRID_LIMIT);
    let geojson = tiles.as_ref().map_or_else(|| empty_geojson().to_string(), |t| rects_geojson(t.iter().map(|t| t.bounds())));
    map_set_geojson("grid", &geojson);
    tiles.is_some()
}

/// Add the clicked tile to the tile selection: the first click picks one tile,
/// later clicks grow the selection to the rectangle of tiles reaching it.
fn pick_tile(anchor: StoredValue<Option<Tile>>, size: usize, lng: f64, lat: f64) -> (f64, f64, f64, f64) {
    let tile = Tile::at(size, lat, lng);
    match anchor.get_value() {
        Some(first) if first.size == size => span(first, tile),
        _ => {
            anchor.set_value(Some(tile));
            tile.bounds()
        }
    }
}

/// Whether press and release at these points are a click on a tile of `size`.
fn is_click(size: usize, (lng0, lat0): (f64, f64), (lng1, lat1): (f64, f64)) -> bool {
    let (s, _, n, _) = Tile::at(size, lat0, lng0).bounds();
    let tolerance = (n - s) * CLICK_TOLERANCE;
    (lng1 - lng0).abs() < tolerance && (lat1 - lat0).abs() < tolerance
}

#[component]
pub fn Map(
    set_available_types: WriteSignal<Vec<String>>,
    enabled_types: ReadSignal<Vec<String>>,
    set_has_selection: WriteSignal<bool>,
    apply_speed_limits: ReadSignal<bool>,
    clip_to_selection: ReadSignal<bool>,
    tangent_mode: ReadSignal<bool>,
    create_stations: ReadSignal<bool>,
    place_signals: ReadSignal<bool>,
    join_blueprints: ReadSignal<bool>,
    reinforce: ReadSignal<bool>,
    join_close_stations: ReadSignal<bool>,
    analysis_only: ReadSignal<bool>,
    set_drawer_open: WriteSignal<bool>,
) -> impl IntoView {
    let map_ref = create_node_ref::<html::Div>();
    let (bbox, set_bbox) = create_signal::<Option<(f64, f64, f64, f64)>>(None);
    let (status, set_status) = create_signal(String::from(IDLE_STATUS));
    let (tile_size, set_tile_size) = create_signal(crate::utils::load_usize(TILE_SIZE_KEY, DEFAULT_SIZE).min(TILE_SIZES_KM.len() - 1));
    let (tile_mode, set_tile_mode) = create_signal(false);
    let (tile_picked, set_tile_picked) = create_signal(false);
    let tile_anchor = store_value::<Option<Tile>>(None);
    let press = store_value::<Option<(f64, f64)>>(None);
    // Tiles are always cut at their edges, so neighbouring tiles meet exactly.
    let clip_active = create_memo(move |_| clip_to_selection.get() || tile_picked.get());
    create_effect(move |_| crate::utils::save_usize(TILE_SIZE_KEY, tile_size.get()));
    let (over_limit, set_over_limit) = create_signal(false);

    // Reactively update bbox color when over_limit changes
    create_effect(move |_| {
        let color = if over_limit.get() { BBOX_ERROR_COLOR } else { BBOX_COLOR };
        map_set_bbox_color(color);
    });

    let mode = store_value(Mode::Idle);
    let draw_start = store_value::<Option<(f64, f64)>>(None);
    let fetch_generation = store_value(0u32);

    // Listen for paste events on the window to handle ORM links
    create_effect(move |_| {
        let closure = Closure::<dyn Fn(web_sys::Event)>::new(move |ev: web_sys::Event| {
            let Some(clipboard_ev) = ev.dyn_ref::<web_sys::ClipboardEvent>() else { return };
            let Some(data) = clipboard_ev.clipboard_data() else { return };
            let Ok(text) = data.get_data("text/plain") else { return };
            if let Some((zoom, lat, lng)) = parse_orm_link(&text) {
                ev.prevent_default();
                map_fly_to(lng, lat, zoom);
            }
        });
        let window = web_sys::window().expect("window");
        let _ = window.add_event_listener_with_callback("paste", closure.as_ref().unchecked_ref());
        closure.forget();
    });

    create_effect(move |_| {
        let Some(div) = map_ref.get() else { return };
        let element: &web_sys::HtmlElement = &div;
        map_init(element);

        let on_load = Closure::new(move || {
            map_add_geojson_source("built-outline");
            map_add_fill_layer("built-outline-fill", "built-outline", BUILT_COLOR, BUILT_OUTLINE_OPACITY);
            map_add_line_layer("built-outline-line", "built-outline", BUILT_COLOR, BUILT_OUTLINE_WIDTH);
            map_add_geojson_source("built");
            map_add_line_layer("built-tracks", "built", BUILT_COLOR, BUILT_TRACK_WIDTH);
            load_built();
            map_add_preview_layer();
            map_add_geojson_source("grid");
            map_add_line_layer("grid-lines", "grid", GRID_COLOR, GRID_WIDTH);
            map_add_geojson_source("bbox");
            map_add_fill_layer("bbox-fill", "bbox", BBOX_COLOR, 0.15);
            map_add_line_layer("bbox-outline", "bbox", BBOX_COLOR, 2.0);
            map_add_geojson_source("handles");
            map_add_circle_layer("handles-layer", "handles", HANDLE_COLOR, HANDLE_RADIUS);
            // Defer ORM style load slightly — MapLibre needs to complete its
            // first render cycle before raster tile sources trigger fetching.
            // Resolve the tile server's actual bound port first; every ORM tile
            // URL is built from it.
            let cb = Closure::once(move || {
                spawn_local(async move {
                    match crate::tauri::get_orm_port().await {
                        Ok(port) => {
                            map_set_orm_port(port);
                            map_set_orm_style(ORM_DEFAULT_STYLE);
                        }
                        // A disabled server already reported its cause, and the
                        // layer switcher shows it; report only an unexpected failure.
                        Err(err) if crate::tauri::orm_disabled_reason().await.is_none() => {
                            crate::tauri::report_error("ORM tile server bootstrap", &err);
                        }
                        Err(_) => {}
                    }
                });
            });
            if let Some(win) = web_sys::window() {
                let _ = win.set_timeout_with_callback_and_timeout_and_arguments_0(
                    cb.as_ref().unchecked_ref(), 500,
                );
            }
            cb.forget();
        });
        map_on_load(&on_load);
        on_load.forget();

        let on_moveend = Closure::new(move || {
            if tile_mode.get_untracked() && !draw_grid(tile_size.get_untracked()) {
                set_status.set("타일이 너무 많아요 — 지도를 확대하세요".into());
            }
        });
        map_on_moveend(&on_moveend);
        on_moveend.forget();

        let on_mousedown = Closure::new(move |lng: f64, lat: f64| {
            match mode.get_value() {
                Mode::Drawing => {
                    draw_start.set_value(Some((lng, lat)));
                }
                Mode::Idle => {
                    press.set_value(Some((lng, lat)));
                    // Check if clicking on a handle
                    let hit = map_query_features(lng, lat, "handles-layer");
                    if let Some(handle_str) = hit.as_string()
                        && let Some(handle) = Handle::from_str(&handle_str) {
                            mode.set_value(Mode::Resizing(handle));
                            map_set_cursor(handle.cursor());
                            map_set_drag_pan(false);
                        }
                }
                Mode::Resizing(_) => {}
            }
        });
        map_on_mousedown(&on_mousedown);
        on_mousedown.forget();

        let on_mousemove = Closure::new(move |lng: f64, lat: f64| {
            match mode.get_value() {
                Mode::Drawing => {
                    let Some((start_lng, start_lat)) = draw_start.get_value() else { return };
                    let w = start_lng.min(lng);
                    let s = start_lat.min(lat);
                    let e = start_lng.max(lng);
                    let n = start_lat.max(lat);
                    update_bbox_display(s, w, n, e);
                }
                Mode::Resizing(handle) => {
                    let Some(current) = bbox.get_untracked() else { return };
                    let new_bbox = apply_handle_drag(handle, current, lng, lat);
                    update_bbox_display(new_bbox.0, new_bbox.1, new_bbox.2, new_bbox.3);
                }
                Mode::Idle => {
                    // Show resize cursor when hovering handles
                    if bbox.get_untracked().is_some() {
                        let hit = map_query_features(lng, lat, "handles-layer");
                        if let Some(handle_str) = hit.as_string()
                            && let Some(handle) = Handle::from_str(&handle_str) {
                                map_set_cursor(handle.cursor());
                                return;
                            }
                        map_set_cursor("");
                    }
                }
            }
        });
        map_on_mousemove(&on_mousemove);
        on_mousemove.forget();

        let on_mouseup = Closure::new(move |lng: f64, lat: f64| {
            match mode.get_value() {
                Mode::Drawing => {
                    let Some((start_lng, start_lat)) = draw_start.get_value() else { return };
                    let w = start_lng.min(lng);
                    let s = start_lat.min(lat);
                    let e = start_lng.max(lng);
                    let n = start_lat.max(lat);

                    draw_start.set_value(None);
                    mode.set_value(Mode::Idle);
                    map_set_cursor("");
                    map_set_drag_pan(true);
                    set_bbox.set(Some((s, w, n, e)));
                    update_bbox_display(s, w, n, e);
                    set_status.set(format_bbox(s, w, n, e));
                }
                Mode::Resizing(handle) => {
                    let Some(current) = bbox.get_untracked() else { return };
                    let new_bbox = apply_handle_drag(handle, current, lng, lat);
                    mode.set_value(Mode::Idle);
                    map_set_cursor("");
                    map_set_drag_pan(true);
                    // A resized selection no longer follows the tile edges.
                    set_tile_picked.set(false);
                    tile_anchor.set_value(None);
                    set_bbox.set(Some(new_bbox));
                    update_bbox_display(new_bbox.0, new_bbox.1, new_bbox.2, new_bbox.3);
                    set_status.set(format_bbox(new_bbox.0, new_bbox.1, new_bbox.2, new_bbox.3));
                }
                Mode::Idle => {
                    let size = tile_size.get_untracked();
                    let Some(start) = press.get_value() else { return };
                    if !tile_mode.get_untracked() || !is_click(size, start, (lng, lat)) { return; }
                    let (s, w, n, e) = pick_tile(tile_anchor, size, lng, lat);
                    set_tile_picked.set(true);
                    set_bbox.set(Some((s, w, n, e)));
                    update_bbox_display(s, w, n, e);
                    set_status.set(format!("{} — 옆 타일을 누르면 넓어집니다", format_bbox(s, w, n, e)));
                }
            }
        });
        map_on_mouseup(&on_mouseup);
        on_mouseup.forget();
    });

    // Debounced preview: when bbox changes, fetch ORM data and show on map
    let preview_timeout = store_value::<Option<i32>>(None);
    let cached_json = store_value::<Option<String>>(None);
    let cached_bbox = store_value::<Option<(f64, f64, f64, f64)>>(None);
    let source_changed = leptos::create_trigger();
    crate::tauri::listen_to_events(&["import-source-changed"], move |_| {
        cached_json.set_value(None);
        cached_bbox.set_value(None);
        source_changed.notify();
    });
    // Drop the pending debounce and make any answer still on its way stale.
    let cancel_preview = move || {
        if let Some(h) = preview_timeout.get_value() {
            web_sys::window().expect("window").clear_timeout_with_handle(h);
        }
        preview_timeout.set_value(None);
        fetch_generation.update_value(|g| *g = g.wrapping_add(1));
    };

    create_effect(move |_| {
        source_changed.track();
        let current_bbox = bbox.get();
        if current_bbox.is_none() {
            cancel_preview();
            map_set_geojson("preview", empty_geojson());
            cached_json.set_value(None);
            cached_bbox.set_value(None);
            return;
        }
        let (s, w, n, e) = current_bbox.expect("bbox is Some after is_none() check");
        // Skip if bbox unchanged
        if cached_bbox.get_value() == current_bbox { return; }

        cancel_preview();
        let fetch_gen = fetch_generation.get_value();
        let stale = move || fetch_generation.get_value() != fetch_gen;
        let cb = Closure::once(move || {
            spawn_local(async move {
                // Guard against oversized bbox
                let area = (n - s).abs() * (e - w).abs();
                if area > MAX_BBOX_AREA_DEG2 {
                    set_status.set("Selection too large — reduce the area".into());
                    set_over_limit.set(true);
                    return;
                }
                set_status.set("Fetching tracks...".into());
                match crate::overpass::fetch_area((s, w, n, e), false, set_status).await {
                    Ok(json) => {
                        // Discard stale response if a newer fetch was started
                        if stale() { return; }
                        let enabled = enabled_types.get_untracked();
                        let stats = analyze_overpass_json(&json, &enabled);
                        set_available_types.set(stats.railway_types);
                        set_has_selection.set(true);
                        let clip = if clip_active.get_untracked() { Some((s, w, n, e)) } else { None };
                        let geojson = osm_json_to_geojson(&json, &enabled, clip);
                        map_set_geojson("preview", &geojson);
                        cached_json.set_value(Some(json.clone()));
                        cached_bbox.set_value(Some((s, w, n, e)));

                        if stats.total_nodes > BAIL_NODE_THRESHOLD {
                            set_over_limit.set(true);
                            set_status.set(format!(
                                "{} ways (~{} nodes) — exceeds limit, reduce selection",
                                stats.way_count, stats.total_nodes
                            ));
                        } else {
                            set_status.set(format!("{} ways — counting nodes...", stats.way_count));
                            let clip_bbox = if clip_active.get_untracked() { Some((s, w, n, e)) } else { None };
                            let tangent = tangent_mode.get_untracked();
                            let counted = crate::tauri::count_track_nodes(&json, &enabled, clip_bbox, tangent).await;
                            if stale() { return; }
                            match counted {
                                Ok(exact) => {
                                    set_over_limit.set(exact > MAX_TRACK_NODES);
                                    if exact > MAX_TRACK_NODES {
                                        set_status.set(format!(
                                            "{} ways, {exact} nodes — exceeds {MAX_TRACK_NODES} limit",
                                            stats.way_count
                                        ));
                                    } else {
                                        set_status.set(format!(
                                            "{} ways, {exact} / {MAX_TRACK_NODES} nodes",
                                            stats.way_count
                                        ));
                                    }
                                }
                                Err(err) => {
                                    set_over_limit.set(false);
                                    set_status.set(format!("{} ways (count failed: {err})", stats.way_count));
                                }
                            }
                        }
                    }
                    Err(err) => {
                        if !stale() { set_status.set(format!("받기 실패: {err}")); }
                    }
                }
            });
        });
        let h = web_sys::window().expect("window")
            .set_timeout_with_callback_and_timeout_and_arguments_0(
                cb.as_ref().unchecked_ref(), 500
            ).unwrap_or(0);
        cb.forget();
        preview_timeout.set_value(Some(h));
    });

    // Re-filter preview when enabled types or clip setting change
    create_effect(move |_| {
        let enabled = enabled_types.get();
        let clip_on = clip_active.get();
        if let Some(json) = cached_json.get_value() {
            let clip = if clip_on { cached_bbox.get_value() } else { None };
            let geojson = osm_json_to_geojson(&json, &enabled, clip);
            map_set_geojson("preview", &geojson);
        }
    });

    let leave_tile_mode = move || {
        set_tile_mode.set(false);
        set_tile_picked.set(false);
        tile_anchor.set_value(None);
        map_set_geojson("grid", empty_geojson());
    };

    let on_select_tile = move |_| {
        leave_tile_mode();
        clear_bbox_display();
        set_bbox.set(None);
        set_tile_mode.set(true);
        mode.set_value(Mode::Idle);
        set_status.set(if draw_grid(tile_size.get_untracked()) {
            "타일을 누르세요".into()
        } else {
            "타일이 너무 많아요 — 지도를 확대하세요".into()
        });
    };

    let on_tile_size = move |ev: leptos::ev::Event| {
        let Ok(size) = leptos::event_target_value(&ev).parse::<usize>() else { return };
        set_tile_size.set(size);
        tile_anchor.set_value(None);
        if !draw_grid(size) {
            set_status.set("타일이 너무 많아요 — 지도를 확대하세요".into());
        }
    };

    crate::tauri::listen_to_events(&["built-changed"], move |_| load_built());

    let on_select_area = move |_| {
        leave_tile_mode();
        set_status.set("Click and drag to draw a rectangle...".into());
        set_bbox.set(None);
        clear_bbox_display();
        mode.set_value(Mode::Drawing);
        map_set_cursor("crosshair");
        map_set_drag_pan(false);
        map_set_rotate(false);
    };

    let on_clear = move |_| {
        clear_bbox_display();
        map_set_geojson("preview", empty_geojson());
        set_bbox.set(None);
        cached_json.set_value(None);
        cached_bbox.set_value(None);
        set_has_selection.set(false);
        set_available_types.set(vec![]);
        mode.set_value(Mode::Idle);
        leave_tile_mode();
        map_set_rotate(true);
        set_status.set(IDLE_STATUS.into());
    };

    let (show_tile_download, set_show_tile_download) = create_signal(false);
    let (show_name_prompt, set_show_name_prompt) = create_signal(false);
    let (success_message, set_success_message) = create_signal::<Option<String>>(None);
    let (import_report, set_import_report) = create_signal::<Option<ImportReport>>(None);
    let close_success = move || {
        set_success_message.set(None);
        set_import_report.set(None);
    };

    let on_import_click = move |_| {
        set_show_name_prompt.set(true);
    };

    let on_name_confirm = Callback::new(move |name: String| {
        set_show_name_prompt.set(false);
        let Some((s, w, n, e)) = bbox.get_untracked() else { return };
        let builds = create_stations.get_untracked() && reinforce.get_untracked() && !analysis_only.get_untracked();
        // A preview of an earlier selection or source is fetched again, and
        // so is the preview when building, which needs roads and water.
        let cached = cached_json.get_value().filter(|_| !builds && cached_bbox.get_value() == Some((s, w, n, e)));
        let types = enabled_types.get_untracked();
        let speed = apply_speed_limits.get_untracked();
        let clip = clip_active.get_untracked();
        let tangent = tangent_mode.get_untracked();
        let stations = create_stations.get_untracked();
        let extras = ImportExtras {
            create_stations: stations,
            place_signals: place_signals.get_untracked(),
            join_blueprints: join_blueprints.get_untracked(),
            reinforce: (stations && reinforce.get_untracked())
                .then(|| ReinforceOptions {
                    analysis_only: analysis_only.get_untracked(),
                    join_close_stations: join_close_stations.get_untracked(),
                    roads_and_water: builds,
                }),
            area: Some((s, w, n, e)),
            ..ImportExtras::default()
        };
        let output = ImportOutputSignals { status: set_status, success: set_success_message, report: set_import_report };
        spawn_local(async move {
            do_import(s, w, n, e, &name, cached.as_deref(), &types, speed, clip, tangent, extras, output).await;
        });
    });

    let on_name_cancel = Callback::new(move |()| {
        set_show_name_prompt.set(false);
    });

    view! {
        <div id="map-wrapper">
            <div node_ref=map_ref id="map-canvas"></div>
            <nav id="map-controls">
                <span id="map-status" class:error=move || over_limit.get()>{status}</span>
                <Show when=move || bbox.get().is_none()>
                    <button on:click=on_select_area>"Select Area"</button>
                </Show>
                <button class:active=move || tile_mode.get() on:click=on_select_tile title="정해진 격자 타일로 고르기: 타일을 누르고, 옆 타일을 누르면 넓어집니다">"타일 선택"</button>
                <Show when=move || tile_mode.get()>
                    <select id="tile-size" title="타일 크기" on:change=on_tile_size>
                        {TILE_SIZES_KM.iter().enumerate().map(|(i, km)| view! {
                            <option value=i.to_string() selected=move || tile_size.get() == i>{format!("{km} km")}</option>
                        }).collect_view()}
                    </select>
                </Show>
                <Show when=move || bbox.get().is_some()>
                    <button class="primary" on:click=on_import_click disabled=move || over_limit.get() || cached_json.get_value().is_none()>"Import Tracks"</button>
                    <button on:click=move |_| set_show_tile_download.update(|v| *v = !*v)>
                        <i class="fa-solid fa-download"></i>
                        " Download Tiles"
                    </button>
                    <button on:click=on_select_area>"Redraw"</button>
                    <button on:click=on_clear>"Clear"</button>
                </Show>
                <button on:click=move |_| set_drawer_open.update(|v| *v = !*v)>"Blueprints"</button>
            </nav>
            <Show when=move || show_tile_download.get()>
                <super::tile_download::TileDownload
                    bbox=bbox
                    on_close=Callback::new(move |()| set_show_tile_download.set(false))
                />
            </Show>
            <Show when=move || show_name_prompt.get()>
                <super::NamePrompt
                    default_name="import".to_string()
                    on_confirm=on_name_confirm
                    on_cancel=on_name_cancel
                />
            </Show>
            <Show when=move || success_message.get().is_some()>
                <div id="success-modal" on:click=move |_| close_success()>
                    <div class="success-content" on:click=move |ev| ev.stop_propagation()>
                        <h2>"Blueprint Saved"</h2>
                        <p>{move || success_message.get().unwrap_or_default()}</p>
                        {move || import_report.get().map(|report| view! { <super::ImportResult report=report /> })}
                        <button class="primary" on:click=move |_| close_success()>"OK"</button>
                    </div>
                </div>
            </Show>
        </div>
    }
}

/// Where an import reports its progress and result.
#[derive(Clone, Copy)]
struct ImportOutputSignals {
    status: WriteSignal<String>,
    success: WriteSignal<Option<String>>,
    report: WriteSignal<Option<ImportReport>>,
}

async fn do_import(s: f64, w: f64, n: f64, e: f64, name: &str, cached_json: Option<&str>, railway_types: &[String], apply_speed_limits: bool, clip: bool, tangent_mode: bool, mut extras: ImportExtras, output: ImportOutputSignals) {
    let ImportOutputSignals { status: set_status, success: set_success, report: set_report } = output;
    // Step 1: Use cached JSON or fetch (preview should always have cached it)
    let json = if let Some(cached) = cached_json {
        cached.to_string()
    } else {
        set_status.set("Fetching railway data...".into());
        let roads_and_water = extras.reinforce.is_some_and(|r| r.roads_and_water);
        match crate::overpass::fetch_area((s, w, n, e), roads_and_water, set_status).await {
            Ok(j) => j,
            Err(err) => {
                set_status.set(format!("받기 실패: {err}"));
                return;
            }
        }
    };

    // Step 2: Import via Tauri backend — listen for progress events
    set_status.set("Processing tracks...".into());
    let unlisten = listen_for_progress(set_status).await;
    let clip_bbox = if clip { Some((s, w, n, e)) } else { None };
    let settings = crate::components::app_settings::load_settings().await;
    extras.settings = settings.station_import;
    let (data, node_count, report) = match crate::tauri::import_orm(&json, name, railway_types, apply_speed_limits, clip_bbox, tangent_mode, &settings.type_speed_overrides, &extras).await {
        Ok(d) => { unlisten(); d }
        Err(err) => {
            unlisten();
            crate::tauri::report_error("blueprint import", &err);
            set_status.set(format!("Import failed: {err}"));
            return;
        }
    };

    // Step 3: Save via Tauri backend
    set_status.set("Saving blueprint...".into());
    match crate::tauri::save_blueprint(name, &data, (s, w, n, e)).await {
        Ok(path) => {
            let csv = save_analysis(name, &report).await;
            set_status.set("Ready".into());
            set_success.set(Some(format!("{path}\n{node_count} / 50,000 nodes{csv}")));
            set_report.set(Some(report));
        }
        Err(err) => {
            set_status.set(format!("Save failed: {err}"));
        }
    }
}

/// Save the station reinforcement analysis beside the blueprint; a line
/// saying where it went (or why not), empty without an analysis.
async fn save_analysis(name: &str, report: &ImportReport) -> String {
    let Some(analysis) = &report.reinforcement else { return String::new() };
    match crate::tauri::save_reinforcement_csv(name, &analysis.csv()).await {
        Ok(path) => format!("\n역 보강 분석 CSV: {path}"),
        Err(err) => format!("\n역 보강 분석 CSV 저장 실패: {err}"),
    }
}

use turnout_core::geojson::{osm_json_to_geojson, analyze_overpass_json, parse_orm_link};
use turnout_core::import::{ImportExtras, ImportReport, ReinforceOptions};

/// Listen for `import-progress` events from the backend and update the status bar.
/// Returns a closure that removes the listener when called.
async fn listen_for_progress(set_status: WriteSignal<String>) -> impl FnOnce() {
    let window = web_sys::window().expect("window");
    let tauri = js_sys::Reflect::get(&window, &"__TAURI__".into()).ok();
    let event_mod = tauri.as_ref().and_then(|t| js_sys::Reflect::get(t, &"event".into()).ok());
    let listen_fn = event_mod.as_ref()
        .and_then(|e| js_sys::Reflect::get(e, &"listen".into()).ok())
        .and_then(|f| f.dyn_into::<js_sys::Function>().ok());

    let unlisten_fn: Option<js_sys::Function> = if let Some(listen) = listen_fn {
        let callback = Closure::wrap(Box::new(move |event: JsValue| {
            if let Ok(payload) = js_sys::Reflect::get(&event, &"payload".into())
                && let Some(stage) = payload.as_string()
            {
                set_status.set(stage);
            }
        }) as Box<dyn Fn(JsValue)>);

        let promise = listen.call2(
            &JsValue::NULL,
            &"import-progress".into(),
            callback.as_ref().unchecked_ref(),
        );
        callback.forget();

        if let Ok(promise) = promise {
            wasm_bindgen_futures::JsFuture::from(js_sys::Promise::from(promise))
                .await
                .ok()
                .and_then(|v| v.dyn_into::<js_sys::Function>().ok())
        } else {
            None
        }
    } else {
        None
    };

    move || {
        if let Some(unlisten) = unlisten_fn {
            let _ = unlisten.call0(&JsValue::NULL);
        }
    }
}

const MAX_TRACK_NODES: usize = 50_000;
const BAIL_NODE_THRESHOLD: usize = 100_000;
