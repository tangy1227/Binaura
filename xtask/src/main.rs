use std::path::PathBuf;

mod audio_unit;

fn main() -> nice_plug_xtask::Result<()> {
    nice_plug_xtask::main()?;

    // That was the VST3 and the CLAP, and it has left us in the workspace's folder. On a Mac there is one more.
    let args: Vec<String> = std::env::args().skip(1).collect();
    let bundled = args.first().is_some_and(|command| command.starts_with("bundle"));
    let for_a_mac = cfg!(target_os = "macos") && !args.iter().any(|a| a.contains("windows") || a.contains("linux"));
    if bundled && for_a_mac && args.iter().any(|a| a == "ase-project") {
        let target = std::env::var_os("CARGO_TARGET_DIR").map_or("target".into(), PathBuf::from);
        audio_unit::bundle(&target.join("bundled"), &plugin_version()?)?;
    }
    Ok(())
}

/// From the first `version = "..."` in the plugin's `Cargo.toml`.
fn plugin_version() -> std::io::Result<String> {
    let manifest = std::fs::read_to_string("Cargo.toml")?;
    let version = manifest.lines().find_map(|line| line.strip_prefix("version = \"")?.strip_suffix('"'));
    Ok(version.unwrap_or("0.0.0").to_owned())
}
