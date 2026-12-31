// This Source Code Form is subject to the terms of the Mozilla Public
// License, v. 2.0. If a copy of the MPL was not distributed with this
// file, You can obtain one at https://mozilla.org/MPL/2.0/.

//! The list of photos: scanning folders, remembering results, watching for changes.

use crate::meta;
use crossbeam_channel::{Receiver, RecvTimeoutError, Sender, unbounded};
use notify::Watcher;
use serde::{Deserialize, Serialize};
use std::collections::HashMap;
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant, UNIX_EPOCH};

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Photo {
    pub path: PathBuf,
    pub size: u64,
    pub mtime: i64,
    pub taken: i64,
    pub guessed: bool,
    pub w: u32,
    pub h: u32,
    /// Only a cloud placeholder; reading it would download it.
    #[serde(default)]
    pub cloud: bool,
    /// Latitude and longitude, if the camera noted them
    #[serde(default)]
    pub gps: Option<(f64, f64)>,
    /// Size of the video in a motion photo, otherwise 0
    #[serde(default)]
    pub video: u64,
    /// Which facts were read; older entries are read again.
    #[serde(default)]
    pub facts: u8,
}

const FACTS: u8 = 2;

impl Photo {
    /// Identifies this exact version of the file.
    pub fn key(&self) -> u64 {
        let mut h = 0xcbf29ce484222325u64;
        let nums = [self.size.to_le_bytes(), self.mtime.to_le_bytes()];
        for b in self
            .path
            .to_string_lossy()
            .bytes()
            .chain(nums.into_iter().flatten())
        {
            h = (h ^ b as u64).wrapping_mul(0x100000001b3);
        }
        h
    }

    pub fn aspect(&self) -> f32 {
        self.w as f32 / self.h as f32
    }

    pub fn name(&self) -> String {
        self.path
            .file_name()
            .map(|n| n.to_string_lossy().into_owned())
            .unwrap_or_default()
    }
}

pub type List = Arc<Vec<Arc<Photo>>>;

pub struct Dirs {
    pub config: PathBuf,
    pub cache: PathBuf,
}

impl Dirs {
    pub fn find() -> Self {
        let var = |n: &str| std::env::var_os(n).map(PathBuf::from);
        let home = || var("HOME").unwrap_or_else(std::env::temp_dir);
        let (config, cache) = if let Some(base) = var("FOTOKISTE_HOME") {
            (base.clone(), base.join("cache"))
        } else if cfg!(windows) {
            let roam = var("APPDATA").unwrap_or_else(std::env::temp_dir);
            let local = var("LOCALAPPDATA").unwrap_or_else(|| roam.clone());
            (roam.join("Fotokiste"), local.join("Fotokiste"))
        } else if cfg!(target_os = "macos") {
            let lib = home().join("Library");
            (
                lib.join("Application Support/Fotokiste"),
                lib.join("Caches/Fotokiste"),
            )
        } else {
            (
                home().join(".config/fotokiste"),
                home().join(".cache/fotokiste"),
            )
        };
        let _ = fs::create_dir_all(&config);
        let _ = fs::create_dir_all(&cache);
        Self { config, cache }
    }
}

#[derive(Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct Config {
    pub folders: Vec<PathBuf>,
    pub row_height: f32,
    /// "system", "light" or "dark"
    pub theme: String,
    /// Small map in the large view
    pub small_map: bool,
    /// The side bar with the folders is folded away
    pub side_hidden: bool,
    /// Address of the map server
    pub map_url: String,
}

impl Default for Config {
    fn default() -> Self {
        Self {
            folders: vec![],
            row_height: 190.0,
            theme: "system".into(),
            small_map: false,
            side_hidden: false,
            map_url: crate::map::OSM.into(),
        }
    }
}

impl Config {
    pub fn load(d: &Dirs) -> Self {
        fs::read(d.config.join("settings.json"))
            .ok()
            .and_then(|b| serde_json::from_slice(&b).ok())
            .unwrap_or_default()
    }

    pub fn save(&self, d: &Dirs) {
        if let Ok(b) = serde_json::to_vec_pretty(self) {
            write_swap(&d.config.join("settings.json"), &b);
        }
    }
}

pub fn write_swap(path: &Path, data: &[u8]) {
    let tmp = path.with_extension("tmp");
    if fs::write(&tmp, data).is_ok() {
        let _ = fs::rename(&tmp, path);
    }
}

