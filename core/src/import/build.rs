//! Building game track nodes from simplified routes: assign game node ids and
//! per-node attributes, wire junction branch attachments, and serialize the
//! result into an `.nrclip` blueprint.

use std::collections::HashMap;

use crate::error::Result;

use crate::geo::{inverse_geodesic, merc_y_to_lat_rad};
use crate::nrc1::NrclipFile;
use crate::types::{Building, BuildingKind, Clip, Collection, ModMeta, Signal, StationGroup, Track, TrackKind};

use super::geometry::{dist, lerp, point_segment_dist, segment_param};
use super::{OsmData, RouteData, RouteNodeInfo, BRANCH_OFFSET, EARTH_RADIUS, MIN_SEGMENT, MODEL_VERSION, TRACK_TYPE_MEDIUM};

/// A branch root is nudged at most this share of the way to its next node.
const MAX_NUDGE_SHARE: f64 = 0.5;
/// A switch is moved at most this far (m) from its junction to keep the
/// curves it cuts long enough.
const SETTLE_REACH: f64 = 12.0;
/// ... and at most this far (m) back before its junction, where the branch
/// has no room to move on.
const SETTLE_BACK: f64 = 6.0;

pub(super) fn build_track_nodes(
    simplified: &[Vec<(usize, f64, f64)>],
    rd: &RouteData,
    osm: &OsmData,
    apply_speed_limits: bool,
    tangent_mode: bool,
    type_speed_overrides: &HashMap<String, u32>,
) -> Vec<Track> {
    let mut track_nodes: Vec<Track> = Vec::new();
    let mut node_id_counter: i64 = 100;

    for (ri, simp) in simplified.iter().enumerate() {
        let mut last_layer: i32 = 0;
        let mut last_track_type: i32 = TRACK_TYPE_MEDIUM;
        let mut last_maxspeed: Option<f32> = None;
        let mut last_railway_type = String::new();

        for (si, &(orig_idx, x, y)) in simp.iter().enumerate() {
            let gid = node_id_counter;
            node_id_counter += 100;
            let prev = if si > 0 { track_nodes[track_nodes.len() - 1].node_id } else { 0 };

            let (layer, track_type, max_speed, railway_type) = if orig_idx == usize::MAX {
                (last_layer, last_track_type, last_maxspeed, last_railway_type.clone())
            } else {
                let osm_nid = rd.routes[ri][orig_idx];
                let l = osm.node_layer.get(&osm_nid).copied().unwrap_or(0);
                let tt = osm.node_track_type.get(&osm_nid).copied().unwrap_or(TRACK_TYPE_MEDIUM);
                let ms = osm.node_maxspeed.get(&osm_nid).copied();
                let rt = osm.node_railway_type.get(&osm_nid).cloned().unwrap_or_default();
                last_layer = l;
                last_track_type = tt;
                last_maxspeed = ms;
                last_railway_type.clone_from(&rt);
                (l, tt, ms, rt)
            };

            // Speed priority: specific override (rail:yard) > base override (rail) > OSM > none
            let base_type = railway_type.split(':').next().unwrap_or(&railway_type);
            let override_kmh = type_speed_overrides.get(&railway_type)
                .or_else(|| type_speed_overrides.get(base_type));
            let speed = if let Some(&kmh) = override_kmh {
                Some((f64::from(kmh) / 3.6) as f32)
            } else if apply_speed_limits {
                max_speed.or(Some(0.0))
            } else {
                Some(0.0)
            };

            track_nodes.push(Track {
                node_id: gid, x, y, layer, track_type,
                user_max_speed: speed,
                prev_node: prev,
                tangential: Some(u8::from(tangent_mode)),
                ..Track::default()
            });
            if si > 0 {
                let prev_idx = track_nodes.len() - 2;
                track_nodes[prev_idx].next_node = gid;
            }
        }
    }

    track_nodes
}

