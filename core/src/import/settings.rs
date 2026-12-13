//! User-facing options and the result report of the station, track-kind and
//! signal steps of an import. Shared with the app (serde) so the settings
//! window, the import command and the result list use one definition.

use serde::{Deserialize, Serialize};

use super::catalog::Category;

/// Where the laid track kinds come from.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum TrackSource {
    /// The "Trackpack: Rail" Workshop mod.
    #[default]
    Trackpack,
    /// The game's built-in tracks, for players without the mod.
    Vanilla,
}

/// How long the created platforms are.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum PlatformLengths {
    /// Every platform takes its category's length, centred on the mapped one.
    #[default]
    Uniform,
    /// Platforms follow OSM; the category length is used only for stops.
    Mapped,
}

/// Persistent settings (the app's settings window).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct StationImportSettings {
    /// Which track kinds to lay.
    pub track_source: TrackSource,
    /// Trackpack: Rail speed (km/h) used for each OSM category.
    pub tram_track_kmh: u32,
    pub metro_track_kmh: u32,
    pub rail_track_kmh: u32,
    pub highspeed_track_kmh: u32,
    /// Speed of the kind laid where a high-speed kind would cross another track.
    pub crossing_track_kmh: u32,
    /// Platform length (m) per category: every platform's length with
    /// `PlatformLengths::Uniform`, else only where just a stop is mapped.
    pub tram_platform_length_m: f64,
    pub metro_platform_length_m: f64,
    pub rail_platform_length_m: f64,
    pub highspeed_platform_length_m: f64,
    pub platform_lengths: PlatformLengths,
    /// Same-name platforms within this distance (m) form one station.
    pub station_merge_distance_m: f64,
    /// Merge same-name stations of different categories into one.
    pub merge_categories: bool,
    /// Station name template; `{key}` is replaced by the OSM tag `key`.
    pub station_name_format: String,
    /// Automatic signal spacing (m) on long stretches.
    pub tram_signal_spacing_m: f64,
    pub metro_signal_spacing_m: f64,
    pub rail_signal_spacing_m: f64,
    pub highspeed_signal_spacing_m: f64,
    /// Place signals where OSM maps `railway=signal` instead of automatically.
    pub follow_osm_signals: bool,
    /// Trains keep left on double track (UK, Japan, ...).
    pub left_hand_traffic: bool,
    /// Parallel tracks are spread apart by this factor (1 keeps OSM spacing).
    pub track_spacing_factor: f64,
    /// Station reinforcement: room (m) a waiting train needs before and after
    /// itself, on top of the rail platform length.
    pub stop_margin_m: f64,
    /// Stations closer than this (m) along the line may be joined by
    /// continuous four-track (when chosen on the import screen).
    pub joint_distance_m: f64,
    /// Platform tracks a stub-end station needs per line it serves.
    pub tracks_per_direction: u32,
}

impl Default for StationImportSettings {
    fn default() -> Self {
        Self {
            track_source: TrackSource::Trackpack,
            tram_track_kmh: 90,
            metro_track_kmh: 200,
            rail_track_kmh: 250,
            highspeed_track_kmh: 400,
            crossing_track_kmh: 200,
            tram_platform_length_m: 62.0,
            metro_platform_length_m: 242.0,
            rail_platform_length_m: 362.0,
            highspeed_platform_length_m: 453.0,
            platform_lengths: PlatformLengths::Uniform,
            station_merge_distance_m: 200.0,
            merge_categories: false,
            station_name_format: "{name} ({name:en})".to_string(),
            tram_signal_spacing_m: 500.0,
            metro_signal_spacing_m: 500.0,
            rail_signal_spacing_m: 1500.0,
            highspeed_signal_spacing_m: 3000.0,
            follow_osm_signals: false,
            left_hand_traffic: false,
            track_spacing_factor: 1.25,
            stop_margin_m: 10.0,
            joint_distance_m: 3000.0,
            tracks_per_direction: 2,
        }
    }
}

impl StationImportSettings {
    #[must_use]
    pub fn track_kmh(&self, c: Category) -> u32 {
        match c {
            Category::Tram => self.tram_track_kmh,
            Category::Metro => self.metro_track_kmh,
            Category::Rail => self.rail_track_kmh,
            Category::HighSpeed => self.highspeed_track_kmh,
        }
    }

