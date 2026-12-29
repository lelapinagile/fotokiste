// This Source Code Form is subject to the terms of the Mozilla Public
// License, v. 2.0. If a copy of the MPL was not distributed with this
// file, You can obtain one at https://mozilla.org/MPL/2.0/.

//! The map: projection, map pictures ("tiles") and piles of photos.
//!
//! Nothing here goes online by itself. Tiles are requested only for the part
//! of the map that is being drawn, as the OpenStreetMap tile policy asks:
//! https://operations.osmfoundation.org/policies/tiles/

use eframe::egui::{
    Color32, ColorImage, Context, Painter, Pos2, Rect, TextureHandle, TextureOptions, Vec2, pos2,
};
use std::collections::{HashMap, HashSet};
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Condvar, Mutex};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

pub const OSM: &str = "https://tile.openstreetmap.org/{z}/{x}/{y}.png";
pub const CREDIT: &str = "© OpenStreetMap contributors";
pub const CREDIT_LINK: &str = "https://www.openstreetmap.org/copyright";
const AGENT: &str = concat!(
    "Fotokiste/",
    env!("CARGO_PKG_VERSION"),
    " (+https://github.com/lelapinagile/fotokiste)"
);

const MIN_ZOOM: f64 = 2.0;
pub const MAX_ZOOM: f64 = 19.0;
const TILE: f64 = 256.0;

/// Position on the square world map, both axes 0..1, y pointing south.
pub type World = (f64, f64);

pub fn project(lat: f64, lon: f64) -> World {
    let s = lat.clamp(-85.051, 85.051).to_radians().sin();
    (
        (lon + 180.0) / 360.0,
        0.5 - ((1.0 + s) / (1.0 - s)).ln() / (4.0 * std::f64::consts::PI),
    )
}

#[derive(Clone, Copy, PartialEq, Debug)]
pub struct Bounds {
    pub min: World,
    pub max: World,
}

impl Bounds {
    pub fn of(points: impl IntoIterator<Item = World>) -> Option<Self> {
        points.into_iter().fold(None, |b, p| {
            let mut b = b.unwrap_or(Bounds { min: p, max: p });
            b.min = (b.min.0.min(p.0), b.min.1.min(p.1));
            b.max = (b.max.0.max(p.0), b.max.1.max(p.1));
            Some(b)
        })
    }

    pub fn contains(&self, p: World) -> bool {
        p.0 >= self.min.0 && p.0 <= self.max.0 && p.1 >= self.min.1 && p.1 <= self.max.1
    }
}

#[derive(Clone, Copy, PartialEq, Debug)]
pub struct View {
    pub center: World,
    pub zoom: f64,
}

impl View {
    pub fn fit(b: Bounds, size: Vec2, max_zoom: f64) -> Self {
        let room = |px: f32, span: f64| ((px as f64 - 130.0).max(60.0) / (span * TILE)).log2();
        let zoom = room(size.x, b.max.0 - b.min.0).min(room(size.y, b.max.1 - b.min.1));
        Self {
            center: ((b.min.0 + b.max.0) / 2.0, (b.min.1 + b.max.1) / 2.0),
            zoom: zoom.clamp(MIN_ZOOM, max_zoom),
        }
    }

    fn scale(&self) -> f64 {
        TILE * self.zoom.exp2()
    }

    pub fn to_screen(self, rect: Rect, w: World) -> Pos2 {
        let s = self.scale();
        pos2(
            (rect.center().x as f64 + (w.0 - self.center.0) * s) as f32,
            (rect.center().y as f64 + (w.1 - self.center.1) * s) as f32,
        )
    }

    pub fn to_world(self, rect: Rect, p: Pos2) -> World {
        let s = self.scale();
        (
            self.center.0 + (p.x - rect.center().x) as f64 / s,
            self.center.1 + (p.y - rect.center().y) as f64 / s,
        )
    }

    pub fn bounds(self, rect: Rect) -> Bounds {
        Bounds {
            min: self.to_world(rect, rect.min),
            max: self.to_world(rect, rect.max),
        }
    }

    pub fn pan(&mut self, d: Vec2) {
        let s = self.scale();
        self.center.0 = (self.center.0 - d.x as f64 / s).clamp(0.0, 1.0);
        self.center.1 = (self.center.1 - d.y as f64 / s).clamp(0.0, 1.0);
    }

