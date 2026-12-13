//! Station reinforcement analysis on synthetic lines: overtaking on double
//! track, passing on single track, stub-end stations, and nothing changed in
//! the written blueprint.

use std::collections::HashMap;

use serde_json::{json, Value};
use turnout_core::nrc1::NrclipFile;
use turnout_core::import::{blueprint_lines, import_orm, ImportExtras, ImportOutput, ReinforceOptions, ReinforcementReport, StationAnalysis, StationImportSettings};

const LAT0: f64 = 50.1;
const LON0: f64 = 8.6;
const DEG_PER_M: f64 = 1.0 / 111_320.0;
/// Tracks this close (m) are in the same place.
const SAME_PLACE: f64 = 0.05;
/// The game's overlap distance (m): no new point may lie this near another track.
const OVERLAP_DISTANCE: f64 = 2.0;
/// Points per curve where tracks are compared.
const CURVE_SAMPLES: u32 = 16;

fn node(id: u64, east: f64, north: f64) -> Value {
    json!({"type": "node", "id": id, "lat": LAT0 + north * DEG_PER_M, "lon": LON0 + east * DEG_PER_M / LAT0.to_radians().cos()})
}

fn way(id: u64, nodes: &[u64], tags: &Value) -> Value {
    json!({"type": "way", "id": id, "nodes": nodes, "tags": tags})
}

fn rail() -> Value {
    json!({"railway": "rail", "maxspeed": "160"})
}

/// Nodes `first + i` every 100 m from `x0` to `x1` at `y`.
fn line_nodes(el: &mut Vec<Value>, first: u64, x0: f64, x1: f64, y: f64) -> Vec<u64> {
    let n = ((x1 - x0) / 100.0).round() as u64;
    let ids: Vec<u64> = (0..=n).map(|i| first + i).collect();
    el.extend(ids.iter().map(|&i| node(i, x0 + (i - first) as f64 * 100.0, y)));
    ids
}

/// A straight track along `line_nodes`.
fn track(el: &mut Vec<Value>, id: u64, first: u64, x0: f64, x1: f64, y: f64) -> Vec<u64> {
    let ids = line_nodes(el, first, x0, x1, y);
    el.push(way(id, &ids, &rail()));
    ids
}

fn platform(el: &mut Vec<Value>, id: u64, x0: f64, x1: f64, y0: f64, y1: f64) {
    let corners = [(x0, y0), (x1, y0), (x1, y1), (x0, y1)];
    el.extend(corners.iter().enumerate().map(|(i, &(x, y))| node(id * 10 + i as u64, x, y)));
    let ring: Vec<u64> = (0..4).chain([0]).map(|i| id * 10 + i).collect();
    el.push(way(id, &ring, &json!({"railway": "platform", "public_transport": "platform", "train": "yes"})));
}

fn stop_area(el: &mut Vec<Value>, id: u64, platforms: &[u64], name: &str) {
    let members: Vec<Value> = platforms.iter().map(|p| json!({"type": "way", "ref": p, "role": "platform"})).collect();
    el.push(json!({"type": "relation", "id": id, "members": members, "tags": {"public_transport": "stop_area", "name": name}}));
}

/// A 6 km double track (5 m apart) with two stations: "대피역" has a loop
/// outside each main track joined at both ends, with its platforms on the
/// loops; "통과역" has one island platform between the main tracks.
fn double_line() -> String {
    let mut el = Vec::new();
    let south = track(&mut el, 1, 1000, 0.0, 6000.0, 0.0);
    let north = track(&mut el, 2, 2000, 0.0, 6000.0, 5.0);
    // Loops 5 m outside each main track from x = 1700 to 2500, joined at 1600 and 2600.
    for (id, first, main, y) in [(3, 3000, &south, -5.0), (4, 4000, &north, 10.0)] {
        let mut ids: Vec<u64> = (17..=25u64).map(|i| first + i).collect();
        el.extend(ids.iter().map(|&i| node(i, (i - first) as f64 * 100.0, y)));
        ids.insert(0, main[16]);
        ids.push(main[26]);
        el.push(way(id, &ids, &rail()));
    }
    platform(&mut el, 50, 1900.0, 2300.0, -9.0, -7.0);
    platform(&mut el, 51, 1900.0, 2300.0, 12.0, 14.0);
    stop_area(&mut el, 60, &[50, 51], "대피역");
    platform(&mut el, 52, 4300.0, 4700.0, 1.5, 3.5);
    stop_area(&mut el, 61, &[52], "통과역");
    json!({"elements": el}).to_string()
}

