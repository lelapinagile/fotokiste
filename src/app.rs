// This Source Code Form is subject to the terms of the Mozilla Public
// License, v. 2.0. If a copy of the MPL was not distributed with this
// file, You can obtain one at https://mozilla.org/MPL/2.0/.

//! The window.

use crate::images::{Images, Kind, Look};
use crate::layout::Layout;
use crate::library::{Cmd, Config, Dirs, Library, List, Photo};
use crate::map::{self, Bounds, Pile, Tiles, View, World};
use crate::{meta, platform};
use crossbeam_channel::{Receiver, Sender, unbounded};
use eframe::egui::{
    self, Align2, Color32, CornerRadius, CursorIcon, FontFamily, FontId, Key, Modifiers, Pos2,
    Rect, Response, Sense, Stroke, StrokeKind, Ui, Vec2, pos2, vec2,
};
use std::collections::{BTreeMap, HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, LazyLock};
use std::time::{Duration, Instant};

// Phosphor icons
pub mod icon {
    pub const TURN_LEFT: &str = "\u{e038}";
    pub const TURN_RIGHT: &str = "\u{e036}";
    pub const TRASH: &str = "\u{e4a6}";
    pub const COPY: &str = "\u{e1ca}";
    pub const FOLDER: &str = "\u{e24a}";
    pub const FOLDER_ADD: &str = "\u{e258}";
    pub const REVEAL: &str = "\u{e256}";
    pub const IMAGES: &str = "\u{e836}";
    pub const LEFT: &str = "\u{e138}";
    pub const RIGHT: &str = "\u{e13a}";
    pub const DOWN: &str = "\u{e136}";
    pub const CLOSE: &str = "\u{e4f6}";
    pub const CHECK: &str = "\u{e182}";
    pub const BACK: &str = "\u{e058}";
    pub const SUN: &str = "\u{e472}";
    pub const MOON: &str = "\u{e330}";
    pub const HALF: &str = "\u{e18c}";
    pub const BROKEN: &str = "\u{e7a8}";
    pub const CLOUD: &str = "\u{e1aa}";
    pub const SMALLER: &str = "\u{e464}";
    pub const LARGER: &str = "\u{e2ca}";
    pub const MAP: &str = "\u{e31a}";
    pub const PLAY: &str = "\u{e3d2}";
    pub const STOP: &str = "\u{e46e}";
    pub const SIDE: &str = "\u{ec24}";
    pub const FILM: &str = "\u{e792}";
    pub const PLUS: &str = "\u{e3d4}";
    pub const MINUS: &str = "\u{e32a}";
}

pub static GERMAN: LazyLock<bool> = LazyLock::new(|| {
    std::env::var("FOTOKISTE_LANG")
        .ok()
        .or_else(sys_locale::get_locale)
        .is_some_and(|l| l.to_lowercase().starts_with("de"))
});

pub fn t(en: &'static str, de: &'static str) -> &'static str {
    if *GERMAN { de } else { en }
}

fn month_name(m: u32) -> &'static str {
    const EN: [&str; 12] = [
        "January",
        "February",
        "March",
        "April",
        "May",
        "June",
        "July",
        "August",
        "September",
        "October",
        "November",
        "December",
    ];
    const DE: [&str; 12] = [
        "Januar",
        "Februar",
        "März",
        "April",
        "Mai",
        "Juni",
        "Juli",
        "August",
        "September",
        "Oktober",
        "November",
        "Dezember",
    ];
    let i = (m.clamp(1, 12) - 1) as usize;
    if *GERMAN { DE[i] } else { EN[i] }
}

pub fn count(n: usize) -> String {
    let s = n.to_string();
    let mut out = String::new();
    for (i, c) in s.chars().enumerate() {
        if i > 0 && (s.len() - i) % 3 == 0 {
            out.push(if *GERMAN { '.' } else { ',' });
        }
        out.push(c);
    }
    out
}

pub fn photos_text(n: usize) -> String {
    match n {
        1 => t("1 photo", "1 Foto").into(),
        _ => format!("{} {}", count(n), t("photos", "Fotos")),
    }
}

pub const ACCENT: Color32 = Color32::from_rgb(0x2F, 0x7D, 0xE1);

pub struct Colors {
    pub bg: Color32,
    pub side: Color32,
    pub hover: Color32,
    pub active: Color32,
    pub text: Color32,
    pub dim: Color32,
    pub empty: Color32,
}

impl Colors {
    pub fn of(ui: &Ui) -> Self {
        if ui.visuals().dark_mode {
            Self {
                bg: Color32::from_rgb(0x20, 0x20, 0x22),
                side: Color32::from_rgb(0x19, 0x19, 0x1B),
                hover: Color32::from_rgb(0x2C, 0x2C, 0x2F),
                active: Color32::from_rgb(0x36, 0x36, 0x3A),
                text: Color32::from_rgb(0xF2, 0xF2, 0xF3),
                dim: Color32::from_rgb(0xA0, 0xA0, 0xA6),
                empty: Color32::from_rgb(0x2C, 0x2C, 0x2F),
            }
        } else {
            Self {
                bg: Color32::from_rgb(0xFC, 0xFC, 0xFC),
                side: Color32::from_rgb(0xF2, 0xF3, 0xF5),
                hover: Color32::from_rgb(0xE8, 0xE9, 0xEC),
                active: Color32::from_rgb(0xDE, 0xE0, 0xE4),
                text: Color32::from_rgb(0x1B, 0x1B, 0x1D),
                dim: Color32::from_rgb(0x66, 0x68, 0x6E),
                empty: Color32::from_rgb(0xE9, 0xEA, 0xED),
            }
        }
    }
}

pub fn bold(size: f32) -> FontId {
    FontId::new(size, FontFamily::Name("bold".into()))
}

pub fn icons(size: f32) -> FontId {
    FontId::new(size, FontFamily::Name("icons".into()))
}

struct Viewer {
    path: PathBuf,
    at: usize,
    /// 1.0 = the photo fits the window
    zoom: f32,
    pan: Vec2,
}

/// The map beside the grid. The grid then shows only the photos in view.
struct MapState {
    open: bool,
    view: Option<View>,
    /// Photos of the folder that have a place
    places: Vec<(usize, World)>,
    piles: Vec<Pile>,
    piles_zoom: f64,
    size: Vec2,
    /// What is in view now, since when, and what the grid shows
    seen: Option<Bounds>,
    seen_since: Instant,
    shown: Option<Bounds>,
    /// A pile that cannot be split any further was clicked
    picked: Option<Bounds>,
    hovered: bool,
    tiles: Tiles,
}

impl MapState {
    fn area(&self) -> Option<Bounds> {
        self.picked.or(self.seen)
    }
}

enum Note {
    Say(String),
}

pub enum Act {
    Open(usize),
    OpenPath(PathBuf),
    ShowMap(bool),
    ShowPlace(World),
    Toggle(usize),
    RangeTo(usize),
    ToggleMonth(std::ops::Range<usize>),
    Copy(Vec<PathBuf>),
    Drag(Vec<PathBuf>, Arc<Photo>),
    AskDelete(Vec<PathBuf>),
    AskVideos(Vec<PathBuf>),
    Rotate(Vec<PathBuf>, bool),
    Reveal(PathBuf),
    ClearSelection,
}

pub struct App {
    pub dirs: Dirs,
    pub cfg: Config,
    pub lib: Library,
    pub images: Images,

    pub all: List,
    seen_version: usize,
    /// Photos in the chosen folder
    pool: Vec<Arc<Photo>>,
    /// The ones the grid shows: all of them, or those in view on the map
    items: Vec<Arc<Photo>>,
    folder: Option<PathBuf>,
    /// Photos below each folder, and each folder's subfolders
    counts: BTreeMap<PathBuf, usize>,
    children: HashMap<PathBuf, Vec<PathBuf>>,
    open_folders: HashSet<PathBuf>,

    layout: Layout,
    laid_out: (f32, f32),
    scroll: f32,
    scroll_to: Option<f32>,
    view_h: f32,
    hovered: Option<usize>,

    pub selected: HashSet<PathBuf>,
    last_click: Option<usize>,
    viewer: Option<Viewer>,
    map: MapState,
    pub dups: Option<crate::dupview::Dups>,
    pub dups_open: bool,
    /// Show only motion photos
    only_motion: bool,
    /// Number of motion photos and size of their videos
    motion: (usize, u64),
    pub player: Option<crate::motion::Player>,
    pub ask_video: Option<crate::motionview::Ask>,
    pub job: Option<Arc<crate::motionview::Job>>,
    ask_delete: Option<Vec<PathBuf>>,

    drag: Option<(Vec<PathBuf>, Arc<Photo>)>,
    /// The system swallows the mouse release that ends a drag.
    release_mouse: Arc<AtomicBool>,

    notes: Receiver<Note>,
    note_tx: Sender<Note>,
    toast: Option<(String, Instant)>,
    was_busy: bool,
    cleaned: bool,
    had_focus: bool,
}

impl App {
    pub fn new(cc: &eframe::CreationContext) -> Self {
        let ctx = &cc.egui_ctx;
        style(ctx);
        let dirs = Dirs::find();
        let mut cfg = Config::load(&dirs);
        cfg.row_height = cfg.row_height.clamp(90.0, 420.0);
        apply_theme(ctx, &cfg.theme);
        let wake = {
            let ctx = ctx.clone();
            move || ctx.request_repaint()
        };
        let (note_tx, notes) = unbounded();
        let map = MapState {
            open: false,
            view: None,
            places: vec![],
            piles: vec![],
            piles_zoom: -1.0,
            size: Vec2::ZERO,
            seen: None,
            seen_since: Instant::now(),
            shown: None,
            picked: None,
            hovered: false,
            tiles: Tiles::new(ctx.clone(), dirs.cache.join("map"), cfg.map_url.clone()),
        };
        Self {
            lib: Library::start(&dirs, cfg.folders.clone(), wake),
            images: Images::new(ctx.clone(), dirs.cache.join("small")),
            open_folders: cfg.folders.iter().cloned().collect(),
            dirs,
            cfg,
            all: Default::default(),
            seen_version: 0,
            pool: vec![],
            items: vec![],
            folder: None,
            counts: Default::default(),
            children: Default::default(),
            layout: Default::default(),
            laid_out: (0.0, 0.0),
            scroll: 0.0,
            scroll_to: None,
            view_h: 0.0,
            hovered: None,
            selected: Default::default(),
            last_click: None,
            viewer: None,
            map,
            dups: None,
            dups_open: false,
            only_motion: false,
            motion: (0, 0),
            player: None,
            ask_video: None,
            job: None,
            ask_delete: None,
            drag: None,
            release_mouse: Default::default(),
            notes,
            note_tx,
            toast: None,
            was_busy: true,
            cleaned: false,
            had_focus: true,
        }
    }

