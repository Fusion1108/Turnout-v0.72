//! Drives the steps added on top of the track import: choosing track kinds
//! and speed caps, slowing high-speed kinds at level crossings, platforms and
//! stations, and signals. Runs in two halves around track node generation:
//! [`Planner::plan_cuts`] adds the nodes platforms and crossings need, then
//! [`Planner::finish`] fills in the generated tracks.

use std::collections::{BTreeMap, HashMap};

use crate::error::{CoreError, Result};
use crate::geo::mercator_to_latlon;
use crate::types::Track;

use super::build::ClipParts;
use super::catalog::{platform_floor_kind, TrackCatalog, Vertical};
use super::crossings::{find_downgrades, Downgrade};
use super::features::{parse_features, Features};
use super::network::{Network, CUT_SNAP, PLATFORM_GUARD};
use super::platforms::{find_stretches, Stretch};
use super::reinforce;
use super::settings::{DowngradeReport, ImportExtras, ImportReport, RequiredMod, TrackSource};
use super::signals::{place_signals, Lines, SIGNAL_LABEL};
use super::stations::{build_stations, TrackIndex};
use super::RouteData;

const MS_TO_KMH: f64 = 3.6;
const TRACKPACK_NAME: &str = "Trackpack: Rail";
/// Crossing places closer than ~1 m (1e-5 degrees) are one place.
const PLACE_ROUNDING: f64 = 1e5;

pub(super) struct Planner<'a> {
    extras: &'a ImportExtras,
    features: Features,
    net: Network,
    /// The mod's kinds; `None` when the game's built-in tracks are used.
    trackpack: Option<TrackCatalog>,
    stretches: Vec<Stretch>,
    downgrades: Vec<Downgrade>,
    /// Size and fingerprint of the OSM data, for the reinforcement analysis.
    digest: String,
}

impl<'a> Planner<'a> {
    pub fn new(
        json: &str,
        railway_types: &[String],
        rd: &RouteData,
        simplified: &[Vec<(usize, f64, f64)>],
        extras: &'a ImportExtras,
    ) -> Result<Self> {
        let value: serde_json::Value = serde_json::from_str(json)
            .map_err(|e| CoreError::Parse { format: "osm", detail: e.to_string() })?;
        let features = parse_features(&value, railway_types);
        let net = Network::new(rd, simplified, &features);
        let trackpack = match extras.settings.track_source {
            TrackSource::Trackpack => Some(TrackCatalog::trackpack()?),
            TrackSource::Vanilla => None,
        };
        let digest = if extras.reinforce.is_some() { reinforce::digest(json) } else { String::new() };
        Ok(Self { extras, features, net, trackpack, stretches: Vec::new(), downgrades: Vec::new(), digest })
    }

    /// Kind key for a category's track at a point of a route (Trackpack only).
    fn kind_at(&self, catalog: &TrackCatalog, ri: usize, d: f64) -> i32 {
        let category = self.net.routes[ri].attrs_at(d).category;
        catalog.key_for_kmh(self.extras.settings.track_kmh(category))
    }

    /// Find platforms and slowed crossings, and add track nodes at their ends.
    pub fn plan_cuts(&mut self, simplified: &mut [Vec<(usize, f64, f64)>]) {
        if let Some(catalog) = &self.trackpack {
            let kind_of = |ri: usize, d: f64| self.kind_at(catalog, ri, d);
            self.downgrades = find_downgrades(&self.net, &self.features, catalog, &kind_of);
        }
        if self.extras.create_stations {
            self.stretches = find_stretches(&self.net, &self.features, &self.extras.settings);
        }
        let mut cuts: HashMap<usize, Vec<f64>> = HashMap::new();
        for s in &self.stretches {
            let (a, b) = (s.start, s.end);
            cuts.entry(s.route).or_default().extend([a - PLATFORM_GUARD, a + PLATFORM_GUARD, b - PLATFORM_GUARD, b + PLATFORM_GUARD]);
        }
        for d in &self.downgrades {
            cuts.entry(d.route).or_default().extend([d.start, d.end]);
        }
        self.net.insert_cuts(simplified, &cuts);
    }

