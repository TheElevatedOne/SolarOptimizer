//! What the installer and the uninstaller have in common: finding the game, the mod's files and the dialogs.
use std::{
    ffi::OsString,
    fs, io,
    os::windows::ffi::OsStringExt,
    path::{Path, PathBuf},
};

use windows::{
    Win32::{
        Foundation::ERROR_SUCCESS,
        System::{
            Com::{CLSCTX_INPROC_SERVER, COINIT_APARTMENTTHREADED, CoCreateInstance, CoInitializeEx, CoTaskMemFree},
            Registry::{HKEY, HKEY_CURRENT_USER, HKEY_LOCAL_MACHINE, RRF_RT_REG_SZ, RegGetValueW},
        },
        UI::{
            Shell::{FOS_FORCEFILESYSTEM, FOS_PICKFOLDERS, FileOpenDialog, IFileOpenDialog, SIGDN_FILESYSPATH},
            WindowsAndMessaging::{
                IDRETRY, IDYES, MB_ICONINFORMATION, MB_ICONQUESTION, MB_ICONWARNING, MB_OK, MB_RETRYCANCEL, MB_YESNO, MESSAGEBOX_RESULT,
                MESSAGEBOX_STYLE, MessageBoxW,
            },
        },
    },
    core::{HSTRING, PCWSTR, w},
};

/// The folder in the game's folder that its program is in, and the program.
const PROGRAMS: &str = r"Solar\Binaries\Win64";
const GAME: &str = "Solar-Win64-Shipping.exe";
const STEAM_APP: &str = "1867530";
const STEAM_NAME: &str = "Solar Ash";

pub const VERSION: &str = env!("MOD_VERSION");
/// The mod, under the name the game loads it by.
pub const DLL: &str = "dxgi.dll";
pub const SETTINGS: &str = "SolarOptimizer.toml";
/// Another mod's dxgi.dll (ReShade, for example) waits under this name until SolarOptimizer is removed.
pub const SET_ASIDE: &str = "dxgi.dll.before-SolarOptimizer";

/// Whether this file is SolarOptimizer, whatever its name.
pub fn is_mod(file: &Path) -> bool {
    const NAME: &[u8] = b"SolarOptimizer";
    fs::read(file).is_ok_and(|bytes| bytes.windows(NAME.len()).any(|part| part == NAME))
}

/// The folder with the game's program, if `path` is the game's folder, is inside it, or is the folder it's in.
fn programs(path: &Path) -> Option<PathBuf> {
    path.ancestors()
        .map(Path::to_path_buf)
        .chain([path.join(STEAM_NAME)])
        .map(|folder| folder.join(PROGRAMS))
        .find(|folder| folder.join(GAME).is_file())
}

/// The texts in quotes on a line, with `\\` read as `\`. Steam's files and the Epic launcher's both look like that.
fn quoted(line: &str) -> Vec<String> {
    let (mut texts, mut text) = (Vec::new(), None::<String>);
    let mut letters = line.chars();
    while let Some(letter) = letters.next() {
        match (letter, &mut text) {
            ('"', None) => text = Some(String::new()),
            ('"', Some(_)) => texts.extend(text.take()),
            ('\\', Some(text)) => text.extend(letters.next()),
            (letter, Some(text)) => text.push(letter),
            (_, None) => {}
        }
    }
    texts
}

/// The values of a key in such a file.
fn values(text: &str, key: &str) -> Vec<String> {
    text.lines()
        .filter_map(|line| {
            let mut texts = quoted(line).into_iter();
            texts.next().filter(|first| first == key).and_then(|_| texts.next())
        })
        .collect()
}

fn registry(root: HKEY, key: PCWSTR, value: PCWSTR) -> Option<PathBuf> {
    let mut buffer = [0u16; 1024];
    let mut bytes = size_of_val(&buffer) as u32;
    // SAFETY: the buffer is as long as it says; the text it gets ends with a zero.
    let result = unsafe { RegGetValueW(root, key, value, RRF_RT_REG_SZ, None, Some(buffer.as_mut_ptr().cast()), Some(&mut bytes)) };
    if result != ERROR_SUCCESS {
        return None;
    }
    let text = String::from_utf16_lossy(&buffer[..(bytes as usize / 2).min(buffer.len())]);
    // Steam writes this path with slashes.
    Some(PathBuf::from(text.trim_end_matches('\0').replace('/', "\\")))
}

