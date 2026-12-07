#![cfg(feature = "geofabrik")]

use serde_json::Value;
use std::{
    collections::{BTreeMap, HashMap},
    path::{Path, PathBuf},
};
use turnout_core::import::{ImportExtras, MapLayers, geofabrik::extract, import_orm};

const AREA: (f64, f64, f64, f64) = (47.165, 9.507, 47.169, 9.512);
const OVERPASS: &str = include_str!("data/geofabrik/schaan.overpass.json");
fn fixture(name: &str) -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("tests/data/geofabrik")
        .join(name)
}

fn elements(json: &str) -> BTreeMap<(String, i64), Value> {
    let data: Value = serde_json::from_str(json).expect("Overpass JSON");
    let list = data["elements"].as_array().expect("elements");
    let mut indexed = BTreeMap::new();
    for element in list {
        let key = (
            element["type"].as_str().expect("type").to_owned(),
            element["id"].as_i64().expect("id"),
        );
        assert!(
            indexed.insert(key, element.clone()).is_none(),
            "duplicate element"
        );
    }
    indexed
}

fn compare_schaan(path: &Path) {
    let file = extract(path, AREA, MapLayers::default())
        .expect("read region")
        .expect("covered");
    let local = elements(&file);
    let online = elements(OVERPASS);
    assert!(local.keys().eq(online.keys()), "different OSM IDs");
    for (key, expected) in &online {
        let found = &local[key];
        for field in ["nodes", "members"] {
            assert_eq!(found[field], expected[field], "{key:?} {field}");
        }
        if let Some(tags) = expected.get("tags") {
            assert_eq!(found["tags"], *tags, "{key:?} tags");
        }
        if key.0 == "node" {
            for field in ["lat", "lon"] {
                assert!(
                    (found[field].as_f64().expect("coordinate")
                        - expected[field].as_f64().expect("coordinate"))
                    .abs()
                        < 1e-8
                );
            }
        }
    }
    let counts = |json: &str| {
        let tracks = elements(json)
            .values()
            .filter(|e| e["type"] == "way" && e["tags"]["railway"] == "rail")
            .count();
        let extras = ImportExtras {
            create_stations: true,
            ..Default::default()
        };
        let result = import_orm(
            json,
            "Schaan",
            &["rail".into()],
            false,
            Some(AREA),
            false,
            &HashMap::new(),
            &extras,
            &|_| {},
        )
        .expect("import");
        (tracks, result.report.stations.len(), result.node_count)
    };
    let (tracks, stations, nodes) = counts(OVERPASS);
    assert_eq!((tracks, stations), (1, 1));
    assert_eq!(counts(&file), (tracks, stations, nodes));
}

#[test]
fn schaan_matches_recorded_overpass() {
    compare_schaan(&fixture("schaan.osm.pbf"));
}

#[test]
#[ignore = "set TURNOUT_LIECHTENSTEIN_PBF to the original Geofabrik snapshot"]
fn complete_geofabrik_extract_matches_recorded_overpass() {
    let path = std::env::var_os("TURNOUT_LIECHTENSTEIN_PBF").expect("snapshot path");
    compare_schaan(Path::new(&path));
}

#[test]
fn partial_coverage_falls_back_and_empty_covered_area_stays_local() {
    let path = fixture("schaan.osm.pbf");
    assert!(
        extract(&path, (47.163, 9.507, 47.166, 9.511), MapLayers::default())
            .expect("header")
            .is_none()
    );
    let empty = extract(
        &path,
        (47.1642, 9.5051, 47.1643, 9.5052),
        MapLayers::default(),
    )
    .expect("read")
    .expect("covered");
    assert!(elements(&empty).is_empty());
    let incomplete = extract(
        &fixture("layers.osm.pbf"),
        (0.9, 0.9, 1.1, 1.1),
        MapLayers::default(),
    );
    assert!(
        incomplete.expect("read").is_none(),
        "a missing track node must trigger the online fallback"
    );
}

