//! Checks against real OpenStreetMap data of Frankfurt am Main: tram, U-Bahn,
//! the main station with its underground S-Bahn, and the airport long-distance
//! station on the Cologne–Rhine/Main high-speed line.
//!
//! The data is fetched by CI (`.github/workflows/windows-stations.yml`) into the
//! directory named by `TURNOUT_FRANKFURT_OSM` (`tram.json`, `hbf.json`,
//! `fra.json`), or taken from the snapshot `tests/fixtures/frankfurt-osm.tar.xz`
//! (© OpenStreetMap contributors, Open Database License) when Overpass is down; without it the
//! test has nothing to check and passes. Each generated blueprint is written
//! next to the data, and a report is printed.

use std::collections::{HashMap, HashSet};
use std::fmt::Write as _;
use std::path::{Path, PathBuf};

use turnout_core::import::{blueprint_segments, import_orm, ImportExtras, ImportReport, Segment, StationImportSettings, StationReport};
use turnout_core::nrc1::NrclipFile;
use turnout_core::types::{Clip, Track};

/// How far (m) the game's count of one platform may differ from its length:
/// a reused node near an end, and chords on curves.
const PLATFORM_END_SLACK: f64 = 4.0;
/// How far (m) a branch root may lie from its attachment point.
const ATTACHMENT_SLACK: f64 = 0.5;
const DATA_DIR_VAR: &str = "TURNOUT_FRANKFURT_OSM";
const KMH_PER_MS: f64 = 3.6;
/// Top speed (km/h) of the 400 km/h kind in a tunnel and on a bridge.
const TUNNEL_CAP_KMH: f64 = 320.0;
const ELEVATED_CAP_KMH: f64 = 380.0;
const HIGH_SPEED_KEY: i32 = 15;
const CAP_TOLERANCE_KMH: f64 = 0.5;

const TRAM: &str = "Tram";
const METRO: &str = "Subway / light rail";
const RAIL: &str = "Rail";
const HIGH_SPEED: &str = "High-speed rail";

struct Area {
    file: &'static str,
    types: &'static [&'static str],
}

const TRAM_AREA: Area = Area { file: "tram", types: &["tram", "subway", "light_rail", "rail"] };
const HBF_AREA: Area = Area { file: "hbf", types: &["rail", "subway", "light_rail", "tram"] };
const FRA_AREA: Area = Area { file: "fra", types: &["rail"] };

/// The Hbf area split through the station throat into a west and an east
/// part that overlap by ~300 m,
/// `(south, west, north, east)`.
const WEST_PART: (f64, f64, f64, f64) = (50.09, 8.63, 50.12, 8.652);
const EAST_PART: (f64, f64, f64, f64) = (50.09, 8.648, 50.12, 8.74);
const WHOLE: (f64, f64, f64, f64) = (50.09, 8.63, 50.12, 8.74);
/// A joined piece closer than this (m) to an aligned piece of the other is a duplicate.
const DUPLICATE_DIST: f64 = 1.5;
/// Track of the whole area further than this (m) from both parts is missing.
const MISSING_DIST: f64 = 3.0;
/// Share of the whole area's track the two parts may leave out (the gaps at joints).
const MAX_MISSING: f64 = 0.01;
/// Share of the east part's track that may still double the west part's.
const MAX_DUPLICATED: f64 = 0.005;
/// Farthest a joint may lie from the west part's track (m).
const JOINT_REACH: f64 = 6.0;

struct Imported {
    report: ImportReport,
    clip: Clip,
}

fn data_dir() -> Option<PathBuf> {
    std::env::var_os(DATA_DIR_VAR).map(PathBuf::from).filter(|d| d.is_dir())
}

