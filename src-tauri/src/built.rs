//! Blueprints the player has finished building in game: copies kept in the
//! app's data folder, drawn on the map and left out of new imports.

use std::fs;
use std::path::PathBuf;

use serde_json::{json, Value};
use tauri::{Emitter, Manager};
use turnout_core::import::{blueprint_lines, blueprint_segments, Segment};
use turnout_core::nrc1::NrclipFile;

use crate::blueprint::{resolve_mods_dir, sanitize_folder_name};
use crate::error::{CommandError, CommandResult};

const BUILT_DIR: &str = "built";
const EXTENSION: &str = "nrclip";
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

fn built_path(app: &tauri::AppHandle, name: &str) -> CommandResult<PathBuf> {
    let file = sanitize_folder_name(name);
    if file.is_empty() {
        return Err(CommandError::Invalid("Invalid blueprint name".into()));
    }
    Ok(built_dir(app)?.join(format!("{file}.{EXTENSION}")))
}

/// Every built blueprint as `(name, file)`, sorted by name.
fn built_files(app: &tauri::AppHandle) -> Vec<(String, NrclipFile)> {
    let Ok(dir) = built_dir(app) else { return Vec::new() };
    let Ok(entries) = fs::read_dir(dir) else { return Vec::new() };
    let mut files: Vec<(String, NrclipFile)> = entries.flatten()
        .map(|e| e.path())
        .filter(|p| p.extension().is_some_and(|x| x == EXTENSION))
        .filter_map(|p| {
            let name = p.file_stem()?.to_string_lossy().to_string();
            let file = NrclipFile::from_bytes(&fs::read(&p).ok()?).ok()?;
            Some((name, file))
        })
        .collect();
    files.sort_by(|a, b| a.0.cmp(&b.0));
    files
}

fn write_built(app: &tauri::AppHandle, name: &str, data: &[u8]) -> CommandResult<()> {
    NrclipFile::from_bytes(data).map_err(|e| CommandError::Parse(format!("Not a blueprint file: {e}")))?;
    let path = built_path(app, name)?;
    fs::write(&path, data).map_err(|e| CommandError::Io(format!("Failed to write {}: {e}", path.display())))?;
    let _ = app.emit(CHANGED_EVENT, ());
    Ok(())
}

/// Names of the built blueprints.
#[tauri::command]
#[allow(clippy::needless_pass_by_value)]
pub fn list_built(app: tauri::AppHandle) -> Vec<String> {
    built_files(&app).into_iter().map(|(name, _)| name).collect()
}

/// Mark a blueprint of the mods folder as built: keep a copy of it as it is now.
#[tauri::command]
#[allow(clippy::needless_pass_by_value)]
pub fn mark_built(app: tauri::AppHandle, folder_name: String) -> CommandResult<()> {
    let mods = resolve_mods_dir(&app).ok_or_else(|| CommandError::NotFound("Mods folder not found".into()))?;
    let source = mods.join(&folder_name).join("blueprints.nrclip");
    let data = fs::read(&source).map_err(|e| CommandError::Io(format!("Failed to read {}: {e}", source.display())))?;
    write_built(&app, &folder_name, &data)
}

/// Add a built blueprint from a file the player picked, named after the
/// blueprint inside (files in the mods folder are all `blueprints.nrclip`).
#[tauri::command]
#[allow(clippy::needless_pass_by_value)]
pub fn add_built(app: tauri::AppHandle, file_name: String, data: Vec<u8>) -> CommandResult<()> {
    let inner = NrclipFile::from_bytes(&data).ok()
        .and_then(|f| f.collections.into_iter().map(|c| c.name).find(|n| !n.is_empty()));
    write_built(&app, inner.as_deref().unwrap_or(&file_name), &data)
}

/// Forget a built blueprint.
#[tauri::command]
#[allow(clippy::needless_pass_by_value)]
pub fn remove_built(app: tauri::AppHandle, name: String) -> CommandResult<()> {
    let path = built_path(&app, &name)?;
    fs::remove_file(&path).map_err(|e| CommandError::Io(format!("Failed to delete {}: {e}", path.display())))?;
    let _ = app.emit(CHANGED_EVENT, ());
    Ok(())
}

/// The built tracks and the outlines of the built blueprints (the rectangle
/// around each one's tracks, with its name), as two `GeoJSON` collections.
#[tauri::command]
#[allow(clippy::needless_pass_by_value)]
pub fn built_geojson(app: tauri::AppHandle) -> (String, String) {
    let mut tracks = Vec::new();
    let mut outlines = Vec::new();
    for (name, file) in built_files(&app) {
        let lines = blueprint_lines(&file, DISPLAY_SAMPLES);
        outlines.extend(outline(&lines).map(|ring| json!({
            "type": "Feature",
            "properties": { "name": name },
            "geometry": { "type": "Polygon", "coordinates": [ring] },
        })));
        tracks.extend(lines.into_iter().map(|line| json!({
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

/// The closed `[lon, lat]` ring of the rectangle around the lines.
fn outline(lines: &[Vec<(f64, f64)>]) -> Option<Vec<[f64; 2]>> {
    let mut points = lines.iter().flatten();
    let &(lat, lon) = points.next()?;
    let (s, w, n, e) = points.fold((lat, lon, lat, lon), |(s, w, n, e), &(lat, lon)| {
        (s.min(lat), w.min(lon), n.max(lat), e.max(lon))
    });
    Some(vec![[w, s], [e, s], [e, n], [w, n], [w, s]])
}

/// The tracks of every built blueprint, for an import to leave out.
pub fn built_segments(app: &tauri::AppHandle) -> Vec<Segment> {
    built_files(app).iter().flat_map(|(_, file)| blueprint_segments(file)).collect()
}