/// A Geofabrik extract is cut along the region outline, but its header only
/// keeps the rectangle around it: a `.poly` file next to it decides.
#[test]
fn an_outline_beside_the_file_limits_the_covered_area() {
    let dir = std::env::temp_dir().join(format!("turnout-outline-{}", std::process::id()));
    std::fs::create_dir_all(&dir).expect("temp dir");
    let extract_path = dir.join("schaan-latest.osm.pbf");
    std::fs::copy(fixture("schaan.osm.pbf"), &extract_path).expect("copy extract");
    let outline = |east: f64| {
        let poly = format!(
            "schaan\n1\n 9.500 47.160\n {east} 47.160\n {east} 47.175\n 9.500 47.175\nEND\nEND\n"
        );
        std::fs::write(dir.join("schaan.poly"), poly).expect("write outline");
        extract(&extract_path, AREA, MapLayers::default()).expect("read")
    };
    let covered = outline(9.520);
    let cut = outline(9.510);
    std::fs::write(dir.join("schaan.poly"), "schaan\n1\n 9.5 x\nEND\nEND\n").expect("write outline");
    let broken = extract(&extract_path, AREA, MapLayers::default());
    std::fs::remove_dir_all(&dir).expect("clean up");
    assert!(covered.is_some());
    assert!(cut.is_none(), "the selection reaches past the outline");
    assert!(broken.is_err());
}

#[test]
fn waterway_relations_keep_their_members_but_cut_water_areas_fall_back() {
    let read = |bbox| {
        extract(
            &fixture("rivers.osm.pbf"),
            bbox,
            MapLayers {
                water: true,
                ..Default::default()
            },
        )
        .expect("read")
    };
    let key = |kind: &str, id| (kind.to_owned(), id);
    // The river relation runs on outside the file: only its member list.
    let river = elements(&read((4.0, 4.0, 6.0, 6.0)).expect("covered"));
    assert_eq!(
        river[&key("relation", 1)]["members"],
        serde_json::json!([
            {"type":"way", "ref":2, "role":"main_stream"},
            {"type":"way", "ref":99, "role":"main_stream"},
        ])
    );
    assert!(river.contains_key(&key("way", 2)));
    assert!(river.contains_key(&key("way", 1)));
    // A lake needs all its rings; one was cut off with the region edge.
    assert!(read((7.0, 7.0, 8.0, 8.0)).is_none());
    // Like an Overpass bbox query, a lake around the whole selection has
    // no node or edge inside it and is not returned.
    assert!(elements(&read((1.5, 1.5, 2.5, 2.5)).expect("covered")).is_empty());
}

#[test]
fn optional_layers_preserve_geometry_tags_and_route_members() {
    let read = |layers| {
        elements(
            &extract(&fixture("layers.osm.pbf"), (4.0, 4.0, 5.5, 6.0), layers)
                .expect("read layers")
                .expect("covered"),
        )
    };
    let key = |kind: &str, id| (kind.to_owned(), id);
    let base = read(MapLayers::default());
    assert_eq!(base.len(), 4);
    assert_eq!(base[&key("node", 3)]["tags"]["railway"], "signal");

    let roads = read(MapLayers {
        roads: true,
        ..Default::default()
    });
    assert_eq!(roads.len(), base.len() + 1);
    // Both endpoints are outside the selection but the road crosses it.
    assert_eq!(
        roads[&key("way", 11)]["tags"],
        serde_json::json!({
            "highway":"primary", "width":"7.5", "layer":"1", "bridge":"yes", "tunnel":"no",
        })
    );

    let routes = read(MapLayers {
        train_routes: true,
        ..Default::default()
    });
    assert_eq!(routes.len(), base.len() + 1);
    assert_eq!(
        routes[&key("relation", 21)]["members"],
        serde_json::json!([
            {"type":"way", "ref":14, "role":""},
            {"type":"way", "ref":10, "role":"forward"},
            {"type":"node", "ref":3, "role":"stop"},
        ])
    );
    assert!(!routes.contains_key(&key("way", 14)));

    let water = read(MapLayers {
        water: true,
        ..Default::default()
    });
    assert_eq!(water[&key("way", 15)]["tags"]["natural"], "water");
    assert_eq!(water[&key("way", 16)]["tags"]["waterway"], "stream");
    assert_eq!(
        water[&key("relation", 20)]["members"],
        serde_json::json!([
            {"type":"way", "ref":12, "role":"outer"}, {"type":"way", "ref":13, "role":"inner"}
        ])
    );
    for way_id in [12, 13, 15, 16] {
        for id in water[&key("way", way_id)]["nodes"]
            .as_array()
            .expect("ring or waterway")
        {
            assert!(water.contains_key(&key("node", id.as_i64().expect("node ID"))));
        }
    }
}
