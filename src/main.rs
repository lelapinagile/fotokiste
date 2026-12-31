// This Source Code Form is subject to the terms of the Mozilla Public
// License, v. 2.0. If a copy of the MPL was not distributed with this
// file, You can obtain one at https://mozilla.org/MPL/2.0/.

#![cfg_attr(all(windows, not(debug_assertions)), windows_subsystem = "windows")]

mod app;
mod dups;
mod dupview;
mod images;
mod layout;
mod library;
mod map;
mod meta;
mod motion;
mod motionview;
mod platform;

use eframe::egui;

fn main() -> eframe::Result {
    // `fotokiste --copy photo.jpg` puts a photo on the clipboard and exits.
    let args: Vec<_> = std::env::args_os().collect();
    if args.len() > 2 && args[1] == "--copy" {
        let paths: Vec<_> = args[2..].iter().map(Into::into).collect();
        if let Err(e) = platform::copy(&paths) {
            eprintln!("{e}");
            std::process::exit(1);
        }
        return Ok(());
    }

    let icon = eframe::icon_data::from_png_bytes(include_bytes!("../assets/icon.png")).ok();
    let mut view = egui::ViewportBuilder::default()
        .with_title("Fotokiste")
        .with_app_id("fotokiste")
        .with_inner_size([1280.0, 820.0])
        .with_min_inner_size([560.0, 400.0]);
    if cfg!(target_os = "macos") {
        // An empty icon keeps the one of the app bundle. Without it, eframe
        // would put its own logo into the Dock.
        view = view.with_icon(egui::IconData::default());
    } else if let Some(i) = icon {
        view = view.with_icon(i);
    }
    eframe::run_native(
        "Fotokiste",
        eframe::NativeOptions {
            viewport: view,
            centered: true,
            ..Default::default()
        },
        Box::new(|cc| Ok(Box::new(app::App::new(cc)))),
    )
}
