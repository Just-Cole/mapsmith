//! Keeping up to date from the project's GitHub releases.
//!
//! Each release carries latest.json, naming its version and the SHA-256 of Mapsmith.exe.

use sha2::{Digest, Sha256};
use std::ffi::OsString;
use std::io::Read;
use std::path::{Path, PathBuf};
use std::time::Duration;
use std::{fs, io};

pub const VERSION: &str = match option_env!("MAPSMITH_VERSION") {
    Some(v) => v,
    None => env!("CARGO_PKG_VERSION"),
};
/// Only builds made for release update themselves, so a build of your own stays yours.
pub const IS_RELEASE: bool = option_env!("MAPSMITH_RELEASE").is_some();
const RELEASES: &str = "https://github.com/Just-Cole/mapsmith/releases";
const MAX_SIZE: u64 = 200 << 20;

pub struct Update {
    pub version: String,
    sha256: String,
}

fn parse(v: &str) -> Option<[u32; 3]> {
    let p: Vec<u32> = v.split('.').map(|n| n.parse().ok()).collect::<Option<_>>()?;
    p.try_into().ok()
}

fn get(url: &str, patience: Duration, limit: u64) -> Result<Vec<u8>, String> {
    let agent = ureq::AgentBuilder::new().timeout_connect(Duration::from_secs(4)).timeout(patience).user_agent("Mapsmith").build();
    let r = agent.get(url).call().map_err(|e| e.to_string())?;
    let mut b = Vec::new();
    r.into_reader().take(limit + 1).read_to_end(&mut b).map_err(|e| e.to_string())?;
    if b.len() as u64 > limit { Err("the download is too big".into()) } else { Ok(b) }
}

/// A newer release, if there is one.
pub fn check() -> Result<Option<Update>, String> {
    check_at(RELEASES, VERSION)
}

fn check_at(base: &str, mine: &str) -> Result<Option<Update>, String> {
    let b = get(&format!("{base}/latest/download/latest.json"), Duration::from_secs(6), 64 << 10)?;
    let j: serde_json::Value = serde_json::from_slice(&b).map_err(|e| e.to_string())?;
    let text = |k: &str| j[k].as_str().map(str::to_string).ok_or(format!("the release has no {k}"));
    let (version, sha256) = (text("version")?, text("sha256")?);
    // The version goes into an address, so it must be plain numbers.
    let theirs = parse(&version).ok_or("the release has a strange version number")?;
    Ok((Some(theirs) > parse(mine)).then_some(Update { version, sha256 }))
}

/// Download the update and put it in place of this program. Takes effect on the next start.
pub fn install(u: &Update) -> Result<PathBuf, String> {
    let me = std::env::current_exe().map_err(|e| e.to_string())?;
    install_at(RELEASES, u, &me)?;
    Ok(me)
}

fn install_at(base: &str, u: &Update, exe: &Path) -> Result<(), String> {
    let b = get(&format!("{base}/download/v{}/Mapsmith.exe", u.version), Duration::from_secs(300), MAX_SIZE)?;
    let sum: String = Sha256::digest(&b).iter().map(|x| format!("{x:02x}")).collect();
    if !sum.eq_ignore_ascii_case(&u.sha256) {
        return Err("the download was damaged, so nothing was changed".into());
    }
    swap(exe, &b).map_err(|e| format!("couldn't replace {}: {e}", exe.display()))
}

fn beside(exe: &Path, end: &str) -> PathBuf {
    let mut s: OsString = exe.into();
    s.push(end);
    s.into()
}

/// Windows won't overwrite a running program but will let it be renamed.
fn swap(exe: &Path, new: &[u8]) -> io::Result<()> {
    let (fresh, old) = (beside(exe, ".new"), beside(exe, ".old"));
    fs::write(&fresh, new)?;
    fs::set_permissions(&fresh, fs::metadata(exe)?.permissions())?;
    let _ = fs::remove_file(&old);
    fs::rename(exe, &old)?;
    if let Err(e) = fs::rename(&fresh, exe) {
        fs::rename(&old, exe)?;
        return Err(e);
    }
    Ok(())
}

/// Remove what the last update left behind.
pub fn tidy() {
    if let Ok(me) = std::env::current_exe() {
        let _ = fs::remove_file(beside(&me, ".old"));
    }
}