    /// Zoom while the place under `at` stays where it is.
    pub fn zoom_at(&mut self, rect: Rect, at: Pos2, by: f64) {
        let fixed = self.to_world(rect, at);
        self.zoom = (self.zoom + by).clamp(MIN_ZOOM, MAX_ZOOM);
        let now = self.to_world(rect, at);
        self.center.0 = (self.center.0 + fixed.0 - now.0).clamp(0.0, 1.0);
        self.center.1 = (self.center.1 + fixed.1 - now.1).clamp(0.0, 1.0);
    }
}

// ---------------------------------------------------------------- piles

pub struct Pile {
    pub at: World,
    pub bounds: Bounds,
    /// Index of the newest photo
    pub cover: usize,
    pub n: usize,
}

/// Group photos that would cover each other on screen. The result depends only
/// on the zoom level, so piles stay put while the map is moved.
pub fn piles(places: &[(usize, World)], zoom: f64) -> Vec<Pile> {
    const NEAR: f64 = 66.0;
    let s = TILE * zoom.exp2();
    let cell = |w: World| ((w.0 * s / NEAR) as i64, (w.1 * s / NEAR) as i64);
    let mut groups: HashMap<(i64, i64), (Pile, World)> = HashMap::new();
    for &(i, w) in places {
        let one = Bounds { min: w, max: w };
        let (p, sum) = groups.entry(cell(w)).or_insert((
            Pile {
                at: w,
                bounds: one,
                cover: i,
                n: 0,
            },
            (0.0, 0.0),
        ));
        p.n += 1;
        p.cover = p.cover.min(i);
        p.bounds = join(p.bounds, one);
        *sum = (sum.0 + w.0, sum.1 + w.1);
    }
    let mut list: Vec<Pile> = groups
        .into_values()
        .map(|(mut p, sum)| {
            p.at = (sum.0 / p.n as f64, sum.1 / p.n as f64);
            p
        })
        .collect();
    // Large piles swallow smaller ones that would overlap them.
    list.sort_by_key(|p| (std::cmp::Reverse(p.n), p.cover));
    let mut kept: Vec<Pile> = vec![];
    let mut taken: HashMap<(i64, i64), Vec<usize>> = HashMap::new();
    for p in list {
        let c = cell(p.at);
        let near = (-1..=1)
            .flat_map(|x| (-1..=1).map(move |y| (c.0 + x, c.1 + y)))
            .filter_map(|c| taken.get(&c))
            .flatten()
            .copied()
            .find(|&k| {
                let d = (kept[k].at.0 - p.at.0, kept[k].at.1 - p.at.1);
                d.0.hypot(d.1) * s < NEAR
            });
        match near {
            Some(k) => {
                let k = &mut kept[k];
                k.n += p.n;
                k.cover = k.cover.min(p.cover);
                k.bounds = join(k.bounds, p.bounds);
            }
            None => {
                taken.entry(c).or_default().push(kept.len());
                kept.push(p);
            }
        }
    }
    kept
}

fn join(a: Bounds, b: Bounds) -> Bounds {
    Bounds {
        min: (a.min.0.min(b.min.0), a.min.1.min(b.min.1)),
        max: (a.max.0.max(b.max.0), a.max.1.max(b.max.1)),
    }
}

// ---------------------------------------------------------------- tiles

type Id = (u8, u32, u32);

enum State {
    Ready(TextureHandle, u64),
    Failed(Instant),
}

#[derive(Default)]
struct Queue {
    wanted: Vec<Id>,
    running: HashSet<Id>,
    done: Vec<(Id, Option<TextureHandle>)>,
}

struct Shared {
    queue: Mutex<Queue>,
    bell: Condvar,
    ctx: Context,
    dir: PathBuf,
    url: String,
}

pub struct Tiles {
    shared: Arc<Shared>,
    started: bool,
    known: HashMap<Id, State>,
    want: Vec<Id>,
    frame: u64,
    pub offline: bool,
}

const KEEP: usize = 500;
const RETRY: Duration = Duration::from_secs(15);

impl Tiles {
    pub fn new(ctx: Context, dir: PathBuf, url: String) -> Self {
        Self {
            shared: Arc::new(Shared {
                queue: Default::default(),
                bell: Condvar::new(),
                ctx,
                dir,
                url,
            }),
            started: false,
            known: HashMap::new(),
            want: vec![],
            frame: 0,
            offline: false,
        }
    }