    /// Fill in kinds, speeds, stations and signals on the generated tracks,
    /// and with `build` plan what the reinforcement is to build.
    pub fn finish(self, tracks: &mut [Track], build: bool) -> Result<(ClipParts, ImportReport, reinforce::Plans)> {
        let offsets: Vec<usize> = self.net.routes.iter()
            .scan(0, |acc, r| { let o = *acc; *acc += r.knot_d.len(); Some(o) })
            .collect();
        let total: usize = self.net.routes.iter().map(|r| r.knot_d.len()).sum();
        if total != tracks.len() {
            return Err(CoreError::Import(format!("track node mismatch: planned {total}, built {}", tracks.len())));
        }
        let mut parts = ClipParts::default();
        let mut report = ImportReport::default();
        self.assign_kinds(tracks, &offsets, &mut parts, &mut report)?;

        let mut members = Vec::new();
        if self.extras.create_stations && !self.stretches.is_empty() {
            let (floor_key, floor_kind, floor_meta) = platform_floor_kind()?;
            let idx = TrackIndex { net: &self.net, offsets: &offsets };
            let out = build_stations(&self.stretches, &idx, tracks, &self.features, &self.extras.settings, floor_key);
            members = out.members;
            parts.station_groups = out.groups;
            parts.buildings = out.buildings;
            parts.building_kinds = vec![(floor_key, floor_kind)];
            parts.mod_metas.push(floor_meta);
            report.stations = out.reports;
        }
        let lines = (self.extras.place_signals || self.extras.reinforce.is_some())
            .then(|| Lines::new(&self.net, tracks, &offsets, &self.features, &self.extras.settings));
        if let (true, Some(lines)) = (self.extras.place_signals, &lines) {
            let plan = place_signals(lines, tracks, &offsets, &self.stretches, &self.features, &self.extras.settings);
            parts.signals = plan.signals;
            report.signal_count = parts.signals.len();
            report.protected_single_track = plan.protected_routes;
            report.unresolved_single_track = plan.unresolved;
            report.signal_kind = SIGNAL_LABEL.to_string();
        }
        let mut plans = reinforce::Plans::default();
        if let (Some(_), true, Some(lines)) = (self.extras.reinforce, self.extras.create_stations, &lines) {
            let inputs = reinforce::Inputs {
                net: &self.net,
                lines,
                features: &self.features,
                stretches: &self.stretches,
                groups: &parts.station_groups,
                members: &members,
                extras: self.extras,
                unresolved: &report.unresolved_single_track,
                digest: &self.digest,
                build,
            };
            let (analysis, planned) = reinforce::analyse(&inputs);
            report.reinforcement = Some(analysis);
            plans = planned;
        }
        Ok((parts, report, plans))
    }

    /// Track kinds and speed caps per node, and the kinds/mods the clip needs.
    fn assign_kinds(&self, tracks: &mut [Track], offsets: &[usize], parts: &mut ClipParts, report: &mut ImportReport) -> Result<()> {
        let Some(catalog) = &self.trackpack else {
            let vanilla = TrackCatalog::vanilla()?;
            parts.track_kinds = vanilla.kinds().to_vec();
            parts.mod_metas.push(vanilla.mod_meta().clone());
            return Ok(());
        };
        let fallback = catalog.key_for_kmh(self.extras.settings.crossing_track_kmh);
        let mut counts: BTreeMap<i32, usize> = BTreeMap::new();
        for (ri, route) in self.net.routes.iter().enumerate() {
            for (k, &d) in route.knot_d.iter().enumerate() {
                let slowed = self.downgrades.iter().any(|g| g.route == ri && d >= g.start - CUT_SNAP && d < g.end - CUT_SNAP);
                let key = if slowed { fallback } else { self.kind_at(catalog, ri, d) };
                let track = &mut tracks[offsets[ri] + k];
                track.track_type = key;
                track.user_max_speed = Some(capped_speed(catalog, key, route.attrs_at(d).vertical, track));
                *counts.entry(key).or_default() += 1;
            }
        }
        let keys: Vec<i32> = counts.keys().copied().collect();
        parts.track_kinds = catalog.used_kinds(&keys);
        parts.mod_metas.push(catalog.mod_meta().clone());
        report.track_kinds = counts.iter().map(|(k, n)| format!("{} × {n}", catalog.label_of(*k))).collect();
        report.required_mods.push(RequiredMod {
            name: TRACKPACK_NAME.to_string(),
            workshop_id: catalog.mod_meta().source_path.clone(),
        });
        report.downgrades = one_per_place(self.downgrades.iter().map(|g| {
            let (lat, lon) = mercator_to_latlon(g.at.0, g.at.1);
            DowngradeReport {
                lat, lon,
                length_m: ((g.end - g.start) * 10.0).round() / 10.0,
                from_kmh: catalog.kmh_of(g.from_key),
                to_kmh: catalog.kmh_of(fallback),
            }
        }).collect());
        Ok(())
    }
}

/// Both tracks of a crossing are slowed; list the place once, with the longer section.
fn one_per_place(mut downgrades: Vec<DowngradeReport>) -> Vec<DowngradeReport> {
    let place = |d: &DowngradeReport| ((d.lat * PLACE_ROUNDING).round() as i64, (d.lon * PLACE_ROUNDING).round() as i64);
    downgrades.sort_by(|a, b| place(a).cmp(&place(b)).then(b.length_m.total_cmp(&a.length_m)));
    downgrades.dedup_by(|later, kept| place(later) == place(kept));
    downgrades
}

/// The node's speed limit (m/s, 0 = the kind's own top speed), never above
/// what the kind allows at the track's level. The game picks the kind's speed
/// by the node's layer; a tunnel or bridge tagged at layer 0 still gets its
/// tunnel/elevated cap.
fn capped_speed(catalog: &TrackCatalog, key: i32, vertical: Vertical, track: &Track) -> f32 {
    let current = f64::from(track.user_max_speed.unwrap_or(0.0));
    let Some(cap) = catalog.max_speed_ms(key, vertical) else { return current as f32 };
    let by_layer = Vertical::new(Some(track.layer), false, false);
    let limit = if current > 0.0 {
        current.min(cap)
    } else if by_layer.class == vertical.class {
        0.0
    } else {
        cap
    };
    // Round to whole km/h so the game shows clean numbers.
    ((limit * MS_TO_KMH).round() / MS_TO_KMH) as f32
}
