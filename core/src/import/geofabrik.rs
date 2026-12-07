//! Read Overpass-style elements from a regional OSM PBF. Keep the file open
//! across passes so that replacing the extract cannot mix two snapshots.
use std::collections::{BTreeMap, HashMap, HashSet};
use std::fs::File;
use std::io::BufReader;
use std::path::Path;

use osmpbf::{BlobReader, BlobType, ByteOffset, PrimitiveBlock, RelMemberType, Relation, Way};
use serde_json::{Value, json};

use super::{MapLayers, features::MODE_KEYS};
use crate::error::{CoreError, Result};
use crate::geo::segment_rect_intersect;

type Bbox = (f64, f64, f64, f64);
type Point = (f64, f64);
type Reader = BlobReader<BufReader<File>>;
type Ids = HashSet<i64>;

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
        for blob in reader {
            let blob = blob.map_err(invalid)?;
            if blob.get_type() != BlobType::OsmData {
                continue;
            }
            let offset = blob
                .offset()
                .ok_or_else(|| invalid("missing block offset"))?;
            let block = blob.to_primitiveblock().map_err(invalid)?;
            if block
                .groups()
                .any(|g| g.nodes().next().is_some() || g.dense_nodes().next().is_some())
            {
                index.nodes.push(offset);
            }
            if block.groups().any(|g| g.ways().next().is_some()) {
                index.ways.push(offset);
            }
            if block.groups().any(|g| g.relations().next().is_some()) {
                index.relations.push(offset);
            }
        }
        Ok(index)
    }
}

fn visit(
    reader: &mut Reader,
    offsets: &[ByteOffset],
    mut f: impl FnMut(&PrimitiveBlock) -> Result<()>,
) -> Result<()> {
    for &offset in offsets {
        let block = reader
            .blob_from_offset(offset)
            .and_then(|b| b.to_primitiveblock())
            .map_err(invalid)?;
        f(&block)?;
    }
    Ok(())
}

#[derive(Default)]
struct Tags<'a> {
    railway: Option<&'a str>,
    transport: Option<&'a str>,
    highway: Option<&'a str>,
    rail_mode: bool,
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

fn way_touches(way: &Way<'_>, coords: &HashMap<i64, Option<Point>>, bbox: Bbox) -> bool {
    let (s, w, n, e) = bbox;
    let mut previous: Option<Point> = None;
    for id in way.refs() {
        let point = coords.get(&id).copied().flatten();
        if let Some((lat, lon)) = point {
            if inside(bbox, (lat, lon)) {
                return true;
            }
            if let Some((y, x)) = previous
                && y.max(lat) >= s
                && y.min(lat) <= n
                && x.max(lon) >= w
                && x.min(lon) <= e
                && segment_rect_intersect(x, y, lon, lat, w, s, e, n).is_some()
            {
                return true;
            }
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

fn spatial_member_ways(reader: &mut Reader, blocks: &Blocks, layers: MapLayers) -> Result<Ids> {
    let mut relation_ways = Ids::new();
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
    let mut coords = HashMap::new();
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
                || in_area && (flags.railway == Some("platform") || layers.water && flags.water);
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

fn render(
    reader: &mut Reader,
    blocks: &Blocks,
    output: &mut Members,
    relations: Vec<Value>,
) -> Result<String> {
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
        return Err(invalid(
            "selected relation member ways are missing from the extract",
        ));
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
        return Err(invalid("selected nodes are missing from the extract"));
    }
    elements.extend(ways);
    elements.extend(relations);
    serde_json::to_string(&Response {
        version: 0.6,
        elements,
    })
    .map_err(invalid)
}

/// Returns `None` when the header does not cover the entire selection.
/// Read and decoding failures are distinct from a valid empty local result.
pub fn extract(path: &Path, bbox: Bbox, layers: MapLayers) -> Result<Option<String>> {
    let mut reader =
        BlobReader::new_seekable(BufReader::new(File::open(path)?)).map_err(invalid)?;
    if !covers(&mut reader, bbox)? {
        return Ok(None);
    }
    let blocks = Blocks::index(&mut reader)?;
    let relation_ways = spatial_member_ways(&mut reader, &blocks, layers)?;
    let (rail, spatial, mut output) =
        select_area(&mut reader, &blocks, bbox, layers, &relation_ways)?;
    let relations = select_relations(&mut reader, &blocks, layers, &rail, &spatial, &mut output)?;
    render(&mut reader, &blocks, &mut output, relations).map(Some)
}
