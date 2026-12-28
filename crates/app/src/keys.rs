//! Get the archive keys from the player's own files, and remember them on this PC.

use mapsmith_core::{crypto::Keys, Error};
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::Arc;

const NEED_CODEWALKER: &str = "This version of GTA5.exe keeps only part of its archive keys where they can be read. \
The rest can come from your copy of CodeWalker. Choose CodeWalker.Core.dll in your CodeWalker folder. You only need to do this once.";

fn saved() -> Option<PathBuf> {
    let base = std::env::var_os("LOCALAPPDATA").map(PathBuf::from).or_else(|| Some(PathBuf::from(std::env::var_os("HOME")?).join(".local/share")))?;
    Some(base.join("Mapsmith").join("keys.bin"))
}

/// The game's program in this folder, whatever case its name is in.
fn program(folder: &Path, name: &str) -> Option<PathBuf> {
    fs::read_dir(folder).ok()?.flatten().find(|e| e.file_name().eq_ignore_ascii_case(name)).map(|e| e.path())
}

/// None when the folder isn't a game folder and so needs no keys.
pub fn get(folder: &Path, codewalker: Option<&Path>, say: impl Fn(&str)) -> Result<Option<Arc<Keys>>, String> {
    let Some(exe) = program(folder, "GTA5.exe") else {
        if program(folder, "GTA5_Enhanced.exe").is_some() {
            return Err("This is GTA V Enhanced. Mapsmith only reads GTA V Legacy for now.".into());
        }
        return Ok(None);
    };
    let file = saved();
    if let Some(k) = file.as_ref().and_then(|f| fs::read(f).ok()).and_then(|b| Keys::from_bytes(&b).ok()) {
        return Ok(Some(Arc::new(k)));
    }
    say("Finding archive keys, first time only");
    let exe = fs::read(&exe).map_err(|e| format!("{}: {e}", exe.display()))?;
    let beside = std::env::current_exe().ok().and_then(|p| Some(p.parent()?.join("CodeWalker.Core.dll")));
    let dll = codewalker.map(Path::to_path_buf).or(beside.filter(|p| p.is_file()));
    let read = |p: PathBuf| fs::read(&p).map_err(|e| format!("{}: {e}", p.display()));
    let keys = match Keys::find(&exe, dll.map(read).transpose()?.as_deref()) {
        Err(Error::Unsupported(_)) => match ask() {
            Some(p) => Keys::find(&exe, Some(&read(p)?)),
            None => return Err(format!("{NEED_CODEWALKER}\n\nOr start with: mapsmith-app FOLDER --codewalker PATH\\CodeWalker.Core.dll")),
        },
        k => k,
    }
    .map_err(|e| e.to_string())?;
    // Failing to save only means searching again next time.
    if let Some(f) = file {
        let _ = fs::create_dir_all(f.parent().unwrap()).and_then(|_| fs::write(&f, keys.to_bytes()));
    }
    Ok(Some(Arc::new(keys)))
}

#[cfg(windows)]
fn ask() -> Option<PathBuf> {
    rfd::MessageDialog::new().set_title("Mapsmith").set_description(NEED_CODEWALKER).show();
    rfd::FileDialog::new().set_title("Choose CodeWalker.Core.dll").add_filter("CodeWalker.Core.dll", &["dll"]).pick_file()
}
#[cfg(not(windows))]
fn ask() -> Option<PathBuf> {
    None
}