/// A 6 km single track with a 700 m passing loop at "교행역" (platform on
/// the loop) and a one-track stop "간이역", ending at the stub "종착역".
fn single_line() -> String {
    let mut el = Vec::new();
    let main = track(&mut el, 1, 5000, 0.0, 6000.0, 0.0);
    let mut loop_ids: Vec<u64> = (28..=33u64).map(|i| 6000 + i).collect();
    el.extend(loop_ids.iter().map(|&i| node(i, (i - 6000) as f64 * 100.0, 5.0)));
    loop_ids.insert(0, main[27]);
    loop_ids.push(main[34]);
    el.push(way(2, &loop_ids, &rail()));
    platform(&mut el, 70, 2950.0, 3150.0, 7.0, 9.0);
    stop_area(&mut el, 80, &[70], "교행역");
    platform(&mut el, 71, 900.0, 1100.0, -4.0, -2.0);
    stop_area(&mut el, 81, &[71], "간이역");
    platform(&mut el, 72, 5600.0, 5990.0, -4.0, -2.0);
    stop_area(&mut el, 82, &[72], "종착역");
    json!({"elements": el}).to_string()
}

/// A 6 km single track whose passing loop at "교행역" lies `side` × 5–6 m
/// beside it, with the platform on the main track on the far side. A yard
/// track runs straight on from the loop's middle, where the loop bends out
/// beside a siding: the two halves of the loop are separate tracks, each
/// with its own nearest neighbour, the main track or the siding.
fn single_line_with_yard_loop(side: f64) -> String {
    let mut el = Vec::new();
    let main = track(&mut el, 1, 5000, 0.0, 6000.0, 0.0);
    let first = track(&mut el, 2, 6028, 2800.0, 3300.0, side * 5.0);
    let middle = first[first.len() - 1];
    el.push(way(3, &[main[25], first[0]], &rail()));
    let yard = line_nodes(&mut el, 6134, 3400.0, 3500.0, side * 5.0);
    el.push(way(4, &[&[middle], &yard[..]].concat(), &json!({"railway": "rail", "service": "yard"})));
    let second = line_nodes(&mut el, 6234, 3400.0, 3600.0, side * 6.0);
    el.push(way(5, &[&[middle], &second[..], &[main[37]]].concat(), &rail()));
    track(&mut el, 6, 6334, 3300.0, 3700.0, side * 10.0);
    platform(&mut el, 70, 2950.0, 3150.0, -side * 2.0, -side * 4.0);
    stop_area(&mut el, 80, &[70], "교행역");
    json!({"elements": el}).to_string()
}

fn extras(reinforce: bool) -> ImportExtras {
    ImportExtras {
        create_stations: true,
        place_signals: true,
        reinforce: reinforce.then(ReinforceOptions::default),
        settings: StationImportSettings::default(),
        ..ImportExtras::default()
    }
}

fn import(json: &str, extras: &ImportExtras) -> ImportOutput {
    import_kinds(json, &["rail"], extras)
}

fn import_kinds(json: &str, kinds: &[&str], extras: &ImportExtras) -> ImportOutput {
    let types: Vec<String> = kinds.iter().map(ToString::to_string).collect();
    import_orm(json, "test", &types, true, None, false, &HashMap::new(), extras, &|_| {}).expect("import succeeds")
}

fn analysis(json: &str) -> ReinforcementReport {
    import(json, &extras(true)).report.reinforcement.expect("analysis asked for")
}

fn station<'a>(report: &'a ReinforcementReport, name: &str) -> &'a StationAnalysis {
    report.stations.iter().find(|s| s.name == name).unwrap_or_else(|| panic!("{name} in {:?}", report.stations.iter().map(|s| &s.name).collect::<Vec<_>>()))
}

fn statuses(s: &StationAnalysis) -> Vec<&str> {
    s.rows.iter().map(|r| r.status.as_str()).collect()
}

#[test]
fn loops_beside_both_main_tracks_let_trains_overtake_both_ways() {
    let report = analysis(&double_line());
    let bypass = station(&report, "대피역");
    assert_eq!((bypass.section.as_str(), bypass.shape.as_str()), ("복선", "통과식"), "{bypass:#?}");
    assert_eq!(statuses(bypass), vec!["추월 가능", "추월 가능"], "{bypass:#?}");
    assert!(bypass.rows.iter().all(|r| r.plan == "그대로" && r.waiting_m.is_some_and(|w| w >= 382.0)), "{bypass:#?}");
    assert!(bypass.rows.iter().all(|r| r.toward == "통과역" || r.toward.starts_with('(')), "{bypass:#?}");
}

#[test]
fn an_island_platform_on_the_main_tracks_needs_a_loop_each_way() {
    let report = analysis(&double_line());
    let plain = station(&report, "통과역");
    assert_eq!(plain.section, "복선", "{plain:#?}");
    assert!(plain.rows.len() == 2 && plain.rows.iter().all(|r| r.status.starts_with("추월 불가") && r.shortfalls == ["선로 수 부족"]), "{plain:#?}");
    assert!(plain.rows.iter().all(|r| r.template.starts_with("2-Bypass") && r.reasons.iter().any(|x| x == "건물 충돌 미검사")), "{plain:#?}");
    assert_eq!(report.unmet.len(), 2);
}

#[test]
fn single_track_stations_are_passing_points_only_with_a_loop() {
    let report = analysis(&single_line());
    let loop_station = station(&report, "교행역");
    assert_eq!(loop_station.section, "단선", "{loop_station:#?}");
    assert_eq!(statuses(loop_station), vec!["교행 가능"], "{loop_station:#?}");
    let halt = station(&report, "간이역");
    assert_eq!(statuses(halt), vec!["교행 불가 (교행선 없음)"], "{halt:#?}");
    assert!(halt.rows[0].template.starts_with("Standard Island"));
}

