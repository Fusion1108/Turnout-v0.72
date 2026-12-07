//! Read Overpass-style elements from a regional OSM PBF. Keep the file open
//! across passes so that replacing the extract cannot mix two snapshots.
use std::collections::BTreeMap;
use std::fs::File;
use std::io::BufReader;
use std::path::Path;

use osmpbf::{Blob, BlobReader, BlobType, ByteOffset, PrimitiveBlock, RelMemberType, Relation, Way};
use rayon::prelude::*;
use rustc_hash::{FxHashMap, FxHashSet};
use serde_json::{Value, json};

mod boundary;

use super::{MapLayers, features::MODE_KEYS};
use boundary::Boundary;
use crate::error::{CoreError, Result};
use crate::geo::segment_rect_intersect;

type Bbox = (f64, f64, f64, f64);
type Point = (f64, f64);
type Reader = BlobReader<BufReader<File>>;
type Ids = FxHashSet<i64>;

/// Blocks read in one go: decompressed in parallel, then visited in order.
const BATCH: usize = 64;

#[derive(serde::Serialize)]
struct Response {
    version: f64,
    elements: Vec<Value>,
}

fn invalid(error: impl std::fmt::Display) -> CoreError {
    CoreError::Parse {
        format: "OSM PBF",
        detail: error.to_string(),
    }
}

#[derive(Default)]
struct Blocks {
    nodes: Vec<ByteOffset>,
    ways: Vec<ByteOffset>,
    relations: Vec<ByteOffset>,
}

// Index block types once. A block can contain several primitive groups or
// element types, and relation members can precede or follow their parents.
impl Blocks {
    fn index(reader: &mut Reader) -> Result<Self> {
        let mut index = Self::default();
        let mut blobs = reader.filter(|b| b.as_ref().map_or(true, |b| b.get_type() == BlobType::OsmData));
        loop {
            let batch = blobs.by_ref().take(BATCH).collect::<std::result::Result<Vec<_>, _>>().map_err(invalid)?;
            if batch.is_empty() {
                return Ok(index);
            }
            for (offset, [nodes, ways, relations]) in batch.par_iter().map(Self::kinds).collect::<Result<Vec<_>>>()? {
                for (holds, list) in [(nodes, &mut index.nodes), (ways, &mut index.ways), (relations, &mut index.relations)] {
                    if holds {
                        list.push(offset);
                    }
                }
            }
        }
    }

    /// Whether a block holds nodes, ways and relations.
    fn kinds(blob: &Blob) -> Result<(ByteOffset, [bool; 3])> {
        let offset = blob.offset().ok_or_else(|| invalid("missing block offset"))?;
        let block = blob.to_primitiveblock().map_err(invalid)?;
        let holds = |f: fn(&osmpbf::PrimitiveGroup<'_>) -> bool| block.groups().any(|g| f(&g));
        Ok((
            offset,
            [
                holds(|g| g.nodes().next().is_some() || g.dense_nodes().next().is_some()),
                holds(|g| g.ways().next().is_some()),
                holds(|g| g.relations().next().is_some()),
            ],
        ))
    }
}

fn visit(
    reader: &mut Reader,
    offsets: &[ByteOffset],
    mut f: impl FnMut(&PrimitiveBlock) -> Result<()>,
) -> Result<()> {
    for batch in offsets.chunks(BATCH) {
        let blobs = batch
            .iter()
            .map(|&offset| reader.blob_from_offset(offset).map_err(invalid))
            .collect::<Result<Vec<_>>>()?;
        let blocks = blobs
            .into_par_iter()
            .map(|blob| blob.to_primitiveblock().map_err(invalid))
            .collect::<Result<Vec<_>>>()?;
        blocks.iter().try_for_each(&mut f)?;
    }
    Ok(())
}

#[derive(Default)]
struct Tags<'a> {
    railway: Option<&'a str>,
    transport: Option<&'a str>,
    highway: Option<&'a str>,
    rail_mode: bool,
    relation_type: Option<&'a str>,
    water: bool,
    train_route: bool,
}

