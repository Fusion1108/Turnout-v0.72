//! End-to-end checks of the station, track-kind and signal steps: import
//! synthetic OSM data, read the written `.nrclip` back, and compare its
//! structure with blueprints saved by the game (`tests/fixtures`).

use std::collections::{HashMap, HashSet};

use serde_json::{json, Value};
use turnout_core::import::{import_orm, ImportExtras, ImportOutput, StationImportSettings, TrackSource};
use turnout_core::nrc1::NrclipFile;
use turnout_core::types::Clip;

const LAT0: f64 = 50.1;
const LON0: f64 = 8.6;
/// Degrees of latitude per meter (approximately).
const DEG_PER_M: f64 = 1.0 / 111_320.0;

fn lon_per_m() -> f64 {
    DEG_PER_M / LAT0.to_radians().cos()
}

/// A node `east` meters east and `north` meters north of the origin.
fn node(id: u64, east: f64, north: f64, tags: &Value) -> Value {
    json!({"type": "node", "id": id, "lat": LAT0 + north * DEG_PER_M, "lon": LON0 + east * lon_per_m(), "tags": tags})
}

fn way(id: u64, nodes: &[u64], tags: &Value) -> Value {
    json!({"type": "way", "id": id, "nodes": nodes, "tags": tags})
}

/// A 2 km east–west double track (4 m apart) with a 150 m island platform in
/// the middle, a `stop_area` naming the station, and a crossing tram line.
fn double_track_station() -> String {
    let mut el = Vec::new();
    for i in 0..=20u32 {
        let (i, x) = (u64::from(i), f64::from(i) * 100.0);
        el.push(node(1000 + i, x, 0.0, &json!({})));
        el.push(node(2000 + i, x, 4.0, &json!({})));
    }
    let north: Vec<u64> = (0..=20).map(|i| 2000 + i).collect();
    let south: Vec<u64> = (0..=20).map(|i| 1000 + i).collect();
    let rail = json!({"railway": "rail", "maxspeed": "160"});
    el.push(way(1, &south, &rail));
    el.push(way(2, &north, &rail));
    // Island platform between the tracks, x = 925..1075.
    let corners = [(925.0, 1.0), (1075.0, 1.0), (1075.0, 3.0), (925.0, 3.0)];
    for (i, (x, y)) in corners.iter().enumerate() {
        el.push(node(3000 + i as u64, *x, *y, &json!({})));
    }
    el.push(way(10, &[3000, 3001, 3002, 3003, 3000], &json!({"railway": "platform", "public_transport": "platform", "train": "yes"})));
    el.push(json!({"type": "relation", "id": 20, "members": [{"type": "way", "ref": 10, "role": "platform"}],
        "tags": {"public_transport": "stop_area", "name": "테스트역2", "name:en": "Test Station 2"}}));
    // A tram line crossing both tracks at x = 1500, with a stop south of the railway.
    el.push(node(4000, 1500.0, -300.0, &json!({})));
    el.push(node(4001, 1500.0, -100.0, &json!({"railway": "tram_stop", "public_transport": "stop_position", "name": "Hauptwache", "tram": "yes"})));
    el.push(node(4002, 1500.0, 300.0, &json!({})));
    el.push(way(30, &[4000, 4001, 4002], &json!({"railway": "tram", "maxspeed": "50"})));
    json!({"elements": el}).to_string()
}

fn import(json: &str, extras: &ImportExtras) -> (ImportOutput, Clip) {
    let types: Vec<String> = ["rail", "tram"].iter().map(|s| (*s).to_string()).collect();
    let out = import_orm(json, "test", &types, true, None, false, &HashMap::new(), extras, &|_| {})
        .expect("import succeeds");
    let file = NrclipFile::from_bytes(&out.bytes).expect("written blueprint reads back");
    let clip = file.collections.into_iter().flat_map(|c| c.clips).next().expect("one clip");
    (out, clip)
}

fn fixture(name: &str) -> Clip {
    let bytes = std::fs::read(format!("{}/tests/fixtures/{name}.nrclip", env!("CARGO_MANIFEST_DIR"))).expect("fixture");
    NrclipFile::from_bytes(&bytes).expect("fixture parses").collections.into_iter().flat_map(|c| c.clips).next().expect("clip")
}

