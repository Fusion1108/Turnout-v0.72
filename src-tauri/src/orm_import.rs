use std::collections::HashMap;
use tauri::Emitter;
use turnout_core::import::{ImportExtras, ImportReport};

use crate::error::CommandResult;

#[tauri::command]
#[allow(clippy::needless_pass_by_value)]
pub fn import_orm(
    app: tauri::AppHandle,
    json: String,
    name: String,
    railway_types: Vec<String>,
    apply_speed_limits: bool,
    clip_bbox: Option<(f64, f64, f64, f64)>,
    tangent_mode: bool,
    type_speed_overrides: HashMap<String, u32>,
    mut extras: ImportExtras,
) -> CommandResult<(Vec<u8>, usize, ImportReport)> {
    let on_progress = |stage: &str| {
        let _ = app.emit("import-progress", stage);
    };

    if extras.join_blueprints {
        on_progress("Reading existing blueprints...");
        extras.existing_tracks = crate::blueprint::existing_track_segments(&app, &name);
    }

    let out = turnout_core::import::import_orm(
        &json, &name, &railway_types, apply_speed_limits, clip_bbox, tangent_mode,
        &type_speed_overrides, &extras, &on_progress,
    )?;
    Ok((out.bytes, out.node_count, out.report))
}

#[tauri::command]
#[allow(clippy::needless_pass_by_value)]
pub fn count_track_nodes(
    json: String,
    railway_types: Vec<String>,
    clip_bbox: Option<(f64, f64, f64, f64)>,
    tangent_mode: bool,
) -> CommandResult<usize> {
    Ok(turnout_core::import::count_track_nodes(&json, &railway_types, clip_bbox, tangent_mode)?)
}