    // ------------------------------------------------------------ data

    fn refresh(&mut self) {
        let v = self.lib.version.load(Ordering::Acquire);
        if v != self.seen_version {
            self.seen_version = v;
            self.all = self.lib.list();
            self.motion = self
                .all
                .iter()
                .filter(|p| p.video > 0)
                .fold((0, 0), |(n, b), p| (n + 1, b + p.video));
            self.count_folders();
            self.filter();
            self.refresh_dups();
        }
        let busy = self.lib.busy.load(Ordering::Relaxed);
        if self.was_busy && !busy {
            self.images.prepare(&self.all);
            if !self.cleaned && self.cfg.folders.iter().all(|f| f.is_dir()) {
                self.images.clean(&self.all);
                self.cleaned = true;
            }
        }
        self.was_busy = busy;
    }

    fn count_folders(&mut self) {
        let mut direct: HashMap<&Path, usize> = HashMap::new();
        for p in self.all.iter() {
            *direct
                .entry(p.path.parent().unwrap_or(&p.path))
                .or_default() += 1;
        }
        self.counts.clear();
        self.children.clear();
        for (dir, n) in direct {
            for d in dir.ancestors() {
                if !self.cfg.folders.iter().any(|f| d.starts_with(f)) {
                    break;
                }
                *self.counts.entry(d.to_owned()).or_default() += n;
            }
        }
        for d in self.counts.keys() {
            if let Some(parent) = d.parent() {
                self.children
                    .entry(parent.to_owned())
                    .or_default()
                    .push(d.clone());
            }
        }
        for c in self.children.values_mut() {
            c.sort_by_key(|p| p.to_string_lossy().to_lowercase());
        }
    }

    fn filter(&mut self) {
        // Keep the photo at the top of the window where it is.
        let anchor = (self.scroll > 1.0)
            .then(|| self.anchor())
            .flatten()
            .map(|(i, d)| (self.items[i].path.clone(), d));
        self.pool = match &self.folder {
            None if self.only_motion => self.all.iter().filter(|p| p.video > 0).cloned().collect(),
            None => self.all.to_vec(),
            Some(f) => self
                .all
                .iter()
                .filter(|p| p.path.starts_with(f))
                .cloned()
                .collect(),
        };
        self.map.places = self
            .pool
            .iter()
            .enumerate()
            .filter_map(|(i, p)| p.gps.map(|(lat, lon)| (i, map::project(lat, lon))))
            .collect();
        self.map.piles_zoom = -1.0;
        self.map.shown = self.map.open.then(|| self.map.area()).flatten();
        self.items = if self.map.open {
            let area = self.map.shown;
            self.map
                .places
                .iter()
                .filter(|(_, w)| area.is_none_or(|a| a.contains(*w)))
                .map(|(i, _)| self.pool[*i].clone())
                .collect()
        } else {
            self.pool.clone()
        };
        if !self.selected.is_empty() {
            let mut left = HashSet::new();
            for p in &self.items {
                if self.selected.contains(&p.path) {
                    left.insert(p.path.clone());
                }
            }
            self.selected = left;
        }
        self.last_click = None;
        self.hovered = None;
        self.lay_out();
        if let Some((path, d)) = anchor {
            let i = self.items.iter().position(|p| p.path == path);
            match i.and_then(|i| self.layout.row_of(i)) {
                Some(r) => self.scroll_to = Some(r.y + d),
                None if self.map.open => self.scroll_to = Some(0.0),
                None => {}
            }
        }
        if let Some(v) = &mut self.viewer {
            match self.items.iter().position(|p| p.path == v.path) {
                Some(i) => v.at = i,
                None if self.items.is_empty() => self.viewer = None,
                None => {
                    // The photo is gone: show its successor.
                    v.at = v.at.min(self.items.len() - 1);
                    v.path = self.items[v.at].path.clone();
                    (v.zoom, v.pan) = (1.0, Vec2::ZERO);
                }
            }
        }
    }

    fn lay_out(&mut self) {
        let (w, h) = self.laid_out;
        self.layout = if w > 0.0 {
            Layout::new(&self.items, w, h)
        } else {
            Layout::default()
        };
    }

    /// First photo in view and how far its row is scrolled out.
    fn anchor(&self) -> Option<(usize, f32)> {
        let r = self.layout.visible(self.scroll, f32::MAX);
        let row = self.layout.rows[r].iter().find(|r| r.title.is_none())?;
        Some((row.items.start, self.scroll - row.y))
    }

    fn set_folders(&mut self) {
        self.cfg.save(&self.dirs);
        self.lib.busy.store(true, Ordering::Relaxed);
        self.was_busy = true;
        let _ = self.lib.tx.send(Cmd::Folders(self.cfg.folders.clone()));
    }

    fn add_folder(&mut self, f: PathBuf) {
        if !self.cfg.folders.contains(&f) {
            self.open_folders.insert(f.clone());
            self.cfg.folders.push(f);
            self.set_folders();
        }
    }

    fn pick_folder(&mut self, frame: &eframe::Frame) {
        let mut d = rfd::FileDialog::new()
            .set_title(t("Choose photo folders", "Fotoordner auswählen"))
            .set_parent(frame);
        let home = std::env::var_os(if cfg!(windows) { "USERPROFILE" } else { "HOME" });
        if let Some(h) = home.map(PathBuf::from) {
            let cloud = h.join("Nextcloud");
            d = d.set_directory(if cloud.is_dir() { cloud } else { h });
        }
        for f in d.pick_folders().unwrap_or_default() {
            self.add_folder(f);
        }
    }

    // ------------------------------------------------------------ actions

    pub fn say(&mut self, s: impl Into<String>) {
        self.toast = Some((s.into(), Instant::now()));
    }

    /// Run slow file work without freezing the window.
    fn background(&self, ctx: &egui::Context, f: impl FnOnce() -> String + Send + 'static) {
        let (tx, ctx) = (self.note_tx.clone(), ctx.clone());
        std::thread::spawn(move || {
            let _ = tx.send(Note::Say(f()));
            ctx.request_repaint();
        });
    }

    fn selection_or(&self, i: usize) -> Vec<PathBuf> {
        let p = &self.items[i].path;
        if self.selected.contains(p) {
            self.selected_in_order()
        } else {
            vec![p.clone()]
        }
    }

    fn selected_in_order(&self) -> Vec<PathBuf> {
        self.items
            .iter()
            .filter(|p| self.selected.contains(&p.path))
            .map(|p| p.path.clone())
            .collect()
    }

    fn act(&mut self, ctx: &egui::Context, a: Act) {
        match a {
            Act::Open(i) => {
                self.viewer = Some(Viewer {
                    path: self.items[i].path.clone(),
                    at: i,
                    zoom: 1.0,
                    pan: Vec2::ZERO,
                })
            }
            Act::OpenPath(path) => {
                self.filter();
                if let Some(i) = self.items.iter().position(|p| p.path == path) {
                    self.act(ctx, Act::Open(i));
                }
            }
            Act::ShowMap(open) => {
                self.map.open = open;
                self.map.picked = None;
                self.filter();
                self.scroll_to = Some(0.0);
            }
            Act::ShowPlace(w) => {
                self.viewer = None;
                self.map.view = Some(View {
                    center: w,
                    zoom: 15.0,
                });
                self.map.seen = None;
                self.act(ctx, Act::ShowMap(true));
            }
            Act::Toggle(i) => {
                let p = self.items[i].path.clone();
                if !self.selected.remove(&p) {
                    self.selected.insert(p);
                }
                self.last_click = Some(i);
            }
            Act::RangeTo(i) => {
                let from = self.last_click.unwrap_or(i);
                for p in &self.items[from.min(i)..=from.max(i)] {
                    self.selected.insert(p.path.clone());
                }
                self.last_click = Some(i);
            }
            Act::ToggleMonth(r) => {
                let all = self.items[r.clone()]
                    .iter()
                    .all(|p| self.selected.contains(&p.path));
                for p in &self.items[r] {
                    if all {
                        self.selected.remove(&p.path);
                    } else {
                        self.selected.insert(p.path.clone());
                    }
                }
            }
            Act::ClearSelection => self.selected.clear(),
            Act::Copy(paths) if paths.is_empty() => {}
            Act::Copy(paths) => {
                let n = paths.len();
                self.background(ctx, move || match platform::copy(&paths) {
                    Ok(()) => format!("{} {}", photos_text(n), t("copied", "kopiert")),
                    Err(e) => format!("{}: {e}", t("Could not copy", "Kopieren fehlgeschlagen")),
                });
            }
            Act::Drag(paths, p) => self.drag = Some((paths, p)),
            Act::AskDelete(paths) => {
                if !paths.is_empty() {
                    self.ask_delete = Some(paths);
                }
            }
            Act::AskVideos(paths) => self.ask_remove_videos(&paths),
            Act::Rotate(paths, clockwise) => {
                let total = paths.len();
                let ok: Vec<_> = paths.into_iter().filter(|p| meta::can_rotate(p)).collect();
                if ok.is_empty() {
                    if total > 0 {
                        self.say(t(
                            "Only JPEG and PNG photos can be rotated",
                            "Nur JPEG- und PNG-Fotos lassen sich drehen",
                        ));
                    }
                    return;
                }
                let lib = self.lib.tx.clone();
                self.background(ctx, move || {
                    let errors: Vec<_> = ok
                        .iter()
                        .filter_map(|p| meta::rotate(p, clockwise).err())
                        .collect();
                    let done = ok.len() - errors.len();
                    let _ = lib.send(Cmd::Touched(ok));
                    match errors.first() {
                        Some(e) => {
                            format!("{}: {e}", t("Could not rotate", "Drehen fehlgeschlagen"))
                        }
                        None if done < total => format!(
                            "{} {} ({} {})",
                            photos_text(done),
                            t("rotated", "gedreht"),
                            total - done,
                            t("skipped: other file type", "übersprungen: anderer Dateityp")
                        ),
                        None => format!("{} {}", photos_text(done), t("rotated", "gedreht")),
                    }
                });
            }
            Act::Reveal(p) => platform::reveal(&p),
        }
    }