pub(super) fn attach_branches(
    track_nodes: &mut [Track],
    simplified: &[Vec<(usize, f64, f64)>],
    rd: &RouteData,
) {
    // Build route → game node chains and junction game ID map
    let mut route_game_nodes: Vec<Vec<RouteNodeInfo>> = Vec::new();
    let mut junction_game_ids: HashMap<u64, i64> = HashMap::new();
    let mut idx = 0;
    for (ri, simp) in simplified.iter().enumerate() {
        let mut chain = Vec::new();
        for (si, &(orig_idx, _, _)) in simp.iter().enumerate() {
            let gid = track_nodes[idx + si].node_id;
            chain.push(RouteNodeInfo { game_id: gid });
            if orig_idx != usize::MAX {
                let osm_nid = rd.routes[ri][orig_idx];
                if rd.junction_nodes.contains(&osm_nid) && rd.junction_owner.get(&osm_nid) == Some(&ri) {
                    junction_game_ids.insert(osm_nid, gid);
                }
            }
        }
        idx += simp.len();
        route_game_nodes.push(chain);
    }

    // Build O(1) node_id → index lookup
    let node_idx: HashMap<i64, usize> = track_nodes.iter()
        .enumerate()
        .map(|(i, t)| (t.node_id, i))
        .collect();
    // Where switches already cut each curve (its end nodes → shares along it).
    let mut taken: HashMap<(usize, usize), Vec<f64>> = HashMap::new();

    for (ri, simp) in simplified.iter().enumerate() {
        if simp.len() < 2 { continue; }

        for &is_start in &[true, false] {
            let endpoint_orig_idx = if is_start { simp[0].0 } else { simp.last().expect("non-empty simp").0 };
            // Skip synthetic interpolated nodes — they can't be junctions
            if endpoint_orig_idx == usize::MAX { continue; }
            let endpoint_osm = rd.routes[ri][endpoint_orig_idx];
            if !rd.junction_nodes.contains(&endpoint_osm) { continue; }

            let Some(&owner_ri) = rd.junction_owner.get(&endpoint_osm) else { continue };
            if owner_ri == ri { continue; }

            let branch_gid = if is_start {
                route_game_nodes[ri][0].game_id
            } else {
                route_game_nodes[ri].last().expect("non-empty chain").game_id
            };

            let junction_orig = rd.routes[ri][endpoint_orig_idx];

            // Attach to the junction owner's game node directly
            let Some(&parent_game_id) = junction_game_ids.get(&junction_orig) else { continue };
            let parent_node_id = parent_game_id;

            let br_idx = node_idx[&branch_gid];
            let pi = node_idx[&parent_node_id];
            let neighbor_gid = if is_start {
                if route_game_nodes[ri].len() > 1 { route_game_nodes[ri][1].game_id } else { continue; }
            } else {
                let len = route_game_nodes[ri].len();
                if len > 1 { route_game_nodes[ri][len - 2].game_id } else { continue; }
            };
            let ni = node_idx[&neighbor_gid];
            let br_dx = track_nodes[ni].x - track_nodes[br_idx].x;
            let br_dy = track_nodes[ni].y - track_nodes[br_idx].y;

            // Nudge branch root away from parent in ground meters.
            // Pipeline works in Mercator where distances are stretched by 1/cos(lat),
            // so scale the offset to achieve the desired ground-meter distance.
            // The nudge stays short of the branch's next node, so a node close
            // to the switch (such as a platform end) is not overtaken, and
            // leaves the first curve no shorter than the game accepts.
            let br_len = (br_dx * br_dx + br_dy * br_dy).sqrt().max(1e-10);
            let scale = merc_y_to_lat_rad(track_nodes[br_idx].y).cos();
            let merc_offset = (BRANCH_OFFSET / scale).min(br_len * MAX_NUDGE_SHARE).min((br_len - MIN_SEGMENT / scale).max(0.0));
            let root = (track_nodes[br_idx].x + (br_dx / br_len) * merc_offset, track_nodes[br_idx].y + (br_dy / br_len) * merc_offset);
            let Some(near) = attachment(track_nodes, &node_idx, pi, root) else { continue };
            // Keep every piece the switch cuts the parent's curves into long
            // enough for the game, moving the root along the parent if need be.
            let room = Room { min: MIN_SEGMENT / scale, ahead: (br_len - MIN_SEGMENT / scale).min(SETTLE_REACH / scale), back: SETTLE_BACK / scale, next: (track_nodes[ni].x, track_nodes[ni].y) };
            let att = settle(track_nodes, &node_idx, &taken, pi, near, room).unwrap_or(near);
            taken.entry((att.from, att.to)).or_default().push(att.t);
            // The root sits on the parent's curve where the branch joins it,
            // as the game saves a switch, heading along or against the curve.
            (track_nodes[br_idx].x, track_nodes[br_idx].y) = att.point;

            let dot = br_dx * att.heading.0 + br_dy * att.heading.1;
            track_nodes[br_idx].attached_to_id = track_nodes[att.parent].node_id;
            track_nodes[br_idx].attached_to_t = att.t;
            track_nodes[br_idx].attached_to_direction = Some(if dot >= 0.0 { 1 } else { -1 });
            track_nodes[att.parent].attached_by.push(branch_gid);
        }
    }
}

