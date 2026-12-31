// This Source Code Form is subject to the terms of the Mozilla Public
// License, v. 2.0. If a copy of the MPL was not distributed with this
// file, You can obtain one at https://mozilla.org/MPL/2.0/.

//! The page for duplicates. Nothing is marked in advance: the user decides
//! about every group, and always sees in which folder a copy lies.

use crate::app::{ACCENT, Act, App, Colors, bold, count, icon, icons, photos_text, t, tool};
use crate::dups::{self, Fate, Group, Progress};
use crate::images::{Kind, Look};
use crate::library::{Photo, write_swap};
use crossbeam_channel::{Receiver, bounded};
use eframe::egui::{
    self, Align2, Color32, FontId, Key, Modifiers, Rect, RichText, Sense, Stroke, StrokeKind, Ui,
    pos2, vec2,
};
use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::Ordering;

const RED: Color32 = Color32::from_rgb(0xC9, 0x38, 0x38);
const GREEN: Color32 = Color32::from_rgb(0x2E, 0x8B, 0x57);

pub struct Dups {
    progress: Arc<Progress>,
    rx: Receiver<Vec<Group>>,
    /// None while searching
    groups: Option<Vec<Group>>,
    /// Group and copy shown large
    big: Option<(usize, usize)>,
}

impl Drop for Dups {
    fn drop(&mut self) {
        self.progress.stop.store(true, Ordering::Relaxed);
    }
}

pub fn size_text(bytes: u64) -> String {
    let mb = bytes as f64 / 1e6;
    let s = if mb >= 1000.0 {
        format!("{:.1} GB", mb / 1000.0)
    } else if mb >= 100.0 {
        format!("{mb:.0} MB")
    } else {
        format!("{mb:.1} MB")
    };
    s.replace('.', t(".", ","))
}

impl App {
    pub fn dup_count(&self) -> usize {
        let g = self.dups.as_ref().and_then(|d| d.groups.as_ref());
        g.map_or(0, |g| g.len())
    }

    pub fn dup_large_open(&self) -> bool {
        self.dups_open && self.dups.as_ref().is_some_and(|d| d.big.is_some())
    }

    pub fn open_dups(&mut self, ctx: &egui::Context) {
        self.dups_open = true;
        if self.dups.is_none() {
            self.search_dups(ctx);
        }
    }

    fn search_dups(&mut self, ctx: &egui::Context) {
        let progress = Arc::new(Progress::default());
        let (tx, rx) = bounded(1);
        let (list, folders) = (self.all.clone(), self.cfg.folders.clone());
        let (small, pr, ctx) = (self.images.loader(), progress.clone(), ctx.clone());
        std::thread::spawn(move || {
            let _ = tx.send(dups::search(&list, &folders, &small, &pr));
            ctx.request_repaint();
        });
        self.dups = Some(Dups {
            progress,
            rx,
            groups: None,
            big: None,
        });
    }

    fn ignored(&self) -> HashSet<u64> {
        std::fs::read(self.dirs.config.join("not-duplicates.json"))
            .ok()
            .and_then(|b| serde_json::from_slice(&b).ok())
            .unwrap_or_default()
    }

    fn ignore(&self, ids: &[u64]) {
        let mut all = self.ignored();
        all.extend(ids);
        if let Ok(b) = serde_json::to_vec(&all) {
            write_swap(&self.dirs.config.join("not-duplicates.json"), &b);
        }
    }