/// Where the game is in each of Steam's libraries, if it's there.
fn steam() -> Vec<PathBuf> {
    let programs = [
        registry(HKEY_CURRENT_USER, w!(r"Software\Valve\Steam"), w!("SteamPath")),
        registry(HKEY_LOCAL_MACHINE, w!(r"SOFTWARE\WOW6432Node\Valve\Steam"), w!("InstallPath")),
    ];
    let mut libraries = Vec::new();
    for steam in programs.into_iter().flatten() {
        let list = fs::read_to_string(steam.join(r"steamapps\libraryfolders.vdf")).unwrap_or_default();
        libraries.push(steam);
        libraries.extend(values(&list, "path").into_iter().map(PathBuf::from));
    }
    let game = |library: PathBuf| {
        let apps = library.join("steamapps");
        let about = fs::read_to_string(apps.join(format!("appmanifest_{STEAM_APP}.acf"))).unwrap_or_default();
        let folder = values(&about, "installdir").into_iter().next().unwrap_or_else(|| STEAM_NAME.into());
        apps.join("common").join(folder)
    };
    libraries.into_iter().map(game).collect()
}

/// Where the Epic Games launcher has installed anything.
fn epic() -> Vec<PathBuf> {
    let Some(data) = std::env::var_os("ProgramData") else { return Vec::new() };
    let Ok(games) = fs::read_dir(Path::new(&data).join(r"Epic\EpicGamesLauncher\Data\Manifests")) else { return Vec::new() };
    let texts = games.flatten().filter_map(|game| fs::read_to_string(game.path()).ok());
    texts.flat_map(|text| values(&text, "InstallLocation")).map(PathBuf::from).collect()
}

fn find() -> Vec<PathBuf> {
    let (mut found, mut known) = (Vec::new(), Vec::new());
    for folder in steam().into_iter().chain(epic()).filter_map(|game| programs(&game)) {
        // The same folder can come up twice, spelled differently.
        let real = fs::canonicalize(&folder).unwrap_or_else(|_| folder.clone());
        if !known.contains(&real) {
            known.push(real);
            found.push(folder);
        }
    }
    found
}

/// The folders with the game's program: in the folder dropped onto this program, in Steam's and Epic's, or in the
/// one the person shows. Empty if they gave up.
pub fn folders() -> Vec<PathBuf> {
    if let Some(folder) = std::env::args_os().nth(1).and_then(|path| programs(Path::new(&path))) {
        return vec![folder];
    }
    let found = find();
    if !found.is_empty() {
        return found;
    }
    tell("Solar Ash wasn't found in your Steam and Epic Games folders.\n\nIn the next window, choose the folder it is installed in.");
    while let Ok(path) = pick() {
        if let Some(folder) = programs(&path) {
            return vec![folder];
        }
        if !again(&format!("Solar Ash isn't in this folder:\n{}\n\nChoose the one that Solar.exe is in.", path.display())) {
            break;
        }
    }
    Vec::new()
}

/// Windows' own dialog for choosing a folder. An error if it was closed.
fn pick() -> windows::core::Result<PathBuf> {
    // SAFETY: COM is started on this thread, and the name is freed after it was copied.
    unsafe {
        let _ = CoInitializeEx(None, COINIT_APARTMENTTHREADED);
        let dialog: IFileOpenDialog = CoCreateInstance(&FileOpenDialog, None, CLSCTX_INPROC_SERVER)?;
        dialog.SetOptions(dialog.GetOptions()? | FOS_PICKFOLDERS | FOS_FORCEFILESYSTEM)?;
        dialog.SetTitle(w!("Where is Solar Ash installed?"))?;
        dialog.Show(None)?;
        let name = dialog.GetResult()?.GetDisplayName(SIGDN_FILESYSPATH)?;
        let path = PathBuf::from(OsString::from_wide(name.as_wide()));
        CoTaskMemFree(Some(name.0 as *const _));
        Ok(path)
    }
}

fn message(text: &str, style: MESSAGEBOX_STYLE) -> MESSAGEBOX_RESULT {
    // SAFETY: both texts live until the box is closed.
    unsafe { MessageBoxW(None, &HSTRING::from(text), w!("SolarOptimizer"), style) }
}

pub fn tell(text: &str) {
    message(text, MB_OK | MB_ICONINFORMATION);
}

pub fn ask(text: &str) -> bool {
    message(text, MB_YESNO | MB_ICONQUESTION) == IDYES
}

/// Whether to try once more.
pub fn again(text: &str) -> bool {
    message(text, MB_RETRYCANCEL | MB_ICONWARNING) == IDRETRY
}

/// Does `work` until it succeeds or the person gives up. Returns whether it was done.
pub fn until_done(what: &str, work: impl Fn() -> io::Result<()>) -> bool {
    loop {
        let Err(problem) = work() else { return true };
        let text = format!(
            "{what} didn't work:\n{problem}\n\nIf Solar Ash is running, close it and try again. If it isn't, close this \
             program, right-click it and choose \"Run as administrator\"."
        );
        if !again(&text) {
            return false;
        }
    }
}