#[test]
fn a_passing_loop_is_worked_both_ways_whichever_side_it_lies_on() {
    for side in [1.0, -1.0] {
        let report = analysis(&single_line_with_yard_loop(side));
        let s = station(&report, "교행역");
        assert_eq!(statuses(s), vec!["교행 가능"], "side {side}: {s:#?}");
    }
}

#[test]
fn a_single_track_stub_end_gets_no_new_tracks() {
    let report = analysis(&single_line());
    let end = station(&report, "종착역");
    assert_eq!(end.shape, "두단식", "{end:#?}");
    assert_eq!(end.rows.len(), 1, "{end:#?}");
    assert!(end.rows[0].rule.starts_with("(1)") && end.rows[0].plan.starts_with("증설 안 함"), "{end:#?}");
}

/// `double_line` with a bay at "통과역": a stub track leaving the north
/// main track at x = 4000 and ending at 4700, 10 m out, with its own platform.
fn double_line_with_bay() -> String {
    let mut doc: Value = serde_json::from_str(&double_line()).expect("fixture json");
    let el = doc["elements"].as_array_mut().expect("elements");
    let bay = line_nodes(el, 7041, 4100.0, 4700.0, 10.0);
    el.push(way(5, &[&[2040], &bay[..]].concat(), &rail()));
    platform(el, 53, 4300.0, 4700.0, 12.0, 14.0);
    let area = el.iter_mut().find(|e| e["id"] == 61 && e["type"] == "relation").expect("stop area of 통과역");
    area["members"].as_array_mut().expect("members").push(json!({"type": "way", "ref": 53, "role": "platform"}));
    doc.to_string()
}

#[test]
fn a_bay_taking_only_lines_the_through_platforms_take_needs_no_more_tracks() {
    let report = analysis(&double_line_with_bay());
    let mixed = station(&report, "통과역");
    assert_eq!(mixed.shape, "혼합형", "{mixed:#?}");
    let stub = mixed.rows.iter().find(|r| r.rule.starts_with("(5)")).unwrap_or_else(|| panic!("a stub-end row: {mixed:#?}"));
    assert_eq!(stub.status, "두단식 기준 충족 (통과 승강장과 같은 방면)", "{mixed:#?}");
    assert_eq!(stub.terminus, Some((0, 0, 1)), "{mixed:#?}");
}

/// `double_line_with_bay` with the bay's platform given by a stop 100 m
/// past the switch instead: its default length runs back to the switch.
fn double_line_with_bay_stop_by_its_switch() -> String {
    let mut doc: Value = serde_json::from_str(&double_line_with_bay()).expect("fixture json");
    let el = doc["elements"].as_array_mut().expect("elements");
    el.retain(|e| !(e["type"] == "way" && e["id"] == 53));
    let stop = el.iter_mut().find(|e| e["type"] == "node" && e["id"] == 7041).expect("first bay node");
    stop["tags"] = json!({"railway": "stop", "public_transport": "stop_position", "train": "yes", "name": "통과역"});
    let area = el.iter_mut().find(|e| e["id"] == 61 && e["type"] == "relation").expect("stop area of 통과역");
    area["members"] = json!([{"type": "way", "ref": 52, "role": "platform"}, {"type": "node", "ref": 7041, "role": "stop"}]);
    doc.to_string()
}

#[test]
fn a_bay_platform_starting_at_its_switch_is_open_there() {
    let report = analysis(&double_line_with_bay_stop_by_its_switch());
    let mixed = station(&report, "통과역");
    assert_eq!(mixed.shape, "혼합형", "{mixed:#?}");
    let stub = mixed.rows.iter().find(|r| r.rule.starts_with("(5)")).unwrap_or_else(|| panic!("a stub-end row: {mixed:#?}"));
    assert_eq!(stub.terminus, Some((0, 0, 1)), "{mixed:#?}");
}

