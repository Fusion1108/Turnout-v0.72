//! Track kind catalogs: the game's built-in tracks and the "Trackpack: Rail"
//! Workshop mod, both taken verbatim from blueprints saved by the game so the
//! kind ids, textures and mod metadata match what the game expects.

use serde::{Deserialize, Serialize};

use crate::error::{CoreError, Result};
use crate::nrc1::NrclipFile;
use crate::types::{BuildingKind, ModMeta, TrackKind};

/// Blueprint saved by the game with all 12 Trackpack: Rail kinds (40–400 km/h).
const TRACKPACK_ASSET: &[u8] = include_bytes!("../../assets/trackpack_rail.nrclip");
/// Blueprint saved by the game with the three built-in kinds.
const VANILLA_ASSET: &[u8] = include_bytes!("../../assets/vanilla_tracks.nrclip");
/// Blueprint saved by the game with a platform and its concrete floor.
const PLATFORM_ASSET: &[u8] = include_bytes!("../../assets/platform_building.nrclip");

/// Horizon index of a track kind by vertical position (elevated, ground, tunnel).
const HORIZON_ELEVATED: usize = 0;
const HORIZON_GROUND: usize = 1;
const HORIZON_TUNNEL: usize = 2;
/// `TrackKindHorizon::flags` slot set on kinds that cannot form level crossings.
const NO_DIAMOND_FLAG: usize = 4;
const MS_TO_KMH: f64 = 3.6;

/// Workshop id of the "Trackpack: Rail" mod (author TKR).
pub const TRACKPACK_WORKSHOP_ID: &str = "2567506978";
/// Ground speeds (km/h) of the mod's kinds, for the settings window, which
/// cannot decode the bundled asset (checked against it in the tests).
pub const TRACKPACK_SPEEDS_KMH: [u32; 12] = [40, 60, 90, 120, 140, 160, 200, 220, 250, 300, 350, 400];

/// The four OSM track categories the user maps onto track kinds.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize, PartialOrd, Ord)]
pub enum Category {
    Tram,
    Metro,
    Rail,
    HighSpeed,
}

impl Category {
    /// Category of an OSM railway way from its tags.
    #[must_use]
    pub fn from_tags(tags: &serde_json::Value, maxspeed_kmh: Option<f64>) -> Self {
        const HIGH_SPEED_ABOVE_KMH: f64 = 250.0;
        match tags.get("railway").and_then(|v| v.as_str()).unwrap_or("rail") {
            "tram" => Self::Tram,
            "subway" | "light_rail" | "monorail" | "funicular" | "miniature" => Self::Metro,
            _ if tags.get("highspeed").and_then(|v| v.as_str()) == Some("yes")
                || maxspeed_kmh.is_some_and(|v| v > HIGH_SPEED_ABOVE_KMH) => Self::HighSpeed,
            _ => Self::Rail,
        }
    }

    #[must_use]
    pub fn label(self) -> &'static str {
        match self {
            Self::Tram => "Tram",
            Self::Metro => "Subway / light rail",
            Self::Rail => "Rail",
            Self::HighSpeed => "High-speed rail",
        }
    }
}

/// Vertical position of a track or platform: below ground, at ground, above.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct Vertical {
    /// -1 underground, 0 ground, 1 elevated.
    pub class: i8,
    /// Explicit OSM `layer`/`level`, when tagged.
    pub value: Option<i32>,
}

impl Vertical {
    #[must_use]
    pub fn new(value: Option<i32>, tunnel: bool, bridge: bool) -> Self {
        let class = if tunnel {
            -1
        } else if bridge {
            1
        } else {
            value.map_or(0, |v| v.signum() as i8)
        };
        Self { class, value }
    }

    /// Whether a platform at `self` can serve a track at `other`.
    #[must_use]
    pub fn compatible(self, other: Self) -> bool {
        if self.class != other.class {
            return false;
        }
        match (self.value, other.value) {
            (Some(a), Some(b)) => (a - b).abs() <= 1,
            _ => true,
        }
    }

    /// Whether two crossing tracks meet at one level (a diamond crossing).
    #[must_use]
    pub fn same_level(self, other: Self) -> bool {
        self.class == other.class && match (self.value, other.value) {
            (Some(a), Some(b)) => a == b,
            _ => true,
        }
    }

    fn horizon(self) -> usize {
        match self.class {
            c if c > 0 => HORIZON_ELEVATED,
            c if c < 0 => HORIZON_TUNNEL,
            _ => HORIZON_GROUND,
        }
    }
}

/// Track kinds offered by one source (the mod or the game) plus the metadata
/// the game needs to resolve them.
pub struct TrackCatalog {
    kinds: Vec<(i32, TrackKind)>,
    mod_meta: ModMeta,
}

impl TrackCatalog {
    /// The "Trackpack: Rail" kinds, keyed as the game numbers them.
    pub fn trackpack() -> Result<Self> {
        Self::from_asset(TRACKPACK_ASSET, TRACKPACK_WORKSHOP_ID)
    }

    /// The game's built-in kinds (High speed, Tram, Medium speed).
    pub fn vanilla() -> Result<Self> {
        Self::from_asset(VANILLA_ASSET, "tracks")
    }

    fn from_asset(bytes: &[u8], source_path: &str) -> Result<Self> {
        let file = NrclipFile::from_bytes(bytes)?;
        let clip = file.collections.into_iter().flat_map(|c| c.clips).next()
            .ok_or_else(|| CoreError::Import("track catalog asset has no clip".into()))?;
        let mod_meta = clip.mod_metas.into_iter().find(|m| m.source_path == source_path)
            .ok_or_else(|| CoreError::Import(format!("track catalog asset lacks mod {source_path}")))?;
        let mut kinds = clip.track_kinds;
        kinds.sort_by_key(|(k, _)| *k);
        Ok(Self { kinds, mod_meta })
    }