    pub fn begin(&mut self) {
        self.frame += 1;
        if !self.started {
            return;
        }
        let mut q = self.shared.queue.lock().unwrap();
        for (id, tex) in std::mem::take(&mut q.done) {
            q.running.remove(&id);
            self.offline = tex.is_none();
            let s = match tex {
                Some(t) => State::Ready(t, self.frame),
                None => State::Failed(Instant::now()),
            };
            self.known.insert(id, s);
        }
    }

    pub fn end(&mut self) {
        if !self.started {
            if self.want.is_empty() {
                return;
            }
            // The first map ever shown starts the loaders.
            self.started = true;
            for i in 0..4 {
                let s = self.shared.clone();
                std::thread::spawn(move || {
                    if i == 0 {
                        forget_old(&s.dir);
                    }
                    work(&s)
                });
            }
        }
        {
            // Places no longer in view are dropped from the queue.
            let mut q = self.shared.queue.lock().unwrap();
            q.wanted.clear();
            q.wanted.extend(self.want.drain(..).rev());
            if !q.wanted.is_empty() {
                self.shared.bell.notify_all();
            }
        }
        if self.known.len() > KEEP {
            let mut old: Vec<_> = self
                .known
                .iter()
                .filter_map(|(id, s)| match s {
                    State::Ready(_, used) if *used < self.frame => Some((*used, *id)),
                    _ => None,
                })
                .collect();
            old.sort();
            for (_, id) in old.into_iter().take(self.known.len() - KEEP * 8 / 10) {
                self.known.remove(&id);
            }
        }
    }

    fn get(&mut self, id: Id) -> Option<TextureHandle> {
        match self.known.get_mut(&id) {
            Some(State::Ready(t, used)) => {
                *used = self.frame;
                Some(t.clone())
            }
            Some(State::Failed(at)) if at.elapsed() < RETRY => {
                self.shared.ctx.request_repaint_after(RETRY);
                None
            }
            _ => {
                self.want.push(id);
                None
            }
        }
    }

    fn have(&mut self, id: Id) -> Option<TextureHandle> {
        match self.known.get_mut(&id) {
            Some(State::Ready(t, used)) => {
                *used = self.frame;
                Some(t.clone())
            }
            _ => None,
        }
    }

    pub fn draw(&mut self, painter: &Painter, rect: Rect, view: View, dark: bool) {
        let painter = painter.with_clip_rect(rect.intersect(painter.clip_rect()));
        let empty = if dark { 0x38 } else { 0xDD };
        painter.rect_filled(rect, 0.0, Color32::from_gray(empty));
        let tint = Color32::from_gray(if dark { 185 } else { 255 });
        let ppp = painter.ctx().pixels_per_point();
        let z = view.zoom.round().clamp(0.0, MAX_ZOOM) as u8;
        let n = 1u32 << z;
        let b = view.bounds(rect);
        let index = |v: f64| ((v * n as f64).floor().max(0.0) as u32).min(n - 1);
        // Shared, rounded edges leave no gaps between tiles.
        let edge = |x: u32, y: u32| {
            let p = view.to_screen(rect, (x as f64 / n as f64, y as f64 / n as f64));
            pos2((p.x * ppp).round() / ppp, (p.y * ppp).round() / ppp)
        };
        let mut ids: Vec<(u32, u32)> = (index(b.min.0)..=index(b.max.0))
            .flat_map(|x| (index(b.min.1)..=index(b.max.1)).map(move |y| (x, y)))
            .collect();
        // Load from the centre outwards.
        let c = (
            view.center.0 * n as f64 - 0.5,
            view.center.1 * n as f64 - 0.5,
        );
        let far = |t: &(u32, u32)| (t.0 as f64 - c.0).hypot(t.1 as f64 - c.1);
        ids.sort_by(|a, b| far(a).total_cmp(&far(b)));
        for (x, y) in ids {
            let r = Rect::from_min_max(edge(x, y), edge(x + 1, y + 1));
            let whole = Rect::from_min_max(pos2(0.0, 0.0), pos2(1.0, 1.0));
            if let Some(t) = self.get((z, x, y)) {
                painter.image(t.id(), r, whole, tint);
                continue;
            }
            // Until it arrives, enlarge a coarser tile that is already here.
            for up in 1..=z.min(6) {
                if let Some(t) = self.have((z - up, x >> up, y >> up)) {
                    let k = (1u32 << up) as f32;
                    let o = pos2((x % (1 << up)) as f32 / k, (y % (1 << up)) as f32 / k);
                    let uv = Rect::from_min_size(o, Vec2::splat(1.0 / k));
                    painter.image(t.id(), r, uv, tint);
                    break;
                }
            }
        }
    }
}