    fn delete(&mut self, ctx: &egui::Context, paths: Vec<PathBuf>) {
        let lib = self.lib.tx.clone();
        self.selected.clear();
        self.background(ctx, move || {
            let n = paths.len();
            let r = platform::trash(&paths);
            let _ = lib.send(Cmd::Touched(paths));
            match r {
                Ok(()) => format!(
                    "{} {}",
                    photos_text(n),
                    t("moved to the trash", "in den Papierkorb verschoben")
                ),
                Err(e) => format!("{}: {e}", t("Could not delete", "Löschen fehlgeschlagen")),
            }
        });
    }

    // ------------------------------------------------------------ side bar

    fn side_bar(&mut self, ui: &mut Ui, frame: &eframe::Frame) {
        let c = Colors::of(ui);
        ui.spacing_mut().item_spacing.y = 2.0;
        ui.add_space(10.0);
        let mut choose: Option<Option<PathBuf>> = None;
        let mut motion = false;
        let mut remove = None;
        let r = side_row(
            ui,
            &c,
            0,
            None,
            icon::IMAGES,
            t("All photos", "Alle Fotos"),
            self.all.len(),
            self.folder.is_none() && !self.dups_open && !self.only_motion,
        );
        if r.0.clicked() {
            choose = Some(None);
        }
        if self.motion.0 > 0 || self.only_motion {
            let r = side_row(
                ui,
                &c,
                0,
                None,
                icon::FILM,
                t("Motion photos", "Bewegte Fotos"),
                self.motion.0,
                self.only_motion && !self.dups_open,
            );
            if r.0.clicked() {
                choose = Some(None);
                motion = true;
            }
        }
        let n = self.dup_count();
        let r = side_row(
            ui,
            &c,
            0,
            None,
            icon::COPY,
            t("Duplicates", "Duplikate"),
            n,
            self.dups_open,
        );
        if r.0.clicked() {
            self.open_dups(ui.ctx());
        }
        ui.add_space(12.0);
        ui.horizontal(|ui| {
            ui.add_space(14.0);
            ui.label(
                egui::RichText::new(t("Folders", "Ordner"))
                    .font(bold(12.0))
                    .color(c.dim),
            );
        });
        ui.add_space(2.0);

        let bottom = 78.0;
        egui::ScrollArea::vertical()
            .max_height((ui.available_height() - bottom).max(60.0))
            .auto_shrink([false, false])
            .show(ui, |ui| {
                for root in self.cfg.folders.clone() {
                    self.folder_rows(ui, &c, &root, 0, &mut choose, &mut remove);
                }
                if side_row(
                    ui,
                    &c,
                    0,
                    None,
                    icon::FOLDER_ADD,
                    t("Add folder…", "Ordner hinzufügen…"),
                    0,
                    false,
                )
                .0
                .clicked()
                {
                    self.pick_folder(frame);
                }
            });

        if let Some(f) = choose {
            self.folder = f;
            self.only_motion = motion;
            self.dups_open = false;
            self.map.view = None;
            self.map.seen = None;
            self.map.picked = None;
            self.selected.clear();
            self.scroll = 0.0;
            self.scroll_to = Some(0.0);
            self.filter();
        }
        if let Some(f) = remove {
            self.cfg.folders.retain(|x| *x != f);
            if self.folder.as_ref().is_some_and(|x| x.starts_with(&f)) {
                self.folder = None;
            }
            self.set_folders();
        }

        ui.with_layout(egui::Layout::bottom_up(egui::Align::Min), |ui| {
            ui.add_space(10.0);
            let (sym, name, next) = match self.cfg.theme.as_str() {
                "light" => (icon::SUN, t("Light", "Hell"), "dark"),
                "dark" => (icon::MOON, t("Dark", "Dunkel"), "system"),
                _ => (icon::HALF, t("Like the system", "Wie das System"), "light"),
            };
            if side_row(ui, &c, 0, None, sym, name, 0, false).0.clicked() {
                self.cfg.theme = next.into();
                apply_theme(ui.ctx(), next);
                self.cfg.save(&self.dirs);
            }
            if self.lib.busy.load(Ordering::Relaxed) && !self.cfg.folders.is_empty() {
                ui.horizontal(|ui| {
                    ui.add_space(16.0);
                    ui.add(egui::Spinner::new().size(12.0).color(c.dim));
                    ui.label(
                        egui::RichText::new(t("Updating…", "Wird aktualisiert…"))
                            .size(12.0)
                            .color(c.dim),
                    );
                });
            }
        });
    }

    fn folder_rows(
        &mut self,
        ui: &mut Ui,
        c: &Colors,
        dir: &Path,
        depth: usize,
        choose: &mut Option<Option<PathBuf>>,
        remove: &mut Option<PathBuf>,
    ) {
        let kids = self.children.get(dir).cloned().unwrap_or_default();
        let open = self.open_folders.contains(dir);
        let name = dir
            .file_name()
            .unwrap_or(dir.as_os_str())
            .to_string_lossy()
            .into_owned();
        let n = self.counts.get(dir).copied().unwrap_or(0);
        let arrow = (!kids.is_empty()).then_some(open);
        let (r, toggled) = side_row(
            ui,
            c,
            depth,
            arrow,
            icon::FOLDER,
            &name,
            n,
            self.folder.as_deref() == Some(dir) && !self.dups_open,
        );
        if toggled {
            if !self.open_folders.remove(dir) {
                self.open_folders.insert(dir.to_owned());
            }
        } else if r.clicked() {
            *choose = Some(Some(dir.to_owned()));
        }
        r.context_menu(|ui| {
            if ui
                .button(t("Show in file manager", "Im Dateimanager zeigen"))
                .clicked()
            {
                platform::reveal(dir);
            }
            if depth == 0
                && ui
                    .button(t("Remove from Fotokiste", "Aus Fotokiste entfernen"))
                    .on_hover_text(t(
                        "The files stay where they are",
                        "Die Dateien bleiben erhalten",
                    ))
                    .clicked()
            {
                *remove = Some(dir.to_owned());
            }
        });
        if open {
            for k in kids {
                self.folder_rows(ui, c, &k, depth + 1, choose, remove);
            }
        }
    }

    // ------------------------------------------------------------ grid

    /// Folds the side bar away, or brings it back.
    pub fn side_toggle(&mut self, ui: &mut Ui, c: &Colors) {
        ui.add_space(8.0);
        let mac = cfg!(target_os = "macos");
        let tip = match (self.cfg.side_hidden, mac) {
            (true, true) => t("Show folders (Cmd+B)", "Ordnerleiste zeigen (Cmd+B)"),
            (true, false) => t("Show folders (Ctrl+B)", "Ordnerleiste zeigen (Strg+B)"),
            (false, true) => t("Hide folders (Cmd+B)", "Ordnerleiste einklappen (Cmd+B)"),
            (false, false) => t("Hide folders (Ctrl+B)", "Ordnerleiste einklappen (Strg+B)"),
        };
        if tool(ui, c, icon::SIDE, tip) {
            self.fold_side();
        }
    }

    fn fold_side(&mut self) {
        self.cfg.side_hidden = !self.cfg.side_hidden;
        self.cfg.save(&self.dirs);
    }

