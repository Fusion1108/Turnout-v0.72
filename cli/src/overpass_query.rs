//! Prints the import's Overpass query for an area, for scripts (CI) that fetch
//! the same data as the app: `overpass_query <timeout> <south,west,north,east>`.
//! With `parts` in place of the timeout, prints the parts the app fetches a
//! big area in, one `south,west,north,east` per line; with `extended <timeout>`,
//! the query with station reinforcement's extra data.

use anyhow::{bail, Context, Result};
use turnout_core::import::{overpass_query, overpass_query_extended, parts};

const USAGE: &str = "usage: overpass_query <timeout | parts | extended <timeout>> <s,w,n,e>";

fn main() -> Result<()> {
    let mut args = std::env::args().skip(1);
    let mut mode = args.next().context(USAGE)?;
    let extended = mode == "extended";
    if extended {
        mode = args.next().context(USAGE)?;
    }
    let bbox: Vec<f64> = args.next().context(USAGE)?.split(',').map(str::parse).collect::<Result<_, _>>()?;
    let [s, w, n, e] = bbox[..] else { bail!("bbox needs four numbers: south,west,north,east") };
    if mode == "parts" {
        let lines: Vec<String> = parts((s, w, n, e)).iter().map(|(s, w, n, e)| format!("{s},{w},{n},{e}")).collect();
        println!("{}", lines.join("\n"));
    } else if extended {
        println!("{}", overpass_query_extended(mode.parse().context(USAGE)?, (s, w, n, e)));
    } else {
        println!("{}", overpass_query(mode.parse().context(USAGE)?, (s, w, n, e)));
    }
    Ok(())
}