/// Offer an update at launch. Returns true when the new version has been started instead.
/// Being offline, or GitHub being down, is never a reason to bother anyone.
#[cfg(windows)]
pub fn offer() -> bool {
    use rfd::{MessageButtons, MessageDialog, MessageDialogResult, MessageLevel};
    let Ok(Some(u)) = check() else { return false };
    let yes = MessageDialog::new()
        .set_title("Mapsmith")
        .set_description(format!("Mapsmith {} is out. You have {VERSION}.\n\nUpdate now? It takes a few seconds and then opens again.", u.version))
        .set_buttons(MessageButtons::YesNo)
        .show();
    if yes != MessageDialogResult::Yes {
        return false;
    }
    match install(&u).and_then(|me| std::process::Command::new(me).args(std::env::args_os().skip(1)).spawn().map_err(|e| e.to_string())) {
        Ok(_) => true,
        Err(e) => {
            MessageDialog::new().set_title("Mapsmith").set_description(format!("The update didn't work: {e}\n\nYou can carry on with this version.")).set_level(MessageLevel::Warning).show();
            false
        }
    }
}
#[cfg(not(windows))]
pub fn offer() -> bool {
    false
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::{BufRead, BufReader, Write};

    /// A stand-in for GitHub that answers every request from this list of (path, body).
    fn serve(files: Vec<(&'static str, Vec<u8>)>) -> String {
        let l = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let base = format!("http://{}", l.local_addr().unwrap());
        std::thread::spawn(move || {
            for s in l.incoming() {
                let mut s = s.unwrap();
                let mut lines = BufReader::new(s.try_clone().unwrap()).lines();
                let first = lines.next().unwrap().unwrap();
                while lines.next().is_some_and(|l| !l.unwrap().is_empty()) {}
                let path = first.split(' ').nth(1).unwrap();
                match files.iter().find(|f| f.0 == path) {
                    Some((_, b)) => {
                        write!(s, "HTTP/1.1 200 OK\r\nContent-Length: {}\r\nConnection: close\r\n\r\n", b.len()).unwrap();
                        s.write_all(b).unwrap();
                    }
                    None => write!(s, "HTTP/1.1 404 Not Found\r\nContent-Length: 0\r\nConnection: close\r\n\r\n").unwrap(),
                }
            }
        });
        base
    }
    fn latest(version: &str, sum: &str) -> (&'static str, Vec<u8>) {
        ("/latest/download/latest.json", format!(r#"{{"version":"{version}","sha256":"{sum}"}}"#).into_bytes())
    }

    #[test]
    fn only_newer_versions_count() {
        let base = serve(vec![latest("0.10.0", "x")]);
        assert_eq!(check_at(&base, "0.9.9").unwrap().unwrap().version, "0.10.0");
        assert!(check_at(&base, "0.10.0").unwrap().is_none());
        assert!(check_at(&base, "1.0.0").unwrap().is_none());
        assert!(check_at(&serve(vec![latest("../evil", "x")]), "0.1.0").is_err());
        assert!(check_at(&serve(vec![]), "0.1.0").is_err());
    }

    /// Not a test of its own: something to be running while it's replaced.
    #[test]
    #[ignore]
    fn sleeper() {
        std::thread::sleep(Duration::from_secs(20));
    }

    #[test]
    fn replaces_a_running_program_but_not_with_a_damaged_download() {
        let dir = std::env::temp_dir().join(format!("mapsmith-test-{}", std::process::id()));
        fs::create_dir_all(&dir).unwrap();
        let exe = dir.join("Mapsmith.exe");
        fs::copy(std::env::current_exe().unwrap(), &exe).unwrap();
        let before = fs::read(&exe).unwrap();
        let mut running = std::process::Command::new(&exe).args(["--ignored", "--exact", "update::tests::sleeper"]).spawn().unwrap();
        std::thread::sleep(Duration::from_millis(500));
        assert!(running.try_wait().unwrap().is_none());

        let base = serve(vec![("/download/v9.0.0/Mapsmith.exe", b"new program".to_vec())]);
        let bad = Update { version: "9.0.0".into(), sha256: "00".repeat(32) };
        assert!(install_at(&base, &bad, &exe).is_err());
        assert!(fs::read(&exe).unwrap() == before, "a damaged download must change nothing");

        let sum = Sha256::digest(b"new program").iter().map(|x| format!("{x:02x}")).collect();
        install_at(&base, &Update { version: "9.0.0".into(), sha256: sum }, &exe).unwrap();
        assert_eq!(fs::read(&exe).unwrap(), b"new program");
        running.kill().unwrap();
        running.wait().unwrap();
        fs::remove_dir_all(&dir).unwrap();
    }
}