impl<'a> Tags<'a> {
    fn read(tags: impl Iterator<Item = (&'a str, &'a str)>) -> Self {
        let mut flags = Self::default();
        for (key, value) in tags {
            match key {
                "railway" => flags.railway = Some(value),
                "public_transport" => flags.transport = Some(value),
                "highway" => flags.highway = Some(value),
                "natural" if value == "water" => flags.water = true,
                "waterway" => flags.water = true,
                "route" if value == "train" => flags.train_route = true,
                "type" => flags.relation_type = Some(value),
                _ if value == "yes" && MODE_KEYS.iter().any(|&(mode, _)| mode == key) => {
                    flags.rail_mode = true;
                }
                _ => {}
            }
        }
        flags
    }

    fn rail_node(&self) -> bool {
        matches!(
            self.railway,
            Some("station" | "halt" | "tram_stop" | "stop")
        ) || self.rail_mode
            && matches!(
                self.transport,
                Some("station" | "stop_position" | "platform")
            )
    }

    fn rail_way(&self) -> bool {
        self.railway.is_some()
            || self.rail_mode
                && (self.transport == Some("platform") || self.highway == Some("platform"))
    }

    fn spatial_relation(&self, layers: MapLayers) -> bool {
        self.railway == Some("platform")
            || layers.water && self.water
            || layers.train_routes && self.train_route
    }

    /// Only water areas bring their member geometry; a waterway relation
    /// can span a whole river, so it keeps just its member list.
    fn water_area(&self, layers: MapLayers) -> bool {
        layers.water && self.water && self.relation_type == Some("multipolygon")
    }

    fn selected_way(&self, layers: MapLayers) -> bool {
        self.rail_way() || layers.roads && self.highway.is_some() || layers.water && self.water
    }
}

#[derive(Default)]
struct Members {
    nodes: Ids,
    ways: Ids,
}

impl Members {
    fn touches(&self, relation: &Relation<'_>) -> bool {
        relation.members().any(|m| match m.member_type {
            RelMemberType::Node => self.nodes.contains(&m.member_id),
            RelMemberType::Way => self.ways.contains(&m.member_id),
            RelMemberType::Relation => false,
        })
    }
}

fn inside((s, w, n, e): Bbox, (lat, lon): Point) -> bool {
    (s..=n).contains(&lat) && (w..=e).contains(&lon)
}

/// Whether the segment between two points outside `bbox` passes through it.
/// The bounds test keeps the ray test of `segment_rect_intersect` on the segment.
fn crosses(bbox: Bbox, (y, x): Point, (lat, lon): Point) -> bool {
    let (s, w, n, e) = bbox;
    y.max(lat) >= s
        && y.min(lat) <= n
        && x.max(lon) >= w
        && x.min(lon) <= e
        && segment_rect_intersect(x, y, lon, lat, w, s, e, n).is_some()
}

fn way_touches(way: &Way<'_>, coords: &FxHashMap<i64, Option<Point>>, bbox: Bbox) -> bool {
    let mut previous: Option<Point> = None;
    for id in way.refs() {
        let point = coords.get(&id).copied().flatten();
        if let Some(point) = point
            && (inside(bbox, point) || previous.is_some_and(|p| crosses(bbox, p, point)))
        {
            return true;
        }
        previous = point;
    }
    false
}

fn relation_json(relation: &Relation<'_>) -> Result<Value> {
    let members = relation
        .members()
        .map(|m| {
            let kind = match m.member_type {
                RelMemberType::Node => "node",
                RelMemberType::Way => "way",
                RelMemberType::Relation => "relation",
            };
            Ok(json!({"type":kind, "ref":m.member_id, "role":m.role().map_err(invalid)?}))
        })
        .collect::<Result<Vec<_>>>()?;
    Ok(
        json!({"type":"relation","id":relation.id(),"members":members,"tags":relation.tags().collect::<BTreeMap<_,_>>() }),
    )
}

