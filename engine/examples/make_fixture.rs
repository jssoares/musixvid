//! Regenerate the synthetic test bundle:
//! `cargo run --example make_fixture` -> tests/fixtures/synth.analysis/

fn main() -> anyhow::Result<()> {
    let dir = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures");
    musixvid_engine::fixture::write_fixture(&dir)?;
    println!("wrote {}", dir.join("synth.analysis").display());
    Ok(())
}
