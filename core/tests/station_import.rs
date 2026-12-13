//! End-to-end checks of the station, track-kind and signal steps: import
//! synthetic OSM data, read the written `.nrclip` back, and compare its
//! structure with blueprints saved by the game (`tests/fixtures`).

use std::collections::{HashMap, HashSet};

use serde_json::{json, Value};
use turnout_core::import::{import_orm, ImportExtras, ImportOutput, PlatformLengths, StationImportSettings, TrackSource};
use turnout_core::nrc1::NrclipFile;
use turnout_core::types::{Clip, Track};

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
    ImportExtras { create_stations: true, place_signals: true, settings: StationImportSettings::default(), ..ImportExtras::default() }
}

#[test]
fn island_platform_becomes_one_station_with_two_platforms() {
    let mut extras = full();
    extras.settings.platform_lengths = PlatformLengths::Mapped;
    let (out, clip) = import(&double_track_station(), &extras);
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
    assert!((tram.lengths_m[0] - 62.0).abs() < 1.0);
    assert!(clip.station_groups.iter().any(|s| s.name == "Hauptwache"));
}

/// The length the game gives a station: each of its track nodes counts with
/// half the curve to either neighbour (measured on straight test track).
fn game_length(clip: &Clip, station: i64) -> f64 {
    let node = |id: i64| clip.tracks.iter().find(|n| n.node_id == id);
    clip.tracks.iter().filter(|t| t.station_group_id == station)
        .map(|t| [t.prev_node, t.next_node].iter().filter_map(|&n| node(n)).map(|n| (n.x - t.x).hypot(n.y - t.y) / 2.0).sum::<f64>())
        .sum()
}

