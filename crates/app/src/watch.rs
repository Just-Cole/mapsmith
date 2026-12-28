//! Notices when files in the folders on top change, so a fresh export shows up by itself.

use mapsmith_core::gamedir::{key_of, GameDir, Kind};
use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::{Duration, SystemTime};

pub type Seen = HashMap<PathBuf, (u64, Option<SystemTime>)>;
pub type Keys = HashSet<(Kind, u32)>;

#[derive(Default, Clone)]
pub struct Watch(Arc<Mutex<Vec<PathBuf>>>);

/// Everything a folder holds, archives included.
pub fn keys(folder: &Path) -> Keys {
    GameDir::scan(folder, None, |_| {}).map(|d| d.keys().collect()).unwrap_or_default()
}

/// Every file that matters, with its size and time.
pub fn look(folders: &[PathBuf]) -> Seen {
    let mut out = Seen::new();
    let mut stack = folders.to_vec();
    while let Some(d) = stack.pop() {
        for e in std::fs::read_dir(d).into_iter().flatten().flatten() {
            let Ok(m) = e.metadata() else { continue };
            if m.is_dir() {
                stack.push(e.path());
            } else if key_of(&e.path()).is_some() || e.path().extension().is_some_and(|x| x.eq_ignore_ascii_case("rpf")) {
                out.insert(e.path(), (m.len(), m.modified().ok()));
            }
        }
    }
    out
}

/// What differs between two looks.
pub fn compare(a: &Seen, b: &Seen) -> HashSet<PathBuf> {
    let gone = a.keys().filter(|p| !b.contains_key(*p));
    let new = b.iter().filter(|(p, s)| a.get(*p) != Some(s)).map(|x| x.0);
    gone.chain(new).cloned().collect()
}

/// The assets that changed files hold.
pub fn affected(changed: &HashSet<PathBuf>, folders: &[PathBuf]) -> Keys {
    let mut k: Keys = changed.iter().filter_map(|p| key_of(p)).collect();
    // Something in an archive changed, and there's no telling what.
    if changed.iter().any(|p| key_of(p).is_none()) {
        folders.iter().for_each(|w| k.extend(keys(w)));
    }
    k
}

impl Watch {
    pub fn set(&self, folders: Vec<PathBuf>) {
        *self.0.lock().unwrap() = folders;
    }

    /// Look every second. `tell` gets what changed once a second has passed with nothing
    /// more changing, because exporters write a file a bit at a time. It returns false to stop.
    pub fn start(&self, tell: impl Fn(Keys) -> bool + Send + 'static) {
        let folders = self.0.clone();
        std::thread::spawn(move || {
            let (mut watched, mut last, mut changed) = (vec![], Seen::new(), HashSet::new());
            loop {
                std::thread::sleep(Duration::from_secs(1));
                let now = folders.lock().unwrap().clone();
                let seen = look(&now);
                if now != watched {
                    (watched, last) = (now, seen);
                    changed.clear();
                    continue;
                }
                let more = compare(&last, &seen);
                last = seen;
                if !more.is_empty() {
                    changed.extend(more);
                } else if !changed.is_empty() {
                    let k = affected(&changed, &watched);
                    changed.clear();
                    if !tell(k) {
                        return;
                    }
                }
            }
        });
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use mapsmith_core::hash::name_hash;

    #[test]
    fn tells_what_changed_once_it_settles() {
        let dir = std::env::temp_dir().join(format!("mapsmith-watch-{}", std::process::id()));
        std::fs::create_dir_all(dir.join("stream")).unwrap();
        std::fs::write(dir.join("stream/a.ydr"), "1").unwrap();
        std::fs::write(dir.join("stream/b.ydr"), "1").unwrap();
        let (tx, rx) = std::sync::mpsc::channel();
        let w = Watch::default();
        w.set(vec![dir.clone()]);
        w.start(move |k| tx.send(k).is_ok());
        std::thread::sleep(Duration::from_millis(1500));
        std::fs::write(dir.join("stream/a.ydr"), "longer").unwrap();
        std::fs::write(dir.join("stream/notes.txt"), "ignored").unwrap();
        let k = rx.recv_timeout(Duration::from_secs(6)).unwrap();
        assert_eq!(k, HashSet::from([(Kind::Ydr, name_hash("a"))]));
        assert!(rx.recv_timeout(Duration::from_millis(2500)).is_err());
        std::fs::remove_dir_all(&dir).unwrap();
    }
}