fn run(dir: &Path, area: &Area) -> Imported {
    let json = std::fs::read_to_string(dir.join(format!("{}.json", area.file))).expect("OSM data");
    let types: Vec<String> = area.types.iter().map(|s| (*s).to_string()).collect();
    let extras = ImportExtras { create_stations: true, place_signals: true, settings: StationImportSettings::default(), ..ImportExtras::default() };
    let out = import_orm(&json, area.file, &types, true, None, false, &HashMap::new(), &extras, &|_| {})
        .expect("import succeeds");
    std::fs::write(dir.join(format!("{}.nrclip", area.file)), &out.bytes).expect("write blueprint");
    let clip = NrclipFile::from_bytes(&out.bytes).expect("blueprint reads back")
        .collections.into_iter().flat_map(|c| c.clips).next().expect("one clip");
    print_report(area.file, &out.report, &clip);
    Imported { report: out.report, clip }
}

fn print_report(area: &str, r: &ImportReport, clip: &Clip) {
    let mut s = format!("\n===== {area}: {} tracks, {} stations, {} signals =====\n", clip.tracks.len(), r.stations.len(), r.signal_count);
    for (i, st) in r.stations.iter().enumerate() {
        let levels = platform_layers(clip, i);
        let _ = writeln!(s, "{:<45} {:<20} platforms {:>2} methods {:?}{} layers {levels:?} lengths {:?}",
            st.name, st.category, st.platforms, st.methods, if st.default_length { " (default length)" } else { "" },
            st.lengths_m.iter().map(|l| l.round()).collect::<Vec<_>>());
    }
    for d in &r.downgrades {
        let _ = writeln!(s, "slowed {:.5},{:.5} {:.0} m {} -> {} km/h", d.lat, d.lon, d.length_m, d.from_kmh, d.to_kmh);
    }
    let _ = writeln!(s, "kinds: {:?}", r.track_kinds);
    print!("{s}");
}

/// OSM layers of the tracks that carry the platforms of the `index`th station
/// (the report lists stations in the clip's order).
fn platform_layers(clip: &Clip, index: usize) -> Vec<i32> {
    let Some(group) = clip.station_groups.get(index) else { return Vec::new() };
    let layers: HashSet<i32> = clip.tracks.iter().filter(|t| t.station_group_id == group.id).map(|t| t.layer).collect();
    let mut layers: Vec<i32> = layers.into_iter().collect();
    layers.sort_unstable();
    layers
}

fn stations<'a>(r: &'a ImportReport, name: &str, category: &str) -> Vec<&'a StationReport> {
    r.stations.iter().filter(|s| s.name.contains(name) && s.category == category).collect()
}

/// Indices of the stations whose name contains any of `names`, in `category`.
fn station_indices(r: &ImportReport, names: &[&str], category: &str) -> Vec<usize> {
    r.stations.iter().enumerate()
        .filter(|(_, s)| s.category == category && names.iter().any(|n| s.name.contains(n)))
        .map(|(i, _)| i)
        .collect()
}

/// Collects failed expectations so one run reports all of them.
#[derive(Default)]
struct Checks(Vec<String>);

impl Checks {
    fn expect(&mut self, ok: bool, what: impl Into<String>) {
        if !ok { self.0.push(what.into()); }
    }
}

fn check_station(c: &mut Checks, r: &ImportReport, name: &str, category: &str, min_platforms: usize, lengths: (f64, f64)) {
    let found = stations(r, name, category);
    c.expect(!found.is_empty(), format!("{category} station {name} exists"));
    let platforms: usize = found.iter().map(|s| s.platforms).sum();
    c.expect(platforms >= min_platforms, format!("{category} {name}: at least {min_platforms} platforms, got {platforms}"));
    for len in found.iter().flat_map(|s| &s.lengths_m) {
        c.expect((lengths.0..=lengths.1).contains(len), format!("{category} {name}: platform length {len:.0} m in {lengths:?}"));
    }
}

fn check_tram_area(c: &mut Checks, a: &Imported) {
    // No tram stops at Hauptwache: trams serve Konstablerwache and Willy-Brandt-Platz.
    for name in ["Konstablerwache", "Willy-Brandt-Platz"] {
        check_station(c, &a.report, name, TRAM, 1, (15.0, 120.0));
    }
    // At Konstablerwache the U-Bahn shares the long S-Bahn island platforms.
    for name in ["Hauptwache", "Konstablerwache"] {
        check_station(c, &a.report, name, METRO, 2, (60.0, 260.0));
        c.expect(stations(&a.report, name, METRO).len() == 1, format!("one U-Bahn station {name}"));
        for i in station_indices(&a.report, &[name], METRO) {
            let layers = platform_layers(&a.clip, i);
            c.expect(layers.iter().all(|&l| l < 0), format!("U-Bahn {name} platforms underground, layers {layers:?}"));
        }
    }
    check_names(c, &a.report);
}

