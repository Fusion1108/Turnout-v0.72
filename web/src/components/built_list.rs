//! The blueprints marked as built in game, in the blueprint drawer: a file
//! picker to add one and a button to forget one. Built tracks are drawn on the
//! map and left out of imports that join onto them.

use leptos::{component, view, IntoView, ReadSignal, WriteSignal, SignalGet, SignalSet, spawn_local, Show, CollectView};
use leptos::wasm_bindgen::JsCast;

const FILE_EXTENSION: &str = ".nrclip";

/// The picked file's name (without extension) and bytes.
async fn read_picked(input: &leptos::web_sys::HtmlInputElement) -> Option<(String, Vec<u8>)> {
    let file = input.files()?.get(0)?;
    let name = file.name().trim_end_matches(FILE_EXTENSION).to_string();
    let buffer = wasm_bindgen_futures::JsFuture::from(file.array_buffer()).await.ok()?;
    Some((name, js_sys::Uint8Array::new(&buffer).to_vec()))
}

async fn add_picked(input: leptos::web_sys::HtmlInputElement, set_error: WriteSignal<Option<String>>) {
    let Some((name, data)) = read_picked(&input).await else { return };
    input.set_value("");
    if let Err(e) = crate::tauri::add_built(&name, &data).await {
        set_error.set(Some(e));
    }
}

fn remove(name: String, set_error: WriteSignal<Option<String>>) {
    spawn_local(async move {
        if let Err(e) = crate::tauri::remove_built(&name).await {
            set_error.set(Some(e));
        }
    });
}

#[component]
pub fn BuiltList(built: ReadSignal<Vec<String>>, set_error: WriteSignal<Option<String>>) -> impl IntoView {
    let on_pick = move |ev: leptos::ev::Event| {
        let Some(input) = ev.target().and_then(|t| t.dyn_into::<leptos::web_sys::HtmlInputElement>().ok()) else { return };
        spawn_local(add_picked(input, set_error));
    };
    view! {
        <section id="built-list">
            <header>
                <h4>"건설 완료"</h4>
                <label class="add-built" title="게임에서 다 지은 블루프린트 파일(.nrclip)을 추가합니다">
                    <i class="fa-solid fa-plus"></i>
                    " 파일 추가"
                    <input type="file" accept=FILE_EXTENSION on:change=on_pick />
                </label>
            </header>
            <Show when=move || built.get().is_empty()>
                <p class="hint">"다 지은 블루프린트를 표시하면 지도에 보라색으로 보이고, 새로 가져올 때 그 선로는 빠집니다."</p>
            </Show>
            <ul>
                {move || built.get().into_iter().map(|name| {
                    let target = name.clone();
                    view! {
                        <li>
                            <i class="fa-solid fa-hammer"></i>
                            <span>{name}</span>
                            <button class="icon-btn danger" title="완료 표시 지우기" on:click=move |_| remove(target.clone(), set_error)>
                                <i class="fa-solid fa-xmark"></i>
                            </button>
                        </li>
                    }
                }).collect_view()}
            </ul>
        </section>
    }
}
