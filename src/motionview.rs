// This Source Code Form is subject to the terms of the Mozilla Public
// License, v. 2.0. If a copy of the MPL was not distributed with this
// file, You can obtain one at https://mozilla.org/MPL/2.0/.

//! Motion photos in the window: playing them, and removing many videos at once.

use crate::app::{ACCENT, App, Colors, GERMAN, bold, count, icon, icons, photos_text, t};
use crate::dupview::size_text;
use crate::library::{Cmd, Photo};
use crate::motion::{self, Player, Step};
use eframe::egui::{
    self, Align2, Color32, CursorIcon, Key, Pos2, Rect, RichText, Sense, Ui, Vec2, pos2, vec2,
};
use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, AtomicU64, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};

/// Photos whose videos the user may want to remove
pub struct Ask {
    paths: Vec<PathBuf>,
    /// Size of the whole files, and of the videos in them
    files: u64,
    videos: u64,
    skipped: usize,
}

pub struct Job {
    total: usize,
    done: AtomicUsize,
    saved: AtomicU64,
    stop: AtomicBool,
    over: AtomicBool,
    failed: Mutex<Vec<String>>,
}

impl App {
    // ------------------------------------------------------------ playing

    pub fn play(&mut self, ctx: &egui::Context, p: &Photo) {
        self.player = Some(Player::start(ctx, &p.path, self.dirs.cache.join("video")));
    }

    /// Draws the running video over the photo. False if none is running.
    pub fn draw_video(&mut self, ui: &Ui, p: &Photo, rect: Rect) -> bool {
        let Some(pl) = self.player.as_mut().filter(|pl| pl.photo == p.path) else {
            self.player = None;
            return false;
        };
        match pl.step(ui.ctx()) {
            Step::Playing => {
                let Some(tex) = pl.picture() else {
                    return true; // still loading, the photo stays visible
                };
                let s = tex.resolution_vec2();
                let k = (rect.width() / s.x).min(rect.height() / s.y);
                let at = Rect::from_center_size(rect.center(), s * k);
                ui.painter().rect_filled(rect, 0.0, Color32::BLACK);
                let uv = Rect::from_min_max(pos2(0.0, 0.0), pos2(1.0, 1.0));
                ui.painter().image(tex.id(), at, uv, Color32::WHITE);
                true
            }
            Step::Over => {
                self.player = None;
                false
            }
            Step::Failed(e) => {
                self.player = None;
                self.say(format!(
                    "{} ({e})",
                    t(
                        "This computer cannot play the video. On Windows, the HEVC Video Extensions from the Microsoft Store may be missing.",
                        "Dieser Computer kann das Video nicht abspielen. Unter Windows fehlen eventuell die HEVC-Videoerweiterungen aus dem Microsoft Store.",
                    )
                ));
                false
            }
        }
    }

    /// The buttons on a motion photo in the large view
    pub fn play_button(&mut self, ui: &mut Ui, p: &Photo, area: Rect) {
        if p.video == 0 {
            return;
        }
        let running = self.player.is_some();
        let (sym, text) = if running {
            (icon::STOP, t("Stop", "Stopp"))
        } else {
            (icon::PLAY, t("Play motion", "Bewegung abspielen"))
        };
        let at = pos2(area.min.x + 16.0, area.max.y - 50.0);
        let (rect, play) = pill(ui, at, sym, text, t("Key P", "Taste P"));
        let remove = format!(
            "{} (−{})",
            t("Remove video", "Video entfernen"),
            size_text(p.video)
        );
        let tip = t(
            "The photo stays, the original goes to the trash",
            "Das Foto bleibt, das Original kommt in den Papierkorb",
        );
        let at = pos2(rect.max.x + 10.0, rect.min.y);
        if self.job.is_none() && pill(ui, at, icon::NO_VIDEO, &remove, tip).1 {
            self.ask_remove_videos(std::slice::from_ref(&p.path));
        }
        let key = self.ask_video.is_none() && ui.input(|i| i.key_pressed(Key::P));
        if play || key {
            if running {
                self.player = None;
            } else {
                self.play(ui.ctx(), p);
            }
        }
    }

    // ------------------------------------------------------------ removing