fn nodes<'a>(
    block: &'a PrimitiveBlock,
    mut f: impl FnMut(i64, Point, &mut dyn Iterator<Item = (&'a str, &'a str)>),
) {
    for group in block.groups() {
        for node in group.dense_nodes() {
            f(node.id(), (node.lat(), node.lon()), &mut node.tags());
        }
        for node in group.nodes() {
            f(node.id(), (node.lat(), node.lon()), &mut node.tags());
        }
    }
}

fn covers(reader: &mut Reader, bbox: Bbox) -> Result<bool> {
    let first = reader
        .next()
        .transpose()
        .map_err(invalid)?
        .ok_or_else(|| invalid("empty file"))?;
    if first.get_type() != BlobType::OsmHeader {
        return Err(invalid("missing OSMHeader"));
    }
    let header = first.to_headerblock().map_err(invalid)?;
    let Some(bounds) = header.bbox() else {
        return Ok(false);
    };
    let (s, w, n, e) = bbox;
    let coverage = (bounds.bottom, bounds.left, bounds.top, bounds.right);
    if s > n || w > e || !inside(coverage, (s, w)) || !inside(coverage, (n, e)) {
        return Ok(false);
    }
    if let Some(feature) = header
        .required_features()
        .iter()
        .find(|f| !matches!(f.as_str(), "OsmSchema-V0.6" | "DenseNodes"))
    {
        return Err(invalid(format!("unsupported required feature {feature}")));
    }
    Ok(true)
}

/// Whether the `.poly` outline beside the extract, if there is one, holds
/// the whole selection. Without it only the header rectangle is known.
fn within_outline(path: &Path, bbox: Bbox) -> Result<bool> {
    boundary::beside(path).map_or(Ok(true), |poly| Ok(Boundary::read(&poly)?.contains(bbox)))
}

fn spatial_member_ways(reader: &mut Reader, blocks: &Blocks, layers: MapLayers) -> Result<Ids> {
    let mut relation_ways = Ids::default();
    visit(reader, &blocks.relations, |block| {
        for rel in block.groups().flat_map(|g| g.relations()) {
            if Tags::read(rel.tags()).spatial_relation(layers) {
                relation_ways.extend(
                    rel.members()
                        .filter(|m| m.member_type == RelMemberType::Way)
                        .map(|m| m.member_id),
                );
            }
        }
        Ok(())
    })?;
    Ok(relation_ways)
}

fn select_area(
    reader: &mut Reader,
    blocks: &Blocks,
    bbox: Bbox,
    layers: MapLayers,
    relation_ways: &Ids,
) -> Result<(Members, Members, Members)> {
    // Only candidate ways need coordinates for segment/bbox intersection.
    let mut coords = FxHashMap::default();
    visit(reader, &blocks.ways, |block| {
        for way in block.groups().flat_map(|g| g.ways()) {
            if relation_ways.contains(&way.id()) || Tags::read(way.tags()).selected_way(layers) {
                coords.extend(way.refs().map(|id| (id, None)));
            }
        }
        Ok(())
    })?;
    let mut spatial = Members::default();
    let mut rail = Members::default();
    let mut output = Members::default();
    visit(reader, &blocks.nodes, |block| {
        nodes(block, |id, point, tags| {
            if let Some(slot) = coords.get_mut(&id) {
                *slot = Some(point);
            }
            if inside(bbox, point) {
                spatial.nodes.insert(id);
                let flags = Tags::read(tags);
                if flags.rail_node() {
                    rail.nodes.insert(id);
                }
                if flags.rail_node() || layers.water && flags.water {
                    output.nodes.insert(id);
                }
            }
        });
        Ok(())
    })?;
    visit(reader, &blocks.ways, |block| {
        for way in block.groups().flat_map(|g| g.ways()) {
            let flags = Tags::read(way.tags());
            let id = way.id();
            let selected = flags.selected_way(layers);
            if (selected || relation_ways.contains(&id)) && way_touches(&way, &coords, bbox) {
                spatial.ways.insert(id);
                if flags.rail_way() {
                    rail.ways.insert(id);
                }
                if selected {
                    output.ways.insert(id);
                }
            }
        }
        Ok(())
    })?;
    Ok((rail, spatial, output))
}