    fn top_bar(&mut self, ui: &mut Ui, acts: &mut Vec<Act>) {
        let c = Colors::of(ui);
        ui.horizontal_centered(|ui| {
            self.side_toggle(ui, &c);
            if self.selected.is_empty() {
                let name = match &self.folder {
                    None if self.only_motion => t("Motion photos", "Bewegte Fotos").to_owned(),
                    None => t("All photos", "Alle Fotos").to_owned(),
                    Some(f) => f
                        .file_name()
                        .unwrap_or(f.as_os_str())
                        .to_string_lossy()
                        .into(),
                };
                ui.label(egui::RichText::new(name).font(bold(19.0)).color(c.text));
                let mut n = photos_text(self.items.len());
                if self.map.picked.is_some() {
                    n = format!("{n} {}", t("at this place", "an diesem Ort"));
                } else if self.map.open {
                    n = format!("{n} {}", t("in view", "im Ausschnitt"));
                }
                if self.only_motion && !self.map.open {
                    n = format!("{n} · {} Video", crate::dupview::size_text(self.motion.1));
                }
                ui.label(egui::RichText::new(n).color(c.dim));
                if self.only_motion && !self.items.is_empty() {
                    ui.add_space(6.0);
                    if ui.button(t("Select all", "Alle auswählen")).clicked() {
                        acts.push(Act::ToggleMonth(0..self.items.len()));
                    }
                }
            } else {
                let paths = self.selected_in_order();
                if tool(
                    ui,
                    &c,
                    icon::CLOSE,
                    t("Clear selection (Esc)", "Auswahl aufheben (Esc)"),
                ) {
                    acts.push(Act::ClearSelection);
                }
                ui.label(
                    egui::RichText::new(format!(
                        "{} {}",
                        photos_text(paths.len()),
                        t("selected", "ausgewählt")
                    ))
                    .font(bold(15.0))
                    .color(c.text),
                );
                ui.add_space(10.0);
                if tool(ui, &c, icon::COPY, t("Copy", "Kopieren")) {
                    acts.push(Act::Copy(paths.clone()));
                }
                if tool(
                    ui,
                    &c,
                    icon::TURN_LEFT,
                    t("Rotate left", "Nach links drehen"),
                ) {
                    acts.push(Act::Rotate(paths.clone(), false));
                }
                if tool(
                    ui,
                    &c,
                    icon::TURN_RIGHT,
                    t("Rotate right", "Nach rechts drehen"),
                ) {
                    acts.push(Act::Rotate(paths.clone(), true));
                }
                let videos: u64 = self
                    .items
                    .iter()
                    .filter(|p| p.video > 0 && self.selected.contains(&p.path))
                    .map(|p| p.video)
                    .sum();
                if videos > 0 {
                    let text = format!(
                        "{} (−{})",
                        t("Remove video", "Video entfernen"),
                        crate::dupview::size_text(videos)
                    );
                    if ui.button(&text).clicked() {
                        acts.push(Act::AskVideos(paths.clone()));
                    }
                }
                if tool(ui, &c, icon::TRASH, t("Delete", "Löschen")) {
                    acts.push(Act::AskDelete(paths));
                }
            }
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                ui.add_space(14.0);
                ui.label(
                    egui::RichText::new(icon::LARGER)
                        .font(icons(20.0))
                        .color(c.dim),
                );
                let mut h = self.cfg.row_height;
                ui.spacing_mut().slider_width = 120.0;
                let r = ui.add(egui::Slider::new(&mut h, 90.0..=420.0).show_value(false));
                if r.changed() {
                    self.cfg.row_height = h;
                }
                if r.drag_stopped() {
                    self.cfg.save(&self.dirs);
                }
                ui.label(
                    egui::RichText::new(icon::SMALLER)
                        .font(icons(16.0))
                        .color(c.dim),
                );
                ui.add_space(8.0);
                if map_button(ui, &c, self.map.open) {
                    acts.push(Act::ShowMap(!self.map.open));
                }
            });
        });
    }

    fn grid(&mut self, ui: &mut Ui, acts: &mut Vec<Act>) {
        let c = Colors::of(ui);
        let area = ui.available_rect_before_wrap();
        let strip_w = 58.0;
        let left = 14.0;
        let width = (area.width() - strip_w - left).max(120.0).floor();
        self.view_h = area.height();

        let want = (width, self.cfg.row_height);
        if want != self.laid_out {
            let anchor = (self.scroll > 1.0).then(|| self.anchor()).flatten();
            self.laid_out = want;
            self.lay_out();
            if let Some((i, _)) = anchor
                && let Some(r) = self.layout.row_of(i)
            {
                self.scroll_to = Some(r.y);
            }
        }

        // Keys for moving through the list
        if self.viewer.is_none() && self.ask_delete.is_none() && self.ask_video.is_none() {
            let page = self.view_h * 0.9;
            let go = ui.input(|i| {
                [
                    (Key::PageDown, self.scroll + page),
                    (Key::Space, self.scroll + page),
                    (Key::PageUp, self.scroll - page),
                    (Key::ArrowDown, self.scroll + self.cfg.row_height),
                    (Key::ArrowUp, self.scroll - self.cfg.row_height),
                    (Key::Home, 0.0),
                    (Key::End, self.layout.height),
                ]
                .into_iter()
                .find(|(k, _)| i.key_pressed(*k))
            });
            if let Some((_, y)) = go {
                self.scroll_to = Some(y);
            }
        }

        let grid_rect = Rect::from_min_max(area.min, pos2(area.max.x - strip_w, area.max.y));
        let mut child = ui.new_child(egui::UiBuilder::new().max_rect(grid_rect));
        child.spacing_mut().scroll.fade.strength = 0.0;
        let mut scroller = egui::ScrollArea::vertical()
            .id_salt("grid")
            .auto_shrink([false, false])
            .scroll_bar_visibility(egui::scroll_area::ScrollBarVisibility::AlwaysHidden)
            .scroll_source(egui::scroll_area::ScrollSource::MOUSE_WHEEL);
        if let Some(y) = self.scroll_to.take() {
            let max = (self.layout.height - self.view_h).max(0.0);
            scroller = scroller.vertical_scroll_offset(y.clamp(0.0, max));
        }
        self.hovered = None;
        let height = self.layout.height;
        let out = scroller.show_viewport(&mut child, |ui, view| {
            ui.set_height(height);
            ui.set_width(grid_rect.width());
            let origin = ui.min_rect().min + vec2(left, 0.0);
            self.rows(ui, &c, origin, view, acts);
        });
        let moved = out.state.clamped_offset().y - self.scroll;
        self.scroll = out.state.clamped_offset().y;
        // Load what comes next in the scrolling direction, after what is visible.
        let ahead = if moved < 0.0 {
            (self.scroll - self.view_h, self.scroll)
        } else {
            (self.scroll + self.view_h, self.scroll + 2.0 * self.view_h)
        };
        if self.viewer.is_none() {
            let kind = self.grid_kind(ui.ctx());
            for r in self.layout.visible(ahead.0, ahead.1) {
                let row = &self.layout.rows[r];
                if row.title.is_none() {
                    for i in row.items.clone() {
                        if !self.items[i].cloud {
                            self.images.get(&self.items[i], kind);
                        }
                    }
                }
            }
        }
        self.time_strip(
            ui,
            &c,
            Rect::from_min_max(pos2(area.max.x - strip_w, area.min.y), area.max),
        );
    }

    fn grid_kind(&self, ctx: &egui::Context) -> Kind {
        if self.cfg.row_height * ctx.pixels_per_point() <= 200.0 {
            Kind::Small
        } else {
            Kind::Thumb
        }
    }

    fn rows(&mut self, ui: &mut Ui, c: &Colors, origin: Pos2, view: Rect, acts: &mut Vec<Act>) {
        let kind = self.grid_kind(ui.ctx());
        let picking = !self.selected.is_empty();
        let mods = ui.input(|i| i.modifiers);
        for r in self.layout.visible(view.min.y, view.max.y) {
            let (y, h, items, title) = {
                let r = &self.layout.rows[r];
                (r.y, r.h, r.items.clone(), r.title)
            };
            if let Some((year, m)) = title {
                let rect = Rect::from_min_size(origin + vec2(0.0, y), vec2(self.laid_out.0, h));
                let id = ui.scope_id().with(("month", year, m));
                let label = format!("{} {year}", month_name(m));
                let res = ui.interact(rect.with_max_x(rect.min.x + 300.0), id, Sense::click());
                let end = ui.painter().text(
                    pos2(rect.min.x + 2.0, rect.max.y - 10.0),
                    Align2::LEFT_BOTTOM,
                    label,
                    bold(16.0),
                    c.text,
                );
                if res.hovered() {
                    ui.painter().text(
                        pos2(end.max.x + 10.0, rect.max.y - 11.0),
                        Align2::LEFT_BOTTOM,
                        t("Select all", "Alle auswählen"),
                        FontId::proportional(12.5),
                        ACCENT,
                    );
                }
                if res.clicked() {
                    acts.push(Act::ToggleMonth(items));
                }
                continue;
            }
            for i in items {
                let (x, w) = self.layout.cells[i];
                let rect = Rect::from_min_size(origin + vec2(x, y), vec2(w, h));
                let p = self.items[i].clone();
                let chosen = self.selected.contains(&p.path);
                let res = ui.interact(rect, ui.scope_id().with(&p.path), Sense::click_and_drag());
                let over = res.hovered();

                let small = if chosen { rect.shrink(6.0) } else { rect };
                self.tile(ui, c, &p, kind, small);
                if p.video > 0 {
                    crate::motionview::sign(ui, small);
                }
                if over && !chosen {
                    ui.painter()
                        .rect_filled(rect, 5.0, Color32::from_black_alpha(28));
                }
                if chosen {
                    ui.painter().rect_stroke(
                        rect.shrink(2.0),
                        7.0,
                        Stroke::new(3.0, ACCENT),
                        StrokeKind::Middle,
                    );
                }

                // Check mark
                let mark =
                    Rect::from_center_size(rect.right_top() + vec2(-18.0, 18.0), Vec2::splat(22.0));
                let on_mark = over
                    && ui
                        .input(|i| i.pointer.interact_pos())
                        .is_some_and(|m| mark.expand(7.0).contains(m));
                if over || chosen {
                    let fill = if chosen {
                        ACCENT
                    } else {
                        Color32::from_black_alpha(if on_mark { 150 } else { 90 })
                    };
                    ui.painter().rect_filled(mark, 6.0, fill);
                    ui.painter().rect_stroke(
                        mark,
                        6.0,
                        Stroke::new(1.5, Color32::WHITE),
                        StrokeKind::Inside,
                    );
                    if chosen || on_mark {
                        ui.painter().text(
                            mark.center(),
                            Align2::CENTER_CENTER,
                            icon::CHECK,
                            icons(14.0),
                            Color32::WHITE,
                        );
                    }
                }
                if over {
                    self.hovered = Some(i);
                    ui.ctx().set_cursor_icon(CursorIcon::PointingHand);
                }
                if res.clicked() {
                    acts.push(if mods.shift {
                        Act::RangeTo(i)
                    } else if on_mark || picking || mods.command {
                        Act::Toggle(i)
                    } else {
                        Act::Open(i)
                    });
                }
                if res.drag_started_by(egui::PointerButton::Primary) {
                    acts.push(Act::Drag(self.selection_or(i), p.clone()));
                }
                res.context_menu(|ui| {
                    let sel = self.selection_or(i);
                    if ui.button(t("Open", "Öffnen")).clicked() {
                        acts.push(Act::Open(i));
                    }
                    photo_menu(ui, sel, &p, acts);
                });
            }
        }
    }

    fn tile(&mut self, ui: &Ui, c: &Colors, p: &Arc<Photo>, kind: Kind, rect: Rect) {
        let symbol = |s: &str| {
            ui.painter().rect_filled(rect, 5.0, c.empty);
            ui.painter().text(
                rect.center() - vec2(0.0, 8.0),
                Align2::CENTER_CENTER,
                s,
                icons(26.0),
                c.dim,
            );
            let font = FontId::proportional(11.0);
            let mut job = egui::text::LayoutJob::simple_singleline(p.name(), font, c.dim);
            job.wrap = egui::text::TextWrapping::truncate_at_width(rect.width() - 12.0);
            let g = ui.painter().layout_job(job);
            ui.painter().galley(
                pos2(rect.center().x - g.size().x / 2.0, rect.center().y + 12.0),
                g,
                c.dim,
            );
        };
        if p.cloud {
            return symbol(icon::CLOUD);
        }
        let fallback = self.images.any(p);
        match self.images.get(p, kind) {
            Look::Ready(tex) => paint_cover(ui, tex, rect),
            Look::Broken => symbol(icon::BROKEN),
            Look::Loading => match fallback {
                Some(tex) => paint_cover(ui, &tex, rect),
                None => {
                    ui.painter().rect_filled(rect, 5.0, c.empty);
                }
            },
        }
    }

    /// Years on the right: click or drag to jump through time.
    fn time_strip(&mut self, ui: &mut Ui, c: &Colors, rect: Rect) {
        let max = self.layout.height - self.view_h;
        if self.items.is_empty() || max <= 0.0 {
            return;
        }
        let track = rect.shrink2(vec2(0.0, 14.0));
        let to_y = |s: f32| track.min.y + (s / max).clamp(0.0, 1.0) * track.height();
        let res = ui.interact(rect, ui.scope_id().with("time"), Sense::click_and_drag());
        let mut last_year = None;
        let mut free_from = f32::MIN;
        for r in self.layout.rows.iter() {
            let Some((year, _)) = r.title else { continue };
            let y = to_y(r.y);
            if last_year != Some(year) {
                last_year = Some(year);
                if y >= free_from {
                    ui.painter().text(
                        pos2(rect.max.x - 12.0, y),
                        Align2::RIGHT_CENTER,
                        year,
                        FontId::proportional(11.5),
                        c.dim,
                    );
                    free_from = y + 17.0;
                }
            } else {
                ui.painter().circle_filled(
                    pos2(rect.max.x - 47.0, y),
                    1.2,
                    c.dim.gamma_multiply(0.5),
                );
            }
        }
        let y = to_y(self.scroll);
        ui.painter().hline(
            rect.max.x - 52.0..=rect.max.x - 42.0,
            y,
            Stroke::new(3.0, ACCENT),
        );
        if let Some(m) = res.hover_pos().or(res.interact_pointer_pos()) {
            let s = ((m.y - track.min.y) / track.height()).clamp(0.0, 1.0) * max;
            let i = self.layout.rows.partition_point(|r| r.y <= s + 1.0).max(1) - 1;
            let title = self.layout.rows[..=i.min(self.layout.rows.len() - 1)]
                .iter()
                .rev()
                .find_map(|r| r.title);
            if let Some((year, mo)) = title {
                let g = ui.painter().layout_no_wrap(
                    format!("{} {year}", month_name(mo)),
                    bold(13.0),
                    Color32::WHITE,
                );
                let size = g.size() + vec2(20.0, 12.0);
                let my =
                    m.y.clamp(rect.min.y + size.y / 2.0, rect.max.y - size.y / 2.0);
                let b =
                    Rect::from_min_size(pos2(rect.max.x - 52.0 - size.x, my - size.y / 2.0), size);
                let top = ui.ctx().layer_painter(egui::LayerId::new(
                    egui::Order::Foreground,
                    ui.scope_id().with("bubble"),
                ));
                top.rect_filled(b, 7.0, Color32::from_rgb(0x30, 0x30, 0x34));
                top.galley(b.min + vec2(10.0, 6.0), g, Color32::WHITE);
            }
            if res.dragged() || res.clicked() || res.is_pointer_button_down_on() {
                self.scroll_to = Some(s);
                ui.ctx().request_repaint();
            }
        }
        // The wheel also works over the strip.
        if res.hovered() {
            let d = ui.input(|i| i.smooth_scroll_delta().y);
            if d != 0.0 {
                self.scroll_to = Some(self.scroll - d);
            }
        }
    }

    // ------------------------------------------------------------ map

    /// Let the grid follow once the map rests for a moment.
    fn follow_map(&mut self, ctx: &egui::Context) {
        const REST: Duration = Duration::from_millis(140);
        if !self.map.open || self.viewer.is_some() || self.map.shown == self.map.area() {
            return;
        }
        match REST.checked_sub(self.map.seen_since.elapsed()) {
            Some(wait) if self.map.shown.is_some() => ctx.request_repaint_after(wait),
            _ => self.filter(),
        }
    }

    fn map_and_grid(&mut self, ui: &mut Ui, acts: &mut Vec<Act>) {
        let width = ui.available_width();
        egui::Panel::right("beside-map")
            .default_size(width * 0.42)
            .size_range(240.0..=(width - 220.0).max(241.0))
            .show_separator_line(false)
            .frame(egui::Frame::NONE)
            .show(ui, |ui| {
                // The grid paints freely, so claim the whole width here.
                ui.expand_to_include_rect(ui.max_rect());
                if self.items.is_empty() {
                    let c = Colors::of(ui);
                    let text = if self.map.places.is_empty() {
                        t(
                            "None of these photos has a place stored",
                            "In keinem dieser Fotos ist ein Ort gespeichert",
                        )
                    } else {
                        t("No photos in this area", "Keine Fotos in diesem Ausschnitt")
                    };
                    ui.centered_and_justified(|ui| {
                        ui.label(egui::RichText::new(text).color(c.dim));
                    });
                } else {
                    self.grid(ui, acts);
                }
            });
        let rect = ui.available_rect_before_wrap();
        self.big_map(ui, rect.shrink2(vec2(6.0, 0.0)), acts);
    }

    fn big_map(&mut self, ui: &mut Ui, rect: Rect, acts: &mut Vec<Act>) {
        let c = Colors::of(ui);
        let m = &mut self.map;
        m.size = rect.size();
        let start = m
            .view
            .unwrap_or_else(|| match Bounds::of(m.places.iter().map(|p| p.1)) {
                Some(b) => View::fit(b, rect.size(), 14.0),
                None => View {
                    center: map::project(48.0, 12.0),
                    zoom: 5.0,
                },
            });
        let mut view = start;
        let res = ui.interact(rect, ui.scope_id().with("map"), Sense::click_and_drag());
        let pointer = ui.input(|i| i.pointer.hover_pos());
        m.hovered = pointer.is_some_and(|p| rect.contains(p));
        if res.dragged() {
            view.pan(res.drag_delta());
            ui.ctx().set_cursor_icon(CursorIcon::Grabbing);
        }
        if m.hovered && self.ask_delete.is_none() {
            let (scroll, pinch) = ui.input(|i| (i.smooth_scroll_delta().y, i.zoom_delta()));
            let by = scroll as f64 * 0.006 + (pinch as f64).log2();
            if by != 0.0 {
                view.zoom_at(rect, pointer.unwrap_or(rect.center()), by);
            }
        }
        if res.double_clicked() {
            view.zoom_at(rect, pointer.unwrap_or(rect.center()), 1.0);
        }
        m.tiles
            .draw(ui.painter(), rect, view, ui.visuals().dark_mode);

        // Piles, the largest on top
        let level = (view.zoom * 2.0).floor() / 2.0;
        if m.piles_zoom != level {
            m.piles_zoom = level;
            m.piles = map::piles(&m.places, level);
            m.piles.reverse();
        }
        let clip = ui.painter().with_clip_rect(rect);
        let mut on_pile = false;
        for p in &m.piles {
            let at = view.to_screen(rect, p.at);
            let b = Rect::from_center_size(at, Vec2::splat(56.0));
            if !rect.expand(30.0).intersects(b) {
                continue;
            }
            let photo = self.pool[p.cover].clone();
            let r = ui.interact(
                b.intersect(rect),
                ui.scope_id().with(("pile", &photo.path)),
                Sense::click(),
            );
            let b = if r.hovered() { b.expand(3.0) } else { b };
            clip.rect_filled(
                b.translate(vec2(0.0, 2.0)).expand(1.0),
                9.0,
                Color32::from_black_alpha(70),
            );
            clip.rect_filled(b, 9.0, Color32::WHITE);
            let inner = b.shrink(3.0);
            let tex = if photo.cloud {
                None
            } else {
                match self.images.get(&photo, Kind::Small) {
                    Look::Ready(t) => Some(t.clone()),
                    _ => self.images.any(&photo),
                }
            };
            match tex {
                Some(t) => {
                    let mut child = ui.new_child(egui::UiBuilder::new().max_rect(rect));
                    child.set_clip_rect(rect);
                    paint_cover(&child, &t, inner);
                }
                None => {
                    clip.rect_filled(inner, 6.0, c.empty);
                }
            }
            if p.n > 1 {
                let g = clip.layout_no_wrap(count(p.n), bold(11.5), Color32::WHITE);
                let size = vec2((g.size().x + 11.0).max(20.0), 20.0);
                let badge = Rect::from_center_size(b.right_top() + vec2(-4.0, 4.0), size);
                clip.rect_filled(badge, 10.0, ACCENT);
                clip.galley(badge.center() - g.size() / 2.0, g, Color32::WHITE);
            }
            if r.hovered() {
                on_pile = true;
                ui.ctx().set_cursor_icon(CursorIcon::PointingHand);
            }
            if r.clicked() {
                if p.n == 1 {
                    acts.push(Act::OpenPath(photo.path.clone()));
                } else {
                    let closer = View::fit(p.bounds, rect.size(), map::MAX_ZOOM - 1.0);
                    if view.zoom >= map::MAX_ZOOM - 1.5 || closer.zoom < view.zoom + 0.3 {
                        m.picked = Some(p.bounds);
                    } else {
                        view = closer;
                    }
                }
            }
        }
        if res.clicked() && !on_pile {
            m.picked = None;
        }

        // Zoom buttons
        for (i, sym, by, tip) in [
            (0, icon::PLUS, 1.0, t("Zoom in", "Vergrößern")),
            (1, icon::MINUS, -1.0, t("Zoom out", "Verkleinern")),
        ] {
            let b = Rect::from_min_size(
                pos2(rect.max.x - 46.0, rect.min.y + 12.0 + 38.0 * i as f32),
                Vec2::splat(34.0),
            );
            let r = ui.interact(b, ui.scope_id().with(tip), Sense::click());
            clip.rect_filled(b, 7.0, if r.hovered() { c.active } else { c.bg });
            clip.text(b.center(), Align2::CENTER_CENTER, sym, icons(17.0), c.text);
            if r.on_hover_text(tip).clicked() {
                view.zoom_at(rect, rect.center(), by);
            }
        }

        credit(ui, rect);
        let missing = self.pool.len() - m.places.len();
        let mut lines = vec![];
        if m.tiles.offline {
            lines.push(
                t(
                    "The map cannot be loaded",
                    "Karte kann nicht geladen werden",
                )
                .to_owned(),
            );
        }
        if missing > 0 {
            lines.push(format!(
                "{} {}",
                photos_text(missing),
                t("without a place", "ohne Ort")
            ));
        }
        for (i, s) in lines.into_iter().enumerate() {
            let g = clip.layout_no_wrap(s, FontId::proportional(12.0), c.text);
            let size = g.size() + vec2(16.0, 8.0);
            let b = Rect::from_min_size(
                pos2(rect.min.x + 10.0, rect.max.y - 34.0 - 28.0 * i as f32),
                size,
            );
            clip.rect_filled(b, 6.0, c.bg);
            clip.galley(b.min + vec2(8.0, 4.0), g, c.text);
        }

        if m.view != Some(view) && m.view.is_some() {
            m.picked = None;
        }
        m.view = Some(view);
        let seen = Some(view.bounds(rect));
        if m.seen != seen {
            m.seen = seen;
            m.seen_since = Instant::now();
            ui.ctx().request_repaint();
        }
    }

    /// The place of the open photo; a click leads to the large map.
    fn small_map(&mut self, ui: &mut Ui, area: Rect, p: &Photo, acts: &mut Vec<Act>) {
        let Some((lat, lon)) = p.gps.filter(|_| self.cfg.small_map) else {
            return;
        };
        let size = vec2(250.0, 170.0);
        let rect = Rect::from_min_size(area.max - size - vec2(16.0, 16.0), size);
        let center = map::project(lat, lon);
        let r = ui.interact(rect, ui.scope_id().with("small-map"), Sense::click());
        ui.painter()
            .rect_filled(rect.expand(3.0), 6.0, Color32::from_gray(0xF0));
        self.map
            .tiles
            .draw(ui.painter(), rect, View { center, zoom: 13.0 }, false);
        let pin = rect.center();
        ui.painter().circle_filled(pin, 9.0, Color32::WHITE);
        ui.painter().circle_filled(pin, 6.5, ACCENT);
        credit(ui, rect);
        if r.on_hover_cursor(CursorIcon::PointingHand)
            .on_hover_text(t("Open the map here", "Karte hier öffnen"))
            .clicked()
        {
            acts.push(Act::ShowPlace(center));
        }
    }

    fn welcome(&mut self, ui: &mut Ui, frame: &eframe::Frame) {
        let c = Colors::of(ui);
        if !self.cfg.folders.is_empty() {
            ui.allocate_ui(vec2(ui.available_width(), 52.0), |ui| {
                ui.horizontal_centered(|ui| self.side_toggle(ui, &c));
            });
        }
        ui.vertical_centered(|ui| {
            ui.add_space((ui.available_height() * 0.3).max(20.0));
            ui.label(egui::RichText::new(icon::IMAGES).font(icons(56.0)).color(c.dim));
            ui.add_space(8.0);
            let (head, text) = if self.cfg.folders.is_empty() {
                (
                    t("Where are your photos?", "Wo liegen deine Fotos?"),
                    t(
                        "Choose one or more folders, for example in your Nextcloud.\nThe photos stay exactly where they are.",
                        "Wähle einen oder mehrere Ordner, zum Beispiel in deiner Nextcloud.\nDie Fotos bleiben genau dort, wo sie sind.",
                    ),
                )
            } else if self.only_motion {
                (t("No motion photos left", "Keine bewegten Fotos mehr"), "")
            } else {
                (t("No photos here", "Keine Fotos hier"), "")
            };
            ui.label(egui::RichText::new(head).font(bold(20.0)).color(c.text));
            ui.label(egui::RichText::new(text).color(c.dim));
            ui.add_space(14.0);
            if self.only_motion {
                return;
            }
            let b = egui::Button::new(
                egui::RichText::new(t("Choose folder", "Ordner auswählen"))
                    .font(bold(14.0))
                    .color(Color32::WHITE),
            )
            .fill(ACCENT)
            .corner_radius(7.0)
            .min_size(vec2(170.0, 38.0));
            if ui.add(b).clicked() {
                self.pick_folder(frame);
            }
        });
    }

    // ------------------------------------------------------------ large view

    fn large(&mut self, ui: &mut Ui, acts: &mut Vec<Act>) {
        let Some(mut v) = self.viewer.take() else {
            return;
        };
        let full = ui.max_rect();
        ui.painter()
            .rect_filled(full, 0.0, Color32::from_rgb(0x14, 0x14, 0x15));
        let c = Colors {
            hover: Color32::from_white_alpha(28),
            text: Color32::from_gray(0xF0),
            dim: Color32::from_gray(0xA8),
            active: Color32::from_white_alpha(40),
            bg: Color32::BLACK,
            side: Color32::BLACK,
            empty: Color32::from_gray(0x28),
        };
        let mut close = false;
        let mut step = 0i64;
        let blocked = self.ask_delete.is_some() || self.ask_video.is_some();

        if !blocked {
            ui.input_mut(|i| {
                close |= i.consume_key(Modifiers::NONE, Key::Escape);
                step += i.count_and_consume_key(Modifiers::NONE, Key::ArrowRight) as i64;
                step += i.count_and_consume_key(Modifiers::NONE, Key::Space) as i64;
                step -= i.count_and_consume_key(Modifiers::NONE, Key::ArrowLeft) as i64;
            });
        }

        let bar_h = 52.0;
        let bar = Rect::from_min_size(full.min, vec2(full.width(), bar_h));
        let area = Rect::from_min_max(pos2(full.min.x, bar.max.y), full.max);
        let p = self.items[v.at].clone();

        // Photo first, controls are drawn above it.
        let res = ui.interact(area, ui.scope_id().with("large"), Sense::click_and_drag());
        let ppp = ui.ctx().pixels_per_point();
        let room = area.shrink(12.0).size();
        let orig = vec2(p.w as f32, p.h as f32) / ppp;
        let fit = (room.x / orig.x).min(room.y / orig.y).min(1.0);
        // Zoom in up to 3 screen pixels per photo pixel.
        let max_zoom = (3.0 / fit).max(1.0);
        let long = (orig * fit).max_elem() * ppp;
        let kind = Kind::Fit(((long / 512.0).ceil() * 512.0) as u32);

        let (scroll, pinch, pointer) = ui.input(|i| {
            (
                i.smooth_scroll_delta().y,
                i.zoom_delta(),
                i.pointer.hover_pos(),
            )
        });
        let mut factor = 1.0;
        if res.hovered() && !blocked {
            factor = pinch * (scroll * 0.002).exp();
        }
        let mut at = pointer
            .filter(|m| area.contains(*m))
            .unwrap_or(area.center());
        if !blocked {
            ui.input(|i| {
                if i.key_pressed(Key::Plus) || i.key_pressed(Key::Equals) {
                    (factor, at) = (1.4, area.center());
                }
                if i.key_pressed(Key::Minus) {
                    (factor, at) = (1.0 / 1.4, area.center());
                }
                if i.key_pressed(Key::Num0) {
                    factor = 0.0;
                }
            });
        }
        if res.double_clicked() {
            factor = if v.zoom > 1.01 {
                0.0
            } else {
                (1.0 / fit).max(2.0)
            };
        }
        if factor != 1.0 {
            let new = (v.zoom * factor).clamp(1.0, max_zoom.max(2.0));
            let k = new / v.zoom;
            let rel = at - area.center();
            v.pan = rel - (rel - v.pan) * k;
            v.zoom = new;
        }
        let zoomed = v.zoom > 1.01;
        if zoomed {
            if res.dragged() {
                v.pan += res.drag_delta();
            }
            ui.ctx().set_cursor_icon(if res.dragged() {
                CursorIcon::Grabbing
            } else {
                CursorIcon::Grab
            });
        } else if res.drag_started_by(egui::PointerButton::Primary) {
            acts.push(Act::Drag(vec![p.path.clone()], p.clone()));
        }
        let size = orig * fit * v.zoom;
        let slack = ((size - area.size()) / 2.0).max(Vec2::ZERO);
        v.pan = v.pan.clamp(-slack, slack);
        let rect = Rect::from_center_size(area.center() + v.pan, size);

        let painter = ui.painter().with_clip_rect(area);
        let uv = Rect::from_min_max(pos2(0.0, 0.0), pos2(1.0, 1.0));
        let small = self.images.any(&p);
        let mut shown = false;
        if zoomed && let Look::Ready(tex) = self.images.get(&p, Kind::Full) {
            painter.image(tex.id(), rect, uv, Color32::WHITE);
            shown = true;
        }
        if !shown {
            match self.images.get(&p, kind) {
                Look::Ready(tex) => {
                    painter.image(tex.id(), rect, uv, Color32::WHITE);
                }
                look => {
                    let broken = matches!(look, Look::Broken);
                    if let Some(tex) = small {
                        painter.image(tex.id(), rect, uv, Color32::WHITE);
                    } else if broken {
                        painter.text(
                            area.center(),
                            Align2::CENTER_CENTER,
                            t(
                                "This photo cannot be displayed",
                                "Dieses Foto kann nicht angezeigt werden",
                            ),
                            FontId::proportional(15.0),
                            c.dim,
                        );
                    } else {
                        let s = Rect::from_center_size(area.center(), Vec2::splat(28.0));
                        egui::Spinner::new().color(c.dim).paint_at(ui, s);
                    }
                }
            }
        }
        self.draw_video(ui, &p, rect);
        // Neighbours, so that paging is immediate.
        for d in [1i64, -1, 2] {
            if let Some(n) = usize::try_from(v.at as i64 + d)
                .ok()
                .and_then(|n| self.items.get(n))
                && !n.cloud
            {
                self.images.get(n, kind);
            }
        }

        res.context_menu(|ui| photo_menu(ui, vec![p.path.clone()], &p, acts));

        // Page buttons near the edges
        for (dir, sym, x) in [
            (-1i64, icon::LEFT, area.min.x + 34.0),
            (1, icon::RIGHT, area.max.x - 34.0),
        ] {
            let target = v.at as i64 + dir;
            if target < 0 || target >= self.items.len() as i64 {
                continue;
            }
            let near = pointer.is_some_and(|m| area.contains(m) && (m.x - x).abs() < 130.0);
            let b = Rect::from_center_size(pos2(x, area.center().y), Vec2::splat(44.0));
            let r = ui.interact(b, ui.scope_id().with(("page", dir)), Sense::click());
            if near || r.hovered() {
                let a = if r.hovered() { 190 } else { 120 };
                ui.painter()
                    .circle_filled(b.center(), 22.0, Color32::from_black_alpha(a));
                ui.painter().text(
                    b.center(),
                    Align2::CENTER_CENTER,
                    sym,
                    icons(22.0),
                    Color32::WHITE,
                );
            }
            if r.clicked() {
                step += dir;
            }
        }

        self.small_map(ui, area, &p, acts);
        self.play_button(ui, &p, area);

        let mut bar_ui = ui.new_child(
            egui::UiBuilder::new()
                .max_rect(bar)
                .layout(egui::Layout::left_to_right(egui::Align::Center)),
        );
        {
            let ui = &mut bar_ui;
            ui.add_space(8.0);
            if tool(ui, &c, icon::BACK, t("Back (Esc)", "Zurück (Esc)")) {
                close = true;
            }
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                ui.add_space(8.0);
                let path = vec![p.path.clone()];
                if tool(ui, &c, icon::TRASH, t("Delete (Del)", "Löschen (Entf)")) {
                    acts.push(Act::AskDelete(path.clone()));
                }
                if tool(
                    ui,
                    &c,
                    icon::REVEAL,
                    t("Show in file manager", "Im Dateimanager zeigen"),
                ) {
                    acts.push(Act::Reveal(p.path.clone()));
                }
                if tool(
                    ui,
                    &c,
                    icon::TURN_RIGHT,
                    t("Rotate right (R)", "Nach rechts drehen (R)"),
                ) {
                    acts.push(Act::Rotate(path.clone(), true));
                }
                if tool(
                    ui,
                    &c,
                    icon::TURN_LEFT,
                    t("Rotate left (Shift+R)", "Nach links drehen (Umschalt+R)"),
                ) {
                    acts.push(Act::Rotate(path.clone(), false));
                }
                if tool(ui, &c, icon::COPY, t("Copy", "Kopieren")) {
                    acts.push(Act::Copy(path));
                }
                let tip = match (p.gps.is_some(), self.cfg.small_map) {
                    (false, _) => t(
                        "No place stored in this photo",
                        "Kein Ort im Foto gespeichert",
                    ),
                    (_, true) => t("Hide small map", "Kleine Karte ausblenden"),
                    _ => t(
                        "Show small map (loads from OpenStreetMap)",
                        "Kleine Karte zeigen (lädt von OpenStreetMap)",
                    ),
                };
                let col = Colors {
                    text: if p.gps.is_some() {
                        c.text
                    } else {
                        Color32::from_gray(0x60)
                    },
                    ..c
                };
                if tool(ui, &col, icon::MAP, tip) && p.gps.is_some() {
                    self.cfg.small_map = !self.cfg.small_map;
                    self.cfg.save(&self.dirs);
                }
                ui.add_space(12.0);
                ui.with_layout(egui::Layout::left_to_right(egui::Align::Center), |ui| {
                    ui.add(
                        egui::Label::new(
                            egui::RichText::new(p.name()).font(bold(14.0)).color(c.text),
                        )
                        .truncate(),
                    );
                    ui.add(
                        egui::Label::new(egui::RichText::new(date_text(&p)).color(c.dim))
                            .truncate(),
                    );
                });
            });
        }

        if step != 0 {
            let to = (v.at as i64 + step).clamp(0, self.items.len() as i64 - 1) as usize;
            if to != v.at {
                v.at = to;
                v.path = self.items[to].path.clone();
                (v.zoom, v.pan) = (1.0, Vec2::ZERO);
                ui.ctx().request_repaint();
            }
        }
        if close {
            // Return to the grid at the photo just seen.
            if let Some(r) = self.layout.row_of(v.at)
                && (r.y < self.scroll || r.y + r.h > self.scroll + self.view_h)
            {
                self.scroll_to = Some(r.y - (self.view_h - r.h) / 2.0);
            }
            ui.ctx().request_repaint();
        } else {
            self.viewer = Some(v);
        }
    }

    // ------------------------------------------------------------ dialogs, keys

    fn dialogs(&mut self, ctx: &egui::Context) {
        let Some(paths) = self.ask_delete.clone() else {
            return;
        };
        let mut answer = None;
        let m = egui::Modal::new(egui::Id::unique("delete"))
            .frame(egui::Frame::popup(&ctx.global_style()).inner_margin(20.0)).show(ctx, |ui| {
            let c = Colors::of(ui);
            ui.set_width(380.0);
            ui.spacing_mut().item_spacing.y = 6.0;
            let head = if *GERMAN {
                format!("{} in den Papierkorb verschieben?", photos_text(paths.len()))
            } else {
                format!("Move {} to the trash?", photos_text(paths.len()))
            };
            ui.label(egui::RichText::new(head).font(bold(16.0)).color(c.text));
            ui.add_space(4.0);
            let places = self.by_folder(&paths);
            for (dir, n) in places.iter().take(8) {
                ui.label(
                    egui::RichText::new(format!("{dir}: {}", count(*n)))
                        .font(bold(13.5))
                        .color(c.text),
                );
            }
            if places.len() > 8 {
                ui.label(
                    egui::RichText::new(format!(
                        "+ {} {}",
                        places.len() - 8,
                        t("more folders", "weitere Ordner")
                    ))
                    .color(c.dim),
                );
            }
            ui.add_space(4.0);
            ui.label(
                egui::RichText::new(t(
                    "If the folder is synchronised, for example with Nextcloud, the photos also disappear on all your other devices.",
                    "Wird der Ordner synchronisiert, zum Beispiel mit Nextcloud, verschwinden die Fotos auch auf allen anderen Geräten.",
                ))
                .color(c.dim),
            );
            ui.add_space(14.0);
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                let b = |s: &str, col: Color32| {
                    egui::Button::new(egui::RichText::new(s).font(bold(13.5)).color(col))
                        .corner_radius(6.0)
                        .min_size(vec2(110.0, 32.0))
                };
                let red = Color32::from_rgb(0xC9, 0x38, 0x38);
                if ui.add(b(t("Delete", "Löschen"), Color32::WHITE).fill(red)).clicked() {
                    answer = Some(true);
                }
                if ui.add(b(t("Cancel", "Abbrechen"), c.text)).clicked() {
                    answer = Some(false);
                }
            });
        });
        if m.should_close() {
            answer = Some(false);
        }
        if ctx.input(|i| i.key_pressed(Key::Enter)) {
            answer = Some(true);
        }
        match answer {
            Some(true) => {
                self.ask_delete = None;
                self.dups_deleted(&paths);
                self.delete(ctx, paths);
            }
            Some(false) => self.ask_delete = None,
            None => {}
        }
    }

    /// What copy, delete and rotate apply to.
    fn target(&self) -> Vec<PathBuf> {
        if let Some(v) = &self.viewer {
            vec![v.path.clone()]
        } else if !self.selected.is_empty() {
            self.selected_in_order()
        } else {
            self.hovered
                .and_then(|i| self.items.get(i))
                .map(|p| vec![p.path.clone()])
                .unwrap_or_default()
        }
    }

    fn keys(&mut self, ctx: &egui::Context, acts: &mut Vec<Act>) {
        // On the page for duplicates nothing may act on the hidden grid.
        if self.ask_delete.is_some() || self.ask_video.is_some() || self.dups_open {
            return;
        }
        let (copy, del, turn, all, esc, zoom) = ctx.input(|i| {
            let big =
                i.modifiers.command && (i.key_pressed(Key::Plus) || i.key_pressed(Key::Equals));
            let less = i.modifiers.command && i.key_pressed(Key::Minus);
            (
                i.events.iter().any(|e| matches!(e, egui::Event::Copy)),
                i.key_pressed(Key::Delete)
                    || i.key_pressed(Key::Backspace) && cfg!(target_os = "macos"),
                (i.key_pressed(Key::R) && !i.modifiers.command).then_some(!i.modifiers.shift),
                i.modifiers.command && i.key_pressed(Key::A),
                i.key_pressed(Key::Escape),
                if big {
                    1.15
                } else if less {
                    1.0 / 1.15
                } else {
                    i.zoom_delta()
                },
            )
        });
        if copy {
            acts.push(Act::Copy(self.target()));
        }
        if del {
            acts.push(Act::AskDelete(self.target()));
        }
        if let Some(cw) = turn {
            acts.push(Act::Rotate(self.target(), cw));
        }
        if self.viewer.is_none() {
            if all {
                self.selected = self.items.iter().map(|p| p.path.clone()).collect();
            }
            if esc {
                self.selected.clear();
            }
            if zoom != 1.0 && !(self.map.open && self.map.hovered) {
                self.cfg.row_height = (self.cfg.row_height * zoom).clamp(90.0, 420.0);
            }
        }
    }

    fn toast(&mut self, ctx: &egui::Context) {
        let Some((s, since)) = &self.toast else {
            return;
        };
        // Longer texts stay longer.
        let shown = Duration::from_millis(2200 + 45 * s.len() as u64);
        let Some(left) = shown.checked_sub(since.elapsed()) else {
            self.toast = None;
            return;
        };
        ctx.request_repaint_after(left);
        let p = ctx.layer_painter(egui::LayerId::new(
            egui::Order::Tooltip,
            egui::Id::unique("toast"),
        ));
        let screen = ctx.content_rect();
        let g = p.layout(s.clone(), FontId::proportional(14.0), Color32::WHITE, 520.0);
        let size = g.size() + vec2(32.0, 20.0);
        let b = Rect::from_center_size(pos2(screen.center().x, screen.max.y - 50.0), size);
        p.rect_filled(b, 9.0, Color32::from_rgb(0x30, 0x30, 0x34));
        p.galley(b.min + vec2(16.0, 10.0), g, Color32::WHITE);
    }
}

