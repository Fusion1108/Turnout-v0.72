//! Blueprints the player has finished building in game: copies kept in the
//! app's data folder, drawn on the map and left out of new imports.

use std::fs;
use std::path::{Path, PathBuf};

use serde_json::{json, Value};
use tauri::{Emitter, Manager};
use turnout_core::import::{blueprint_lines, blueprint_segments, Segment};
use turnout_core::nrc1::NrclipFile;

use crate::blueprint::{resolve_mods_dir, sanitize_folder_name, AREA_FILE};
use crate::error::{CommandError, CommandResult};

const BUILT_DIR: &str = "built";
const EXTENSION: &str = "nrclip";
const AREA_EXTENSION: &str = "json";
const CHANGED_EVENT: &str = "built-changed";
/// Points per curve between two nodes when drawing built tracks on the map.
const DISPLAY_SAMPLES: u32 = 2;

fn built_dir(app: &tauri::AppHandle) -> CommandResult<PathBuf> {
    let dir = app.path().app_data_dir()
        .map_err(|e| CommandError::NotFound(format!("App data folder not found: {e}")))?
        .join(BUILT_DIR);
    fs::create_dir_all(&dir).map_err(|e| CommandError::Io(format!("Failed to create {}: {e}", dir.display())))?;
    Ok(dir)
}

/// A built blueprint: its name, its file and, when the import recorded it,
/// the area it was made from (`[south, west, north, east]`).
struct Built {
    name: String,
    file: NrclipFile,
    area: Option<[f64; 4]>,
}

fn built_path(app: &tauri::AppHandle, name: &str) -> CommandResult<PathBuf> {
    let file = sanitize_folder_name(name);
    if file.is_empty() {
        return Err(CommandError::Invalid("Invalid blueprint name".into()));
    }
    Ok(built_dir(app)?.join(format!("{file}.{EXTENSION}")))
}

fn read_area(path: &Path) -> Option<[f64; 4]> {
    serde_json::from_slice(&fs::read(path).ok()?).ok()
}

/// Every built blueprint, sorted by name.
fn built_files(app: &tauri::AppHandle) -> Vec<Built> {
    let Ok(dir) = built_dir(app) else { return Vec::new() };
    let Ok(entries) = fs::read_dir(dir) else { return Vec::new() };
    let mut files: Vec<Built> = entries.flatten()
        .map(|e| e.path())
        .filter(|p| p.extension().is_some_and(|x| x == EXTENSION))
        .filter_map(|p| {
            let name = p.file_stem()?.to_string_lossy().to_string();
            let file = NrclipFile::from_bytes(&fs::read(&p).ok()?).ok()?;
            Some(Built { name, file, area: read_area(&p.with_extension(AREA_EXTENSION)) })
        })
        .collect();
    files.sort_by(|a, b| a.name.cmp(&b.name));
    files
}

/// The area recorded for a blueprint of the mods folder, if any.
fn mods_area(app: &tauri::AppHandle, folder: &str) -> Option<[f64; 4]> {
    read_area(&resolve_mods_dir(app)?.join(folder).join(AREA_FILE))
}

fn write_built(app: &tauri::AppHandle, name: &str, data: &[u8], area: Option<[f64; 4]>) -> CommandResult<()> {
    NrclipFile::from_bytes(data).map_err(|e| CommandError::Parse(format!("Not a blueprint file: {e}")))?;
    let path = built_path(app, name)?;
    fs::write(&path, data).map_err(|e| CommandError::Io(format!("Failed to write {}: {e}", path.display())))?;
    let area_path = path.with_extension(AREA_EXTENSION);
    match area {
        Some(area) => fs::write(&area_path, json!(area).to_string())
            .map_err(|e| CommandError::Io(format!("Failed to write {}: {e}", area_path.display())))?,
        None => { let _ = fs::remove_file(&area_path); }
    }
    let _ = app.emit(CHANGED_EVENT, ());
    Ok(())
}

/// Names of the built blueprints.
#[tauri::command]
#[allow(clippy::needless_pass_by_value)]
pub fn list_built(app: tauri::AppHandle) -> Vec<String> {
    built_files(&app).into_iter().map(|b| b.name).collect()
}

/// Mark a blueprint of the mods folder as built: keep a copy of it as it is now.
#[tauri::command]
#[allow(clippy::needless_pass_by_value)]
pub fn mark_built(app: tauri::AppHandle, folder_name: String) -> CommandResult<()> {
    let mods = resolve_mods_dir(&app).ok_or_else(|| CommandError::NotFound("Mods folder not found".into()))?;
    let source = mods.join(&folder_name).join("blueprints.nrclip");
    let data = fs::read(&source).map_err(|e| CommandError::Io(format!("Failed to read {}: {e}", source.display())))?;
    write_built(&app, &folder_name, &data, mods_area(&app, &folder_name))
}

/// Add a built blueprint from a file the player picked, named after the
/// blueprint inside (files in the mods folder are all `blueprints.nrclip`).
/// Its area is the one recorded for the blueprint of that name, if any.
#[tauri::command]
#[allow(clippy::needless_pass_by_value)]
pub fn add_built(app: tauri::AppHandle, file_name: String, data: Vec<u8>) -> CommandResult<()> {
    let inner = NrclipFile::from_bytes(&data).ok()
        .and_then(|f| f.collections.into_iter().map(|c| c.name).find(|n| !n.is_empty()));
    let name = inner.as_deref().unwrap_or(&file_name);
    write_built(&app, name, &data, mods_area(&app, &sanitize_folder_name(name)))
}

/// Forget a built blueprint.
#[tauri::command]
#[allow(clippy::needless_pass_by_value)]
pub fn remove_built(app: tauri::AppHandle, name: String) -> CommandResult<()> {
    let path = built_path(&app, &name)?;
    fs::remove_file(&path).map_err(|e| CommandError::Io(format!("Failed to delete {}: {e}", path.display())))?;
    let _ = fs::remove_file(path.with_extension(AREA_EXTENSION));
    let _ = app.emit(CHANGED_EVENT, ());
    Ok(())
}

/// The built tracks and the areas the built blueprints were imported from
/// (with their names), as two `GeoJSON` collections. A blueprint with no
/// recorded area shows its tracks only.
#[tauri::command]
#[allow(clippy::needless_pass_by_value)]
pub fn built_geojson(app: tauri::AppHandle) -> (String, String) {
    let mut tracks = Vec::new();
    let mut outlines = Vec::new();
    for Built { name, file, area } in built_files(&app) {
        outlines.extend(area.map(|[s, w, n, e]| json!({
            "type": "Feature",
            "properties": { "name": name },
            "geometry": { "type": "Polygon", "coordinates": [[[w, s], [e, s], [e, n], [w, n], [w, s]]] },
        })));
        tracks.extend(blueprint_lines(&file, DISPLAY_SAMPLES).into_iter().map(|line| json!({
            "type": "Feature",
            "properties": {},
            "geometry": { "type": "LineString", "coordinates": line.iter().map(|&(lat, lon)| [lon, lat]).collect::<Vec<_>>() },
        })));
    }
    (collection(&tracks), collection(&outlines))
}

fn collection(features: &[Value]) -> String {
    json!({ "type": "FeatureCollection", "features": features }).to_string()
}

/// The tracks of every built blueprint, for an import to leave out.
pub fn built_segments(app: &tauri::AppHandle) -> Vec<Segment> {
    built_files(app).iter().flat_map(|b| blueprint_segments(&b.file)).collect()
}