pub enum Cmd {
    Folders(Vec<PathBuf>),
    Rescan,
    /// Look at just these files again (after rotating or deleting).
    Touched(Vec<PathBuf>),
}

pub struct Library {
    pub tx: Sender<Cmd>,
    list: Arc<Mutex<List>>,
    pub version: Arc<AtomicUsize>,
    pub busy: Arc<AtomicBool>,
}

impl Library {
    pub fn start(dirs: &Dirs, folders: Vec<PathBuf>, wake: impl Fn() + Send + 'static) -> Self {
        let (tx, rx) = unbounded();
        let lib = Self {
            tx: tx.clone(),
            list: Default::default(),
            version: Default::default(),
            busy: Arc::new(AtomicBool::new(!folders.is_empty())),
        };
        let worker = Worker {
            index: dirs.cache.join("index.json"),
            known: HashMap::new(),
            folders,
            list: lib.list.clone(),
            version: lib.version.clone(),
            busy: lib.busy.clone(),
            wake: Box::new(wake),
        };
        std::thread::spawn(move || worker.run(rx, tx));
        lib
    }

    pub fn list(&self) -> List {
        self.list.lock().unwrap().clone()
    }
}

struct Worker {
    index: PathBuf,
    known: HashMap<PathBuf, Arc<Photo>>,
    folders: Vec<PathBuf>,
    list: Arc<Mutex<List>>,
    version: Arc<AtomicUsize>,
    busy: Arc<AtomicBool>,
    wake: Box<dyn Fn() + Send>,
}

const QUIET: Duration = Duration::from_millis(700);
const LONGEST_WAIT: Duration = Duration::from_secs(4);
/// Safety net for drives that do not report changes (network shares).
const EVERY: Duration = Duration::from_secs(180);

impl Worker {
    fn run(mut self, rx: Receiver<Cmd>, tx: Sender<Cmd>) {
        // Last session's list first: the window fills at once.
        if let Some(old) = fs::read(&self.index)
            .ok()
            .and_then(|b| serde_json::from_slice::<Vec<Photo>>(&b).ok())
        {
            for p in old {
                if self.folders.iter().any(|f| p.path.starts_with(f)) {
                    self.known.insert(p.path.clone(), Arc::new(p));
                }
            }
            self.publish();
        }
        let mut watcher = self.watch(&tx);
        self.scan();
        loop {
            let mut touched = vec![];
            let mut full = false;
            let mut handle = |s: &mut Self, c: Cmd| match c {
                Cmd::Folders(f) => {
                    s.folders = f;
                    full = true;
                    true
                }
                Cmd::Rescan => {
                    full = true;
                    false
                }
                Cmd::Touched(p) => {
                    touched.extend(p);
                    true
                }
            };
            match rx.recv_timeout(EVERY) {
                Ok(c) => {
                    let folders_before = self.folders.clone();
                    let mut now = handle(&mut self, c);
                    let start = Instant::now();
                    while !now && start.elapsed() < LONGEST_WAIT {
                        match rx.recv_timeout(QUIET) {
                            Ok(c) => now = handle(&mut self, c),
                            Err(_) => break,
                        }
                    }
                    if self.folders != folders_before {
                        watcher = self.watch(&tx);
                    }
                }
                Err(RecvTimeoutError::Timeout) => {
                    full = true;
                    // Folders that were missing before may be back.
                    if watcher.is_none() {
                        watcher = self.watch(&tx);
                    }
                }
                Err(RecvTimeoutError::Disconnected) => return,
            }
            if !touched.is_empty() {
                self.touch(&touched);
            }
            if full {
                self.scan();
            }
        }
    }

    fn watch(&self, tx: &Sender<Cmd>) -> Option<notify::RecommendedWatcher> {
        let tx = tx.clone();
        let mut w = notify::recommended_watcher(move |e: notify::Result<notify::Event>| {
            // Our own reading must not trigger another scan.
            if !matches!(e, Ok(ref e) if e.kind.is_access()) {
                let _ = tx.send(Cmd::Rescan);
            }
        })
        .ok()?;
        let mut all = true;
        for f in &self.folders {
            all &= w.watch(f, notify::RecursiveMode::Recursive).is_ok();
        }
        all.then_some(w)
    }