/// Where a branch joins its parent track, in the game's terms: the node
/// whose curve holds the joining point (the curve to its next node, or from
/// its previous one at the end of a chain), how far along that curve the
/// point lies, and the curve's heading.
#[derive(Clone, Copy)]
struct Attachment {
    parent: usize,
    from: usize,
    to: usize,
    t: f64,
    point: (f64, f64),
    heading: (f64, f64),
}

impl Attachment {
    /// The attachment at share `t` of the curve `from → to` owned by `parent`.
    fn on(nodes: &[Track], parent: usize, (from, to): (usize, usize), t: f64) -> Self {
        let (pa, pb) = ((nodes[from].x, nodes[from].y), (nodes[to].x, nodes[to].y));
        Self { parent, from, to, t, point: lerp(pa, pb, t), heading: (pb.0 - pa.0, pb.1 - pa.1) }
    }
}

/// How far a switch must stay from nodes and other switches on its parent's
/// curves, and how far from its junction it may move toward its branch and
/// back before the junction (Mercator units).
#[derive(Clone, Copy)]
struct Room {
    min: f64,
    ahead: f64,
    back: f64,
    /// The branch's next node, which the switch must stay `min` away from.
    next: (f64, f64),
}

/// The attachment of a branch root at `root` beside parent node `pi`, on
/// whichever of the parent's two curves passes closer.
fn attachment(nodes: &[Track], node_idx: &HashMap<i64, usize>, pi: usize, root: (f64, f64)) -> Option<Attachment> {
    let at = |i: usize| (nodes[i].x, nodes[i].y);
    let index = |id: i64| if id == 0 { None } else { node_idx.get(&id).copied() };
    let (next, prev) = (index(nodes[pi].next_node), index(nodes[pi].prev_node));
    // (node owning the curve, curve start, curve end)
    let ahead = next.map(|n| (pi, pi, n));
    let behind = prev.map(|p| (if next.is_some() { p } else { pi }, p, pi));
    [ahead, behind].into_iter().flatten()
        .min_by(|x, y| point_segment_dist(root, at(x.1), at(x.2)).total_cmp(&point_segment_dist(root, at(y.1), at(y.2))))
        .map(|(parent, a, b)| Attachment::on(nodes, parent, (a, b), segment_param(root, at(a), at(b))))
}

/// The spot nearest `near` along the parent's chain where the switch leaves
/// every piece of the curve it cuts — between nodes and switches already
/// there — at least `room.min` long. The game flags shorter pieces as
/// incorrect angles; they come where switches crowd, as in station throats
/// and depots. The switch may move on from its junction node `junction`
/// toward the branch, or back before the junction.
fn settle(nodes: &[Track], node_idx: &HashMap<i64, usize>, taken: &HashMap<(usize, usize), Vec<f64>>, junction: usize, near: Attachment, room: Room) -> Option<Attachment> {
    let ahead = near.from == junction;
    let index = |id: i64| if id == 0 { None } else { node_idx.get(&id).copied() };
    let length = |from: usize, to: usize| dist((nodes[from].x, nodes[from].y), (nodes[to].x, nodes[to].y));
    // Distance from the junction of share `t` along a curve starting `base`
    // from it, walking with (`with`) or against the chain.
    let away = |with: bool, base: f64, len: f64, t: f64| base + len * if with { t } else { 1.0 - t };
    let want = away(ahead, 0.0, length(near.from, near.to), near.t);
    // The curve on the other side of the junction (owning node, start, end).
    let back = if ahead {
        index(nodes[junction].prev_node).map(|prev| (prev, prev, junction))
    } else {
        index(nodes[junction].next_node).map(|next| (junction, junction, next))
    };
    let sides = [
        Some(((near.parent, near.from, near.to), ahead, 1.0, room.ahead)),
        back.map(|curve| (curve, !ahead, -1.0, room.back)),
    ];
    sides.into_iter().flatten()
        .flat_map(|(first, with, sign, reach)| {
            curves_along(nodes, node_idx, first, with)
                .scan(0.0, move |base, (owner, from, to)| {
                    let (start, len) = (*base, length(from, to));
                    *base += len;
                    (start < reach).then_some((start, len, owner, from, to))
                })
                .flat_map(move |(base, len, owner, from, to)| {
                    let cuts: Vec<f64> = taken.get(&(from, to)).into_iter().flatten().map(|&t| away(with, base, len, t)).collect();
                    free_spans(base + room.min, (base + len - room.min).min(reach), &cuts, room.min)
                        .into_iter()
                        .map(move |(lo, hi)| {
                            let s = (sign * want).clamp(lo, hi);
                            let share = (s - base) / len;
                            (sign * s, Attachment::on(nodes, owner, (from, to), if with { share } else { 1.0 - share }))
                        })
                })
        })
        .filter(|(_, att)| dist(att.point, room.next) >= room.min)
        .min_by(|a, b| (a.0 - want).abs().total_cmp(&(b.0 - want).abs()))
        .map(|(_, att)| att)
}

