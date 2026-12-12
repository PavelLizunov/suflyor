use anyhow::{ensure, Context, Result};
use overlay_backend::semantic_engine::{gguf_patch::patch_systemone_metadata, models::LARGE_MODEL};
use std::path::PathBuf;

fn main() -> Result<()> {
    let mut args = std::env::args_os().skip(1);
    let source = PathBuf::from(
        args.next()
            .context("usage: prepare_t_decision <source.gguf> <output.gguf> [source-sha256]")?,
    );
    let output = PathBuf::from(args.next().context("missing output path")?);
    let expected = args.next().map(|sha| sha.to_string_lossy().into_owned());
    ensure!(args.next().is_none(), "unexpected arguments");
    println!(
        "{}",
        patch_systemone_metadata(
            &source,
            &output,
            expected.as_deref().unwrap_or(LARGE_MODEL.source_sha256)
        )?
    );
    Ok(())
}