impl eframe::App for App {
    fn raw_input_hook(&mut self, _: &egui::Context, raw: &mut egui::RawInput) {
        if self.release_mouse.swap(false, Ordering::Relaxed) {
            raw.events.push(egui::Event::PointerButton {
                pos: pos2(-100.0, -100.0),
                button: egui::PointerButton::Primary,
                pressed: false,
                modifiers: Modifiers::NONE,
            });
            raw.events.push(egui::Event::PointerGone);
        }
    }

    fn ui(&mut self, ui: &mut Ui, frame: &mut eframe::Frame) {
        let ctx = ui.ctx().clone();
        self.images.begin(ctx.input(|i| i.max_texture_side));
        self.map.tiles.begin();
        while let Ok(Note::Say(s)) = self.notes.try_recv() {
            self.say(s);
        }
        self.refresh();
        self.follow_map(&ctx);

        // Folders can also be dropped onto the window.
        for f in ctx.input(|i| i.raw.dropped_files.clone()) {
            if f.path().is_dir() {
                self.add_folder(f.path().to_owned());
            }
        }
        // Coming back to the window: look for changes at once.
        let focus = ctx.input(|i| i.focused);
        if focus && !self.had_focus {
            let _ = self.lib.tx.send(Cmd::Rescan);
        }
        self.had_focus = focus;

        let mut acts = vec![];
        self.keys(&ctx, &mut acts);
        let grid = self.viewer.is_none() && !self.dup_large_open();
        if grid && ctx.input(|i| i.modifiers.command && i.key_pressed(Key::B)) {
            self.fold_side();
        }
        let c = Colors::of(ui);
        if self.dup_large_open() {
            egui::CentralPanel::no_frame().show(ui, |ui| self.dup_large(ui));
        } else if self.viewer.is_some() {
            egui::CentralPanel::no_frame().show(ui, |ui| self.large(ui, &mut acts));
        } else {
            if !self.cfg.folders.is_empty() && !self.cfg.side_hidden {
                egui::Panel::left("side")
                    .default_size(230.0)
                    .size_range(170.0..=420.0)
                    .show_separator_line(false)
                    .frame(egui::Frame::new().fill(c.side))
                    .show(ui, |ui| self.side_bar(ui, frame));
            }
            egui::CentralPanel::no_frame()
                .frame(egui::Frame::new().fill(c.bg))
                .show(ui, |ui| {
                    if self.dups_open && !self.cfg.folders.is_empty() {
                        self.dup_page(ui, &mut acts);
                        return;
                    }
                    let waiting = self.lib.busy.load(Ordering::Relaxed);
                    if self.cfg.folders.is_empty() || self.pool.is_empty() && !waiting {
                        self.welcome(ui, frame);
                        return;
                    }
                    let (bar, _) =
                        ui.allocate_exact_size(vec2(ui.available_width(), 52.0), Sense::hover());
                    let mut top = ui.new_child(egui::UiBuilder::new().max_rect(bar));
                    self.top_bar(&mut top, &mut acts);
                    if self.map.open {
                        self.map_and_grid(ui, &mut acts);
                    } else {
                        self.grid(ui, &mut acts);
                    }
                });
        }
        self.dialogs(&ctx);
        self.video_dialog(&ctx);
        self.job_bar(&ctx);
        if self.viewer.is_none() {
            self.player = None;
        }
        for a in acts {
            self.act(&ctx, a);
        }
        self.toast(&ctx);
        self.images.end();
        self.map.tiles.end();

        if let Some((paths, p)) = self.drag.take() {
            // On Windows this returns when the drag is over, on macOS at once.
            let r = platform::drag(frame, paths, &self.images.thumb_file(&p));
            self.release_mouse.store(true, Ordering::Relaxed);
            if let Err(e) = r {
                self.say(e);
            }
            ctx.request_repaint();
        }
    }

