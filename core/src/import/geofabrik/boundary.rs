//! The real outline of a regional extract. A PBF header only stores the
//! rectangle around it, so a selection inside that rectangle can still lie
//! partly in a neighbouring region the file has no data for. Geofabrik
//! publishes each outline as an Osmosis `.poly` file next to the extract.
use std::path::{Path, PathBuf};

use super::{Bbox, Point, crosses, inside, invalid};
use crate::error::Result;

/// Ends a ring and, after the last ring, the file.
const END: &str = "END";
/// File name endings of a regional extract.
const EXTENSIONS: [&str; 2] = [".osm.pbf", ".pbf"];
/// Geofabrik names snapshots `<region>-latest` or `<region>-YYMMDD`.
const LATEST: &str = "latest";

/// Rings of `(lat, lon)` points; holes are told apart by the even-odd rule.
pub struct Boundary(Vec<Vec<Point>>);

/// The `.poly` outline beside `extract`, as `<name>.poly` or `<region>.poly`
/// for `<region>-latest.osm.pbf` and `<region>-YYMMDD.osm.pbf`.
pub fn beside(extract: &Path) -> Option<PathBuf> {
    let name = extract.file_name()?.to_str()?;
    let stem = EXTENSIONS.iter().find_map(|ext| name.strip_suffix(ext))?;
    let region = stem
        .rsplit_once('-')
        .filter(|(_, tail)| *tail == LATEST || tail.chars().all(|c| c.is_ascii_digit()))
        .map_or(stem, |(region, _)| region);
    [stem, region]
        .iter()
        .map(|name| extract.with_file_name(format!("{name}.poly")))
        .find(|path| path.is_file())
}

impl Boundary {
    pub fn read(path: &Path) -> Result<Self> {
        Self::parse(&std::fs::read_to_string(path)?)
    }

    fn parse(text: &str) -> Result<Self> {
        let mut lines = text.lines().map(str::trim).filter(|l| !l.is_empty()).skip(1);
        let mut rings = Vec::new();
        loop {
            match lines.next() {
                Some(END) => return Ok(Self(rings)),
                Some(_) => rings.push(ring(&mut lines)?),
                None => return Err(invalid("unterminated .poly file")),
            }
        }
    }

    /// Whether the whole selection lies inside: no outline edge touches it
    /// and its centre is inside an odd number of rings.
    pub fn contains(&self, bbox: Bbox) -> bool {
        let edges = || {
            self.0
                .iter()
                .flat_map(|ring| ring.iter().zip(ring.iter().cycle().skip(1)))
        };
        let crossed = edges().any(|(&a, &b)| inside(bbox, a) || crosses(bbox, a, b));
        let (s, w, n, e) = bbox;
        let (cy, cx) = ((s + n) / 2.0, (w + e) / 2.0);
        let windings = edges()
            .filter(|&(&(y1, x1), &(y2, x2))| {
                (y1 > cy) != (y2 > cy) && cx < x1 + (cy - y1) * (x2 - x1) / (y2 - y1)
            })
            .count();
        !crossed && windings % 2 == 1
    }
}

fn ring<'a>(lines: &mut impl Iterator<Item = &'a str>) -> Result<Vec<Point>> {
    let mut points = Vec::new();
    for line in lines.by_ref() {
        if line == END {
            return Ok(points);
        }
        let mut numbers = line.split_whitespace().map(str::parse::<f64>);
        match (numbers.next(), numbers.next()) {
            (Some(Ok(lon)), Some(Ok(lat))) => points.push((lat, lon)),
            _ => return Err(invalid(format!("bad .poly coordinate line {line:?}"))),
        }
    }
    Err(invalid("unterminated .poly ring"))
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A 10 × 10 square with a 2 × 2 hole in the middle.
    const SQUARE: &str = "square\n1\n 0 0\n 10 0\n 10 10\n 0 10\nEND\n!2\n 4 4\n 6 4\n 6 6\n 4 6\nEND\nEND\n";

    #[test]
    fn a_selection_counts_as_covered_only_fully_inside_the_outline() {
        let square = Boundary::parse(SQUARE).expect("poly");
        assert!(square.contains((1.0, 1.0, 2.0, 2.0)));
        assert!(!square.contains((9.0, 9.0, 11.0, 11.0)), "crosses the edge");
        assert!(!square.contains((4.5, 4.5, 5.5, 5.5)), "inside the hole");
        assert!(!square.contains((3.0, 3.0, 7.0, 7.0)), "around the hole");
        assert!(!square.contains((20.0, 20.0, 21.0, 21.0)), "outside");
    }

    #[test]
    fn a_broken_outline_is_an_error() {
        assert!(Boundary::parse("square\n1\n 0 0\n").is_err());
        assert!(Boundary::parse("square\n1\n 0 x\nEND\nEND\n").is_err());
    }
}