fn work(s: &Shared) {
    let agent: ureq::Agent = ureq::Agent::config_builder()
        .user_agent(AGENT)
        .timeout_global(Some(Duration::from_secs(20)))
        .http_status_as_error(false)
        .build()
        .into();
    loop {
        let id = {
            let mut q = s.queue.lock().unwrap();
            loop {
                match q.wanted.pop() {
                    Some(id) => {
                        if q.running.insert(id) {
                            break id;
                        }
                    }
                    None => q = s.bell.wait(q).unwrap(),
                }
            }
        };
        let tex = load(&agent, &s.dir, &s.url, id)
            .and_then(|b| image::load_from_memory(&b).ok())
            .map(|i| {
                let i = i.into_rgb8();
                let size = [i.width() as usize, i.height() as usize];
                let i = ColorImage::from_rgb(size, i.as_raw());
                s.ctx.load_texture("map", i, TextureOptions::LINEAR)
            });
        s.queue.lock().unwrap().done.push((id, tex));
        s.ctx.request_repaint();
    }
}

fn now() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| d.as_secs())
}

/// A tile from disk, or from the server if it is missing or out of date.
fn load(agent: &ureq::Agent, dir: &Path, url: &str, (z, x, y): Id) -> Option<Vec<u8>> {
    let file = dir.join(format!("{z}/{x}/{y}.png"));
    let note = file.with_extension("txt");
    let stored = fs::read(&file).ok();
    let (until, etag) = fs::read_to_string(&note)
        .ok()
        .and_then(|s| {
            let (a, b) = s.split_once('\n')?;
            Some((a.parse::<u64>().ok()?, b.to_owned()))
        })
        .unwrap_or_default();
    if stored.is_some() && now() < until {
        return stored;
    }
    let url = url
        .replace("{z}", &z.to_string())
        .replace("{x}", &x.to_string())
        .replace("{y}", &y.to_string());
    let mut req = agent.get(&url);
    if stored.is_some() && !etag.is_empty() {
        req = req.header("If-None-Match", &etag);
    }
    // Without a connection an old tile is better than none.
    let Ok(mut res) = req.call() else {
        return stored;
    };
    let head = |n: &str| {
        res.headers()
            .get(n)
            .and_then(|v| v.to_str().ok())
            .unwrap_or("")
            .to_owned()
    };
    let new_etag = head("etag");
    let line = format!("{}\n", now() + max_age(&head("cache-control")));
    match res.status().as_u16() {
        304 => {
            let _ = fs::write(&note, line + &etag);
            stored
        }
        200 => {
            let body = res.body_mut().read_to_vec().ok()?;
            let _ = fs::create_dir_all(file.parent()?);
            let tmp = file.with_extension("tmp");
            if fs::write(&tmp, &body).is_ok() && fs::rename(&tmp, &file).is_ok() {
                let _ = fs::write(&note, line + &new_etag);
            }
            Some(body)
        }
        _ => stored,
    }
}

/// How long the server allows a tile to be kept; a week if it does not say.
fn max_age(cache_control: &str) -> u64 {
    cache_control
        .split(',')
        .find_map(|p| p.trim().strip_prefix("max-age=")?.parse().ok())
        .unwrap_or(7 * 24 * 3600)
}

