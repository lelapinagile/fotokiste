// This Source Code Form is subject to the terms of the Mozilla Public
// License, v. 2.0. If a copy of the MPL was not distributed with this
// file, You can obtain one at https://mozilla.org/MPL/2.0/.

//! Everything the operating system does for us: clipboard, dragging, trash.

use crate::meta;
use std::io::Cursor;
use std::path::{Path, PathBuf};

/// Put photos on the clipboard. A single photo is offered both as a file and
/// as a picture, so mail programs, chats, Word and image editors all take it.
pub fn copy(paths: &[PathBuf]) -> Result<(), String> {
    let picture = match paths {
        [one] => meta::decode(one, None).ok().map(|i| {
            // Clipboards hold raw pixels; keep giant photos within reason.
            let long = i.width().max(i.height());
            if long > 8000 {
                let f = 8000.0 / long as f32;
                let (w, h) = (
                    (i.width() as f32 * f) as u32,
                    (i.height() as f32 * f) as u32,
                );
                meta::resize(&i, w, h)
            } else {
                meta::flatten(&i)
            }
        }),
        _ => None,
    };
    put_on_clipboard(paths, picture)
}

#[cfg(target_os = "macos")]
fn put_on_clipboard(paths: &[PathBuf], picture: Option<image::RgbImage>) -> Result<(), String> {
    use objc2::{rc::Retained, runtime::ProtocolObject};
    use objc2_app_kit::{NSPasteboard, NSPasteboardItem, NSPasteboardWriting};
    use objc2_foundation::{NSArray, NSData, NSString, NSURL};

    let tiff = picture.and_then(|p| {
        let mut buf = Cursor::new(Vec::new());
        p.write_to(&mut buf, image::ImageFormat::Tiff).ok()?;
        Some(buf.into_inner())
    });
    let mut items: Vec<Retained<ProtocolObject<dyn NSPasteboardWriting>>> = vec![];
    for p in paths {
        let url = NSURL::fileURLWithPath(&NSString::from_str(&p.to_string_lossy()));
        let text = url.absoluteString().ok_or("invalid path")?;
        // One item with two forms: programs pick one and never paste twice.
        let item = NSPasteboardItem::new();
        item.setString_forType(&text, &NSString::from_str("public.file-url"));
        if let Some(t) = &tiff {
            item.setData_forType(&NSData::with_bytes(t), &NSString::from_str("public.tiff"));
        }
        items.push(ProtocolObject::from_retained(item));
    }
    let board = NSPasteboard::generalPasteboard();
    board.clearContents();
    if board.writeObjects(&NSArray::from_retained_slice(&items)) {
        Ok(())
    } else {
        Err("clipboard refused the photo".into())
    }
}

#[cfg(windows)]
fn put_on_clipboard(paths: &[PathBuf], picture: Option<image::RgbImage>) -> Result<(), String> {
    use clipboard_win::{Clipboard, formats, options, raw};
    let picture = picture.map(|p| device_independent_bitmap(&p));
    let failed = |e| format!("{e}");
    // Everything within one opening, otherwise one form replaces the other.
    let _open = Clipboard::new_attempts(20).map_err(failed)?;
    raw::empty().map_err(failed)?;
    let files: Vec<String> = paths
        .iter()
        .map(|p| p.to_string_lossy().into_owned())
        .collect();
    raw::set_file_list_with(&files, options::NoClear).map_err(failed)?;
    if let Some(p) = picture {
        raw::set_without_clear(formats::CF_DIB, &p).map_err(failed)?;
    }
    Ok(())
}

/// The picture format every Windows program understands.
#[cfg(any(windows, test))]
fn device_independent_bitmap(p: &image::RgbImage) -> Vec<u8> {
    let (w, h) = p.dimensions();
    let line = (w as usize * 3).next_multiple_of(4);
    let size = line * h as usize;
    let mut out = Vec::with_capacity(40 + size);
    out.extend(40u32.to_le_bytes());
    out.extend((w as i32).to_le_bytes());
    out.extend((h as i32).to_le_bytes()); // positive: bottom line first
    out.extend(1u16.to_le_bytes());
    out.extend(24u16.to_le_bytes());
    out.extend(0u32.to_le_bytes());
    out.extend((size as u32).to_le_bytes());
    out.extend([0; 16]);
    for row in p.as_raw().chunks_exact(w as usize * 3).rev() {
        let start = out.len();
        for px in row.chunks_exact(3) {
            out.extend([px[2], px[1], px[0]]);
        }
        out.resize(start + line, 0);
    }
    out
}