    fn touch(&mut self, paths: &[PathBuf]) {
        for p in paths {
            let old = self.known.remove(p);
            if let Some(s) = stat(p) {
                self.known
                    .insert(p.clone(), Arc::new(examine(p, s, old.as_deref())));
            }
        }
        self.publish();
        self.save();
    }

    fn scan(&mut self) {
        self.busy.store(true, Ordering::Relaxed);
        (self.wake)();
        let mut next: HashMap<PathBuf, Arc<Photo>> = HashMap::with_capacity(self.known.len());
        let mut fresh = vec![];
        for root in &self.folders {
            if !root.is_dir() {
                // Unplugged drive: keep what we know instead of forgetting it.
                for (p, ph) in self.known.iter().filter(|(p, _)| p.starts_with(root)) {
                    next.insert(p.clone(), ph.clone());
                }
                continue;
            }
            for e in walk(root) {
                let e = match e {
                    Ok(e) => e,
                    Err(err) => {
                        // Unreadable subfolder: keep its known photos.
                        if let Some(dir) = err.path() {
                            for (p, ph) in self.known.iter().filter(|(p, _)| p.starts_with(dir)) {
                                if err.io_error().map(|e| e.kind())
                                    != Some(std::io::ErrorKind::NotFound)
                                {
                                    next.insert(p.clone(), ph.clone());
                                }
                            }
                        }
                        continue;
                    }
                };
                if !e.file_type().is_file() || !meta::is_photo(e.path()) {
                    continue;
                }
                let Some(s) = stat(e.path()) else {
                    continue;
                };
                let path = e.into_path();
                if next.contains_key(&path) {
                    continue; // overlapping folders
                }
                match self.known.get(&path) {
                    Some(k) if (k.size, k.mtime, k.cloud) == s && k.facts == FACTS => {
                        next.insert(path, k.clone());
                    }
                    old => fresh.push((path.clone(), s, old.cloned())),
                }
            }
        }
        let changed = !fresh.is_empty() || next.len() != self.known.len();
        self.known = next;
        if changed {
            self.publish();
            self.examine_all(fresh);
            self.publish();
            self.save();
        }
        self.busy.store(false, Ordering::Relaxed);
        (self.wake)();
    }

    #[allow(clippy::type_complexity)]
    fn examine_all(&mut self, mut fresh: Vec<(PathBuf, Stat, Option<Arc<Photo>>)>) {
        // Newest files first: they are what people look for.
        fresh.sort_by_key(|f| std::cmp::Reverse(f.1.1));
        let threads = std::thread::available_parallelism().map_or(4, |n| n.get().min(8));
        let next = AtomicUsize::new(0);
        let (tx, rx) = unbounded();
        std::thread::scope(|sc| {
            for _ in 0..threads {
                let (tx, next, fresh) = (tx.clone(), &next, &fresh);
                sc.spawn(move || {
                    while let Some((p, s, old)) = fresh.get(next.fetch_add(1, Ordering::Relaxed)) {
                        let _ = tx.send(examine(p, *s, old.as_deref()));
                    }
                });
            }
            drop(tx);
            let mut shown = Instant::now();
            for p in rx {
                self.known.insert(p.path.clone(), Arc::new(p));
                if shown.elapsed() > Duration::from_millis(600) {
                    self.publish();
                    shown = Instant::now();
                }
            }
        });
    }

    fn publish(&self) {
        let mut v: Vec<_> = self.known.values().cloned().collect();
        v.sort_by(|a, b| b.taken.cmp(&a.taken).then_with(|| b.path.cmp(&a.path)));
        *self.list.lock().unwrap() = Arc::new(v);
        self.version.fetch_add(1, Ordering::Release);
        (self.wake)();
    }

    fn save(&self) {
        let v: Vec<&Photo> = self.known.values().map(|p| &**p).collect();
        if let Ok(b) = serde_json::to_vec(&v) {
            write_swap(&self.index, &b);
        }
    }
}

fn walk(root: &Path) -> impl Iterator<Item = Result<walkdir::DirEntry, walkdir::Error>> {
    walkdir::WalkDir::new(root).into_iter().filter_entry(|e| {
        e.depth() == 0
            || !{
                let n = e.file_name().to_string_lossy();
                n.starts_with('.') || n.starts_with('~') || n == "@eaDir" || n == "$RECYCLE.BIN"
            }
    })
}

