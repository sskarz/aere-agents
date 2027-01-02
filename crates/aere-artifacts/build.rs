//! Compresses `assets/mermaid.min.js` at build time so `aere-agentsd` embeds
//! ~0.93 MiB of gzipped bytes instead of 3.41 MiB raw JS.

use std::env;
use std::fs::File;
use std::io::{self, BufReader, BufWriter, Write};
use std::path::PathBuf;

use flate2::Compression;
use flate2::write::GzEncoder;

fn main() -> io::Result<()> {
    println!("cargo:rerun-if-changed=assets/mermaid.min.js");
    let manifest_dir = PathBuf::from(
        env::var_os("CARGO_MANIFEST_DIR")
            .ok_or_else(|| io::Error::other("missing CARGO_MANIFEST_DIR"))?,
    );
    let out_dir =
        PathBuf::from(env::var_os("OUT_DIR").ok_or_else(|| io::Error::other("missing OUT_DIR"))?);
    let mut input = BufReader::new(File::open(manifest_dir.join("assets/mermaid.min.js"))?);
    let output = BufWriter::new(File::create(out_dir.join("mermaid.min.js.gz"))?);
    let mut encoder = GzEncoder::new(output, Compression::best());
    io::copy(&mut input, &mut encoder)?;
    let mut output = encoder.finish()?;
    output.flush()
}
