// This Source Code Form is subject to the terms of the Mozilla Public
// License, v. 2.0. If a copy of the MPL was not distributed with this
// file, You can obtain one at https://mozilla.org/MPL/2.0/.

//! Finds copies of the same photo: identical files, smaller versions, and RAW
//! files that also exist as a finished picture. It only reports. What happens
//! to a copy is always the user's decision.

use crate::library::{self, List, Photo};
use crate::meta;
use image::RgbImage;
use std::collections::{HashMap, HashSet};
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};

const RAW: &[&str] = &[
    "cr2", "cr3", "crw", "nef", "nrw", "arw", "srf", "sr2", "orf", "rw2", "raf", "pef", "srw",
    "dng", "raw", "rwl", "3fr",
];

pub fn is_raw(p: &Path) -> bool {
    RAW.contains(&meta::ext(p).as_str())
}

#[derive(Clone, Copy, PartialEq, Debug)]
pub enum Fate {
    Open,
    Keep,
    Trash,
}

pub struct Copy {
    pub photo: Arc<Photo>,
    pub raw: bool,
    pub fate: Fate,
}

pub struct Group {
    pub copies: Vec<Copy>,
    /// All pictures in the group are the same file, bit for bit
    pub identical: bool,
    /// The one copy with the highest resolution, if there is exactly one
    pub best: Option<usize>,
}

impl Group {
    fn new(photos: Vec<Arc<Photo>>, raws: Vec<Arc<Photo>>, identical: bool) -> Self {
        let area = |p: &Photo| p.w as u64 * p.h as u64;
        let top = photos.iter().map(|p| area(p)).max().unwrap_or(0);
        let mut at_top = photos.iter().enumerate().filter(|(_, p)| area(p) == top);
        let best = match (at_top.next(), at_top.next()) {
            (Some((i, _)), None) => Some(i),
            _ => None,
        };
        let copy = |photo, raw| Copy {
            photo,
            raw,
            fate: Fate::Open,
        };
        Self {
            copies: photos
                .into_iter()
                .map(|p| copy(p, false))
                .chain(raws.into_iter().map(|p| copy(p, true)))
                .collect(),
            identical,
            best,
        }
    }

    /// Stays the same as long as the same versions of the same files meet.
    pub fn id(&self) -> u64 {
        self.copies
            .iter()
            .fold(0, |a, c| a ^ c.photo.key().rotate_left(17))
    }

    pub fn has_raw(&self) -> bool {
        self.copies.iter().any(|c| c.raw)
    }

    /// Keep this copy, let the others go.
    pub fn keep_only(&mut self, i: usize) {
        for (n, c) in self.copies.iter_mut().enumerate() {
            c.fate = if n == i { Fate::Keep } else { Fate::Trash };
        }
    }

    /// Change one copy; the last remaining one can never be given up.
    pub fn toggle(&mut self, i: usize) {
        let to = if self.copies[i].fate == Fate::Trash {
            Fate::Keep
        } else {
            Fate::Trash
        };
        let others_kept = self
            .copies
            .iter()
            .enumerate()
            .any(|(n, c)| n != i && c.fate == Fate::Keep);
        if to == Fate::Keep || others_kept {
            self.copies[i].fate = to;
        }
    }

    pub fn decided(&self) -> bool {
        self.copies.iter().all(|c| c.fate != Fate::Open)
            && self.copies.iter().any(|c| c.fate == Fate::Keep)
    }

    pub fn reset(&mut self) {
        self.copies.iter_mut().for_each(|c| c.fate = Fate::Open);
    }

    /// Files to delete, but only if every file is still exactly as it was
    /// when it was compared. Otherwise the group is left alone.
    pub fn to_trash(&self) -> Vec<PathBuf> {
        let same = |p: &Photo| {
            library::stat(&p.path)
                .is_some_and(|(size, mtime, _)| (size, mtime) == (p.size, p.mtime))
        };
        if !self.decided() || !self.copies.iter().all(|c| same(&c.photo)) {
            return vec![];
        }
        self.copies
            .iter()
            .filter(|c| c.fate == Fate::Trash)
            .map(|c| c.photo.path.clone())
            .collect()
    }
}

#[derive(Default)]
pub struct Progress {
    pub done: AtomicUsize,
    pub total: AtomicUsize,
    pub stop: AtomicBool,
}