fn full() -> ImportExtras {
    ImportExtras { create_stations: true, place_signals: true, settings: StationImportSettings::default() }
}

#[test]
fn island_platform_becomes_one_station_with_two_platforms() {
    let (out, clip) = import(&double_track_station(), &full());
    let rail = clip.station_groups.iter().find(|s| s.name.starts_with("테스트역2")).expect("rail station");
    assert_eq!(rail.name, "테스트역2 (Test Station 2)");

    let platform_tracks: Vec<_> = clip.tracks.iter().filter(|t| t.station_group_id == rail.id).collect();
    let ids: HashSet<i64> = platform_tracks.iter().map(|t| t.node_id).collect();
    assert_eq!(ids, rail.track_ids.iter().copied().collect(), "station lists exactly its platform tracks");

    // Both tracks, each cut at the platform ends (x ≈ ±75 m around the centre).
    let report = out.report.stations.iter().find(|s| s.name == rail.name).expect("report entry");
    assert_eq!(report.platforms, 2);
    assert_eq!(report.methods, vec![1]);
    for len in &report.lengths_m {
        assert!((len - 150.0).abs() < 6.0, "platform length {len} follows the platform outline");
    }
    // Every platform track carries one concrete floor, as the game does.
    let floors: Vec<_> = clip.buildings.iter().filter(|b| ids.contains(&b.attached_to_track_id)).collect();
    assert_eq!(floors.len(), platform_tracks.len());
    for b in floors {
        let t = clip.tracks.iter().find(|t| t.node_id == b.attached_to_track_id).expect("floor on a track");
        assert_eq!(t.building_attached_by.as_deref(), Some(&[b.id][..]));
    }
}

#[test]
fn tram_stop_position_gets_default_length_platform() {
    let (out, clip) = import(&double_track_station(), &full());
    let tram = out.report.stations.iter().find(|s| s.name == "Hauptwache").expect("tram station");
    assert_eq!(tram.methods, vec![4]);
    assert!(tram.default_length);
    assert!((tram.lengths_m[0] - 45.0).abs() < 1.0);
    assert!(clip.station_groups.iter().any(|s| s.name == "Hauptwache"));
}

#[test]
fn trackpack_kinds_and_speed_caps_are_written_with_mod_metadata() {
    let (out, clip) = import(&double_track_station(), &full());
    let keys: HashSet<i32> = clip.tracks.iter().map(|t| t.track_type).collect();
    // Rail → 250 km/h (12), tram → 90 km/h (6).
    assert!(keys.contains(&12) && keys.contains(&6), "kinds used: {keys:?}");
    let ids: Vec<&str> = clip.track_kinds.iter().map(|(_, k)| k.display_name.as_str()).collect();
    assert!(ids.contains(&"tkr_rail_250") && ids.contains(&"tkr_rail_90"));
    assert!(clip.mod_metas.iter().any(|m| m.source_path == "2567506978"));
    assert_eq!(out.report.required_mods[0].workshop_id, "2567506978");
    // OSM maxspeed 160 km/h stays under the 250 km/h kind.
    let rail_speed = clip.tracks.iter().find(|t| t.track_type == 12).and_then(|t| t.user_max_speed).expect("speed");
    assert!((f64::from(rail_speed) * 3.6 - 160.0).abs() < 0.5);
    // A 250 km/h track cannot cross the tram at grade: the crossings are slowed.
    assert_eq!(out.report.downgrades.len(), 2);
    assert!(out.report.downgrades.iter().all(|d| d.from_kmh == 250 && d.to_kmh == 200));
    assert!(keys.contains(&10), "200 km/h crossing kind laid");
}

#[test]
fn vanilla_fallback_uses_the_games_own_track_ids() {
    let mut extras = full();
    extras.settings.track_source = TrackSource::Vanilla;
    let (out, clip) = import(&double_track_station(), &extras);
    let ids: Vec<&str> = clip.track_kinds.iter().map(|(_, k)| k.display_name.as_str()).collect();
    assert_eq!(ids, vec!["waw_track_hs_1", "waw_track_tram_1", "waw_track_mid_1"]);
    assert!(clip.mod_metas.iter().any(|m| m.source_path == "tracks"));
    assert!(out.report.required_mods.is_empty());
    assert!(out.report.downgrades.is_empty());
}

