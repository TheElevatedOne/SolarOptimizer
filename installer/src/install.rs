//! Puts SolarOptimizer into Solar Ash. The mod and its settings are inside this program.
#![windows_subsystem = "windows"]

use std::{fs, io, path::Path};

use shared::{DLL, SET_ASIDE, SETTINGS, VERSION, ask, folders, is_mod, tell, until_done};

const MOD: &[u8] = include_bytes!(env!("MOD_DLL"));
const DEFAULT_SETTINGS: &[u8] = include_bytes!("../../SolarOptimizer.toml");

fn someone_elses(dll: &Path) -> bool {
    dll.exists() && !is_mod(dll)
}

fn install(folder: &Path) -> io::Result<()> {
    let (dll, aside, new) = (folder.join(DLL), folder.join(SET_ASIDE), folder.join("dxgi.dll.new"));
    // Under another name first: the game must never find half a file.
    fs::write(&new, MOD)?;
    let other = someone_elses(&dll);
    let placed = if other { fs::rename(&dll, &aside) } else { Ok(()) }.and_then(|()| {
        fs::rename(&new, &dll).inspect_err(|_| {
            if other {
                let _ = fs::rename(&aside, &dll);
            }
        })
    });
    if placed.is_err() {
        let _ = fs::remove_file(&new);
    }
    placed?;
    // Settings from an earlier version stay as they are; the mod uses the defaults for what they don't mention.
    let settings = folder.join(SETTINGS);
    if settings.exists() { Ok(()) } else { fs::write(settings, DEFAULT_SETTINGS) }
}

fn main() {
    for folder in folders() {
        if !ask(&format!("Install SolarOptimizer {VERSION} for Solar Ash?\n\nIt goes into this folder:\n{}", folder.display())) {
            continue;
        }
        if someone_elses(&folder.join(DLL))
            && !ask(&format!(
                "Another mod in this folder is also called {DLL} (ReShade often is), and the game can only load one.\n\n\
                 Set the other one aside? The SolarOptimizer uninstaller puts it back."
            ))
        {
            continue;
        }
        if until_done("Installing", || install(&folder)) {
            tell(&format!(
                "SolarOptimizer is installed. Start Solar Ash as always.\n\n\
                 Settings: {SETTINGS}, in the folder\n{}\n\n\
                 To remove it again, run SolarOptimizer-Uninstall.exe.",
                folder.display()
            ));
        }
    }
}
