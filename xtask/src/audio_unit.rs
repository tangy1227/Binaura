//! Packs the Audio Unit, which nice-plug's bundler does not know. The library inside is the same one as in the
//! VST3; it exports a function for Audio Units as well (`src/audio_unit.rs`).

use std::fs;
use std::io;
use std::path::Path;
use std::process::Command;

/// What a session on the user's disk remembers the plugin by. Never change these.
const TYPE: &str = "aufx";
const SUBTYPE: &str = "Spat";
const MANUFACTURER: &str = "Gtas";

/// Makes `ase-project.component` next to the other bundles, from the library in `ase-project.vst3`.
pub fn bundle(bundled: &Path, version: &str) -> io::Result<()> {
    let library = bundled.join("ase-project.vst3/Contents/MacOS/ase-project");
    let component = bundled.join("ase-project.component");
    if component.exists() {
        fs::remove_dir_all(&component)?;
    }
    let contents = component.join("Contents");
    fs::create_dir_all(contents.join("MacOS"))?;
    fs::copy(library, contents.join("MacOS/ase-project"))?;
    fs::write(contents.join("PkgInfo"), "BNDL????")?;
    fs::write(contents.join("Info.plist"), info_plist(version))?;

    // Without at least this signature, Macs with Apple silicon refuse to load it.
    let signed = Command::new("codesign").args(["--force", "--sign", "-"]).arg(&component).status()?;
    if !signed.success() {
        return Err(io::Error::other("codesign failed for the Audio Unit"));
    }
    eprintln!("Created an Audio Unit bundle at '{}'", component.display());
    Ok(())
}

/// `0.3.0` as the number an Audio Unit wants: one byte each for the last two parts.
fn version_number(version: &str) -> u32 {
    version.split('.').take(3).fold(0, |n, part| (n << 8) | part.parse::<u32>().unwrap_or(0))
}

fn info_plist(version: &str) -> String {
    format!(
        r#"<?xml version="1.0" encoding="UTF-8"?>
<!DOCTYPE plist PUBLIC "-//Apple//DTD PLIST 1.0//EN" "http://www.apple.com/DTDs/PropertyList-1.0.dtd">
<plist version="1.0">
<dict>
  <key>CFBundleExecutable</key><string>ase-project</string>
  <key>CFBundleIdentifier</key><string>com.nice-plug.ase-project.audiounit</string>
  <key>CFBundleName</key><string>Spatializer</string>
  <key>CFBundleDisplayName</key><string>Spatializer</string>
  <key>CFBundlePackageType</key><string>BNDL</string>
  <key>CFBundleSignature</key><string>????</string>
  <key>CFBundleShortVersionString</key><string>{version}</string>
  <key>CFBundleVersion</key><string>{version}</string>
  <key>CFBundleSupportedPlatforms</key><array><string>MacOSX</string></array>
  <key>LSMinimumSystemVersion</key><string>11.0</string>
  <key>NSHighResolutionCapable</key><true/>
  <key>AudioComponents</key>
  <array>
    <dict>
      <key>name</key><string>Group 1: Spatializer</string>
      <key>description</key><string>Binaural spatializer</string>
      <key>factoryFunction</key><string>SpatializerAudioUnitFactory</string>
      <key>type</key><string>{TYPE}</string>
      <key>subtype</key><string>{SUBTYPE}</string>
      <key>manufacturer</key><string>{MANUFACTURER}</string>
      <key>version</key><integer>{}</integer>
      <key>sandboxSafe</key><true/>
      <key>tags</key><array><string>Effects</string></array>
    </dict>
  </array>
</dict>
</plist>
"#,
        version_number(version)
    )
}