    fn on_exit(&mut self) {
        self.cfg.save(&self.dirs);
    }
}

// ---------------------------------------------------------------- pieces

fn date_text(p: &Photo) -> String {
    use chrono::{DateTime, Datelike, Timelike};
    let d = DateTime::from_timestamp(p.taken, 0).unwrap_or_default();
    let time = format!("{:02}:{:02}", d.hour(), d.minute());
    if *GERMAN {
        format!(
            "{}. {} {}, {time}",
            d.day(),
            month_name(d.month()),
            d.year()
        )
    } else {
        format!("{} {} {}, {time}", d.day(), month_name(d.month()), d.year())
    }
}

/// Fill the tile, cropping what does not fit.
fn paint_cover(ui: &Ui, tex: &egui::TextureHandle, rect: Rect) {
    let s = tex.resolution_vec2();
    let k = (rect.width() / s.x).max(rect.height() / s.y);
    let part = rect.size() / (s * k);
    let uv = Rect::from_center_size(pos2(0.5, 0.5), part);
    egui::Image::new((tex.id(), rect.size()))
        .uv(uv)
        .corner_radius(CornerRadius::same(5))
        .paint_at(ui, rect);
}

fn photo_menu(ui: &mut Ui, paths: Vec<PathBuf>, one: &Photo, acts: &mut Vec<Act>) {
    let n = if paths.len() > 1 {
        format!(" ({})", count(paths.len()))
    } else {
        String::new()
    };
    if ui.button(format!("{}{n}", t("Copy", "Kopieren"))).clicked() {
        acts.push(Act::Copy(paths.clone()));
    }
    if ui
        .button(t("Show in file manager", "Im Dateimanager zeigen"))
        .clicked()
    {
        acts.push(Act::Reveal(one.path.clone()));
    }
    ui.separator();
    if ui
        .button(format!("{}{n}", t("Rotate left", "Nach links drehen")))
        .clicked()
    {
        acts.push(Act::Rotate(paths.clone(), false));
    }
    if ui
        .button(format!("{}{n}", t("Rotate right", "Nach rechts drehen")))
        .clicked()
    {
        acts.push(Act::Rotate(paths.clone(), true));
    }
    if one.video > 0
        && ui
            .button(format!("{}{n}", t("Remove video…", "Video entfernen…")))
            .clicked()
    {
        acts.push(Act::AskVideos(paths.clone()));
    }
    ui.separator();
    if ui
        .button(format!("{}{n}", t("Delete…", "Löschen…")))
        .clicked()
    {
        acts.push(Act::AskDelete(paths));
    }
}