/// `small` returns the upright preview of a photo.
pub fn search(
    list: &List,
    folders: &[PathBuf],
    small: &(dyn Fn(&Photo) -> Option<RgbImage> + Sync),
    pr: &Progress,
) -> Vec<Group> {
    // Reading placeholders would download them.
    let photos: Vec<&Arc<Photo>> = list.iter().filter(|p| !p.cloud).collect();
    pr.total.store(photos.len(), Ordering::Relaxed);

    // 1. Identical files
    let mut by_size: HashMap<u64, Vec<usize>> = HashMap::new();
    for (i, p) in photos.iter().enumerate() {
        by_size.entry(p.size).or_default().push(i);
    }
    let same_size: Vec<usize> = by_size
        .into_values()
        .filter(|v| v.len() > 1)
        .flatten()
        .collect();
    let hashes = parallel(&same_size, |&i| {
        (!pr.stop.load(Ordering::Relaxed))
            .then(|| hash(&photos[i].path))
            .flatten()
    });
    let mut by_hash: HashMap<[u8; 32], Vec<usize>> = HashMap::new();
    for (i, h) in same_size.iter().zip(hashes) {
        if let Some(h) = h {
            by_hash.entry(h).or_default().push(*i);
        }
    }
    // `twin[i]` = first photo with the same content
    let mut twin: Vec<usize> = (0..photos.len()).collect();
    for v in by_hash.values_mut() {
        v.sort_unstable();
        for &i in v.iter() {
            twin[i] = v[0];
        }
    }

    // 2. Smaller versions
    let marks = parallel(&photos, |p| {
        let m = (!pr.stop.load(Ordering::Relaxed))
            .then(|| {
                std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| small(p)))
                    .ok()
                    .flatten()
            })
            .flatten()
            .and_then(|i| Mark::of(&i));
        pr.done.fetch_add(1, Ordering::Relaxed);
        m
    });
    let mut order: Vec<usize> = (0..photos.len())
        .filter(|&i| twin[i] == i && marks[i].is_some())
        .collect();
    order.sort_by_key(|&i| std::cmp::Reverse((photos[i].w as u64 * photos[i].h as u64, i)));
    // For every photo, the larger ones it may stem from
    let candidates = parallel(&order, |&i| {
        if pr.stop.load(Ordering::Relaxed) {
            return vec![];
        }
        let mine = marks[i].as_ref().unwrap();
        // Most pairs fail one of these quick checks.
        let mut near: Vec<(u32, usize)> = order
            .iter()
            .take_while(|&&j| j != i)
            .filter_map(|&j| {
                let other = marks[j].as_ref().unwrap();
                ((mine.edges ^ other.edges).count_ones() <= 9 && may_match(photos[j], photos[i]))
                    .then(|| mine.rough_difference(other))
                    .flatten()
                    .map(|d| (d, j))
            })
            .collect();
        near.sort_unstable();
        near.truncate(6);
        // Only the closest ones are worth loading.
        let mut found: Vec<(f32, usize)> = vec![];
        if !near.is_empty()
            && let Some(a) = small(photos[i]).map(|v| detail(&v))
        {
            for (_, j) in near {
                if let Some(d) = small(photos[j]).and_then(|b| difference(&a, &detail(&b))) {
                    found.push((d, j));
                }
            }
        }
        found.sort_by(|a, b| a.0.total_cmp(&b.0));
        found
    });
    // Each photo joins its closest original; an original never joins another.
    let mut lead: Vec<usize> = (0..photos.len()).collect();
    for (&i, c) in order.iter().zip(&candidates) {
        if let Some((_, j)) = c.iter().find(|(_, j)| lead[*j] == *j) {
            lead[i] = *j;
        }
    }
    let mut groups: HashMap<usize, Vec<usize>> = HashMap::new();
    for i in 0..photos.len() {
        groups.entry(lead[twin[i]]).or_default().push(i);
    }

    // 3. RAW files next to a finished picture
    let mut raws = raw_partners(folders, &photos, &pr.stop);
    if pr.stop.load(Ordering::Relaxed) {
        return vec![];
    }
    let mut out: Vec<Group> = groups
        .into_values()
        .filter_map(|v| {
            let raw: Vec<_> = v
                .iter()
                .flat_map(|i| raws.remove(i).unwrap_or_default())
                .collect();
            (v.len() + raw.len() > 1).then(|| {
                let identical = raw.is_empty() && v.iter().all(|&i| twin[i] == twin[v[0]]);
                let mut p: Vec<_> = v.iter().map(|&i| photos[i].clone()).collect();
                p.sort_by_key(|p| std::cmp::Reverse((p.w as u64 * p.h as u64, p.size)));
                Group::new(p, raw, identical)
            })
        })
        .collect();
    out.sort_by_key(|g| std::cmp::Reverse((g.copies[0].photo.taken, g.id())));
    out
}