#[cfg(not(any(windows, target_os = "macos")))]
fn put_on_clipboard(paths: &[PathBuf], picture: Option<image::RgbImage>) -> Result<(), String> {
    use clipboard_rs::{
        Clipboard, ClipboardContent, ClipboardContext, RustImageData, common::RustImage,
    };
    let mut all = vec![];
    if let Some(p) = picture {
        all.push(ClipboardContent::Image(RustImageData::from_dynamic_image(
            p.into(),
        )));
    }
    all.push(ClipboardContent::Files(
        paths
            .iter()
            .map(|p| p.to_string_lossy().into_owned())
            .collect(),
    ));
    ClipboardContext::new()
        .and_then(|c| c.set(all))
        .map_err(|e| e.to_string())
}

/// Start dragging files out of the window. Targets always receive a copy.
pub fn drag(frame: &eframe::Frame, paths: Vec<PathBuf>, thumb: &Path) -> Result<(), String> {
    let small = image::open(thumb)
        .map(|i| i.thumbnail(160, 120))
        .unwrap_or_else(|_| image::DynamicImage::new_rgb8(96, 72));
    let mut png = Cursor::new(Vec::new());
    small
        .write_to(&mut png, image::ImageFormat::Png)
        .map_err(|e| e.to_string())?;
    #[cfg(not(any(windows, target_os = "macos")))]
    {
        let _ = (frame, paths, png);
        Err("dragging out is only available on macOS and Windows".into())
    }
    #[cfg(any(windows, target_os = "macos"))]
    drag::start_drag(
        frame,
        drag::DragItem::Files(paths),
        drag::Image::Raw(png.into_inner()),
        |_, _| {},
        drag::Options::default(),
    )
    .map_err(|e| e.to_string())
}

/// Move files to the Trash / Recycle Bin.
pub fn trash(paths: &[PathBuf]) -> Result<(), String> {
    #[allow(unused_mut)]
    let mut t = trash::TrashContext::default();
    #[cfg(target_os = "macos")]
    {
        use trash::macos::{DeleteMethod, TrashContextExtMacos};
        // Does not need permission to control the Finder.
        t.set_delete_method(DeleteMethod::NsFileManager);
    }
    t.delete_all(paths).map_err(|e| e.to_string())
}

/// Open a web page in the browser.
pub fn browse(url: &str) {
    let program = if cfg!(target_os = "macos") {
        "/usr/bin/open"
    } else if cfg!(windows) {
        "explorer.exe"
    } else {
        "xdg-open"
    };
    if let Ok(mut c) = std::process::Command::new(program).arg(url).spawn() {
        std::thread::spawn(move || c.wait());
    }
}

/// Show the file in Finder / Explorer.
pub fn reveal(path: &Path) {
    use std::process::Command;
    #[cfg(target_os = "macos")]
    let r = Command::new("/usr/bin/open").arg("-R").arg(path).spawn();
    #[cfg(windows)]
    let r = {
        use std::os::windows::process::CommandExt;
        Command::new("explorer.exe")
            .raw_arg(format!("/select,\"{}\"", path.display()))
            .spawn()
    };
    #[cfg(not(any(windows, target_os = "macos")))]
    let r = Command::new("xdg-open")
        .arg(path.parent().unwrap_or(path))
        .spawn();
    if let Ok(mut c) = r {
        std::thread::spawn(move || c.wait());
    }
}

#[cfg(test)]
mod tests {
    #[test]
    fn bitmap_is_readable() {
        let img =
            image::RgbImage::from_fn(5, 3, |x, y| image::Rgb([x as u8 * 50, y as u8 * 90, 7]));
        let dib = super::device_independent_bitmap(&img);
        let mut file = b"BM".to_vec();
        file.extend((14 + dib.len() as u32).to_le_bytes());
        file.extend([0; 4]);
        file.extend(54u32.to_le_bytes());
        file.extend(dib);
        let back = image::load_from_memory_with_format(&file, image::ImageFormat::Bmp).unwrap();
        assert_eq!(back.to_rgb8(), img);
    }
}
