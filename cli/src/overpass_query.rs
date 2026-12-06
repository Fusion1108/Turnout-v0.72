//! Prints the import's Overpass query for an area, for scripts (CI) that fetch
//! the same data as the app: `overpass_query <timeout> <south,west,north,east>`.

use anyhow::{bail, Context, Result};

fn main() -> Result<()> {
    let mut args = std::env::args().skip(1);
    let timeout: u32 = args.next().context("usage: overpass_query <timeout> <s,w,n,e>")?.parse()?;
    let bbox: Vec<f64> = args.next().context("missing bbox")?.split(',').map(str::parse).collect::<Result<_, _>>()?;
    let [s, w, n, e] = bbox[..] else { bail!("bbox needs four numbers: south,west,north,east") };
    println!("{}", turnout_core::import::overpass_query(timeout, (s, w, n, e)));
    Ok(())
}