/// `double_line` mapped as light rail, as an S-Bahn often is, in the
/// main-line network or not.
fn light_rail_double_line(usage: Option<&str>) -> String {
    let tags = usage.map_or(json!({"railway": "light_rail"}), |u| json!({"railway": "light_rail", "usage": u}));
    double_line().replace(&rail().to_string(), &tags.to_string()).replace(r#""train":"yes""#, r#""light_rail":"yes","train":"yes""#)
}

#[test]
fn light_rail_in_the_main_line_network_is_analysed_like_rail() {
    let analysed = |usage| {
        let out = import_kinds(&light_rail_double_line(usage), &["light_rail"], &extras(true));
        out.report.reinforcement.expect("analysis asked for").stations.into_iter().map(|s| s.name).collect::<Vec<_>>()
    };
    assert!(analysed(Some("main")).contains(&"통과역".to_string()), "{:?}", analysed(Some("main")));
    assert!(analysed(Some("branch")).contains(&"통과역".to_string()));
    assert!(analysed(None).is_empty(), "{:?}", analysed(None));
}

#[test]
fn a_platform_on_the_only_track_has_no_waiting_room() {
    let report = analysis(&double_line());
    let halt = station(&report, "통과역");
    assert!(halt.rows.iter().all(|r| r.waiting_m.is_none()), "{halt:#?}");
    let single = analysis(&single_line());
    assert!(station(&single, "간이역").rows.iter().all(|r| r.waiting_m.is_none()), "{single:#?}");
    assert!(station(&report, "대피역").rows.iter().all(|r| r.waiting_m.is_some()), "{report:#?}");
}

#[test]
fn a_station_without_a_name_is_named_by_its_place() {
    let report = analysis(&single_line().replace("\"종착역\"", "\"\""));
    let unnamed = report.stations.iter().find(|s| s.name.starts_with("이름 없는 역 (")).expect("named by its place");
    assert_eq!(unnamed.shape, "두단식", "{unnamed:#?}");
    let rows = report.stations.iter().flat_map(|s| &s.rows);
    assert!(rows.clone().all(|r| !r.toward.trim().is_empty()), "{report:#?}");
}

/// The written tracks, signals and stations, in an order independent of
/// how the import happened to number them (rounded to centimetres).
fn layout(out: &ImportOutput) -> (Vec<String>, Vec<String>, Vec<String>) {
    let clip = NrclipFile::from_bytes(&out.bytes).expect("reads back").collections.into_iter().flat_map(|c| c.clips).next().expect("clip");
    let at = |id: i64| clip.tracks.iter().find(|t| t.node_id == id).map_or((0.0, 0.0), |t| (t.x, t.y));
    let sorted = |mut v: Vec<String>| { v.sort(); v };
    let tracks = sorted(clip.tracks.iter().map(|t| format!("{:.2} {:.2} {} {} {}", t.x, t.y, t.track_type, t.layer, t.station_group_id != 0)).collect());
    let signals = sorted(clip.signals.iter().map(|s| { let p = at(s.pos_track_id); format!("{:.2} {:.2} {:.3} {} {:?}", p.0, p.1, s.pos_t, s.kind, s.dir_a) }).collect());
    let stations = sorted(clip.station_groups.iter().map(|g| format!("{} {}", g.name, g.track_ids.len())).collect());
    (tracks, signals, stations)
}

#[test]
fn the_analysis_changes_nothing_in_the_blueprint() {
    for json in [double_line(), single_line()] {
        let off = import(&json, &extras(false));
        let on = import(&json, &extras(true));
        assert!(off.report.reinforcement.is_none());
        assert_eq!(layout(&off), layout(&on));
    }
}

#[test]
fn the_csv_has_the_basis_and_a_row_per_direction() {
    let report = analysis(&double_line());
    let csv = report.csv();
    assert!(csv.contains("# 건물: 건물 충돌 미검사"));
    let rows: usize = report.stations.iter().map(|s| s.rows.len()).sum();
    assert_eq!(csv.lines().filter(|l| !l.starts_with('#') && !l.starts_with('\u{feff}')).count(), rows + 1);
}


/// A double track that becomes single at a junction `join` × 100 m from its
/// west end, with "분기역" on the double part from 2200 to 2600 m: double
/// track behind it, single track past the junction.
fn double_then_single(join: usize) -> String {
    let mut el = Vec::new();
    let south = track(&mut el, 1, 1000, 0.0, 6000.0, 0.0);
    let mut north = track(&mut el, 2, 2000, 0.0, (join - 1) as f64 * 100.0, 5.0);
    let last = el.len() - 1;
    north.push(south[join]);
    el[last] = way(2, &north, &rail());
    platform(&mut el, 50, 2200.0, 2600.0, 1.5, 3.5);
    stop_area(&mut el, 60, &[50], "분기역");
    json!({"elements": el}).to_string()
}

/// Four parallel tracks, two double lines 5 m apart side by side 10 m
/// apart, with "복복선역" on an island between the outer pair.
fn four_tracks() -> String {
    let mut el = Vec::new();
    for (i, y) in [0.0, 5.0, 15.0, 20.0].into_iter().enumerate() {
        let i = i as u64;
        track(&mut el, i + 1, 1000 * (i + 1), 0.0, 6000.0, y);
    }
    platform(&mut el, 50, 2800.0, 3200.0, 1.5, 3.5);
    stop_area(&mut el, 60, &[50], "복복선역");
    json!({"elements": el}).to_string()
}

/// A 6 km single track whose west half is tagged to be worked eastbound and
/// whose east half, with the one-track stop "양방향역", both ways.
fn tagged_single_line() -> String {
    let mut el = Vec::new();
    let ids: Vec<u64> = (0..=60u64).map(|i| 7000 + i).collect();
    el.extend(ids.iter().map(|&i| node(i, (i - 7000) as f64 * 100.0, 0.0)));
    for (id, part, dir) in [(1, &ids[..=30], "forward"), (2, &ids[30..], "both")] {
        el.push(way(id, part, &json!({"railway": "rail", "maxspeed": "160", "railway:preferred_direction": dir})));
    }
    platform(&mut el, 50, 4400.0, 4600.0, -4.0, -2.0);
    stop_area(&mut el, 60, &[50], "양방향역");
    json!({"elements": el}).to_string()
}

#[test]
fn a_track_tagged_both_ways_where_the_station_is_is_single_track() {
    let report = analysis(&tagged_single_line());
    let s = station(&report, "양방향역");
    assert_eq!(s.section, "단선", "{s:#?}");
}

#[test]
fn a_station_on_four_tracks_is_on_double_track() {
    let report = analysis(&four_tracks());
    let s = station(&report, "복복선역");
    assert_eq!(s.section, "복선", "{s:#?}");
    assert_eq!(s.rows.len(), 2, "{s:#?}");
}

#[test]
fn on_four_tracks_fast_trains_pass_on_the_other_pair() {
    let report = analysis(&four_tracks());
    let s = station(&report, "복복선역");
    assert_eq!(statuses(s), ["추월 가능 (옆 선로로 통과)"; 2], "{s:#?}");
}

#[test]
fn where_double_track_becomes_single_the_station_says_so() {
    let report = analysis(&double_then_single(30));
    let s = station(&report, "분기역");
    assert_eq!(s.section, "복선·단선 경계", "{s:#?}");
    let mut statuses = statuses(s);
    statuses.sort_unstable();
    assert_eq!(statuses, ["교행 가능", "추월 불가 (대피선 없음)"], "{s:#?}");
}

#[test]
fn a_loop_running_on_past_the_platforms_still_ends_in_single_track() {
    let report = analysis(&double_then_single(37));
    let s = station(&report, "분기역");
    assert_eq!(s.section, "복선·단선 경계", "{s:#?}");
}

#[test]
fn each_direction_is_named_by_the_next_station_along_the_tracks() {
    let report = analysis(&double_line());
    let towards = |name: &str| { let mut t: Vec<String> = station(&report, name).rows.iter().map(|r| r.toward.clone()).collect(); t.sort(); t };
    assert_eq!(towards("대피역"), ["(지도 안에 다음 역 없음)", "통과역"], "{report:#?}");
    assert_eq!(towards("통과역"), ["(지도 안에 다음 역 없음)", "대피역"], "{report:#?}");
}

fn building(left_hand: bool) -> ImportExtras {
    let mut e = extras(true);
    e.reinforce = Some(ReinforceOptions { analysis_only: false, ..ReinforceOptions::default() });
    e.settings.left_hand_traffic = left_hand;
    e
}

/// Where the game lays a blueprint's tracks, `(north, east)` metres, with
/// `samples` points per curve.
fn places(out: &ImportOutput, samples: u32) -> Vec<Vec<(f64, f64)>> {
    let file = NrclipFile::from_bytes(&out.bytes).expect("reads back");
    blueprint_lines(&file, samples).into_iter()
        .map(|line| line.into_iter().map(|(lat, lon)| ((lat - LAT0) / DEG_PER_M, (lon - LON0) / DEG_PER_M * LAT0.to_radians().cos())).collect())
        .collect()
}

/// Distance (m) from `p` to the segment `a`–`b`.
fn to_segment(p: (f64, f64), a: (f64, f64), b: (f64, f64)) -> f64 {
    let (dx, dy) = (b.0 - a.0, b.1 - a.1);
    let len2 = dx * dx + dy * dy;
    let t = if len2 > 0.0 { (((p.0 - a.0) * dx + (p.1 - a.1) * dy) / len2).clamp(0.0, 1.0) } else { 0.0 };
    (p.0 - a.0 - t * dx).hypot(p.1 - a.1 - t * dy)
}

#[test]
fn a_single_track_station_without_a_loop_gets_one() {
    for left_hand in [false, true] {
        let json = single_line();
        let out = import(&json, &building(left_hand));
        let report = out.report.reinforcement.as_ref().expect("analysis asked for");
        assert_eq!(report.built, ["간이역"], "{report:#?}");
        let halt = station(report, "간이역");
        assert_eq!(statuses(halt), ["교행 가능"], "left hand {left_hand}: {halt:#?}");
        assert_eq!(halt.platform_tracks, 2, "{halt:#?}");
        assert!(halt.rows[0].plan.starts_with("교행선 1선") && halt.rows[0].branch_speed.contains("본선"), "{halt:#?}");
        assert_eq!(statuses(station(report, "교행역")), ["교행 가능"]);
        assert!(report.basis.iter().any(|(k, v)| k == "모드" && v.contains("건설 1곳")), "{:?}", report.basis);
        assert!(out.report.unresolved_single_track.is_empty(), "{:?}", out.report.unresolved_single_track);
        // Nothing existing moves, and building again adds nothing more.
        let before = places(&import(&json, &extras(true)), 1);
        let after = places(&out, CURVE_SAMPLES);
        let kept = |p: &(f64, f64)| after.iter().any(|line| line.windows(2).any(|w| to_segment(*p, w[0], w[1]) < SAME_PLACE));
        let moved: Vec<&(f64, f64)> = before.iter().flatten().filter(|p| !kept(p)).collect();
        assert!(moved.is_empty(), "existing tracks moved at {moved:?}");
        assert!(after.len() > before.len(), "no track added");
        assert_eq!(layout(&out), layout(&import(&json, &building(left_hand))));
    }
}

#[test]
fn no_loop_is_built_where_other_tracks_leave_no_room() {
    let mut el: Vec<Value> = serde_json::from_str::<Value>(&single_line()).expect("json")["elements"].as_array().expect("elements").clone();
    track(&mut el, 90, 9000, 500.0, 1500.0, 6.0);
    track(&mut el, 91, 9100, 500.0, 1500.0, -12.0);
    let out = import(&json!({"elements": el}).to_string(), &building(false));
    let report = out.report.reinforcement.expect("analysis asked for");
    assert!(report.built.is_empty(), "{report:#?}");
    let halt = station(&report, "간이역");
    assert!(halt.rows.iter().all(|r| r.plan.starts_with("만들지 않음") && r.reasons[0].starts_with("공간 부족")), "{halt:#?}");
}

#[test]
fn no_point_of_a_new_loop_lies_within_the_overlap_distance_of_the_main_track() {
    let out = import(&single_line(), &building(false));
    let file = NrclipFile::from_bytes(&out.bytes).expect("reads back");
    let tracks = &file.collections[0].clips[0].tracks;
    let at: HashMap<i64, (f64, f64)> = tracks.iter().map(|t| (t.node_id, (t.x, t.y))).collect();
    let next: HashMap<i64, i64> = tracks.iter().map(|t| (t.node_id, t.next_node)).collect();
    let start = tracks.iter().find(|t| t.attached_to_id == 0 && t.prev_node == 0).expect("the main track's start").node_id;
    let main: Vec<(f64, f64)> = std::iter::successors(Some(start), |n| next.get(n).copied().filter(|&m| m != 0)).map(|n| at[&n]).collect();
    let gap = |p: (f64, f64)| main.windows(2).map(|w| to_segment(p, w[0], w[1])).fold(f64::MAX, f64::min);
    let near: Vec<(f64, f64)> = tracks.iter()
        .filter(|t| t.attached_to_id == 0)
        .map(|t| (t.x, t.y))
        .filter(|&p| (SAME_PLACE..OVERLAP_DISTANCE).contains(&gap(p)))
        .collect();
    assert!(main.len() > 2 && near.is_empty(), "loop points beside the main track at {near:?}");
}

/// A 6 km double track (5 m apart) with one stop "측면역" whose two side
/// platforms lie just outside the main tracks.
fn double_line_with_side_platforms() -> String {
    let mut el = Vec::new();
    track(&mut el, 1, 1000, 0.0, 6000.0, 0.0);
    track(&mut el, 2, 2000, 0.0, 6000.0, 5.0);
    platform(&mut el, 50, 2800.0, 3200.0, -1.7, -4.7);
    platform(&mut el, 51, 2800.0, 3200.0, 6.7, 9.7);
    stop_area(&mut el, 60, &[50, 51], "측면역");
    json!({"elements": el}).to_string()
}

/// Places `(north, east)` in metres.
type Points = Vec<(f64, f64)>;

/// Points of the built blueprint, `(north, east)` metres, that lie off the
/// two main tracks (the lines running the whole 6 km, which the import
/// spreads a little) but within the game's overlap distance of one, and
/// those between them.
fn crowding(out: &ImportOutput) -> (Points, Points) {
    let lines = places(out, 1);
    let mains: Vec<f64> = lines.iter()
        .filter(|l| l.iter().any(|p| p.1 < 1.0) && l.iter().any(|p| p.1 > 5999.0))
        .map(|l| l.iter().map(|p| p.0).sum::<f64>() / l.len() as f64)
        .collect();
    assert_eq!(mains.len(), 2, "{mains:?}");
    let (low, high) = (mains[0].min(mains[1]), mains[0].max(mains[1]));
    let points: Points = lines.into_iter().flatten().collect();
    let gap = |p: &(f64, f64)| (p.0 - low).abs().min((p.0 - high).abs());
    let near = points.iter().filter(|p| (SAME_PLACE..OVERLAP_DISTANCE).contains(&gap(p))).copied().collect();
    let between = points.iter().filter(|p| p.0 > low + SAME_PLACE && p.0 < high - SAME_PLACE).copied().collect();
    (near, between)
}

#[test]
fn a_double_track_station_without_sidings_gets_one_each_way_outside() {
    for left_hand in [false, true] {
        let json = double_line();
        let out = import(&json, &building(left_hand));
        let report = out.report.reinforcement.as_ref().expect("analysis asked for");
        let plain = station(report, "통과역");
        assert_eq!(statuses(plain), ["추월 가능", "추월 가능"], "left hand {left_hand}: {plain:#?}");
        assert_eq!(plain.platform_tracks, 4, "{plain:#?}");
        assert!(plain.rows.iter().all(|r| r.plan.starts_with("대피선 1선") && r.plan.ends_with("새 승강장 1개")), "{plain:#?}");
        assert!(plain.rows.iter().all(|r| r.reasons.iter().any(|x| x.contains("진행 방향")) && r.branch_speed.contains("본선")), "{plain:#?}");
        assert_eq!(report.built.len(), 2, "{:?}", report.built);
        assert!(report.built.iter().all(|b| b.starts_with("통과역 → ")), "{:?}", report.built);
        assert_eq!(statuses(station(report, "대피역")), ["추월 가능", "추월 가능"]);
        let (near, between) = crowding(&out);
        assert!(near.is_empty() && between.is_empty(), "points near the main tracks {near:?}, between them {between:?}");
        // Nothing existing moves, and building again adds nothing more.
        let before = places(&import(&json, &extras(true)), 1);
        let after = places(&out, CURVE_SAMPLES);
        let kept = |p: &(f64, f64)| after.iter().any(|line| line.windows(2).any(|w| to_segment(*p, w[0], w[1]) < SAME_PLACE));
        let moved: Vec<&(f64, f64)> = before.iter().flatten().filter(|p| !kept(p)).collect();
        assert!(moved.is_empty(), "existing tracks moved at {moved:?}");
        assert_eq!(layout(&out), layout(&import(&json, &building(left_hand))));
    }
}

#[test]
fn a_siding_beyond_a_side_platform_makes_it_an_island() {
    let out = import(&double_line_with_side_platforms(), &building(false));
    let report = out.report.reinforcement.as_ref().expect("analysis asked for");
    let stop = station(report, "측면역");
    assert_eq!(statuses(stop), ["추월 가능", "추월 가능"], "{stop:#?}");
    assert_eq!(stop.platform_tracks, 4, "{stop:#?}");
    assert!(stop.rows.iter().all(|r| r.plan.ends_with("섬식으로 함께 씀")), "{stop:#?}");
    // Each siding runs past its platform's far edge.
    let points: Vec<(f64, f64)> = places(&out, 1).into_iter().flatten().filter(|p| (2900.0..3100.0).contains(&p.1)).collect();
    assert!(points.iter().any(|p| p.0 < -4.7 - 1.0) && points.iter().any(|p| p.0 > 9.7 + 1.0), "{points:?}");
    let (near, between) = crowding(&out);
    assert!(near.is_empty() && between.is_empty(), "points near the main tracks {near:?}, between them {between:?}");
}

/// A 6 km double track (5 m apart) with two stops whose side platforms lie
/// just outside the main tracks, `gap` metres apart: "앞역" from x = 2000
/// and "뒷역" after it.
fn double_line_with_close_stops(gap: f64) -> String {
    let mut el = Vec::new();
    track(&mut el, 1, 1000, 0.0, 6000.0, 0.0);
    track(&mut el, 2, 2000, 0.0, 6000.0, 5.0);
    for (k, (x0, name)) in [(2000.0, "앞역"), (2400.0 + gap, "뒷역")].into_iter().enumerate() {
        let id = 50 + 2 * k as u64;
        platform(&mut el, id, x0, x0 + 400.0, -1.7, -4.7);
        platform(&mut el, id + 1, x0, x0 + 400.0, 6.7, 9.7);
        stop_area(&mut el, 60 + k as u64, &[id, id + 1], name);
    }
    json!({"elements": el}).to_string()
}

/// `building` with close stations joined or not.
fn joining(join: bool) -> ImportExtras {
    let mut e = building(false);
    e.reinforce = Some(ReinforceOptions { analysis_only: false, join_close_stations: join });
    e
}

#[test]
fn close_stations_share_one_siding_each_way() {
    for (gap, join) in [(300.0, false), (1200.0, true)] {
        let out = import(&double_line_with_close_stops(gap), &joining(join));
        let report = out.report.reinforcement.as_ref().expect("analysis asked for");
        assert_eq!(report.built.len(), 4, "gap {gap}: {report:#?}");
        for name in ["앞역", "뒷역"] {
            let stop = station(report, name);
            assert_eq!(statuses(stop), ["추월 가능", "추월 가능"], "gap {gap}: {stop:#?}");
            assert!(stop.rows.iter().all(|r| r.plan.starts_with("이웃 역과 함께 쓰는 연속 대피선") && r.template.starts_with("4-Bypass")), "gap {gap}: {stop:#?}");
        }
        // One new track each way: north of the north main, south of the south one.
        let new: Vec<Vec<(f64, f64)>> = places(&out, 1).into_iter().filter(|l| l.iter().any(|p| p.0 < -1.0 || p.0 > 6.0)).collect();
        assert_eq!(new.len(), 2, "gap {gap}: {new:?}");
        let (near, between) = crowding(&out);
        assert!(near.is_empty() && between.is_empty(), "points near the main tracks {near:?}, between them {between:?}");
    }
}

#[test]
fn stations_not_joined_get_a_siding_each() {
    let out = import(&double_line_with_close_stops(1200.0), &joining(false));
    let report = out.report.reinforcement.as_ref().expect("analysis asked for");
    assert_eq!(report.built.len(), 4, "{report:#?}");
    for name in ["앞역", "뒷역"] {
        let stop = station(report, name);
        assert_eq!(statuses(stop), ["추월 가능", "추월 가능"], "{stop:#?}");
        assert!(stop.rows.iter().all(|r| r.plan.starts_with("대피선 1선")), "{stop:#?}");
    }
}

#[test]
fn a_station_that_lets_trains_overtake_gets_no_siding() {
    let json = double_line();
    let out = import(&json, &building(false));
    let report = out.report.reinforcement.as_ref().expect("analysis asked for");
    assert!(report.built.iter().all(|b| !b.starts_with("대피역")), "{:?}", report.built);
    assert!(station(report, "대피역").rows.iter().all(|r| r.plan == "그대로"), "{report:#?}");
}

/// `double_line_with_side_platforms` with both main tracks on a bridge from
/// x = 3300 to 3400, beyond the platforms.
fn double_line_with_a_bridge() -> String {
    let mut el = Vec::new();
    let on_bridge = json!({"railway": "rail", "maxspeed": "160", "bridge": "yes", "layer": "1"});
    for (id, first, y) in [(1, 1000, 0.0), (2, 2000, 5.0)] {
        let ids = line_nodes(&mut el, first, 0.0, 6000.0, y);
        el.push(way(id, &ids[..=33], &rail()));
        el.push(way(id + 10, &ids[33..=34], &on_bridge));
        el.push(way(id + 20, &ids[34..], &rail()));
    }
    platform(&mut el, 50, 2800.0, 3200.0, -1.7, -4.7);
    platform(&mut el, 51, 2800.0, 3200.0, 6.7, 9.7);
    stop_area(&mut el, 60, &[50, 51], "측면역");
    json!({"elements": el}).to_string()
}

fn raised_tracks(out: &ImportOutput) -> usize {
    let file = NrclipFile::from_bytes(&out.bytes).expect("reads back");
    file.collections.iter().flat_map(|c| &c.clips).flat_map(|c| &c.tracks).filter(|t| t.layer > 0).count()
}

#[test]
fn a_siding_crosses_the_main_tracks_bridge_on_a_bridge_of_its_own() {
    let json = double_line_with_a_bridge();
    let out = import(&json, &building(false));
    let report = out.report.reinforcement.as_ref().expect("analysis asked for");
    assert_eq!(report.built.len(), 2, "{report:#?}");
    assert!(raised_tracks(&out) > raised_tracks(&import(&json, &extras(true))), "the sidings have no bridge");
    let (near, between) = crowding(&out);
    assert!(near.is_empty() && between.is_empty(), "points near the main tracks {near:?}, between them {between:?}");
}

/// A 6 km double track (5 m apart) on a bridge or in a tunnel, as `level`
/// tags say, from x = 1500 to 3500, with side platforms at "높은역" there.
fn double_line_off_the_ground(level: &Value) -> String {
    let mut el = Vec::new();
    let mut off = rail();
    off.as_object_mut().expect("tags").extend(level.as_object().expect("level tags").clone());
    for (id, first, y) in [(1, 1000, 0.0), (2, 2000, 5.0)] {
        let ids = line_nodes(&mut el, first, 0.0, 6000.0, y);
        el.push(way(id, &ids[..=15], &rail()));
        el.push(way(id + 10, &ids[15..=35], &off));
        el.push(way(id + 20, &ids[35..], &rail()));
    }
    platform(&mut el, 50, 2300.0, 2700.0, -1.7, -4.7);
    platform(&mut el, 51, 2300.0, 2700.0, 6.7, 9.7);
    stop_area(&mut el, 60, &[50, 51], "높은역");
    json!({"elements": el}).to_string()
}

fn tracks_at(out: &ImportOutput, below: bool) -> usize {
    let file = NrclipFile::from_bytes(&out.bytes).expect("reads back");
    file.collections.iter().flat_map(|c| &c.clips).flat_map(|c| &c.tracks).filter(|t| if below { t.layer < 0 } else { t.layer > 0 }).count()
}

#[test]
fn stations_on_a_bridge_or_in_a_tunnel_get_sidings_at_their_level() {
    for (level, below) in [(json!({"bridge": "yes", "layer": "1"}), false), (json!({"tunnel": "yes", "layer": "-1"}), true)] {
        let json = double_line_off_the_ground(&level);
        let out = import(&json, &building(false));
        let report = out.report.reinforcement.as_ref().expect("analysis asked for");
        assert_eq!(report.built.len(), 2, "{level}: {report:#?}");
        assert_eq!(statuses(station(report, "높은역")), ["추월 가능", "추월 가능"], "{level}: {report:#?}");
        assert!(tracks_at(&out, below) > tracks_at(&import(&json, &extras(true)), below), "{level}: the sidings are not at the main tracks' level");
        let (near, between) = crowding(&out);
        assert!(near.is_empty() && between.is_empty(), "{level}: points near the main tracks {near:?}, between them {between:?}");
    }
}