/// All visible files below a folder
pub fn files(root: &Path) -> impl Iterator<Item = PathBuf> {
    walk(root)
        .flatten()
        .filter(|e| e.file_type().is_file())
        .map(|e| e.into_path())
}

/// size, modified (ms), cloud placeholder
pub type Stat = (u64, i64, bool);

pub fn stat(p: &Path) -> Option<Stat> {
    fs::metadata(p).ok().map(|m| facts_of(&m))
}

fn facts_of(m: &fs::Metadata) -> Stat {
    let mtime = m
        .modified()
        .ok()
        .and_then(|t| t.duration_since(UNIX_EPOCH).ok())
        .map_or(0, |d| d.as_millis() as i64);
    (m.len(), mtime, is_placeholder(m))
}

#[cfg(windows)]
fn is_placeholder(m: &fs::Metadata) -> bool {
    use std::os::windows::fs::MetadataExt;
    // OFFLINE | RECALL_ON_OPEN | RECALL_ON_DATA_ACCESS
    m.file_attributes() & (0x1000 | 0x40000 | 0x400000) != 0
}

#[cfg(target_os = "macos")]
fn is_placeholder(m: &fs::Metadata) -> bool {
    use std::os::macos::fs::MetadataExt;
    m.st_flags() & 0x4000_0000 != 0 // SF_DATALESS
}

#[cfg(not(any(windows, target_os = "macos")))]
fn is_placeholder(_: &fs::Metadata) -> bool {
    false
}

pub fn examine(path: &Path, (size, mtime, cloud): Stat, old: Option<&Photo>) -> Photo {
    let f = if cloud {
        meta::facts_from_name(path, mtime)
    } else {
        meta::read_facts(path, mtime)
    };
    Photo {
        path: path.to_owned(),
        size,
        mtime,
        // Rotating changes the file time; the photo must not jump to today.
        taken: match old {
            Some(o) if f.guessed => o.taken,
            _ => f.taken,
        },
        guessed: f.guessed,
        w: f.w,
        h: f.h,
        cloud,
        gps: f.gps,
        video: f.video,
        facts: FACTS,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn wait(lib: &Library, what: &str, ok: impl Fn(&List) -> bool) {
        let t = Instant::now();
        while !ok(&lib.list()) {
            assert!(t.elapsed() < Duration::from_secs(15), "timeout: {what}");
            std::thread::sleep(Duration::from_millis(30));
        }
    }

    fn shot(p: &Path) {
        image::RgbImage::new(40, 20).save(p).unwrap();
    }

    #[test]
    fn follows_the_folder() {
        let home = tempfile::tempdir().unwrap();
        let dirs = Dirs {
            config: home.path().into(),
            cache: home.path().into(),
        };
        let photos = tempfile::tempdir().unwrap();
        let root = photos.path().canonicalize().unwrap();
        fs::create_dir(root.join("sub")).unwrap();
        shot(&root.join("a.jpg"));
        shot(&root.join("sub/IMG_20200102_030405.jpg"));
        shot(&root.join(".hidden.jpg"));
        fs::write(root.join("notes.txt"), "x").unwrap();

        // Overlapping folders must not show photos twice.
        let lib = Library::start(&dirs, vec![root.clone(), root.join("sub")], || ());
        wait(&lib, "first scan", |l| l.len() == 2);
        shot(&root.join("sub/new.png"));
        wait(&lib, "new file", |l| l.len() == 3);
        fs::rename(root.join("a.jpg"), root.join("b.jpg")).unwrap();
        wait(&lib, "rename", |l| {
            l.len() == 3 && l.iter().any(|p| p.path.ends_with("b.jpg"))
        });
        fs::remove_file(root.join("b.jpg")).unwrap();
        wait(&lib, "removal", |l| l.len() == 2);

        let p = root.join("sub/new.png");
        let taken = |l: &List| l.iter().find(|x| x.path == p).map(|x| (x.taken, x.w));
        let before = taken(&lib.list()).unwrap();
        std::thread::sleep(Duration::from_millis(1100));
        meta::rotate(&p, true).unwrap();
        lib.tx.send(Cmd::Touched(vec![p.clone()])).unwrap();
        wait(&lib, "rotated", |l| taken(l) == Some((before.0, 20)));

        lib.tx.send(Cmd::Folders(vec![])).unwrap();
        wait(&lib, "folders removed", |l| l.is_empty());
        assert!(root.join("sub/new.png").exists());
    }
}
