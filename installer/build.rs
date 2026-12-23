//! Finds the mod's DLL for the installer to carry, and gives both programs what Windows shows about them.
use std::{env, fs, path::PathBuf, process::Command};

fn main() {
    let here = PathBuf::from(env::var_os("CARGO_MANIFEST_DIR").unwrap());
    let out = PathBuf::from(env::var_os("OUT_DIR").unwrap());
    let root = here.parent().unwrap();

    let dll = root.join("target/x86_64-pc-windows-gnu/release/SolarOptimizer.dll");
    assert!(dll.is_file(), "{} is missing: build the mod first (`make installer` does both)", dll.display());
    println!("cargo:rerun-if-changed={}", dll.display());
    println!("cargo:rustc-env=MOD_DLL={}", dll.display());

    // The version is the mod's.
    let package = root.join("Cargo.toml");
    println!("cargo:rerun-if-changed={}", package.display());
    let package = fs::read_to_string(package).unwrap();
    let version = package.lines().find_map(|l| l.strip_prefix("version = \"")?.strip_suffix('"')).expect("a version in Cargo.toml");
    println!("cargo:rustc-env=MOD_VERSION={version}");

    let manifest = here.join("program.manifest");
    println!("cargo:rerun-if-changed={}", manifest.display());
    println!("cargo:rerun-if-changed=build.rs");
    for (program, title) in [("SolarOptimizer-Install", "SolarOptimizer installer"), ("SolarOptimizer-Uninstall", "SolarOptimizer uninstaller")] {
        let (script, object) = (out.join(format!("{program}.rc")), out.join(format!("{program}.o")));
        let text = format!(
            r#"1 24 "{}"
1 VERSIONINFO
FILEVERSION {numbers},0
PRODUCTVERSION {numbers},0
FILEOS 0x40004
FILETYPE 1
BEGIN
  BLOCK "StringFileInfo"
  BEGIN
    BLOCK "040904B0"
    BEGIN
      VALUE "FileDescription", "{title}"
      VALUE "FileVersion", "{version}"
      VALUE "ProductName", "SolarOptimizer"
      VALUE "ProductVersion", "{version}"
    END
  END
  BLOCK "VarFileInfo"
  BEGIN
    VALUE "Translation", 0x0409, 0x04B0
  END
END
"#,
            manifest.display(),
            numbers = version.replace('.', ",")
        );
        fs::write(&script, text).unwrap();
        let made = Command::new("x86_64-w64-mingw32-windres").arg(&script).arg(&object).status().expect("windres, a part of mingw-w64, runs");
        assert!(made.success(), "windres failed on {}", script.display());
        println!("cargo:rustc-link-arg-bin={program}={}", object.display());
    }
}
