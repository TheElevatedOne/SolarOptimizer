//! Takes SolarOptimizer out of Solar Ash and puts back what was there before.
#![windows_subsystem = "windows"]

use std::{fs, io, path::Path};

use shared::{DLL, SET_ASIDE, SETTINGS, ask, folders, is_mod, tell, until_done};

fn has_mod(folder: &Path) -> bool {
    is_mod(&folder.join(DLL)) || folder.join(SETTINGS).exists()
}

fn remove(folder: &Path) -> io::Result<()> {
    let (dll, aside) = (folder.join(DLL), folder.join(SET_ASIDE));
    if is_mod(&dll) {
        fs::remove_file(&dll)?;
    }
    if aside.exists() && !dll.exists() {
        fs::rename(&aside, &dll)?;
    }
    // The settings, the log and the reports: everything the mod writes has a name like that.
    for file in fs::read_dir(folder)?.flatten() {
        if file.file_name().to_string_lossy().starts_with("SolarOptimizer.") && file.file_type()?.is_file() {
            fs::remove_file(file.path())?;
        }
    }
    Ok(())
}

fn main() {
    let (with, without): (Vec<_>, Vec<_>) = folders().into_iter().partition(|folder| has_mod(folder));
    if let (true, Some(folder)) = (with.is_empty(), without.first()) {
        tell(&format!("SolarOptimizer isn't installed in\n{}", folder.display()));
    }
    for folder in with {
        let question = format!("Remove SolarOptimizer from Solar Ash, with its settings?\n\nIt is in this folder:\n{}", folder.display());
        if ask(&question) && until_done("Removing", || remove(&folder)) {
            tell("SolarOptimizer is removed.");
        }
    }
}