/// Tiles nobody has loaded for months only take up space.
fn forget_old(dir: &Path) {
    let limit = Duration::from_secs(90 * 24 * 3600);
    for e in walkdir::WalkDir::new(dir).into_iter().flatten() {
        let old = fs::metadata(e.path())
            .and_then(|m| m.modified())
            .is_ok_and(|t| t.elapsed().is_ok_and(|a| a > limit));
        if old && e.file_type().is_file() {
            let _ = fs::remove_file(e.path());
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::{Read, Write};

    #[test]
    fn projection_and_view() {
        // Salzburg lies in tile 10/549/356.
        let w = project(47.8, 13.04);
        assert_eq!(((w.0 * 1024.0) as u32, (w.1 * 1024.0) as u32), (549, 356));
        let rect = Rect::from_min_max(pos2(10.0, 20.0), pos2(810.0, 620.0));
        let mut v = View {
            center: w,
            zoom: 9.0,
        };
        let p = pos2(200.0, 500.0);
        let before = v.to_world(rect, p);
        v.zoom_at(rect, p, 2.5);
        let after = v.to_world(rect, p);
        assert!((before.0 - after.0).abs() < 1e-9 && (before.1 - after.1).abs() < 1e-9);

        let b = Bounds::of([project(47.0, 11.0), project(48.5, 14.0)]).unwrap();
        let v = View::fit(b, rect.size(), 15.0);
        let seen = v.bounds(rect);
        assert!(seen.contains(b.min) && seen.contains(b.max));
    }

    #[test]
    fn piles_never_overlap_and_lose_nothing() {
        let places: Vec<_> = (0..5000usize)
            .map(|i| {
                let a = i as f64 * 2.399963;
                let r = (i as f64 / 5000.0).powi(2) * 6.0;
                (i, project(47.8 + r * a.sin(), 13.0 + r * a.cos()))
            })
            .collect();
        for zoom in [3.0, 7.5, 12.0] {
            let p = piles(&places, zoom);
            assert_eq!(p.iter().map(|p| p.n).sum::<usize>(), places.len());
            let s = TILE * f64::exp2(zoom);
            for (i, a) in p.iter().enumerate() {
                for b in &p[i + 1..] {
                    assert!((a.at.0 - b.at.0).hypot(a.at.1 - b.at.1) * s >= 65.9);
                }
            }
        }
        assert_eq!(piles(&places, 3.0)[0].cover, 0);
    }

    /// Fetches once, keeps the tile, and asks politely when it is out of date.
    #[test]
    fn tiles_are_cached() {
        let server = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let url = format!(
            "http://{}/{{z}}/{{x}}/{{y}}.png",
            server.local_addr().unwrap()
        );
        let seen = std::thread::spawn(move || {
            let mut all = vec![];
            for answer in [
                "HTTP/1.1 200 OK\r\nETag: \"abc\"\r\nCache-Control: max-age=1000, public\r\nContent-Length: 4\r\nConnection: close\r\n\r\ntile",
                "HTTP/1.1 304 Not Modified\r\nCache-Control: max-age=1000\r\nConnection: close\r\n\r\n",
            ] {
                let (mut c, _) = server.accept().unwrap();
                let mut buf = vec![0; 4096];
                let n = c.read(&mut buf).unwrap();
                all.push(String::from_utf8_lossy(&buf[..n]).to_lowercase());
                c.write_all(answer.as_bytes()).unwrap();
            }
            all
        });
        let dir = tempfile::tempdir().unwrap();
        let agent: ureq::Agent = ureq::Agent::config_builder()
            .user_agent(AGENT)
            .proxy(None)
            .build()
            .into();
        let get = || load(&agent, dir.path(), &url, (3, 4, 2));
        assert_eq!(get().unwrap(), b"tile");
        assert_eq!(get().unwrap(), b"tile"); // from disk
        let note = dir.path().join("3/4/2.txt");
        fs::write(&note, "5\n\"abc\"").unwrap();
        assert_eq!(get().unwrap(), b"tile"); // asked again, unchanged
        assert_eq!(get().unwrap(), b"tile"); // valid again
        let seen = seen.join().unwrap();
        assert!(seen[0].starts_with("get /3/4/2.png") && seen[0].contains("fotokiste/"));
        assert!(!seen[0].contains("referer") && !seen[0].contains("if-none-match"));
        assert!(seen[1].contains("if-none-match: \"abc\""));
        // The server is gone now: the old tile still helps.
        fs::write(&note, "5\n\"abc\"").unwrap();
        assert_eq!(get().unwrap(), b"tile");
    }

    /// One real request; run on purpose with `cargo test -- --ignored`.
    #[test]
    #[ignore]
    fn openstreetmap_answers() {
        let dir = tempfile::tempdir().unwrap();
        let agent: ureq::Agent = ureq::Agent::config_builder()
            .user_agent(AGENT)
            .build()
            .into();
        let b = load(&agent, dir.path(), OSM, (0, 0, 0)).expect("no answer");
        assert_eq!(image::load_from_memory(&b).unwrap().width(), 256);
    }
}
