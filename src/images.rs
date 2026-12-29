// This Source Code Form is subject to the terms of the Mozilla Public
// License, v. 2.0. If a copy of the MPL was not distributed with this
// file, You can obtain one at https://mozilla.org/MPL/2.0/.

//! Loads pictures in the background, most urgent first, and keeps small
//! versions on disk so that every later start is instant.

use crate::library::Photo;
use crate::meta;
use crossbeam_channel::{Receiver, Sender, unbounded};
use eframe::egui::{ColorImage, Context, TextureHandle, TextureOptions};
use image::RgbImage;
use std::collections::{HashMap, HashSet};
use std::fs;
use std::panic::AssertUnwindSafe;
use std::path::PathBuf;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Condvar, Mutex};

const THUMB_H: u32 = 360;
const THUMB_W_MAX: u32 = 1080;

#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug)]
pub enum Kind {
    /// Grid, small rows
    Small,
    /// Grid, large rows
    Thumb,
    /// Large view, long side at most this many pixels
    Fit(u32),
    /// Large view zoomed in
    Full,
}

type Slot = (u64, Kind);

struct Done {
    slot: Slot,
    tex: Option<TextureHandle>,
}

struct Queue {
    wanted: Vec<(Arc<Photo>, Kind)>,
    running: HashSet<Slot>,
    /// Photos whose small version should be prepared while idle.
    backlog: Vec<Arc<Photo>>,
}

struct Shared {
    queue: Mutex<Queue>,
    bell: Condvar,
    dir: PathBuf,
    ctx: Context,
    max_side: AtomicUsize,
}

struct Entry {
    tex: Option<TextureHandle>,
    bytes: usize,
    used: u64,
}

pub struct Images {
    shared: Arc<Shared>,
    rx: Receiver<Done>,
    cache: HashMap<Slot, Entry>,
    bytes: usize,
    frame: u64,
    want: Vec<(Arc<Photo>, Kind)>,
}

/// Graphics memory for pictures. Oldest ones go first.
const BUDGET: usize = 700 << 20;

pub enum Look<'a> {
    Ready(&'a TextureHandle),
    Loading,
    Broken,
}

impl Images {
    pub fn new(ctx: Context, dir: PathBuf) -> Self {
        let shared = Arc::new(Shared {
            queue: Mutex::new(Queue {
                wanted: vec![],
                running: HashSet::new(),
                backlog: vec![],
            }),
            bell: Condvar::new(),
            dir,
            ctx,
            max_side: AtomicUsize::new(4096),
        });
        let (tx, rx) = unbounded();
        let n = std::thread::available_parallelism().map_or(4, |n| n.get());
        let n = n.saturating_sub(1).clamp(2, 8);
        for i in 0..n {
            let (shared, tx) = (shared.clone(), tx.clone());
            // Only a few threads do idle work, the rest stay free for the user.
            let helps_idle = i < (n / 3).max(1);
            std::thread::spawn(move || work(&shared, &tx, helps_idle));
        }
        Self {
            shared,
            rx,
            cache: HashMap::new(),
            bytes: 0,
            frame: 0,
            want: vec![],
        }
    }

    pub fn begin(&mut self, max_side: usize) {
        self.shared.max_side.store(max_side, Ordering::Relaxed);
        self.frame += 1;
        self.want.clear();
        let mut q = None;
        for d in self.rx.try_iter() {
            q.get_or_insert_with(|| self.shared.queue.lock().unwrap())
                .running
                .remove(&d.slot);
            let bytes = d
                .tex
                .as_ref()
                .map_or(0, |t| t.resolution()[0] * t.resolution()[1] * 4);
            self.bytes += bytes;
            let entry = Entry {
                tex: d.tex,
                bytes,
                used: self.frame,
            };
            if let Some(old) = self.cache.insert(d.slot, entry) {
                self.bytes -= old.bytes;
            }
        }
    }

    pub fn get(&mut self, p: &Arc<Photo>, kind: Kind) -> Look<'_> {
        let slot = (p.key(), kind);
        // (two lookups: the borrow checker does not accept the early return)
        if !self.cache.contains_key(&slot) {
            self.want.push((p.clone(), kind));
            return Look::Loading;
        }
        let e = self.cache.get_mut(&slot).unwrap();
        e.used = self.frame;
        match &e.tex {
            Some(t) => Look::Ready(t),
            None => Look::Broken,
        }
    }

    /// Any version we already have, for showing something immediately.
    pub fn any(&mut self, p: &Arc<Photo>) -> Option<TextureHandle> {
        let key = p.key();
        [Kind::Thumb, Kind::Small].into_iter().find_map(|k| {
            let e = self.cache.get_mut(&(key, k))?;
            e.used = self.frame;
            e.tex.clone()
        })
    }

    /// Hand this frame's wishes to the workers and free old pictures.
    pub fn end(&mut self) {
        {
            let mut q = self.shared.queue.lock().unwrap();
            q.wanted.clear();
            // Workers pop from the end.
            q.wanted.extend(self.want.drain(..).rev());
            if !q.wanted.is_empty() {
                self.shared.bell.notify_all();
            }
        }
        if self.bytes > BUDGET {
            let mut old: Vec<_> = self
                .cache
                .iter()
                .filter(|(_, e)| e.used < self.frame)
                .map(|(s, e)| (e.used, *s))
                .collect();
            old.sort_by_key(|o| o.0);
            for (_, s) in old {
                if self.bytes < BUDGET * 8 / 10 {
                    break;
                }
                if let Some(e) = self.cache.remove(&s) {
                    self.bytes -= e.bytes;
                }
            }
        }
    }

    pub fn prepare(&self, list: &[Arc<Photo>]) {
        self.shared.queue.lock().unwrap().backlog = list.iter().rev().cloned().collect();
        self.shared.bell.notify_all();
    }

    /// Loads the small version of a photo on the calling thread.
    pub fn loader(&self) -> impl Fn(&Photo) -> Option<RgbImage> + Send + Sync + use<> {
        let s = self.shared.clone();
        move |p| load(&s, p, Kind::Thumb)
    }

    /// Small version from disk, e.g. as the picture under the mouse while dragging.
    pub fn thumb_file(&self, p: &Photo) -> PathBuf {
        thumb_path(&self.shared.dir, p.key())
    }

    /// Delete small versions of photos that no longer exist.
    pub fn clean(&self, list: &[Arc<Photo>]) {
        let keep: HashSet<String> = list
            .iter()
            .map(|p| format!("{:016x}.jpg", p.key()))
            .collect();
        let dir = self.shared.dir.clone();
        std::thread::spawn(move || {
            for f in walkdir::WalkDir::new(dir).into_iter().flatten() {
                if f.file_type().is_file() && !keep.contains(&*f.file_name().to_string_lossy()) {
                    let _ = fs::remove_file(f.path());
                }
            }
        });
    }
}