/// No rail station takes the name of a bus station or a site marker.
fn check_names(c: &mut Checks, r: &ImportReport) {
    for s in &r.stations {
        c.expect(!s.name.contains("Fernbus"), format!("{} is not named after the bus terminal", s.name));
        c.expect(s.category == TRAM || !s.name.contains("Südseite"), format!("{} ({}) is not named after the Südseite site", s.name, s.category));
    }
}

fn check_hbf_area(c: &mut Checks, a: &Imported) {
    let hbf = station_indices(&a.report, &["Hauptbahnhof", "Hbf"], RAIL);
    let platforms: usize = hbf.iter().map(|&i| a.report.stations[i].platforms).sum();
    c.expect(platforms >= 20, format!("Hauptbahnhof has at least 20 platform tracks, got {platforms}"));
    for &i in &hbf {
        let st = &a.report.stations[i];
        for len in &st.lengths_m {
            c.expect(*len >= 100.0, format!("{}: platform length {len:.0} m at least 100 m", st.name));
        }
    }
    check_names(c, &a.report);
    let layers: Vec<i32> = hbf.iter().flat_map(|&i| platform_layers(&a.clip, i)).collect();
    c.expect(layers.iter().any(|&l| l < 0), format!("underground S-Bahn platforms found, layers {layers:?}"));
    c.expect(layers.iter().any(|&l| l >= 0), format!("surface platforms found, layers {layers:?}"));
}

fn check_fra_area(c: &mut Checks, a: &Imported) {
    let fern: Vec<_> = a.report.stations.iter().filter(|s| s.name.contains("Fernbahnhof")).collect();
    c.expect(!fern.is_empty(), "Flughafen Fernbahnhof exists");
    let platforms: usize = fern.iter().map(|s| s.platforms).sum();
    c.expect(platforms >= 3, format!("Fernbahnhof has at least 3 platform tracks, got {platforms}"));
    let high_speed: Vec<_> = a.clip.tracks.iter().filter(|t| t.track_type == HIGH_SPEED_KEY).collect();
    c.expect(!high_speed.is_empty(), "400 km/h kind laid on the high-speed line");
    for t in &high_speed {
        let kmh = f64::from(t.user_max_speed.unwrap_or(0.0)) * KMH_PER_MS;
        let cap = match t.layer { l if l < 0 => TUNNEL_CAP_KMH, l if l > 0 => ELEVATED_CAP_KMH, _ => f64::MAX };
        c.expect(kmh > 0.0 || t.layer == 0, format!("track {} at layer {} has a speed cap", t.node_id, t.layer));
        c.expect(kmh <= cap + CAP_TOLERANCE_KMH, format!("track {} at layer {} capped at {cap}, got {kmh:.0}", t.node_id, t.layer));
    }
    c.expect(stations(&a.report, "Fernbahnhof", HIGH_SPEED).len() + stations(&a.report, "Fernbahnhof", RAIL).len() == fern.len(),
        "Fernbahnhof is a rail or high-speed station");
}