    pub fn ask_remove_videos(&mut self, paths: &[PathBuf]) {
        if self.job.is_some() {
            return;
        }
        let known: HashMap<&PathBuf, &Arc<Photo>> = self.all.iter().map(|p| (&p.path, p)).collect();
        let with: Vec<_> = paths
            .iter()
            .filter_map(|p| known.get(p))
            .filter(|p| p.video > 0)
            .collect();
        if with.is_empty() {
            self.say(t(
                "No motion photos selected",
                "Keine bewegten Fotos ausgewählt",
            ));
            return;
        }
        self.ask_video = Some(Ask {
            files: with.iter().map(|p| p.size).sum(),
            videos: with.iter().map(|p| p.video).sum(),
            skipped: paths.len() - with.len(),
            paths: with.iter().map(|p| p.path.clone()).collect(),
        });
    }

    pub fn video_dialog(&mut self, ctx: &egui::Context) {
        let Some(ask) = &self.ask_video else { return };
        let mut answer = None;
        let places = self.by_folder(&ask.paths);
        let m = egui::Modal::new(egui::Id::unique("videos"))
            .frame(egui::Frame::popup(&ctx.global_style()).inner_margin(20.0))
            .show(ctx, |ui| {
                let c = Colors::of(ui);
                ui.set_width(430.0);
                ui.spacing_mut().item_spacing.y = 6.0;
                let n = photos_text(ask.paths.len());
                let head = if *GERMAN {
                    format!("Video entfernen: {n}?")
                } else {
                    format!("Remove the video from {n}?")
                };
                ui.label(RichText::new(head).font(bold(16.0)).color(c.text));
                ui.label(
                    RichText::new(format!(
                        "{} {}",
                        t("Saves", "Spart"),
                        size_text(ask.videos)
                    ))
                    .font(bold(14.0))
                    .color(ACCENT),
                );
                for (dir, n) in places.iter().take(6) {
                    ui.label(RichText::new(format!("{dir}: {}", count(*n))).color(c.text));
                }
                if places.len() > 6 {
                    ui.label(
                        RichText::new(format!(
                            "+ {} {}",
                            places.len() - 6,
                            t("more folders", "weitere Ordner")
                        ))
                        .color(c.dim),
                    );
                }
                if ask.skipped > 0 {
                    ui.label(
                        RichText::new(format!(
                            "{} {}",
                            photos_text(ask.skipped),
                            t("without a video stay as they are", "ohne Video bleiben unverändert")
                        ))
                        .color(c.dim),
                    );
                }
                ui.add_space(4.0);
                let need = size_text(ask.files);
                ui.label(
                    RichText::new(match (*GERMAN, ask.paths.len()) {
                        (true, 1) => format!("Das Foto selbst bleibt unverändert. Das Original kommt in den Papierkorb und braucht dort {need}, bis du ihn leerst. Nextcloud lädt das geänderte Foto neu hoch."),
                        (true, _) => format!("Die Fotos selbst bleiben unverändert. Die Originale kommen in den Papierkorb. Bis du ihn leerst, brauchen sie weiter {need} Platz. Nextcloud lädt die geänderten Fotos neu hoch."),
                        (false, 1) => format!("The photo itself stays the same. The original goes to the trash and needs {need} there until you empty it. Nextcloud uploads the changed photo again."),
                        (false, _) => format!("The photos themselves stay the same. The originals go to the trash and need {need} there until you empty it. Nextcloud uploads the changed photos again."),
                    })
                    .color(c.dim),
                );
                ui.add_space(12.0);
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    let b = |s: &str, col: Color32| {
                        egui::Button::new(RichText::new(s).font(bold(13.5)).color(col))
                            .corner_radius(6.0)
                            .min_size(vec2(130.0, 32.0))
                    };
                    let yes = match ask.paths.len() {
                        1 => t("Remove video", "Video entfernen"),
                        _ => t("Remove videos", "Videos entfernen"),
                    };
                    let go = b(yes, Color32::WHITE).fill(ACCENT);
                    if ui.add(go).clicked() {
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
        if let Some(yes) = answer {
            let ask = self.ask_video.take().unwrap();
            if yes {
                self.player = None;
                self.remove_videos(ctx, ask.paths);
            }
        }
    }

    fn remove_videos(&mut self, ctx: &egui::Context, paths: Vec<PathBuf>) {
        let job = Arc::new(Job {
            total: paths.len(),
            done: AtomicUsize::new(0),
            saved: AtomicU64::new(0),
            stop: AtomicBool::new(false),
            over: AtomicBool::new(false),
            failed: Mutex::new(vec![]),
        });
        self.job = Some(job.clone());
        self.selected.clear();
        let (lib, ctx) = (self.lib.tx.clone(), ctx.clone());
        std::thread::spawn(move || {
            let mut changed = vec![];
            let mut in_a_row = 0;
            for p in paths {
                // Several failures in a row: the disk is full or gone.
                if job.stop.load(Ordering::Relaxed) || in_a_row >= 3 {
                    break;
                }
                match motion::remove_video(&p) {
                    Ok(n) => {
                        job.saved.fetch_add(n, Ordering::Relaxed);
                        changed.push(p);
                        in_a_row = 0;
                    }
                    Err(e) => {
                        let name = p.file_name().unwrap_or_default().to_string_lossy();
                        job.failed.lock().unwrap().push(format!("{name}: {e}"));
                        in_a_row += 1;
                    }
                }
                job.done.fetch_add(1, Ordering::Relaxed);
                if changed.len() >= 200 {
                    let _ = lib.send(Cmd::Touched(std::mem::take(&mut changed)));
                }
                ctx.request_repaint();
            }
            let _ = lib.send(Cmd::Touched(changed));
            job.over.store(true, Ordering::Release);
            ctx.request_repaint();
        });
    }

    /// Progress at the bottom of the window, with a way to stop.
    pub fn job_bar(&mut self, ctx: &egui::Context) {
        let Some(job) = self.job.clone() else { return };
        let done = job.done.load(Ordering::Relaxed);
        let saved = size_text(job.saved.load(Ordering::Relaxed));
        if job.over.load(Ordering::Acquire) {
            self.job = None;
            let failed = job.failed.lock().unwrap();
            let ok = done - failed.len();
            let mut s = format!(
                "{}: {}, {saved} {}",
                t("Video removed", "Video entfernt"),
                photos_text(ok),
                t("saved", "gespart")
            );
            if let Some(e) = failed.first() {
                s = format!(
                    "{s}. {} {}: {e}",
                    count(failed.len()),
                    t("not possible", "nicht möglich")
                );
            }
            self.say(s);
            return;
        }
        egui::Area::new(egui::Id::unique("job"))
            .anchor(Align2::CENTER_BOTTOM, vec2(0.0, -18.0))
            .order(egui::Order::Foreground)
            .show(ctx, |ui| {
                egui::Frame::new()
                    .fill(Color32::from_rgb(0x30, 0x30, 0x34))
                    .corner_radius(9.0)
                    .inner_margin(14.0)
                    .show(ui, |ui| {
                        ui.horizontal(|ui| {
                            let f = done as f32 / job.total.max(1) as f32;
                            ui.add(
                                egui::ProgressBar::new(f)
                                    .desired_width(180.0)
                                    .desired_height(8.0)
                                    .fill(ACCENT),
                            );
                            ui.label(
                                RichText::new(format!(
                                    "{} {} {} · {saved}",
                                    count(done),
                                    t("of", "von"),
                                    count(job.total)
                                ))
                                .color(Color32::WHITE),
                            );
                            if ui.button(t("Stop", "Stopp")).clicked() {
                                job.stop.store(true, Ordering::Relaxed);
                            }
                        });
                    });
            });
    }
}

/// A round button over a photo. Returns its place and whether it was clicked.
fn pill(ui: &Ui, at: Pos2, sym: &str, text: &str, tip: &str) -> (Rect, bool) {
    let g = ui
        .painter()
        .layout_no_wrap(text.to_owned(), bold(13.0), Color32::WHITE);
    let b = Rect::from_min_size(at, vec2(g.size().x + 48.0, 34.0));
    let r = ui
        .interact(b, ui.scope_id().with(("pill", sym)), Sense::click())
        .on_hover_cursor(CursorIcon::PointingHand)
        .on_hover_text(tip);
    let a = if r.hovered() { 215 } else { 150 };
    ui.painter()
        .rect_filled(b, 17.0, Color32::from_black_alpha(a));
    ui.painter().text(
        b.left_center() + vec2(20.0, 0.0),
        Align2::CENTER_CENTER,
        sym,
        icons(20.0),
        Color32::WHITE,
    );
    let y = b.center().y - g.size().y / 2.0;
    ui.painter()
        .galley(pos2(b.min.x + 34.0, y), g, Color32::WHITE);
    (b, r.clicked())
}

/// Small sign on motion photos in the grid
pub fn sign(ui: &Ui, tile: Rect) {
    let b = Rect::from_center_size(tile.left_bottom() + vec2(17.0, -17.0), Vec2::splat(22.0));
    ui.painter()
        .circle_filled(b.center(), 11.0, Color32::from_black_alpha(110));
    ui.painter().text(
        b.center(),
        Align2::CENTER_CENTER,
        icon::PLAY,
        icons(17.0),
        Color32::WHITE,
    );
}