fn parallel<T: Sync, R: Send>(items: &[T], f: impl Fn(&T) -> R + Sync) -> Vec<R> {
    let n = std::thread::available_parallelism().map_or(4, |n| n.get());
    let n = n.saturating_sub(1).clamp(1, 8);
    let next = AtomicUsize::new(0);
    let mut all: Vec<(usize, R)> = std::thread::scope(|s| {
        let threads: Vec<_> = (0..n)
            .map(|_| {
                s.spawn(|| {
                    let mut mine = vec![];
                    loop {
                        let i = next.fetch_add(1, Ordering::Relaxed);
                        match items.get(i) {
                            Some(t) => mine.push((i, f(t))),
                            None => return mine,
                        }
                    }
                })
            })
            .collect();
        threads
            .into_iter()
            .flat_map(|t| t.join().unwrap())
            .collect()
    });
    all.sort_by_key(|a| a.0);
    all.into_iter().map(|a| a.1).collect()
}

fn hash(p: &Path) -> Option<[u8; 32]> {
    let mut h = blake3::Hasher::new();
    std::io::copy(&mut fs::File::open(p).ok()?, &mut h).ok()?;
    Some(*h.finalize().as_bytes())
}

fn may_match(large: &Photo, small: &Photo) -> bool {
    // Two shots with the camera's full size and different times are a series.
    let known = !large.guessed && !small.guessed;
    if (large.w, large.h) == (small.w, small.h) && known && large.taken != small.taken {
        return false;
    }
    let (a, b) = (large.aspect(), small.aspect());
    (a / b - 1.0).abs() < 0.02
}

fn grey(img: &RgbImage, w: u32, h: u32) -> Vec<f32> {
    let i = meta::resize(&image::DynamicImage::ImageRgb8(img.clone()), w, h);
    i.pixels()
        .map(|p| 0.3 * p[0] as f32 + 0.59 * p[1] as f32 + 0.11 * p[2] as f32)
        .collect()
}

/// A rough fingerprint
struct Mark {
    /// Is each spot brighter than its neighbour?
    edges: u64,
    /// Tiny grey picture
    tiny: [u8; TINY * TINY],
}

const TINY: usize = 24;

impl Mark {
    fn of(img: &RgbImage) -> Option<Self> {
        let g = grey(img, 9, 8);
        let mean = g.iter().sum::<f32>() / g.len() as f32;
        let spread = (g.iter().map(|v| (v - mean).powi(2)).sum::<f32>() / g.len() as f32).sqrt();
        // Nearly blank pictures all look alike.
        (spread > 4.0).then(|| {
            let edges = g
                .chunks(9)
                .flat_map(|r| r.windows(2))
                .fold(0, |a, w| a << 1 | (w[0] > w[1]) as u64);
            let mut tiny = [0; TINY * TINY];
            for (t, v) in tiny.iter_mut().zip(grey(img, TINY as u32, TINY as u32)) {
                *t = v as u8;
            }
            Self { edges, tiny }
        })
    }

    /// None if the pictures are clearly different
    fn rough_difference(&self, other: &Self) -> Option<u32> {
        let mut sum = 0;
        for (a, b) in self.tiny.chunks(TINY).zip(other.tiny.chunks(TINY)) {
            let line: u32 = a.iter().zip(b).map(|(a, b)| a.abs_diff(*b) as u32).sum();
            if line > 11 * TINY as u32 {
                return None;
            }
            sum += line;
        }
        (sum < 4 * (TINY * TINY) as u32).then_some(sum)
    }
}

const SIDE: usize = 160;
const BLOCK: usize = 16;

/// Brightness and colour on a fixed square
fn detail(img: &RgbImage) -> RgbImage {
    let i = image::DynamicImage::ImageRgb8(img.clone());
    meta::resize(&i, SIDE as u32, SIDE as u32)
}