/// What every blueprint must hold for the game to load it cleanly.
fn check_structure(c: &mut Checks, area: &str, a: &Imported) {
    let kinds: HashSet<i32> = a.clip.track_kinds.iter().map(|(k, _)| *k).collect();
    c.expect(a.clip.tracks.iter().all(|t| kinds.contains(&t.track_type)), format!("{area}: every track kind is declared"));
    let ids: HashSet<i64> = a.clip.tracks.iter().map(|t| t.node_id).collect();
    let by_id: HashMap<i64, &Track> = a.clip.tracks.iter().map(|t| (t.node_id, t)).collect();
    for s in &a.clip.signals {
        c.expect(ids.contains(&s.pos_track_id) && (0.0..=1.0).contains(&s.pos_t), format!("{area}: signal {} sits on a track", s.id));
    }
    for g in &a.clip.station_groups {
        c.expect(!g.track_ids.is_empty(), format!("{area}: station {} has platform tracks", g.name));
        c.expect(g.track_ids.iter().all(|id| ids.contains(id)), format!("{area}: station {} lists existing tracks", g.name));
        let lone = g.track_ids.iter().filter(|&&id| !has_platform_neighbour(&by_id, id, g.id)).count();
        c.expect(lone == 0, format!("{area}: station {} has {lone} platform(s) of a single track node", g.name));
    }
    // Branch roots lie where their attachments put them, as the game saves them.
    let gaps = by_id.values().filter(|t| t.attached_to_id != 0).filter(|t| attachment_gap(&by_id, t).is_none_or(|g| g > ATTACHMENT_SLACK)).count();
    c.expect(gaps == 0, format!("{area}: {gaps} branch(es) start away from their attachment point"));
    // The game counts each station node with half the curve to either
    // neighbour: that must add up to the platforms' own lengths.
    for (g, report) in a.clip.station_groups.iter().zip(&a.report.stations) {
        let counted = game_length(&by_id, g.id);
        let planned: f64 = report.lengths_m.iter().sum();
        let slack = PLATFORM_END_SLACK * report.lengths_m.len() as f64;
        c.expect((counted - planned).abs() <= slack, format!("{area}: station {} counts {counted:.1} m in the game for {planned:.1} m of platforms", g.name));
    }
    c.expect(a.report.signal_count == a.clip.signals.len() && a.report.signal_count > 0, format!("{area}: signals placed"));
    c.expect(a.clip.buildings.len() >= a.clip.station_groups.len(), format!("{area}: platform floors placed"));
}

/// Distance (m) from a branch root to the point its attachment names, along
/// the parent's curve to its next node (from its previous one at a chain end).
fn attachment_gap(by_id: &HashMap<i64, &Track>, t: &Track) -> Option<f64> {
    let p = by_id.get(&t.attached_to_id)?;
    let (a, b) = match by_id.get(&p.next_node) {
        Some(n) => (*p, *n),
        None => (*by_id.get(&p.prev_node)?, *p),
    };
    Some((t.x - a.x - t.attached_to_t * (b.x - a.x)).hypot(t.y - a.y - t.attached_to_t * (b.y - a.y)))
}

/// Length (m) the game gives a station: each track node with half the curve
/// to either neighbour (as chords).
fn game_length(by_id: &HashMap<i64, &Track>, station: i64) -> f64 {
    by_id.values().filter(|t| t.station_group_id == station)
        .map(|t| [t.prev_node, t.next_node].iter().filter_map(|n| by_id.get(n)).map(|n| (n.x - t.x).hypot(n.y - t.y) / 2.0).sum::<f64>())
        .sum()
}

/// A platform track node runs on to another node of its station, so each
/// platform has a node inside each of its ends.
fn has_platform_neighbour(by_id: &HashMap<i64, &Track>, id: i64, station: i64) -> bool {
    by_id.get(&id).is_some_and(|t| {
        [t.prev_node, t.next_node].iter().any(|n| by_id.get(n).is_some_and(|o| o.station_group_id == station))
    })
}

fn import_part(json: &str, types: &[String], bbox: (f64, f64, f64, f64), existing: Vec<Segment>) -> (Vec<Segment>, ImportReport) {
    let extras = ImportExtras {
        create_stations: true, place_signals: true, join_blueprints: !existing.is_empty(), existing_tracks: existing,
        ..ImportExtras::default()
    };
    let out = import_orm(json, "part", types, true, Some(bbox), false, &HashMap::new(), &extras, &|_| {}).expect("import succeeds");
    (blueprint_segments(&NrclipFile::from_bytes(&out.bytes).expect("blueprint reads back")), out.report)
}