    #[must_use]
    pub fn platform_length(&self, c: Category) -> f64 {
        match c {
            Category::Tram => self.tram_platform_length_m,
            Category::Metro => self.metro_platform_length_m,
            Category::Rail => self.rail_platform_length_m,
            Category::HighSpeed => self.highspeed_platform_length_m,
        }
    }

    #[must_use]
    pub fn signal_spacing(&self, c: Category) -> f64 {
        match c {
            Category::Tram => self.tram_signal_spacing_m,
            Category::Metro => self.metro_signal_spacing_m,
            Category::Rail => self.rail_signal_spacing_m,
            Category::HighSpeed => self.highspeed_signal_spacing_m,
        }
    }
}

/// Per-import options: the import screen's checkboxes plus the settings.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct ImportExtras {
    pub create_stations: bool,
    pub place_signals: bool,
    /// Leave out the tracks that blueprints already built cover, so this one
    /// continues where they end.
    pub join_blueprints: bool,
    /// Analyse every rail station for overtaking, passing and turning back
    /// (needs `create_stations`), and build what is missing unless only the
    /// analysis is asked for.
    pub reinforce: Option<ReinforceOptions>,
    /// The selected area `(south, west, north, east)`: track ends near its
    /// edge are where the data stops, not buffer stops.
    pub area: Option<(f64, f64, f64, f64)>,
    pub settings: StationImportSettings,
    /// The tracks of those blueprints, read by the app when `join_blueprints` is set.
    #[serde(skip)]
    pub existing_tracks: Vec<super::Segment>,
}

/// The import screen's options under station reinforcement.
#[derive(Debug, Clone, Copy, Serialize, Deserialize)]
#[serde(default)]
pub struct ReinforceOptions {
    /// Only analyse: build nothing (the default, so results are looked at first).
    pub analysis_only: bool,
    /// Plan continuous four-track between stations closer than
    /// `joint_distance_m`, not only where their new loops would overlap.
    pub join_close_stations: bool,
    /// The data holds the area's roads and water: without them nothing is
    /// built, as missing data is not empty ground.
    pub roads_and_water: bool,
}

impl Default for ReinforceOptions {
    fn default() -> Self {
        Self { analysis_only: true, join_close_stations: false, roads_and_water: false }
    }
}

impl ReinforceOptions {
    /// Whether missing facilities are to be built.
    #[must_use]
    pub fn builds(self) -> bool {
        !self.analysis_only
    }
}

/// What an import produced, shown to the user afterwards.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct ImportReport {
    pub stations: Vec<StationReport>,
    pub downgrades: Vec<DowngradeReport>,
    pub signal_count: usize,
    /// The game signal type placed, e.g. "Path signal".
    pub signal_kind: String,
    /// Two-way single-track routes signalled only at their passing points.
    pub protected_single_track: usize,
    /// Stretches of two-way single track left with signals both ways, because
    /// a parallel track there could not be told to be a passing point, `(lat, lon)`.
    pub unresolved_single_track: Vec<(f64, f64)>,
    pub required_mods: Vec<RequiredMod>,
    /// Track kinds laid, e.g. "rail 250km/h × 412 nodes".
    pub track_kinds: Vec<String>,
    /// Where the new tracks end short of existing blueprints' tracks, `(lat, lon)`.
    pub joints: Vec<(f64, f64)>,
    /// Station reinforcement analysis, when it was asked for.
    pub reinforcement: Option<super::reinforce::ReinforcementReport>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct StationReport {
    pub name: String,
    pub category: String,
    pub platforms: usize,
    /// Platform methods used (1 outline, 2 track ref, 3 edge, 4 stop + length).
    pub methods: Vec<u8>,
    /// At least one platform used the default length (method 4 without `length`).
    pub default_length: bool,
    /// Platform lengths along the track (m).
    pub lengths_m: Vec<f64>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct DowngradeReport {
    pub lat: f64,
    pub lon: f64,
    pub length_m: f64,
    pub from_kmh: u32,
    pub to_kmh: u32,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct RequiredMod {
    pub name: String,
    pub workshop_id: String,
}