fn select_relations(
    reader: &mut Reader,
    blocks: &Blocks,
    layers: MapLayers,
    rail: &Members,
    spatial: &Members,
    output: &mut Members,
) -> Result<Vec<Value>> {
    let mut relations = Vec::new();
    visit(reader, &blocks.relations, |block| {
        for rel in block.groups().flat_map(|g| g.relations()) {
            let flags = Tags::read(rel.tags());
            let in_area = flags.spatial_relation(layers) && spatial.touches(&rel);
            let parent =
                matches!(flags.transport, Some("stop_area" | "platform")) && rail.touches(&rel);
            let expand = parent
                || in_area && (flags.railway == Some("platform") || flags.water_area(layers));
            if expand || in_area {
                relations.push(relation_json(&rel)?);
                if expand {
                    for m in rel.members() {
                        match m.member_type {
                            RelMemberType::Node => {
                                output.nodes.insert(m.member_id);
                            }
                            RelMemberType::Way => {
                                output.ways.insert(m.member_id);
                            }
                            RelMemberType::Relation => {}
                        }
                    }
                }
            }
        }
        Ok(())
    })?;
    Ok(relations)
}

/// `None` when selected ways or nodes are not in the file: extracts cut
/// at the region edge lack relation members and way nodes beyond it.
fn render(
    reader: &mut Reader,
    blocks: &Blocks,
    output: &mut Members,
    relations: Vec<Value>,
) -> Result<Option<String>> {
    let mut ways = Vec::new();
    visit(reader, &blocks.ways, |block| {
        for way in block.groups().flat_map(|g| g.ways()) {
            if !output.ways.remove(&way.id()) {
                continue;
            }
            let refs: Vec<_> = way.refs().collect();
            output.nodes.extend(&refs);
            ways.push(json!({"type":"way","id":way.id(),"nodes":refs,"tags":way.tags().collect::<BTreeMap<_,_>>() }));
        }
        Ok(())
    })?;
    if !output.ways.is_empty() {
        return Ok(None);
    }
    let mut elements = Vec::new();
    visit(reader, &blocks.nodes, |block| {
        nodes(block, |id, (lat, lon), tags| {
            if output.nodes.remove(&id) {
                elements.push(json!({"type":"node","id":id,"lat":lat,"lon":lon,"tags":tags.collect::<BTreeMap<_,_>>() }));
            }
        });
        Ok(())
    })?;
    if !output.nodes.is_empty() {
        return Ok(None);
    }
    elements.extend(ways);
    elements.extend(relations);
    serde_json::to_string(&Response {
        version: 0.6,
        elements,
    })
    .map(Some)
    .map_err(invalid)
}

/// Returns `None` when the file does not cover the entire selection: the
/// header rectangle or the `.poly` outline beside the file leaves part of it
/// out, or data the result refers to is missing. Read and decoding failures
/// are errors, distinct from a valid empty local result.
pub fn extract(path: &Path, bbox: Bbox, layers: MapLayers) -> Result<Option<String>> {
    let mut reader =
        BlobReader::new_seekable(BufReader::new(File::open(path)?)).map_err(invalid)?;
    if !covers(&mut reader, bbox)? || !within_outline(path, bbox)? {
        return Ok(None);
    }
    let blocks = Blocks::index(&mut reader)?;
    let relation_ways = spatial_member_ways(&mut reader, &blocks, layers)?;
    let (rail, spatial, mut output) =
        select_area(&mut reader, &blocks, bbox, layers, &relation_ways)?;
    let relations = select_relations(&mut reader, &blocks, layers, &rail, &spatial, &mut output)?;
    render(&mut reader, &blocks, &mut output, relations)
}