#[test]
fn platforms_take_the_uniform_length_of_their_category() {
    let (out, clip) = import(&double_track_station(), &full());
    for (name, platforms, length) in [("테스트역2", 2.0, 362.0), ("Hauptwache", 1.0, 62.0)] {
        let report = out.report.stations.iter().find(|s| s.name.starts_with(name)).expect("station");
        assert!(report.lengths_m.iter().all(|len| (len - length).abs() < 1.0), "{name}: {:?}", report.lengths_m);
        // The game counts the platforms at their set length, not a curve more.
        let station = clip.station_groups.iter().find(|g| g.name.starts_with(name)).expect("station group");
        let counted = game_length(&clip, station.id);
        assert!((counted - platforms * length).abs() < 2.0 * platforms, "{name}: the game counts {counted:.1} m");
    }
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

/// The `x` of a point `t` along a track node's segment (its next node, or its
/// previous one at the end of the chain, as the game measures it).
fn x_at(clip: &Clip, track_id: i64, t: f64) -> f64 {
    let node = |id: i64| clip.tracks.iter().find(|n| n.node_id == id);
    let Some(tr) = node(track_id) else { return f64::NAN };
    match (node(tr.next_node), node(tr.prev_node)) {
        (Some(next), _) => tr.x + t * (next.x - tr.x),
        (None, Some(prev)) => prev.x + t * (tr.x - prev.x),
        (None, None) => tr.x,
    }
}

/// Direction (+1 east, -1 west) of the track node chain a signal sits on.
fn chain_east(clip: &Clip, track_id: i64) -> f64 {
    (x_at(clip, track_id, 1.0) - x_at(clip, track_id, 0.0)).signum()
}

type Rail<'a> = &'a dyn Fn(&Track) -> bool;

/// The line `y = a + b x` fitted through the rail track nodes, which runs
/// between the two tracks of a double track (the sample's tracks are oblique).
fn centre_line(clip: &Clip, rail: Rail) -> (f64, f64) {
    let pts: Vec<(f64, f64)> = clip.tracks.iter().filter(|t| rail(t)).map(|t| (t.x, t.y)).collect();
    let n = pts.len() as f64;
    let (mx, my) = (pts.iter().map(|p| p.0).sum::<f64>() / n, pts.iter().map(|p| p.1).sum::<f64>() / n);
    let sxy: f64 = pts.iter().map(|p| (p.0 - mx) * (p.1 - my)).sum();
    let sxx: f64 = pts.iter().map(|p| (p.0 - mx).powi(2)).sum();
    let b = sxy / sxx;
    (my - b * mx, b)
}

/// Rail signals on the north or south track, with their `x` and the heading
/// (+1 east, -1 west) of the trains that read them: the game's `dir_a` is the
/// way a signal faces, against the trains it governs.
fn signals_by_track(clip: &Clip, rail: Rail, north: bool) -> Vec<(i32, f64, f64)> {
    let (a, b) = centre_line(clip, rail);
    clip.signals.iter().filter_map(|s| {
        let t = clip.tracks.iter().find(|t| t.node_id == s.pos_track_id)?;
        (rail(t) && (t.y > a + b * t.x) == north).then(|| {
            let reads = -f64::from(s.dir_a.unwrap_or(0)) * chain_east(clip, s.pos_track_id);
            (s.kind, x_at(clip, s.pos_track_id, s.pos_t), reads)
        })
    }).collect()
}

/// Headings (north track, south track) of the trains that one-way signals stop.
fn one_way_headings(clip: &Clip, rail: Rail) -> (HashSet<i64>, HashSet<i64>) {
    let headings = |north| signals_by_track(clip, rail, north).into_iter()
        .filter(|(kind, _, _)| *kind == ONE_WAY_KIND).map(|(_, _, h)| h as i64).collect();
    (headings(true), headings(false))
}

const PATH_KIND: i32 = 4;
const ONE_WAY_KIND: i32 = 0;

#[test]
fn signals_follow_the_sample_double_track_station() {
    let mut extras = full();
    extras.settings.rail_signal_spacing_m = 300.0;
    let (out, clip) = import(&double_track_station(), &extras);
    assert_eq!(out.report.signal_count, clip.signals.len());
    for s in &clip.signals {
        assert!([PATH_KIND, ONE_WAY_KIND].contains(&s.kind), "path or one-way signal");
        assert_eq!(s.side, 1, "posts stand where the sample station has them");
        let t = clip.tracks.iter().find(|t| t.node_id == s.pos_track_id).expect("signal on a track");
        assert!(t.signal_ids.as_ref().is_some_and(|ids| ids.contains(&s.id)));
        assert!((0.0..=1.0).contains(&s.pos_t));
    }
    // One-way signals stop wrong-way trains as in the game's own station:
    // right-hand running, westbound on the north track.
    let game = fixture("sample_D_double");
    let (game_north, game_south) = one_way_headings(&game, &|_| true);
    assert_eq!((game_north.clone(), game_south.clone()), ([1].into(), [-1].into()), "sample: one-ways stop eastbound north, westbound south");
    let rail = |t: &Track| t.track_type != 6;
    assert_eq!(one_way_headings(&clip, &rail), (game_north, game_south));

    let station = clip.station_groups.iter().find(|g| g.name.starts_with("테스트역2")).expect("rail station");
    // A station lists the track nodes at both ends of each platform.
    let ends: Vec<f64> = clip.tracks.iter().filter(|t| station.track_ids.contains(&t.node_id)).map(|t| t.x).collect();
    let (west, east) = (ends.iter().copied().fold(f64::MAX, f64::min), ends.iter().copied().fold(f64::MIN, f64::max));
    for (north, running) in [(true, -1.0), (false, 1.0)] {
        let sigs = signals_by_track(&clip, &rail, north);
        // Line signals away from the station are read by trains on their own side.
        let line: Vec<_> = sigs.iter().filter(|(k, x, _)| *k == PATH_KIND && (*x < west - 200.0 || *x > east + 200.0)).collect();
        assert!(!line.is_empty());
        assert!(line.iter().all(|(_, _, h)| *h == running), "line signals read by {running} trains: {line:?}");
        // Starting signals at both platform ends (a few meters past the
        // station's end nodes), for trains leaving either way.
        for (end, leaving) in [(west, -1.0), (east, 1.0)] {
            assert!(sigs.iter().any(|(k, x, h)| *k == PATH_KIND && (x - end).abs() < 5.0 && *h == leaving),
                "starting signal at x = {end:.0} for trains heading {leaving}: {sigs:?}");
        }
    }
}

/// Distance (m) between the two rail tracks of the test station, at its middle.
fn rail_gap(clip: &Clip) -> f64 {
    let rail: Vec<&Track> = clip.tracks.iter().filter(|t| t.track_type != 6 && t.x.abs() < 300.0).collect();
    let ys: Vec<f64> = rail.iter().map(|t| t.y).collect();
    ys.iter().copied().fold(f64::MIN, f64::max) - ys.iter().copied().fold(f64::MAX, f64::min)
}

#[test]
fn double_track_is_spread_apart_by_the_spacing_factor() {
    let (_, clip) = import(&double_track_station(), &full());
    assert!((rail_gap(&clip) - 5.0).abs() < 0.1, "4 m OSM double track laid 5 m apart, got {}", rail_gap(&clip));
    let mut extras = full();
    extras.settings.track_spacing_factor = 1.0;
    let (_, clip) = import(&double_track_station(), &extras);
    assert!((rail_gap(&clip) - 4.0).abs() < 0.1, "factor 1 keeps the OSM spacing, got {}", rail_gap(&clip));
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

/// A 6 km east–west single track with a passing loop north of it at
/// x = 2700..3400 (an island platform between the tracks) and a halt with one
/// side platform at x = 900..1100.
fn single_track_line() -> String {
    single_track_line_with_loop_platform(2950.0, 3150.0)
}

/// `single_track_line` with the loop's platform outline at `x0..x1`.
fn single_track_line_with_loop_platform(x0: f64, x1: f64) -> String {
    let mut el = Vec::new();
    let rail = json!({"railway": "rail", "maxspeed": "120"});
    let main: Vec<u64> = (0..=60u32).map(|i| 5000 + u64::from(i)).collect();
    el.extend(main.iter().map(|&id| node(id, (id - 5000) as f64 * 100.0, 0.0, &json!({}))));
    el.push(way(1, &main, &rail));
    let loop_nodes: Vec<u64> = (28..=33u64).map(|i| 6000 + i).collect();
    el.extend(loop_nodes.iter().map(|&id| node(id, (id - 6000) as f64 * 100.0, 5.0, &json!({}))));
    let loop_way: Vec<u64> = [5027].into_iter().chain(loop_nodes).chain([5034]).collect();
    el.push(way(2, &loop_way, &rail));
    let platform = |id: u64, x0: f64, x1: f64, y0: f64, y1: f64, el: &mut Vec<Value>| {
        let corners = [(x0, y0), (x1, y0), (x1, y1), (x0, y1)];
        el.extend(corners.iter().enumerate().map(|(i, &(x, y))| node(id * 10 + i as u64, x, y, &json!({}))));
        let ring: Vec<u64> = (0..4).chain([0]).map(|i| id * 10 + i).collect();
        el.push(way(id, &ring, &json!({"railway": "platform", "public_transport": "platform", "train": "yes"})));
    };
    platform(700, x0, x1, 1.5, 3.5, &mut el);
    platform(800, 900.0, 1100.0, -4.0, -2.0, &mut el);
    for (rel, way_id, name) in [(21, 700, "교행역"), (22, 800, "간이역")] {
        el.push(json!({"type": "relation", "id": rel, "members": [{"type": "way", "ref": way_id, "role": "platform"}],
            "tags": {"public_transport": "stop_area", "name": name}}));
    }
    json!({"elements": el}).to_string()
}

/// Node ids of the chain holding the westmost track node: the main track.
fn main_chain(clip: &Clip) -> HashSet<i64> {
    let by_id: HashMap<i64, &Track> = clip.tracks.iter().map(|t| (t.node_id, t)).collect();
    let west = clip.tracks.iter().min_by(|a, b| a.x.total_cmp(&b.x)).expect("tracks");
    let mut chain = HashSet::from([west.node_id]);
    let mut next = west.next_node.max(west.prev_node);
    while let Some(t) = by_id.get(&next).filter(|t| chain.insert(t.node_id)) {
        next = if chain.contains(&t.next_node) { t.prev_node } else { t.next_node };
    }
    chain
}

/// A placed signal: kind, distance east of the line's west end, the heading
/// (+1 east, -1 west) of the trains that read it, and whether it stands on
/// the main track.
#[derive(Debug, Clone, Copy)]
struct Placed {
    kind: i32,
    x: f64,
    reads: f64,
    main: bool,
}

fn placed_signals(clip: &Clip) -> Vec<Placed> {
    let main = main_chain(clip);
    let west = clip.tracks.iter().map(|t| t.x).fold(f64::MAX, f64::min);
    clip.signals.iter().map(|s| Placed {
        kind: s.kind,
        x: x_at(clip, s.pos_track_id, s.pos_t) - west,
        reads: -f64::from(s.dir_a.unwrap_or(0)) * chain_east(clip, s.pos_track_id),
        main: main.contains(&s.pos_track_id),
    }).collect()
}

#[test]
fn single_track_is_signalled_only_at_passing_points() {
    for left_hand in [false, true] {
        let mut extras = full();
        extras.settings.left_hand_traffic = left_hand;
        let (out, clip) = import(&single_track_line(), &extras);
        assert_eq!(out.report.unresolved_single_track, Vec::<(f64, f64)>::new());
        assert_eq!(out.report.protected_single_track, 1);
        let sigs = placed_signals(&clip);
        let paths: Vec<&Placed> = sigs.iter().filter(|s| s.kind == PATH_KIND).collect();
        // No path signal on the single track, nor at the one-platform halt.
        assert!(paths.iter().all(|s| (2700.0..3400.0).contains(&s.x)), "{paths:?}");
        // Each track of the loop is worked one way: keep right (or left).
        let (main_dir, loop_dir) = if left_hand { (-1.0, 1.0) } else { (1.0, -1.0) };
        let own = |s: &Placed| if s.main { main_dir } else { loop_dir };
        let one_ways = |main: bool| sigs.iter().filter(move |s| s.kind == ONE_WAY_KIND && s.main == main);
        for main in [true, false] {
            // Wrong-way trains are kept off each track at both of its ends.
            let stops: Vec<f64> = one_ways(main).filter(|s| s.reads == -own(s)).map(|s| s.x).collect();
            assert!(stops.iter().any(|&x| x < 2720.0) && stops.iter().any(|&x| x > 3380.0), "one-ways {stops:?}");
            assert!(one_ways(main).all(|s| s.reads == -own(s)));
        }
        // Signals for the wrong way stand only where a one-way stops it too.
        for s in paths.iter().filter(|s| s.reads != own(s)) {
            assert!(!s.main && one_ways(false).any(|o| o.reads == s.reads && (o.x - s.x).abs() < 10.0), "{s:?}");
        }
        // Trains wait for the single track clear of the other track's switch.
        for main in [true, false] {
            let dir = if main { main_dir } else { loop_dir };
            let last = paths.iter().filter(|s| s.main == main && s.reads == dir).map(|s| s.x * dir).fold(f64::MIN, f64::max) * dir;
            let to_switch = if dir > 0.0 { 3400.0 - last } else { last - 2700.0 };
            assert!((40.0..100.0).contains(&to_switch), "exit at {last:.0} waits {to_switch:.0} m before the switch");
        }
    }
}

/// `json` with `extra` elements added.
fn with_elements(json: &str, extra: Vec<Value>) -> String {
    let mut doc: Value = serde_json::from_str(json).expect("fixture json");
    doc["elements"].as_array_mut().expect("elements").extend(extra);
    doc.to_string()
}

/// A track at `north` (m) from `x0` to `x1` with a node every 100 m, ids
/// from `first`, as way `id`.
fn straight(id: u64, first: u64, x0: f64, x1: f64, north: f64) -> Vec<Value> {
    let rail = json!({"railway": "rail", "maxspeed": "120"});
    let count = ((x1 - x0) / 100.0) as u64;
    let ids: Vec<u64> = (0..=count).map(|i| first + i).collect();
    let mut el: Vec<Value> = ids.iter().map(|&i| node(i, x0 + (i - first) as f64 * 100.0, north, &json!({}))).collect();
    el.push(way(id, &ids, &rail));
    el
}

/// `single_track_line` with a second loop south of the line, from x = 2600
/// to 3500, so its station is a middle track with a loop on each side.
fn single_track_line_with_middle_track() -> String {
    let mut el = straight(3, 9001, 2700.0, 3400.0, -5.0);
    let rail = json!({"railway": "rail", "maxspeed": "120"});
    el.push(way(4, &[5026, 9001], &rail));
    el.push(way(5, &[9008, 5035], &rail));
    with_elements(&single_track_line(), el)
}

#[test]
fn a_middle_track_with_loops_on_both_sides_is_a_passing_point() {
    let (out, clip) = import(&single_track_line_with_middle_track(), &full());
    assert_eq!(out.report.unresolved_single_track, Vec::<(f64, f64)>::new());
    assert_eq!(out.report.protected_single_track, 1);
    let paths: Vec<Placed> = placed_signals(&clip).into_iter().filter(|s| s.kind == PATH_KIND && s.main).collect();
    assert!(!paths.is_empty() && paths.iter().all(|s| (2600.0..3500.0).contains(&s.x)), "{paths:?}");
}

/// `single_track_line` with a track of another line 5 m north of it from
/// x = 1200 to 1800, joining nothing of it but branching off north at
/// x = 1700 to a junction of its own: no passing point, nor clearly not one.
fn single_track_line_beside_another_line() -> String {
    let mut el = straight(3, 9001, 1200.0, 1800.0, 5.0);
    el.extend(straight(4, 9101, 1700.0, 1700.0, 100.0));
    el.extend(straight(5, 9201, 1800.0, 2000.0, 300.0));
    el.extend(straight(6, 9301, 1500.0, 1500.0, 400.0));
    let rail = json!({"railway": "rail", "maxspeed": "120"});
    el.push(way(7, &[9006, 9101, 9201], &rail));
    el.push(way(8, &[9101, 9301], &rail));
    with_elements(&single_track_line(), el)
}

#[test]
fn an_unclear_stretch_keeps_signals_both_ways_only_there() {
    let (out, clip) = import(&single_track_line_beside_another_line(), &full());
    assert_eq!(out.report.unresolved_single_track.len(), 1, "{:?}", out.report.unresolved_single_track);
    let paths: Vec<Placed> = placed_signals(&clip).into_iter().filter(|s| s.kind == PATH_KIND && s.main).collect();
    // Signals stay inside the passing loop and the unclear stretch, and
    // nowhere else on the single track.
    let kept = |x: f64| (2700.0..3400.0).contains(&x) || (1000.0..2000.0).contains(&x);
    assert!(paths.iter().all(|s| kept(s.x)), "{paths:?}");
    assert!(paths.iter().any(|s| (2700.0..3400.0).contains(&s.x)), "{paths:?}");
}

/// A 2 km line with a 200 m platform polygon from x = 900 beside it, tagged
/// with `extra`.
fn line_with_platform(extra: &[(&str, &str)]) -> Vec<Value> {
    let mut el = Vec::new();
    let ids: Vec<u64> = (0..=20u64).map(|i| 1000 + i).collect();
    el.extend(ids.iter().map(|&i| node(i, (i - 1000) as f64 * 100.0, 0.0, &json!({}))));
    el.push(way(1, &ids, &json!({"railway": "rail", "maxspeed": "120"})));
    let corners = [(900.0, -4.0), (1100.0, -4.0), (1100.0, -2.0), (900.0, -2.0)];
    el.extend(corners.iter().enumerate().map(|(i, &(x, y))| node(3000 + i as u64, x, y, &json!({}))));
    let tags = [("railway", "platform"), ("public_transport", "platform"), ("train", "yes")].iter().chain(extra)
        .map(|&(k, v)| (k.to_owned(), Value::from(v)))
        .collect();
    el.push(way(10, &[3000, 3001, 3002, 3003, 3000], &Value::Object(tags)));
    el
}

fn station_names(clip: &Clip) -> Vec<&str> {
    clip.station_groups.iter().map(|s| s.name.as_str()).collect()
}

#[test]
fn a_station_node_on_another_floor_still_names_its_platform() {
    let mut el = line_with_platform(&[]);
    el.push(node(4000, 1000.0, -40.0, &json!({"railway": "station", "public_transport": "station", "train": "yes", "name": "이층역", "level": "1"})));
    let (_, clip) = import(&json!({"elements": el}).to_string(), &full());
    assert!(station_names(&clip).contains(&"이층역"), "{:?}", station_names(&clip));
}

#[test]
fn a_platform_closed_to_the_public_is_not_a_station() {
    let el = line_with_platform(&[("access", "no")]);
    let (_, clip) = import(&json!({"elements": el}).to_string(), &full());
    assert!(clip.station_groups.is_empty(), "{:?}", station_names(&clip));
}

#[test]
fn an_unnamed_platform_far_down_a_long_station_joins_it_by_its_stop_name() {
    let mut el = line_with_platform(&[]);
    el.push(node(4000, 1000.0, -40.0, &json!({"railway": "station", "public_transport": "station", "train": "yes", "name": "길쭉역"})));
    // A second track 20 m north with an unnamed platform from x = 1150 to
    // 1550: its middle is 350 m from the first platform's, 400 m from the
    // station node, and its stop position carries the station's name.
    let ids: Vec<u64> = (0..=20u64).map(|i| 5000 + i).collect();
    el.extend(ids.iter().map(|&i| node(i, (i - 5000) as f64 * 100.0, 20.0, &json!({}))));
    el.push(node(5100, 1300.0, 20.0, &json!({"railway": "stop", "public_transport": "stop_position", "train": "yes", "name": "길쭉역"})));
    let track: Vec<u64> = ids[..=13].iter().copied().chain([5100]).chain(ids[14..].iter().copied()).collect();
    el.push(way(2, &track, &json!({"railway": "rail", "maxspeed": "120"})));
    let corners = [(1150.0, 22.0), (1550.0, 22.0), (1550.0, 24.0), (1150.0, 24.0)];
    el.extend(corners.iter().enumerate().map(|(i, &(x, y))| node(6000 + i as u64, x, y, &json!({}))));
    el.push(way(11, &[6000, 6001, 6002, 6003, 6000], &json!({"railway": "platform", "public_transport": "platform", "train": "yes"})));
    let (_, clip) = import(&json!({"elements": el}).to_string(), &full());
    assert_eq!(station_names(&clip), ["길쭉역"]);
}

/// A 6 km line, double from x = 100 to where its north track joins it at
/// x = 4000 and single on to its end, with a one-platform halt on the
/// single track.
fn double_then_single_line() -> String {
    let mut el = Vec::new();
    let rail = json!({"railway": "rail", "maxspeed": "120"});
    let main: Vec<u64> = (0..=60u32).map(|i| 5000 + u64::from(i)).collect();
    el.extend(main.iter().map(|&id| node(id, (id - 5000) as f64 * 100.0, 0.0, &json!({}))));
    el.push(way(1, &main, &rail));
    let north: Vec<u64> = (1..=39u64).map(|i| 6000 + i).collect();
    el.extend(north.iter().map(|&id| node(id, (id - 6000) as f64 * 100.0, 5.0, &json!({}))));
    el.push(way(2, &north.into_iter().chain([5040]).collect::<Vec<_>>(), &rail));
    let corners = [(4900.0, -4.0), (5100.0, -4.0), (5100.0, -2.0), (4900.0, -2.0)];
    el.extend(corners.iter().enumerate().map(|(i, &(x, y))| node(7000 + i as u64, x, y, &json!({}))));
    el.push(way(70, &[7000, 7001, 7002, 7003, 7000], &json!({"railway": "platform", "public_transport": "platform", "train": "yes"})));
    el.push(json!({"type": "relation", "id": 71, "members": [{"type": "way", "ref": 70, "role": "platform"}],
        "tags": {"public_transport": "stop_area", "name": "단선역"}}));
    json!({"elements": el}).to_string()
}

#[test]
fn where_double_track_becomes_single_signals_let_both_ways_through() {
    const MERGE_X: f64 = 4000.0;
    let (_, clip) = import(&double_then_single_line(), &full());
    let sigs = placed_signals(&clip);
    // Nothing on the single track: no train waits on it facing another.
    let single: Vec<&Placed> = sigs.iter().filter(|s| s.main && s.x > MERGE_X + 1.0).collect();
    assert!(single.is_empty(), "{single:?}");
    // Westbound trains leaving it keep to the north track, eastbound ones to the south.
    let guard = |main: bool, reads: f64| sigs.iter()
        .any(|s| s.kind == ONE_WAY_KIND && s.main == main && s.reads == reads && (MERGE_X - 20.0..MERGE_X).contains(&s.x));
    assert!(guard(true, -1.0), "{sigs:?}");
    assert!(guard(false, 1.0), "{sigs:?}");
    // The double track keeps its one direction per track.
    assert!(sigs.iter().filter(|s| s.kind == PATH_KIND).all(|s| s.reads == if s.main { 1.0 } else { -1.0 }), "{sigs:?}");
}

/// How far (m) each branch root lies from the point its attachment names:
/// `attached_to_t` along the parent's curve to its next node, or from its
/// previous one at the end of its chain.
fn attachment_gaps(clip: &Clip) -> Vec<f64> {
    let node = |id: i64| clip.tracks.iter().find(|n| n.node_id == id);
    clip.tracks.iter().filter(|t| t.attached_to_id != 0).filter_map(|t| {
        let p = node(t.attached_to_id)?;
        let (a, b) = match node(p.next_node) {
            Some(n) => (p, n),
            None => (node(p.prev_node)?, p),
        };
        let at = (a.x + t.attached_to_t * (b.x - a.x), a.y + t.attached_to_t * (b.y - a.y));
        Some((t.x - at.0).hypot(t.y - at.1))
    }).collect()
}

#[test]
fn branches_join_where_their_roots_lie_as_in_the_games_own_station() {
    let game = attachment_gaps(&fixture("sample_D_double"));
    assert!(!game.is_empty() && game.iter().all(|&g| g < 0.1), "sample: {game:?}");
    let (_, clip) = import(&single_track_line(), &full());
    let ours = attachment_gaps(&clip);
    assert_eq!(ours.len(), 2, "the loop joins the line at both ends");
    assert!(ours.iter().all(|&g| g < 0.5), "ours: {ours:?}");
}

/// Largest turn (degrees) between the curves on either side of any node.
fn sharpest_bend(clip: &Clip) -> f64 {
    let node = |id: i64| clip.tracks.iter().find(|n| n.node_id == id);
    clip.tracks.iter().filter_map(|t| {
        let (p, n) = (node(t.prev_node)?, node(t.next_node)?);
        let (a, b) = ((t.x - p.x, t.y - p.y), (n.x - t.x, n.y - t.y));
        let cos = (a.0 * b.0 + a.1 * b.1) / (a.0.hypot(a.1) * b.0.hypot(b.1));
        Some(cos.clamp(-1.0, 1.0).acos().to_degrees())
    }).fold(0.0, f64::max)
}

#[test]
fn a_platform_end_next_to_a_switch_does_not_fold_the_branch_back() {
    // The loop's platform reaches its switch, so a platform end node lies a
    // few metres from the branch root.
    let (_, clip) = import(&single_track_line_with_loop_platform(2700.0, 2900.0), &full());
    let bend = sharpest_bend(&clip);
    assert!(bend < 45.0, "a track turns {bend:.0}° at a node");
}

/// A straight track with a switch at x = 1000 whose branch splits again 4 m
/// further on, so the branch's first curve is only 4 m long.
fn switches_4_m_apart() -> String {
    let mut el: Vec<Value> = (0..=20u32).map(|i| node(1000 + u64::from(i), f64::from(i) * 100.0, 0.0, &json!({}))).collect();
    el.extend([(5000, 1004.0, -0.5), (5001, 1100.0, -12.0), (5002, 1200.0, -40.0), (5003, 1100.0, -5.0), (5004, 1200.0, -10.0)]
        .map(|(id, x, y)| node(id, x, y, &json!({}))));
    let rail = json!({"railway": "rail", "maxspeed": "160"});
    el.push(way(1, &(1000..=1020).collect::<Vec<u64>>(), &rail));
    el.push(way(2, &[1010, 5000, 5001, 5002], &rail));
    el.push(way(3, &[5000, 5003, 5004], &rail));
    json!({"elements": el}).to_string()
}

/// The game flags a curve shorter than about 2.9 m as an incorrect angle.
const GAME_MIN_CURVE: f64 = 2.9;

#[test]
fn a_branch_root_leaves_no_short_curve() {
    let (_, clip) = import(&switches_4_m_apart(), &full());
    let by_id: HashMap<i64, &Track> = clip.tracks.iter().map(|t| (t.node_id, t)).collect();
    let shortest = clip.tracks.iter()
        .filter_map(|t| by_id.get(&t.next_node).map(|n| (n.x - t.x).hypot(n.y - t.y)))
        .fold(f64::INFINITY, f64::min);
    assert!(shortest >= GAME_MIN_CURVE, "shortest curve {shortest:.2} m");
}

/// A straight track with two switches 5 m apart on it, as in a station
/// throat or a depot, both branches leaving to the south.
fn switches_5_m_apart_on_the_main() -> String {
    let mut el: Vec<Value> = (0..=20u32).map(|i| node(1000 + u64::from(i), f64::from(i) * 100.0, 0.0, &json!({}))).collect();
    el.extend([(5000, 1005.0, 0.0), (5001, 1030.0, -8.0), (5002, 1100.0, -30.0), (5003, 1045.0, -4.0), (5004, 1200.0, -15.0)]
        .map(|(id, x, y)| node(id, x, y, &json!({}))));
    let rail = json!({"railway": "rail", "maxspeed": "80"});
    let main: Vec<u64> = (1000..=1010).chain([5000]).chain(1011..=1020).collect();
    el.push(way(1, &main, &rail));
    el.push(way(2, &[1010, 5001, 5002], &rail));
    el.push(way(3, &[5000, 5003, 5004], &rail));
    json!({"elements": el}).to_string()
}

/// Lengths of the pieces the switches cut their parents' curves into.
fn switch_pieces(clip: &Clip) -> Vec<f64> {
    let by_id: HashMap<i64, &Track> = clip.tracks.iter().map(|t| (t.node_id, t)).collect();
    let mut cuts: HashMap<i64, Vec<f64>> = HashMap::new();
    for t in clip.tracks.iter().filter(|t| t.attached_to_id != 0) {
        cuts.entry(t.attached_to_id).or_default().push(t.attached_to_t);
    }
    cuts.into_iter().flat_map(|(parent, mut ts)| {
        let p = by_id[&parent];
        let q = by_id.get(&p.next_node).or_else(|| by_id.get(&p.prev_node)).expect("parent curve");
        let len = (q.x - p.x).hypot(q.y - p.y);
        ts.sort_by(f64::total_cmp);
        let edges: Vec<f64> = std::iter::once(0.0).chain(ts).chain([1.0]).collect();
        edges.windows(2).map(|w| (w[1] - w[0]) * len).collect::<Vec<_>>()
    }).collect()
}

#[test]
fn crowded_switches_leave_no_short_piece_of_the_main() {
    let (_, clip) = import(&switches_5_m_apart_on_the_main(), &full());
    let pieces = switch_pieces(&clip);
    assert_eq!(clip.tracks.iter().filter(|t| t.attached_to_id != 0).count(), 2);
    let shortest = pieces.iter().copied().fold(f64::INFINITY, f64::min);
    assert!(shortest >= GAME_MIN_CURVE, "shortest piece {shortest:.2} m of {pieces:?}");
}

/// A main track of few OSM nodes, and a long loop of many nodes that leaves
/// it at one of its nodes and rejoins it at another.
fn loop_of_more_nodes_than_its_main() -> String {
    let mut el: Vec<Value> = (0..=10u32).map(|i| node(1000 + u64::from(i), f64::from(i) * 200.0, 0.0, &json!({}))).collect();
    let bends: Vec<u64> = (1..40u32).map(|i| 5000 + u64::from(i)).collect();
    el.extend(bends.iter().zip(1u32..).map(|(&id, i)| node(id, 600.0 + f64::from(i) * 20.0, 5.0, &json!({}))));
    let rail = json!({"railway": "rail", "maxspeed": "80"});
    let main: Vec<u64> = (1000..=1010).collect();
    let side: Vec<u64> = std::iter::once(1003).chain(bends).chain([1007]).collect();
    el.push(way(1, &main, &rail));
    el.push(way(2, &side, &rail));
    json!({"elements": el}).to_string()
}

#[test]
fn a_loop_of_more_nodes_than_its_main_joins_it_at_both_ends() {
    let (_, clip) = import(&loop_of_more_nodes_than_its_main(), &full());
    assert_eq!(clip.tracks.iter().filter(|t| t.attached_to_id != 0).count(), 2);
}
