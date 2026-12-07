# Schaan-Vaduz parity fixture

The comparison covers the station at Schaan-Vaduz in Liechtenstein. The query bounds (south, west, north, east) are `47.165, 9.507, 47.169, 9.512`.

* `schaan.overpass.json` is the unmodified response to `overpass_query(60, bbox)` from the [Swiss Overpass instance](https://overpass.osm.ch/api/interpreter), retrieved on 2026-12-07.
* `schaan.osm.pbf` was cut independently from the [Geofabrik Liechtenstein extract](https://download.geofabrik.de/europe/liechtenstein.html) with replication timestamp `2026-12-06T21:21:20Z` and source SHA-256 `38764538e968a3d09d26ea99abe4166a30a149ffc9e34c69df5d9cf109bd36b1`. The fixture retains nodes inside a larger box (`47.164, 9.505, 47.171, 9.514`), the ways using those nodes, all nodes of those ways and relations referencing the local nodes or ways. The wider selection includes unrelated roads, buildings and public transport.
* `layers.osm.pbf` is synthetic. It exercises independent switches, a road crossing the entire box, a train route extending outside it and water geometries with untagged member ways.

* `rivers.osm.pbf` is synthetic, written with pyosmium. It holds a `type=waterway` relation with a member way outside the file, a lake multipolygon whose inner ring is missing and a lake around a whole selection.

The two Schaan fixtures contain © OpenStreetMap contributors data under the [Open Database License](https://www.openstreetmap.org/copyright).

Run `cargo test -p turnout-core --features geofabrik --test geofabrik` for the offline comparison. To repeat it with the original regional file, set `TURNOUT_LIECHTENSTEIN_PBF` to its path and append `-- --include-ignored`. Later OSM snapshots can differ from the recorded response.