fn thumb_path(dir: &std::path::Path, key: u64) -> PathBuf {
    let name = format!("{key:016x}");
    dir.join(&name[..2]).join(format!("{name}.jpg"))
}

enum Job {
    Show(Arc<Photo>, Kind),
    Prepare(Arc<Photo>),
}

fn work(s: &Shared, tx: &Sender<Done>, helps_idle: bool) {
    loop {
        let job = {
            let mut q = s.queue.lock().unwrap();
            loop {
                let mut found = None;
                while let Some((p, k)) = q.wanted.pop() {
                    if q.running.insert((p.key(), k)) {
                        found = Some(Job::Show(p, k));
                        break;
                    }
                }
                if found.is_none() && helps_idle {
                    found = q.backlog.pop().map(Job::Prepare);
                }
                match found {
                    Some(j) => break j,
                    None => q = s.bell.wait(q).unwrap(),
                }
            }
        };
        // A damaged file must never take a worker down with it.

        match job {
            Job::Prepare(p) => {
                if !p.cloud && !thumb_path(&s.dir, p.key()).exists() {
                    let _ = std::panic::catch_unwind(AssertUnwindSafe(|| make_thumb(s, &p)));
                }
            }
            Job::Show(p, kind) => {
                let img = std::panic::catch_unwind(AssertUnwindSafe(|| load(s, &p, kind)))
                    .ok()
                    .flatten();
                let tex = img.map(|i| {
                    let size = [i.width() as usize, i.height() as usize];
                    s.ctx.load_texture(
                        "photo",
                        ColorImage::from_rgb(size, i.as_raw()),
                        TextureOptions::LINEAR,
                    )
                });
                let slot = (p.key(), kind);
                let _ = tx.send(Done { slot, tex });
                s.ctx.request_repaint();
            }
        }
    }
}

fn load(s: &Shared, p: &Photo, kind: Kind) -> Option<RgbImage> {
    match kind {
        Kind::Small | Kind::Thumb => {
            if p.cloud {
                return None;
            }
            let stored = fs::read(thumb_path(&s.dir, p.key()))
                .ok()
                .and_then(|b| image::load_from_memory(&b).ok())
                .map(|i| i.into_rgb8());
            let img = match stored {
                Some(i) => i,
                None => make_thumb(s, p)?,
            };
            if kind == Kind::Small && img.height() > THUMB_H / 2 {
                let (w, h) = (img.width() / 2, img.height() / 2);
                return Some(meta::resize(&img.into(), w, h));
            }
            Some(img)
        }
        Kind::Fit(_) | Kind::Full => {
            let max = s.max_side.load(Ordering::Relaxed) as u32;
            let long = match kind {
                Kind::Fit(l) => l.min(max),
                _ => max,
            };
            let short = (long as f32 * (p.w.min(p.h) as f32 / p.w.max(p.h) as f32)).ceil() as u32;
            let img = meta::decode(&p.path, Some(short)).ok()?;
            let f = (long as f32 / img.width().max(img.height()) as f32).min(1.0);
            let dim = |v: u32| ((v as f32 * f).round() as u32).max(1);
            Some(meta::resize(&img, dim(img.width()), dim(img.height())))
        }
    }
}

fn make_thumb(s: &Shared, p: &Photo) -> Option<RgbImage> {
    // `THUMB_H` may be the long side of a panorama, hence the short side here.
    let img = meta::decode(&p.path, Some(THUMB_H)).ok()?;
    let (w, h) = (img.width() as f32, img.height() as f32);
    let f = (THUMB_H as f32 / h).min(THUMB_W_MAX as f32 / w).min(1.0);
    let small = meta::resize(&img, (w * f).round() as u32, (h * f).round() as u32);
    let path = thumb_path(&s.dir, p.key());
    let _ = fs::create_dir_all(path.parent()?);
    let mut buf = Vec::new();
    let enc = image::codecs::jpeg::JpegEncoder::new_with_quality(&mut buf, 84);
    if small.write_with_encoder(enc).is_ok() {
        let tmp = path.with_extension(format!("{:?}.tmp", std::thread::current().id()));
        if fs::write(&tmp, &buf).is_ok() {
            let _ = fs::rename(&tmp, &path);
        }
    }
    Some(small)
}
