//! A fixed world grid of square-ish tiles for picking import areas. Every size
//! nests in the next (a 5 km tile is exactly four 2.5 km tiles), so tiles of
//! any size picked on different days share their edges.
//!
//! Rows are bands of equal latitude height. Inside each band of the largest
//! size, the column width is set by that band's middle latitude, so tiles are
//! about as wide as they are high on the ground and columns nest across sizes.

use crate::geo::EARTH_RADIUS;

/// Tile edges on the ground, kilometers, smallest first. Each is twice the one before.
pub const TILE_SIZES_KM: [f64; 5] = [2.5, 5.0, 10.0, 20.0, 40.0];
/// The size picked when the user has not chosen one.
pub const DEFAULT_SIZE: usize = 1;
/// Tiles stop short of the poles, where columns would grow without bound.
const MAX_LAT: f64 = 85.0;

/// One tile: its size (index into [`TILE_SIZES_KM`]), row and column.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct Tile {
    pub size: usize,
    pub row: i64,
    pub col: i64,
}

/// Ground kilometers per degree of latitude.
pub(crate) fn km_per_degree() -> f64 {
    EARTH_RADIUS * std::f64::consts::PI / 180.0 / 1000.0
}

/// Latitude height of a tile of this size, degrees.
fn lat_step(size: usize) -> f64 {
    TILE_SIZES_KM[size] / km_per_degree()
}

/// The largest-size band a row of this size lies in.
fn band_of(size: usize, row: i64) -> i64 {
    row.div_euclid(1 << (TILE_SIZES_KM.len() - 1 - size))
}

/// Longitude width of a tile of this size in the given largest-size band, degrees.
fn lon_step(size: usize, band: i64) -> f64 {
    let top = TILE_SIZES_KM.len() - 1;
    let middle = ((band as f64 + 0.5) * lat_step(top)).clamp(-MAX_LAT, MAX_LAT);
    lat_step(size) / middle.to_radians().cos()
}

impl Tile {
    /// The tile of this size containing a point.
    #[must_use]
    pub fn at(size: usize, lat: f64, lon: f64) -> Self {
        let row = (lat.clamp(-MAX_LAT, MAX_LAT) / lat_step(size)).floor() as i64;
        let col = (lon / lon_step(size, band_of(size, row))).floor() as i64;
        Self { size, row, col }
    }

    /// `(south, west, north, east)` in degrees.
    #[must_use]
    pub fn bounds(self) -> (f64, f64, f64, f64) {
        let (h, w) = (lat_step(self.size), lon_step(self.size, band_of(self.size, self.row)));
        (self.row as f64 * h, self.col as f64 * w, (self.row + 1) as f64 * h, (self.col + 1) as f64 * w)
    }
}

/// Bounds `(south, west, north, east)` of the smallest rectangle of tiles
/// holding both `a` and `b` (of the same size).
#[must_use]
pub fn span(a: Tile, b: Tile) -> (f64, f64, f64, f64) {
    let (sa, wa, na, ea) = a.bounds();
    let (sb, wb, nb, eb) = b.bounds();
    (sa.min(sb), wa.min(wb), na.max(nb), ea.max(eb))
}

/// The tiles of this size covering `(south, west, north, east)`, or `None`
/// when there would be more than `limit` of them.
#[must_use]
pub fn tiles_in(size: usize, (s, w, n, e): (f64, f64, f64, f64), limit: usize) -> Option<Vec<Tile>> {
    let (r0, r1) = (Tile::at(size, s, w).row, Tile::at(size, n, w).row);
    let mut out = Vec::new();
    for row in r0..=r1 {
        let mid = (row as f64 + 0.5) * lat_step(size);
        let (c0, c1) = (Tile::at(size, mid, w).col, Tile::at(size, mid, e).col);
        if out.len() as i64 + c1 - c0 + 1 > limit as i64 {
            return None;
        }
        out.extend((c0..=c1).map(|col| Tile { size, row, col }));
    }
    Some(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    const LAT: f64 = 50.0;
    const LON: f64 = 8.66;

    fn ground_km((s, w, n, e): (f64, f64, f64, f64)) -> (f64, f64) {
        let mid = f64::midpoint(s, n).to_radians().cos();
        ((e - w) * km_per_degree() * mid, (n - s) * km_per_degree())
    }

    #[test]
    fn tiles_are_about_their_size_on_the_ground() {
        for (size, km) in TILE_SIZES_KM.iter().enumerate() {
            let (width, height) = ground_km(Tile::at(size, LAT, LON).bounds());
            assert!((height - km).abs() < 1e-9, "height {height} for {km} km");
            assert!((width / km - 1.0).abs() < 0.01, "width {width} for {km} km");
        }
    }

    #[test]
    fn each_size_splits_into_four_of_the_next_smaller() {
        for size in 1..TILE_SIZES_KM.len() {
            let big = Tile::at(size, LAT, LON).bounds();
            let (s, w, n, e) = big;
            let quarters = [(s, w), (s, e), (n, w), (n, e)].map(|(lat, lon)| {
                let inward = (f64::midpoint(s, n) - lat) * 0.01;
                let inward_lon = (f64::midpoint(w, e) - lon) * 0.01;
                Tile::at(size - 1, lat + inward, lon + inward_lon).bounds()
            });
            let (ss, ww, nn, ee) = quarters.iter().fold((f64::MAX, f64::MAX, f64::MIN, f64::MIN), |a, q| {
                (a.0.min(q.0), a.1.min(q.1), a.2.max(q.2), a.3.max(q.3))
            });
            for (got, want) in [(ss, s), (ww, w), (nn, n), (ee, e)] {
                assert!((got - want).abs() < 1e-9, "size {size}: quarters span {got}, tile edge {want}");
            }
        }
    }

    #[test]
    fn a_point_lies_in_its_tile_and_spans_cover_both_tiles() {
        let a = Tile::at(1, LAT, LON);
        let (s, w, n, e) = a.bounds();
        assert!((s..n).contains(&LAT) && (w..e).contains(&LON));
        let b = Tile::at(1, LAT - 0.1, LON + 0.2);
        let (ss, ww, nn, ee) = span(a, b);
        assert!(ss <= b.bounds().0 && ww <= w && nn >= n && ee >= b.bounds().3);
    }

    #[test]
    fn too_many_tiles_are_refused() {
        let view = (49.0, 7.0, 51.0, 10.0);
        assert!(tiles_in(0, view, 500).is_none());
        let tiles = tiles_in(4, view, 500).expect("few 40 km tiles");
        assert!(tiles.len() > 10 && tiles.len() < 100);
    }
}