/// None if the pictures show different things. Shrinking and compressing change
/// a picture a little everywhere; a second shot changes some spots a lot.
fn difference(a: &RgbImage, b: &RgbImage) -> Option<f32> {
    let mut blocks = [0f32; (SIDE / BLOCK) * (SIDE / BLOCK)];
    for ((x, y, p), q) in a.enumerate_pixels().zip(b.pixels()) {
        let d: u32 = (0..3).map(|c| p[c].abs_diff(q[c]) as u32).sum();
        blocks[y as usize / BLOCK * (SIDE / BLOCK) + x as usize / BLOCK] += d as f32 / 3.0;
    }
    let n = (BLOCK * BLOCK) as f32;
    let worst = blocks.iter().fold(0f32, |m, b| m.max(b / n));
    let mean = blocks.iter().sum::<f32>() / n / blocks.len() as f32;
    (mean < 4.0 && worst < 11.0).then_some(mean)
}

/// RAW files by the photo they belong to: same name, same folder or same time.
fn raw_partners(
    folders: &[PathBuf],
    photos: &[&Arc<Photo>],
    stop: &AtomicBool,
) -> HashMap<usize, Vec<Arc<Photo>>> {
    let stem = |p: &Path| {
        p.file_stem()
            .unwrap_or_default()
            .to_string_lossy()
            .to_lowercase()
    };
    let mut by_name: HashMap<String, Vec<usize>> = HashMap::new();
    for (i, p) in photos.iter().enumerate() {
        by_name.entry(stem(&p.path)).or_default().push(i);
    }
    let mut out: HashMap<usize, Vec<Arc<Photo>>> = HashMap::new();
    let mut seen = HashSet::new();
    for path in folders.iter().flat_map(|f| library::files(f)) {
        if stop.load(Ordering::Relaxed) {
            break;
        }
        if !is_raw(&path) || !seen.insert(path.clone()) {
            continue;
        }
        let Some(names) = by_name.get(&stem(&path)) else {
            continue;
        };
        let Some(s) = library::stat(&path).filter(|s| !s.2) else {
            continue;
        };
        let raw = library::examine(&path, s, None);
        let partner = names
            .iter()
            .copied()
            .filter(|&i| {
                let p = photos[i];
                let near = p.path.parent() == path.parent();
                match p.guessed || raw.guessed {
                    // Without two dates only the same folder is convincing.
                    true => near,
                    false => (p.taken - raw.taken).abs() <= 2,
                }
            })
            .max_by_key(|&i| {
                let p = photos[i];
                (p.path.parent() == path.parent(), p.w as u64 * p.h as u64)
            });
        if let Some(i) = partner {
            out.entry(i).or_default().push(Arc::new(raw));
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use image::{DynamicImage, Rgb, imageops::FilterType};

    fn scene(seed: u32) -> DynamicImage {
        let s = seed as f32;
        DynamicImage::ImageRgb8(RgbImage::from_fn(1200, 900, |x, y| {
            let (x, y) = (x as f32 / 1200.0, y as f32 / 900.0);
            let hill = 0.5 + 0.2 * (x * (4.0 + s) + s * 2.0).sin();
            let v = if y > hill {
                60.0 + 90.0 * x
            } else {
                230.0 - 70.0 * y
            };
            let w = 12.0 * (x * 40.0 + s).sin() * (y * 31.0).cos();
            Rgb([(v + w) as u8, (v * 0.8 - w) as u8, (v * 0.6 + 40.0) as u8])
        }))
    }

    fn save(i: &DynamicImage, p: &Path, q: u8) {
        let f = fs::File::create(p).unwrap();
        let e = image::codecs::jpeg::JpegEncoder::new_with_quality(f, q);
        i.to_rgb8().write_with_encoder(e).unwrap();
    }

    fn run(root: &Path) -> Vec<Group> {
        let mut l: Vec<_> = library::files(root)
            .filter(|p| meta::is_photo(p))
            .map(|p| Arc::new(library::examine(&p, library::stat(&p).unwrap(), None)))
            .collect();
        l.sort_by(|a, b| a.path.cmp(&b.path));
        let small = |p: &Photo| {
            let i = meta::decode(&p.path, Some(360)).ok()?;
            let w = 360 * i.width() / i.height();
            Some(meta::resize(&i, w, 360))
        };
        search(
            &Arc::new(l),
            &[root.to_owned()],
            &small,
            &Progress::default(),
        )
    }

    fn names(g: &Group) -> Vec<String> {
        g.copies.iter().map(|c| c.photo.name()).collect()
    }

    #[test]
    fn finds_copies_but_not_series() {
        let dir = tempfile::tempdir().unwrap();
        let d = dir.path();
        fs::create_dir(d.join("sub")).unwrap();
        // Identical, renamed, elsewhere
        save(&scene(1), &d.join("a.jpg"), 90);
        fs::copy(d.join("a.jpg"), d.join("sub/other name.jpg")).unwrap();
        // Smaller and strongly compressed
        save(&scene(4), &d.join("b.jpg"), 92);
        save(
            &scene(4).resize(640, 480, FilterType::Triangle),
            &d.join("sub/IMG-20260101-WA0001.jpg"),
            60,
        );
        // A series: the same scene, but somebody moved
        for (n, x) in [
            ("s_20260102_100000.jpg", 300),
            ("s_20260102_100002.jpg", 420),
        ] {
            let mut i = scene(7).to_rgb8();
            for (px, py, p) in i.enumerate_pixels_mut() {
                if (x..x + 130).contains(&px) && (400..800).contains(&py) {
                    *p = Rgb([20, 20, 25]);
                }
            }
            save(&i.into(), &d.join(n), 90);
        }
        // Different, and blank ones
        save(&scene(9), &d.join("c.jpg"), 90);
        save(
            &DynamicImage::new_rgb8(1200, 900),
            &d.join("black1.jpg"),
            90,
        );
        save(&DynamicImage::new_rgb8(600, 450), &d.join("black2.jpg"), 90);
        // RAW with and without a finished picture
        fs::write(d.join("c.CR2"), b"raw").unwrap();
        fs::write(d.join("alone.NEF"), b"raw").unwrap();

        let g = run(d);
        let mut all: Vec<_> = g.iter().map(names).collect();
        all.sort();
        assert_eq!(all.len(), 3, "{all:?}");
        let find = |n: &str| {
            g.iter()
                .find(|g| names(g).contains(&n.to_string()))
                .unwrap()
        };
        let same = find("a.jpg");
        assert!(same.identical && same.best.is_none() && same.copies.len() == 2);
        let smaller = find("b.jpg");
        assert!(!smaller.identical && smaller.best == Some(0));
        assert_eq!(names(smaller), ["b.jpg", "IMG-20260101-WA0001.jpg"]);
        let raw = find("c.CR2");
        assert_eq!((names(raw)[0].as_str(), raw.best), ("c.jpg", Some(0)));
        assert!(g.iter().all(|g| !g.decided() && g.to_trash().is_empty()));
    }

    #[test]
    fn never_gives_up_the_last_copy() {
        let dir = tempfile::tempdir().unwrap();
        let d = dir.path();
        save(&scene(1), &d.join("a.jpg"), 90);
        fs::copy(d.join("a.jpg"), d.join("b.jpg")).unwrap();
        let mut g = run(d).remove(0);
        g.toggle(0); // nothing is kept yet
        assert_eq!(g.copies[0].fate, Fate::Open);
        g.keep_only(1);
        g.toggle(1);
        assert_eq!(g.copies[1].fate, Fate::Keep);
        assert_eq!(g.to_trash(), [g.copies[0].photo.path.clone()]);
        // The kept copy vanished in the meantime: nothing may be deleted.
        fs::remove_file(&g.copies[1].photo.path).unwrap();
        assert!(g.to_trash().is_empty());
    }
}

#[cfg(test)]
mod speed {
    use super::*;
    /// cargo test --release forty_thousand -- --ignored --nocapture
    #[test]
    #[ignore]
    fn forty_thousand() {
        let mut l = vec![];
        for i in 0..40_000u32 {
            l.push(Arc::new(Photo {
                path: format!("{i}.jpg").into(),
                size: i as u64,
                mtime: 0,
                taken: i as i64 * 100,
                guessed: false,
                w: 4000 - i % 3,
                h: 3000,
                cloud: false,
                gps: None,
                video: 0,
                facts: 0,
            }));
        }
        let small = |p: &Photo| {
            let s = p.size as f32;
            Some(RgbImage::from_fn(480, 360, |x, y| {
                let v = 128.0
                    + 60.0 * (x as f32 / 480.0 * (2.0 + s * 0.618 % 7.0) + s).sin()
                    + 50.0 * (y as f32 / 360.0 * (1.0 + s * 0.414 % 5.0) + s * 0.7).cos();
                image::Rgb([v as u8; 3])
            }))
        };
        let t = std::time::Instant::now();
        let g = search(&Arc::new(l), &[], &small, &Progress::default());
        println!("{} groups in {:?}", g.len(), t.elapsed());
    }
}
