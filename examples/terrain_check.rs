//! Loads the terrain of every shipped level and prints its size and timing, or the error.
//! `cargo run --release --example terrain_check` (data path from `CNC_DATA`).

use std::path::PathBuf;
use std::time::Instant;

use rts_proto::fb::Archive;
use rts_proto::terrain;

fn main() -> anyhow::Result<()> {
    let data = std::env::var_os("CNC_DATA").map(PathBuf::from).expect("set CNC_DATA to the game's Data directory");
    let archive = Archive::open(&data)?;
    let mut trees: Vec<&String> = archive.res.iter().filter(|(_, e)| e.res_type == terrain::RES_STREAMING_TREE).map(|(n, _)| n).collect();
    trees.sort();
    for tree in trees {
        let t = Instant::now();
        match terrain::load_terrain(&archive, tree) {
            Ok((hf, surface, scatter)) => {
                let (lo, hi) = hf.heights.iter().fold((f32::MAX, f32::MIN), |(a, b), &h| (a.min(h), b.max(h)));
                // Mean weight per textured layer.
                let samples = surface.opacity[0].len() / 4;
                let layer_count = surface.layers.len().min(8);
                let mut sums = vec![0.0f64; layer_count];
                for i in 0..samples {
                    let opacity: Vec<f32> = (0..layer_count).map(|l| surface.opacity[l / 4][i * 4 + l % 4] as f32 / 255.0).collect();
                    for (sum, w) in sums.iter_mut().zip(rts_proto::terrain::cascade(&opacity)) {
                        *sum += w as f64;
                    }
                }
                let shares: Vec<String> = sums.iter().map(|s| format!("{:.2}", s / samples as f64)).collect();
                // Scattering layers: id and mean mask coverage.
                let masks: Vec<String> =
                    scatter.0.iter().map(|(l, m)| format!("{l}:{:.3}", m.iter().map(|&v| v as f64).sum::<f64>() / m.len() as f64 / 255.0)).collect();
                println!(
                    "ok   {tree}: {}² samples @ {:.2} m, heights {lo:.1}..{hi:.1}, {} layers [{}] {}, scatter [{}], {:?}",
                    hf.size,
                    hf.cell,
                    surface.layers.len(),
                    shares.join(" "),
                    if surface.painted { "painted" } else { "slope fallback" },
                    masks.join(" "),
                    t.elapsed()
                );
            }
            Err(e) => println!("FAIL {tree}: {e:#}"),
        }
    }
    Ok(())
}