    #[must_use]
    pub fn kinds(&self) -> &[(i32, TrackKind)] {
        &self.kinds
    }

    #[must_use]
    pub fn mod_meta(&self) -> &ModMeta {
        &self.mod_meta
    }

    /// Ground speeds (km/h) of every kind, ascending.
    #[must_use]
    pub fn speeds_kmh(&self) -> Vec<u32> {
        self.kinds.iter().map(|(_, k)| ground_kmh(k)).collect()
    }

    /// Key of the kind whose ground speed is closest to `kmh`.
    #[must_use]
    pub fn key_for_kmh(&self, kmh: u32) -> i32 {
        self.kinds.iter()
            .min_by_key(|(_, k)| ground_kmh(k).abs_diff(kmh))
            .map_or(0, |(key, _)| *key)
    }

    fn kind(&self, key: i32) -> Option<&TrackKind> {
        self.kinds.iter().find(|(k, _)| *k == key).map(|(_, kind)| kind)
    }

    /// Whether the kind refuses level (diamond) crossings.
    #[must_use]
    pub fn no_diamond(&self, key: i32) -> bool {
        self.kind(key).is_some_and(|k| k.horizons[HORIZON_GROUND].flags[NO_DIAMOND_FLAG] == 1)
    }

    /// Top speed (m/s) of the kind at a vertical position.
    #[must_use]
    pub fn max_speed_ms(&self, key: i32, vertical: Vertical) -> Option<f64> {
        // `gauge` is the horizon's top speed in m/s (named before it was decoded).
        self.kind(key).map(|k| k.horizons[vertical.horizon()].gauge)
    }

    /// Ground speed (km/h) of a kind, for reports.
    #[must_use]
    pub fn kmh_of(&self, key: i32) -> u32 {
        self.kind(key).map_or(0, ground_kmh)
    }

    /// Human-readable name of the kind (e.g. "rail 250km/h").
    #[must_use]
    pub fn label_of(&self, key: i32) -> String {
        self.kind(key).map_or_else(String::new, |k| k.internal_name.clone())
    }

    /// Kinds actually used by `keys`, in key order.
    #[must_use]
    pub fn used_kinds(&self, keys: &[i32]) -> Vec<(i32, TrackKind)> {
        self.kinds.iter().filter(|(k, _)| keys.contains(k)).cloned().collect()
    }
}

fn ground_kmh(kind: &TrackKind) -> u32 {
    (kind.horizons[HORIZON_GROUND].gauge * MS_TO_KMH).round() as u32
}

/// The built-in "Concrete" floor the game attaches to every platform, with the
/// built-in buildings mod it comes from.
pub fn platform_floor_kind() -> Result<(i32, BuildingKind, ModMeta)> {
    let file = NrclipFile::from_bytes(PLATFORM_ASSET)?;
    let clip = file.collections.into_iter().flat_map(|c| c.clips).next()
        .ok_or_else(|| CoreError::Import("platform asset has no clip".into()))?;
    let (key, kind) = clip.building_kinds.into_iter().next()
        .ok_or_else(|| CoreError::Import("platform asset has no building kind".into()))?;
    let meta = clip.mod_metas.into_iter().find(|m| m.source_path == "buildings")
        .ok_or_else(|| CoreError::Import("platform asset lacks the built-in buildings mod".into()))?;
    Ok((key, kind, meta))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn trackpack_has_twelve_speeds_with_game_keys() {
        let cat = TrackCatalog::trackpack().expect("trackpack asset");
        assert_eq!(cat.speeds_kmh(), TRACKPACK_SPEEDS_KMH.to_vec());
        assert_eq!(cat.key_for_kmh(90), 6);
        assert_eq!(cat.key_for_kmh(200), 10);
        assert_eq!(cat.key_for_kmh(250), 12);
        assert_eq!(cat.key_for_kmh(400), 15);
        assert_eq!(cat.mod_meta().source_path, TRACKPACK_WORKSHOP_ID);
    }

    #[test]
    fn high_speed_kinds_refuse_diamonds_and_cap_by_level() {
        let cat = TrackCatalog::trackpack().expect("trackpack asset");
        assert!(!cat.no_diamond(10));
        assert!(cat.no_diamond(11));
        assert!(cat.no_diamond(15));
        let kmh = |v: Vertical| (cat.max_speed_ms(15, v).expect("kind") * MS_TO_KMH).round();
        assert_eq!(kmh(Vertical::new(None, false, false)), 400.0);
        assert_eq!(kmh(Vertical::new(Some(1), false, true)), 380.0);
        assert_eq!(kmh(Vertical::new(Some(-2), true, false)), 320.0);
    }

    #[test]
    fn vanilla_uses_the_games_medium_speed_id() {
        let cat = TrackCatalog::vanilla().expect("vanilla asset");
        let ids: Vec<&str> = cat.kinds().iter().map(|(_, k)| k.display_name.as_str()).collect();
        assert_eq!(ids, vec!["waw_track_hs_1", "waw_track_tram_1", "waw_track_mid_1"]);
    }

    #[test]
    fn platform_floor_is_concrete() {
        let (key, kind, meta) = platform_floor_kind().expect("platform asset");
        assert_eq!(key, 29);
        assert_eq!(kind.display_name, "waw_tile_16");
        assert_eq!(meta.source_id, 0);
    }
}