#[test]
fn double_track_signals_run_one_way_per_track() {
    let (out, clip) = import(&double_track_station(), &full());
    assert_eq!(out.report.signal_count, clip.signals.len());
    assert!(!clip.signals.is_empty());
    for s in &clip.signals {
        assert_eq!(s.kind, 4, "path signal");
        let t = clip.tracks.iter().find(|t| t.node_id == s.pos_track_id).expect("signal on a track");
        assert!(t.signal_ids.as_ref().is_some_and(|ids| ids.contains(&s.id)));
        assert!((0.0..=1.0).contains(&s.pos_t));
    }
    // Rail tracks: each carries one running direction only.
    let rail_track_dirs = |group: &dyn Fn(f64) -> bool| -> HashSet<i8> {
        clip.signals.iter().filter_map(|s| {
            let t = clip.tracks.iter().find(|t| t.node_id == s.pos_track_id)?;
            (t.track_type != 6 && group(t.y)).then_some(s.dir_a.unwrap_or(0))
        }).collect()
    };
    let rail_ys: Vec<f64> = clip.tracks.iter().filter(|t| t.track_type != 6).map(|t| t.y).collect();
    let split = (rail_ys.iter().copied().fold(f64::MAX, f64::min) + rail_ys.iter().copied().fold(f64::MIN, f64::max)) / 2.0;
    let south = rail_track_dirs(&|y| y < split);
    let north = rail_track_dirs(&|y| y >= split);
    assert_eq!(south.len(), 1, "south track signals face one way: {south:?}");
    assert_eq!(north.len(), 1, "north track signals face one way: {north:?}");
    assert_ne!(south, north, "the two tracks run opposite ways");
}

#[test]
fn written_objects_match_the_games_own_layout() {
    let (_, clip) = import(&double_track_station(), &full());
    let game = fixture("sample_D_double");
    let (ours, theirs) = (&clip.station_groups[0], &game.station_groups[0]);
    assert_eq!(ours.use_automatic_point, theirs.use_automatic_point);
    assert_eq!(ours.walk_factor, theirs.walk_factor);
    assert_eq!(ours.transfer_overflow_into_hall, theirs.transfer_overflow_into_hall);
    assert_eq!(ours.label_mode, theirs.label_mode);
    assert_eq!(ours.id >> 48, theirs.id >> 48, "station id type bits");

    let (sig, game_sig) = (&clip.signals[0], &game.signals.iter().find(|s| s.kind == 4).expect("path signal"));
    assert_eq!(sig.kind_enum, game_sig.kind_enum);
    assert_eq!(sig.alert_wait, game_sig.alert_wait);
    assert_eq!(sig.match_block_facing, game_sig.match_block_facing);
    assert_eq!(sig.id >> 48, game_sig.id >> 48, "signal id type bits");

    let (floor, game_floor) = (&clip.buildings[0], &game.buildings[0]);
    assert_eq!(floor.kind_idx, game_floor.kind_idx);
    assert_eq!(floor.color, game_floor.color);
    assert_eq!(floor.size_y, game_floor.size_y);
    assert_eq!((floor.bottom_side, floor.top_side), (game_floor.bottom_side, game_floor.top_side));
    assert_eq!(floor.id >> 48, game_floor.id >> 48, "building id type bits");
    assert_eq!(clip.building_kinds[0].1.display_name, game.building_kinds[0].1.display_name);
}

#[test]
fn stations_and_signals_can_be_switched_off() {
    let extras = ImportExtras { create_stations: false, place_signals: false, ..full() };
    let (out, clip) = import(&double_track_station(), &extras);
    assert!(clip.station_groups.is_empty() && clip.signals.is_empty() && clip.buildings.is_empty());
    assert!(out.report.stations.is_empty());
    assert!(clip.tracks.iter().all(|t| t.station_group_id == 0));
}