/// Ground distance (m) between Mercator points.
fn ground(a: (f64, f64), b: (f64, f64)) -> f64 {
    let scale = turnout_core::geo::merc_y_to_lat_rad(f64::midpoint(a.1, b.1)).cos();
    (a.0 - b.0).hypot(a.1 - b.1) * scale
}

fn seg_dist(p: (f64, f64), (a, b): Segment) -> f64 {
    let (dx, dy) = (b.0 - a.0, b.1 - a.1);
    let len2 = dx * dx + dy * dy;
    let t = if len2 > 0.0 { (((p.0 - a.0) * dx + (p.1 - a.1) * dy) / len2).clamp(0.0, 1.0) } else { 0.0 };
    ground(p, (a.0 + dx * t, a.1 + dy * t))
}

fn heading((a, b): Segment) -> (f64, f64) {
    let len = (b.0 - a.0).hypot(b.1 - a.1).max(1e-12);
    ((b.0 - a.0) / len, (b.1 - a.1) / len)
}

/// Length-weighted share of `segs` lying within `dist` of an aligned segment of `others`.
fn share_near(segs: &[Segment], others: &[Segment], dist: f64) -> f64 {
    let (mut near, mut total) = (0.0, 0.0);
    for &s in segs {
        let len = ground(s.0, s.1);
        let mid = (f64::midpoint(s.0.0, s.1.0), f64::midpoint(s.0.1, s.1.1));
        let h = heading(s);
        let hit = others.iter().any(|&o| {
            let g = heading(o);
            (h.0 * g.0 + h.1 * g.1).abs() > 0.9 && seg_dist(mid, o) <= dist
        });
        total += len;
        if hit { near += len; }
    }
    near / total.max(1e-9)
}

/// Importing the west part, then the east part joined onto it, gives the
/// whole area's track once: nothing doubled, nothing lost but the joint gaps.
#[test]
fn frankfurt_parts_join_without_doubling() {
    let Some(dir) = data_dir() else {
        println!("{DATA_DIR_VAR} not set: no Frankfurt data to check");
        return;
    };
    let json = std::fs::read_to_string(dir.join("hbf.json")).expect("OSM data");
    let types: Vec<String> = HBF_AREA.types.iter().map(|s| (*s).to_string()).collect();
    let (west, _) = import_part(&json, &types, WEST_PART, Vec::new());
    let (east, report) = import_part(&json, &types, EAST_PART, west.clone());
    let (whole, _) = import_part(&json, &types, WHOLE, Vec::new());
    let both: Vec<Segment> = west.iter().chain(&east).copied().collect();
    let duplicated = share_near(&east, &west, DUPLICATE_DIST);
    let missing = 1.0 - share_near(&whole, &both, MISSING_DIST);
    let far_joints = report.joints.iter()
        .map(|&(lat, lon)| turnout_core::geo::latlon_to_mercator(lat, lon))
        .filter(|&p| !west.iter().any(|&s| seg_dist(p, s) <= JOINT_REACH))
        .count();
    println!("joints {}, far {far_joints}, duplicated {:.2}%, missing {:.2}%", report.joints.len(), duplicated * 100.0, missing * 100.0);
    assert!(!report.joints.is_empty(), "the parts meet");
    assert!(duplicated <= MAX_DUPLICATED, "{:.2}% of the east part doubles the west part", duplicated * 100.0);
    assert!(missing <= MAX_MISSING, "{:.2}% of the track is in neither part", missing * 100.0);
    assert_eq!(far_joints, 0, "joints lie at the west part's track ends");
}

#[test]
fn frankfurt_stations_tracks_and_signals() {
    let Some(dir) = data_dir() else {
        println!("{DATA_DIR_VAR} not set: no Frankfurt data to check");
        return;
    };
    let mut c = Checks::default();
    for (area, check) in [
        (&TRAM_AREA, check_tram_area as fn(&mut Checks, &Imported)),
        (&HBF_AREA, check_hbf_area),
        (&FRA_AREA, check_fra_area),
    ] {
        let imported = run(&dir, area);
        check_structure(&mut c, area.file, &imported);
        check(&mut c, &imported);
    }
    assert!(c.0.is_empty(), "failed expectations:\n- {}", c.0.join("\n- "));
}