    /// Forget copies that were changed or removed since the search.
    pub fn refresh_dups(&mut self) {
        let Some(groups) = self.dups.as_mut().and_then(|d| d.groups.as_mut()) else {
            return;
        };
        if groups.is_empty() {
            return;
        }
        let now: HashSet<u64> = self.all.iter().map(|p| p.key()).collect();
        let before: usize = groups.iter().map(|g| g.copies.len()).sum();
        for g in groups.iter_mut() {
            let n = g.copies.len();
            g.copies.retain(|c| {
                if c.raw {
                    c.photo.path.exists()
                } else {
                    now.contains(&c.photo.key())
                }
            });
            if g.copies.len() != n {
                // The suggestion and the decision no longer fit.
                g.best = None;
                g.reset();
            }
        }
        groups.retain(|g| g.copies.len() > 1 && g.copies.iter().any(|c| !c.raw));
        if before != groups.iter().map(|g| g.copies.len()).sum::<usize>() {
            self.dups.as_mut().unwrap().big = None;
        }
    }

    /// "Photos/2025" for a file in that folder
    pub fn short_dir(&self, file: &Path) -> String {
        let dir = file.parent().unwrap_or(file);
        let root = self
            .cfg
            .folders
            .iter()
            .filter(|f| dir.starts_with(f))
            .max_by_key(|f| f.as_os_str().len());
        let short = root
            .and_then(|r| dir.strip_prefix(r.parent()?).ok())
            .unwrap_or(dir);
        short.to_string_lossy().replace('\\', "/")
    }

    /// Called once the user has confirmed the deletion.
    pub fn dups_deleted(&mut self, gone: &[PathBuf]) {
        let gone: HashSet<&PathBuf> = gone.iter().collect();
        let mut settled = vec![];
        if let Some(groups) = self.dups.as_mut().and_then(|d| d.groups.as_mut()) {
            groups.retain_mut(|g| {
                if !g.copies.iter().any(|c| gone.contains(&c.photo.path)) {
                    return true;
                }
                g.copies.retain(|c| !gone.contains(&c.photo.path));
                if g.copies.len() > 1 {
                    settled.push(g.id()); // kept several on purpose
                }
                false
            });
        }
        if !settled.is_empty() {
            self.ignore(&settled);
        }
    }