/// The map makers' credit, always visible as their licence asks.
fn credit(ui: &mut Ui, map: Rect) {
    let dark = Color32::from_gray(0x33);
    let g = ui
        .painter()
        .layout_no_wrap(map::CREDIT.into(), FontId::proportional(10.5), dark);
    let size = g.size() + vec2(10.0, 4.0);
    let b = Rect::from_min_size(map.max - size, size);
    let r = ui.interact(b, ui.scope_id().with("credit"), Sense::click());
    ui.painter()
        .rect_filled(b, 0.0, Color32::from_white_alpha(215));
    ui.painter().galley(b.min + vec2(5.0, 2.0), g, dark);
    if r.on_hover_cursor(CursorIcon::PointingHand).clicked() {
        platform::browse(map::CREDIT_LINK);
    }
}

fn map_button(ui: &mut Ui, c: &Colors, open: bool) -> bool {
    let col = if open { Color32::WHITE } else { c.text };
    let g = ui
        .painter()
        .layout_no_wrap(t("Map", "Karte").into(), FontId::proportional(14.0), col);
    let (rect, r) = ui.allocate_exact_size(vec2(g.size().x + 44.0, 34.0), Sense::click());
    let fill = match (open, r.hovered()) {
        (true, _) => ACCENT,
        (_, true) => c.active,
        _ => c.hover,
    };
    ui.painter().rect_filled(rect, 7.0, fill);
    let mid = rect.left_center();
    ui.painter().text(
        mid + vec2(11.0, 0.0),
        Align2::LEFT_CENTER,
        icon::MAP,
        icons(18.0),
        col,
    );
    ui.painter()
        .galley(mid + vec2(34.0, -g.size().y / 2.0), g, col);
    r.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Button, true, t("Map", "Karte")));
    r.on_hover_text(if open {
        t("Close the map", "Karte schließen")
    } else {
        t(
            "Photos on a map (loads from OpenStreetMap)",
            "Fotos auf der Karte (lädt von OpenStreetMap)",
        )
    })
    .clicked()
}