/// The curves of a chain from `first` on, walking with the chain's
/// direction (`with`) or against it: (owning node, start, end).
fn curves_along<'a>(nodes: &'a [Track], node_idx: &'a HashMap<i64, usize>, first: (usize, usize, usize), with: bool) -> impl Iterator<Item = (usize, usize, usize)> + 'a {
    let index = move |id: i64| if id == 0 { None } else { node_idx.get(&id).copied() };
    std::iter::successors(Some(first), move |&(_, from, to)| if with {
        index(nodes[to].next_node).map(|next| (to, to, next))
    } else {
        index(nodes[from].prev_node).map(|prev| (prev, prev, from))
    })
}

/// Parts of `lo..=hi` at least `gap` from every cut.
fn free_spans(lo: f64, hi: f64, cuts: &[f64], gap: f64) -> Vec<(f64, f64)> {
    let mut cuts = cuts.to_vec();
    cuts.sort_by(f64::total_cmp);
    let mut spans = Vec::new();
    let mut start = lo;
    for c in cuts {
        if c - gap > start { spans.push((start, (c - gap).min(hi))); }
        start = start.max(c + gap);
    }
    spans.push((start, hi));
    spans.into_iter().filter(|(a, b)| a <= b).collect()
}

/// Everything besides the tracks that goes into the blueprint's clip.
#[derive(Default)]
pub(super) struct ClipParts {
    pub track_kinds: Vec<(i32, TrackKind)>,
    pub mod_metas: Vec<ModMeta>,
    pub signals: Vec<Signal>,
    pub station_groups: Vec<StationGroup>,
    pub buildings: Vec<Building>,
    pub building_kinds: Vec<(i32, BuildingKind)>,
}

pub(super) fn serialize_to_nrclip(
    mut track_nodes: Vec<Track>,
    name: &str,
    mut parts: ClipParts,
) -> Result<Vec<u8>> {
    let cx = track_nodes.iter().map(|t| t.x).sum::<f64>() / track_nodes.len() as f64;
    let cy = track_nodes.iter().map(|t| t.y).sum::<f64>() / track_nodes.len() as f64;
    let center_lat = merc_y_to_lat_rad(cy);
    let center_lon = cx / EARTH_RADIUS;
    // Compute inverse geodesic: the (dx, dy) ground-meter offset that the
    // game's spherical destination formula (RVA 0xB9300) will reconstruct
    // back to this point's exact lat/lon.
    let to_local = |x: f64, y: f64| {
        inverse_geodesic(center_lat, center_lon, merc_y_to_lat_rad(y), x / EARTH_RADIUS)
    };
    for t in &mut track_nodes {
        (t.x, t.y) = to_local(t.x, t.y);
    }
    // Station positions stay in Web Mercator, as the game saves them.
    for b in &mut parts.buildings {
        (b.x, b.y) = to_local(b.x, b.y);
    }

    let name_hash = name.bytes().fold(0x0012_3456_7890_u64, |h, b| h.wrapping_mul(31).wrapping_add(u64::from(b)));
    let file = NrclipFile {
        version: MODEL_VERSION,
        collections: vec![Collection {
            id_a: name_hash,
            id_b: name_hash.wrapping_mul(7),
            name: name.to_string(),
            clips: vec![Clip {
                guid: name.to_string(),
                clip_id: name_hash.wrapping_mul(13),
                center_x: cx,
                center_y: cy,
                tracks: track_nodes,
                signals: parts.signals,
                station_groups: parts.station_groups,
                buildings: parts.buildings,
                track_kinds: parts.track_kinds,
                building_kinds: parts.building_kinds,
                mod_metas: parts.mod_metas,
                ..Clip::default()
            }],
            ..Collection::default()
        }],
    };

    file.to_bytes()
}