    pub fn dup_page(&mut self, ui: &mut Ui, acts: &mut Vec<Act>) {
        let c = Colors::of(ui);
        let ignored = match &self.dups {
            Some(d) if d.groups.is_none() => self.ignored(),
            _ => HashSet::new(),
        };
        let Some(d) = self.dups.as_mut() else { return };
        if d.groups.is_none()
            && let Ok(mut g) = d.rx.try_recv()
        {
            g.retain(|g| !ignored.contains(&g.id()));
            d.groups = Some(g);
            self.refresh_dups();
        }
        let found = self
            .dups
            .as_ref()
            .and_then(|d| d.groups.as_ref().map(Vec::len));
        let mut again = false;
        ui.allocate_ui(vec2(ui.available_width(), 52.0), |ui| {
            ui.horizontal_centered(|ui| {
                self.side_toggle(ui, &c);
                ui.label(
                    RichText::new(t("Duplicates", "Duplikate"))
                        .font(bold(19.0))
                        .color(c.text),
                );
                if let Some(n) = found {
                    let n = match n {
                        1 => t("1 group", "1 Gruppe").to_owned(),
                        n => format!("{} {}", count(n), t("groups", "Gruppen")),
                    };
                    ui.label(RichText::new(n).color(c.dim));
                    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                        ui.add_space(14.0);
                        again = ui.button(t("Search again", "Neu suchen")).clicked();
                    });
                }
            });
        });
        if again {
            return self.search_dups(ui.ctx());
        }
        let d = self.dups.as_ref().unwrap();
        let Some(groups) = &d.groups else {
            let total = d.progress.total.load(Ordering::Relaxed);
            let done = d.progress.done.load(Ordering::Relaxed);
            ui.vertical_centered(|ui| {
                ui.add_space(ui.available_height() * 0.35);
                ui.label(
                    RichText::new(t("Comparing photos…", "Fotos werden verglichen…"))
                        .font(bold(16.0))
                        .color(c.text),
                );
                ui.add_space(6.0);
                let f = done as f32 / total.max(1) as f32;
                ui.add(egui::ProgressBar::new(f).desired_width(320.0).fill(ACCENT));
                ui.label(
                    RichText::new(format!(
                        "{} {} {}",
                        count(done),
                        t("of", "von"),
                        photos_text(total)
                    ))
                    .color(c.dim),
                );
            });
            ui.ctx()
                .request_repaint_after(std::time::Duration::from_millis(150));
            return;
        };
        if groups.is_empty() {
            ui.vertical_centered(|ui| {
                ui.add_space(ui.available_height() * 0.35);
                ui.label(RichText::new(icon::CHECK).font(icons(44.0)).color(GREEN));
                ui.label(
                    RichText::new(t("No duplicates left", "Keine Duplikate mehr"))
                        .font(bold(18.0))
                        .color(c.text),
                );
            });
            return;
        }

        let decided = groups.iter().filter(|g| g.decided()).count();
        let (n, bytes) = groups
            .iter()
            .filter(|g| g.decided())
            .flat_map(|g| &g.copies)
            .filter(|x| x.fate == Fate::Trash)
            .fold((0, 0), |(n, b), x| (n + 1, b + x.photo.size));
        let all = groups.len();
        let mut trash = false;
        egui::Panel::bottom("dup-bar")
            .exact_size(56.0)
            .show_separator_line(false)
            .frame(egui::Frame::new().fill(c.side))
            .show(ui, |ui| {
                ui.horizontal_centered(|ui| {
                    ui.add_space(14.0);
                    ui.label(
                        RichText::new(format!(
                            "{} {} {} {}",
                            count(decided),
                            t("of", "von"),
                            count(all),
                            t("groups decided", "Gruppen entschieden")
                        ))
                        .color(c.text),
                    );
                    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                        ui.add_space(14.0);
                        let b = egui::Button::new(
                            RichText::new(t("Move to trash…", "In den Papierkorb…"))
                                .font(bold(13.5))
                                .color(Color32::WHITE),
                        )
                        .fill(RED)
                        .corner_radius(6.0)
                        .min_size(vec2(170.0, 34.0));
                        trash = ui.add_enabled(n > 0, b).clicked();
                        if n > 0 {
                            ui.label(
                                RichText::new(format!("{} · {}", photos_text(n), size_text(bytes)))
                                    .color(c.dim),
                            );
                        }
                    });
                });
            });

        let mut keep_all = None;
        let mut big = None;
        let mut groups = self.dups.as_mut().unwrap().groups.take().unwrap();
        ui.spacing_mut().item_spacing.y = 0.0;
        egui::ScrollArea::vertical()
            .id_salt("groups")
            .auto_shrink([false, false])
            .show_rows(ui, CARD, groups.len(), |ui, range| {
                for i in range {
                    let (rect, _) =
                        ui.allocate_exact_size(vec2(ui.available_width(), CARD), Sense::hover());
                    let card = rect.shrink2(vec2(14.0, 6.0));
                    ui.painter().rect_filled(card, 9.0, c.side);
                    let mut inner = ui.new_child(
                        egui::UiBuilder::new()
                            .id_salt(groups[i].id())
                            .max_rect(card.shrink(12.0)),
                    );
                    let (all, copy) = self.dup_card(&mut inner, &c, &mut groups[i]);
                    if all {
                        keep_all = Some(i);
                    }
                    if let Some(x) = copy {
                        big = Some((i, x));
                    }
                }
            });
        if let Some(i) = keep_all {
            let id = groups.remove(i).id();
            self.ignore(&[id]);
        }
        if trash {
            let (mut paths, mut changed) = (vec![], 0);
            for g in groups.iter_mut().filter(|g| g.decided()) {
                let p = g.to_trash();
                if p.is_empty() && g.copies.iter().any(|x| x.fate == Fate::Trash) {
                    changed += 1;
                    g.reset();
                }
                paths.extend(p);
            }
            if changed > 0 {
                self.say(format!(
                    "{} {}",
                    count(changed),
                    t(
                        "groups changed in the meantime. Please search again.",
                        "Gruppen haben sich inzwischen geändert. Bitte neu suchen.",
                    )
                ));
            }
            acts.push(Act::AskDelete(paths));
        }
        let d = self.dups.as_mut().unwrap();
        d.groups = Some(groups);
        d.big = big.or(d.big);
    }

    /// Returns "keep all" and the copy to show large.
    fn dup_card(&mut self, ui: &mut Ui, c: &Colors, g: &mut Group) -> (bool, Option<usize>) {
        let mut keep_all = false;
        let mut big = None;
        let dirs: HashSet<_> = g.copies.iter().map(|x| x.photo.path.parent()).collect();
        let what = if g.has_raw() {
            t(
                "RAW file and finished picture",
                "RAW-Datei und fertiges Bild",
            )
            .to_owned()
        } else if g.identical && dirs.len() > 1 {
            let n = dirs.len();
            if n == 2 {
                t("Identical, in two folders", "Identisch, in zwei Ordnern").to_owned()
            } else {
                format!(
                    "{} {n} {}",
                    t("Identical, in", "Identisch, in"),
                    t("folders", "Ordnern")
                )
            }
        } else if g.identical {
            t(
                "Identical, in the same folder",
                "Identisch, im selben Ordner",
            )
            .to_owned()
        } else if g.best.is_some() {
            t(
                "Same photo, different sizes",
                "Gleiches Foto, verschiedene Größen",
            )
            .to_owned()
        } else {
            t("Same photo", "Gleiches Foto").to_owned()
        };
        ui.allocate_ui(vec2(ui.available_width(), 28.0), |ui| {
            ui.horizontal_centered(|ui| {
                ui.label(RichText::new(what).font(bold(14.0)).color(c.text));
                let ask = t("Which one should stay?", "Welches soll bleiben?");
                if !g.decided() {
                    ui.label(RichText::new(ask).color(c.dim));
                }
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    keep_all = ui
                        .button(t("Keep all", "Alle behalten"))
                        .on_hover_text(t(
                            "Do not show this group again",
                            "Diese Gruppe nicht mehr anzeigen",
                        ))
                        .clicked();
                    if g.decided() && ui.button(t("Undo", "Zurücksetzen")).clicked() {
                        g.reset();
                    }
                });
            });
        });
        ui.add_space(8.0);
        egui::ScrollArea::horizontal()
            .id_salt("copies")
            .auto_shrink([false, false])
            .show(ui, |ui| {
                ui.horizontal_top(|ui| {
                    ui.spacing_mut().item_spacing.x = 14.0;
                    for i in 0..g.copies.len() {
                        ui.allocate_ui_with_layout(
                            vec2(COLUMN, ui.available_height()),
                            egui::Layout::top_down(egui::Align::Min),
                            |ui| {
                                if self.dup_copy(ui, c, g, i) {
                                    big = Some(i);
                                }
                            },
                        );
                    }
                });
            });
        (keep_all, big)
    }

    /// One copy with its picture, folder and button. True if the picture was clicked.
    fn dup_copy(&mut self, ui: &mut Ui, c: &Colors, g: &mut Group, i: usize) -> bool {
        ui.set_width(COLUMN);
        ui.spacing_mut().item_spacing.y = 3.0;
        let x = &g.copies[i];
        let (p, raw, fate) = (x.photo.clone(), x.raw, x.fate);
        let (rect, r) = ui.allocate_exact_size(vec2(COLUMN, 158.0), Sense::click());
        ui.painter().rect_filled(rect, 6.0, c.empty);
        if raw {
            ui.painter().text(
                rect.center(),
                Align2::CENTER_CENTER,
                "RAW",
                bold(24.0),
                c.dim,
            );
        } else if ui.is_rect_visible(rect)
            && let Look::Ready(tex) = self.images.get(&p, Kind::Thumb)
        {
            let s = tex.resolution_vec2();
            let k = (rect.width() / s.x).min(rect.height() / s.y);
            let at = Rect::from_center_size(rect.center(), s * k);
            let tint = Color32::from_gray(if fate == Fate::Trash { 110 } else { 255 });
            let uv = Rect::from_min_max(pos2(0.0, 0.0), pos2(1.0, 1.0));
            ui.painter().image(tex.id(), at, uv, tint);
        }
        let edge = match fate {
            Fate::Open => None,
            Fate::Keep => Some(GREEN),
            Fate::Trash => Some(RED),
        };
        if let Some(col) = edge {
            ui.painter()
                .rect_stroke(rect, 6.0, Stroke::new(3.0, col), StrokeKind::Inside);
        }
        if g.best == Some(i) {
            let text = if g.has_raw() && g.copies.iter().filter(|x| !x.raw).count() == 1 {
                t("Finished picture", "Fertiges Bild")
            } else {
                t("Highest resolution", "Höchste Auflösung")
            };
            let l = ui
                .painter()
                .layout_no_wrap(text.into(), bold(11.5), Color32::WHITE);
            let b = Rect::from_min_size(rect.min + vec2(7.0, 7.0), l.size() + vec2(14.0, 6.0));
            ui.painter().rect_filled(b, 5.0, ACCENT);
            ui.painter()
                .galley(b.min + vec2(7.0, 3.0), l, Color32::WHITE);
        }
        let line = |ui: &mut Ui, s: RichText| ui.add(egui::Label::new(s).truncate());
        line(
            ui,
            RichText::new(self.short_dir(&p.path))
                .font(bold(13.0))
                .color(c.text),
        )
        .on_hover_text(p.path.to_string_lossy());
        line(ui, RichText::new(p.name()).size(12.0).color(c.dim));
        line(ui, RichText::new(facts(&p, raw)).size(12.0).color(c.dim));
        ui.add_space(2.0);
        let (text, fill, col) = match fate {
            Fate::Open if g.best == Some(i) => (
                t("Keep this one", "Dieses behalten"),
                ACCENT,
                Color32::WHITE,
            ),
            Fate::Open => (t("Keep this one", "Dieses behalten"), c.active, c.text),
            Fate::Keep => (t("Stays", "Bleibt"), GREEN, Color32::WHITE),
            Fate::Trash => (
                t("Goes to the trash", "Kommt in den Papierkorb"),
                RED,
                Color32::WHITE,
            ),
        };
        let b = egui::Button::new(RichText::new(text).font(bold(13.0)).color(col))
            .fill(fill)
            .corner_radius(6.0);
        if ui.add_sized(vec2(COLUMN, 30.0), b).clicked() {
            if fate == Fate::Open {
                g.keep_only(i);
            } else {
                g.toggle(i);
            }
        }
        !raw && r.on_hover_cursor(egui::CursorIcon::PointingHand).clicked()
    }

    /// One copy in full size; the arrow keys switch between the copies.
    pub fn dup_large(&mut self, ui: &mut Ui) {
        let Some(d) = &mut self.dups else { return };
        let (Some((gi, ci)), Some(groups)) = (d.big, &d.groups) else {
            return;
        };
        let Some(g) = groups.get(gi).filter(|g| ci < g.copies.len()) else {
            d.big = None;
            return;
        };
        let shown: Vec<usize> = (0..g.copies.len()).filter(|&i| !g.copies[i].raw).collect();
        let at = shown.iter().position(|&i| i == ci).unwrap_or(0);
        let p = g.copies[ci].photo.clone();
        let others: Vec<Arc<Photo>> = shown.iter().map(|&i| g.copies[i].photo.clone()).collect();
        let (step, mut close) = ui.input_mut(|i| {
            let r = i.count_and_consume_key(Modifiers::NONE, Key::ArrowRight);
            let l = i.count_and_consume_key(Modifiers::NONE, Key::ArrowLeft);
            (r as i64 - l as i64, i.key_pressed(Key::Escape))
        });
        let c = Colors {
            text: Color32::from_gray(0xF0),
            dim: Color32::from_gray(0xA8),
            hover: Color32::from_white_alpha(28),
            ..Colors::of(ui)
        };
        let full = ui.max_rect();
        ui.painter()
            .rect_filled(full, 0.0, Color32::from_rgb(0x14, 0x14, 0x15));
        let area = Rect::from_min_max(full.min + vec2(12.0, 64.0), full.max - vec2(12.0, 12.0));
        // The same size for every copy makes differences visible.
        let f = (area.width() / p.w as f32).min(area.height() / p.h as f32);
        let rect = Rect::from_center_size(area.center(), vec2(p.w as f32, p.h as f32) * f);
        let long = rect.size().max_elem() * ui.ctx().pixels_per_point();
        let kind = Kind::Fit(((long / 512.0).ceil() * 512.0) as u32);
        let uv = Rect::from_min_max(pos2(0.0, 0.0), pos2(1.0, 1.0));
        let small = self.images.any(&p);
        match self.images.get(&p, kind) {
            Look::Ready(t) => {
                ui.painter().image(t.id(), rect, uv, Color32::WHITE);
            }
            _ => {
                if let Some(t) = small {
                    ui.painter().image(t.id(), rect, uv, Color32::WHITE);
                }
            }
        }
        for o in &others {
            self.images.get(o, kind);
        }
        let mut bar = ui.new_child(
            egui::UiBuilder::new()
                .max_rect(Rect::from_min_size(full.min, vec2(full.width(), 52.0)))
                .layout(egui::Layout::left_to_right(egui::Align::Center)),
        );
        bar.add_space(8.0);
        close |= tool(&mut bar, &c, icon::BACK, t("Back (Esc)", "Zurück (Esc)"));
        bar.label(
            RichText::new(self.short_dir(&p.path))
                .font(bold(14.0))
                .color(c.text),
        );
        bar.label(RichText::new(p.name()).color(c.text));
        bar.label(RichText::new(facts(&p, false)).color(c.dim));
        bar.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
            ui.add_space(14.0);
            ui.label(
                RichText::new(format!(
                    "{} / {}   {}",
                    at + 1,
                    shown.len(),
                    t("← → switch copies", "← → Kopien wechseln")
                ))
                .font(FontId::proportional(13.0))
                .color(c.dim),
            );
        });
        let next = (at as i64 + step).rem_euclid(shown.len().max(1) as i64) as usize;
        self.dups.as_mut().unwrap().big = (!close).then(|| (gi, shown[next]));
        if step != 0 || close {
            ui.ctx().request_repaint();
        }
    }

    /// Where files are about to be deleted, for the confirmation.
    pub fn by_folder(&self, paths: &[PathBuf]) -> Vec<(String, usize)> {
        let mut n: HashMap<String, usize> = HashMap::new();
        for p in paths {
            *n.entry(self.short_dir(p)).or_default() += 1;
        }
        let mut v: Vec<_> = n.into_iter().collect();
        v.sort_by(|a, b| b.1.cmp(&a.1).then_with(|| a.0.cmp(&b.0)));
        v
    }
}

const CARD: f32 = 318.0;
const COLUMN: f32 = 218.0;

fn facts(p: &Photo, raw: bool) -> String {
    if raw {
        return format!("RAW · {}", size_text(p.size));
    }
    let d = chrono::DateTime::from_timestamp(p.taken, 0).unwrap_or_default();
    let day = d.format(t("%Y-%m-%d", "%d.%m.%Y"));
    format!("{} × {} · {} · {day}", p.w, p.h, size_text(p.size))
}