pub fn tool(ui: &mut Ui, c: &Colors, sym: &str, tip: &str) -> bool {
    let (rect, r) = ui.allocate_exact_size(Vec2::splat(36.0), Sense::click());
    if r.hovered() {
        ui.painter().rect_filled(rect, 7.0, c.hover);
    }
    ui.painter().text(
        rect.center(),
        Align2::CENTER_CENTER,
        sym,
        icons(20.0),
        c.text,
    );
    r.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Button, true, tip));
    r.on_hover_text(tip).clicked()
}

/// Returns the row and whether its little arrow was clicked.
#[allow(clippy::too_many_arguments)]
fn side_row(
    ui: &mut Ui,
    c: &Colors,
    depth: usize,
    arrow: Option<bool>,
    sym: &str,
    text: &str,
    n: usize,
    active: bool,
) -> (Response, bool) {
    let (rect, r) = ui.allocate_exact_size(vec2(ui.available_width(), 34.0), Sense::click());
    let body = rect.shrink2(vec2(6.0, 1.0));
    if active {
        ui.painter().rect_filled(body, 6.0, c.active);
        let bar = Rect::from_center_size(body.left_center() + vec2(1.5, 0.0), vec2(3.0, 16.0));
        ui.painter().rect_filled(bar, 1.5, ACCENT);
    } else if r.hovered() {
        ui.painter().rect_filled(body, 6.0, c.hover);
    }
    let x = body.min.x + 10.0 + depth as f32 * 16.0;
    let mid = body.center().y;
    let p = ui.painter();
    p.text(pos2(x, mid), Align2::LEFT_CENTER, sym, icons(18.0), c.text);
    let mut right = body.max.x - 8.0;
    let hit = Rect::from_center_size(pos2(right - 6.0, mid), Vec2::splat(26.0));
    if let Some(open) = arrow {
        let s = if open { icon::DOWN } else { icon::RIGHT };
        p.text(hit.center(), Align2::CENTER_CENTER, s, icons(13.0), c.dim);
    }
    right -= 20.0;
    if n > 0 {
        let g = p.text(
            pos2(right, mid),
            Align2::RIGHT_CENTER,
            count(n),
            FontId::proportional(12.0),
            c.dim,
        );
        right = g.min.x - 8.0;
    }
    let font = FontId::proportional(14.0);
    let mut job = egui::text::LayoutJob::simple_singleline(text.to_owned(), font, c.text);
    job.wrap = egui::text::TextWrapping::truncate_at_width((right - x - 26.0).max(10.0));
    let g = p.layout_job(job);
    p.galley(pos2(x + 26.0, mid - g.size().y / 2.0), g, c.text);
    let toggled =
        arrow.is_some() && r.clicked() && r.interact_pointer_pos().is_some_and(|m| hit.contains(m));
    r.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Button, true, text));
    (r, toggled)
}

fn apply_theme(ctx: &egui::Context, name: &str) {
    ctx.set_theme(match name {
        "light" => egui::ThemePreference::Light,
        "dark" => egui::ThemePreference::Dark,
        _ => egui::ThemePreference::System,
    });
}

fn style(ctx: &egui::Context) {
    let mut fonts = egui::FontDefinitions::default();
    let mut add = |name: &str, data: &'static [u8]| {
        fonts
            .font_data
            .insert(name.into(), Arc::new(egui::FontData::from_static(data)));
    };
    add("inter", include_bytes!("../assets/Inter-Regular.otf"));
    add("inter-bold", include_bytes!("../assets/Inter-SemiBold.otf"));
    add("phosphor", include_bytes!("../assets/Phosphor.ttf"));
    let rest = fonts.families[&FontFamily::Proportional].clone();
    for (family, font) in [
        (FontFamily::Proportional, "inter"),
        (FontFamily::Name("bold".into()), "inter-bold"),
        (FontFamily::Name("icons".into()), "phosphor"),
    ] {
        let mut list = vec![font.to_owned()];
        list.extend(rest.clone());
        fonts.families.insert(family, list);
    }
    ctx.set_fonts(fonts);
    ctx.options_mut(|o| o.zoom_with_keyboard = false);
    ctx.all_styles_mut(|s| {
        for (_, f) in s.text_styles.iter_mut() {
            f.size = f.size.max(13.5);
        }
        s.interaction.selectable_labels = false;
        s.spacing.button_padding = vec2(10.0, 5.0);
        s.visuals.menu_corner_radius = CornerRadius::same(8);
        s.visuals.window_corner_radius = CornerRadius::same(10);
        s.visuals.selection.bg_fill = ACCENT;
        s.visuals.slider_trailing_fill = true;
    });
}
