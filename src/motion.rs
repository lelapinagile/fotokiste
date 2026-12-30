// This Source Code Form is subject to the terms of the Mozilla Public
// License, v. 2.0. If a copy of the MPL was not distributed with this
// file, You can obtain one at https://mozilla.org/MPL/2.0/.

//! Motion photos as Pixel and other Android phones write them: a JPEG, maybe
//! an HDR layer, and at the very end a short MP4 video.
//! Format: https://developer.android.com/media/platform/motion-photo-format

use crate::platform;
use crossbeam_channel::{Receiver, TryRecvError, bounded};
use eframe::egui::{ColorImage, Context, TextureHandle, TextureOptions};
use std::fs::{self, File};
use std::io::{self, BufReader, Read, Seek, SeekFrom, Write};
use std::ops::Range;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

// ---------------------------------------------------------------- finding

const XMP: &[u8] = b"http://ns.adobe.com/xap/1.0/\0";

/// The description block of a JPEG, as a position in the file.
fn xmp_range(r: &mut (impl Read + Seek)) -> Option<Range<u64>> {
    let mut b = [0; 4];
    r.seek(SeekFrom::Start(0)).ok()?;
    r.read_exact(&mut b[..2]).ok()?;
    if b[..2] != [0xFF, 0xD8] {
        return None;
    }
    let mut at = 2;
    loop {
        r.seek(SeekFrom::Start(at)).ok()?;
        r.read_exact(&mut b).ok()?;
        // The picture data starts: no more descriptions.
        if b[0] != 0xFF || matches!(b[1], 0xDA | 0xD9) {
            return None;
        }
        let end = at + 2 + u16::from_be_bytes([b[2], b[3]]) as u64;
        if b[1] == 0xE1 && end - at > 4 + XMP.len() as u64 {
            let mut head = [0; XMP.len()];
            r.read_exact(&mut head).ok()?;
            if head == XMP {
                return Some(at + 4 + XMP.len() as u64..end);
            }
        }
        at = end;
    }
}

const FLAGS: [&str; 4] = [
    "MotionPhoto=\"1\"",
    "MotionPhoto>1<",
    "MicroVideo=\"1\"",
    "MicroVideo>1<",
];

fn number_after(s: &str, name: &str) -> Option<u64> {
    s.match_indices(name).find_map(|(i, _)| {
        let rest = s[i + name.len()..].trim_start_matches(['=', '"', '>']);
        let end = rest.find(|c: char| !c.is_ascii_digit())?;
        rest[..end].parse().ok()
    })
}

/// The list entries that describe the video
fn video_entries(xmp: &str) -> Vec<Range<usize>> {
    let mut out = vec![];
    let mut from = 0;
    while let Some(a) = xmp[from..].find("<rdf:li").map(|i| i + from) {
        let Some(b) = xmp[a..].find("</rdf:li>").map(|i| i + a + 9) else {
            break;
        };
        let e = &xmp[a..b];
        if e.contains("Semantic=\"MotionPhoto\"") || e.contains("Semantic>MotionPhoto<") {
            out.push(a..b);
        }
        from = b;
    }
    out
}

/// Is there a complete MP4 from here exactly to the end of the file?
fn is_video(r: &mut (impl Read + Seek), start: u64, end: u64) -> bool {
    boxes(r, start, end).is_some_and(|b| {
        b.first().is_some_and(|b| &b.0 == b"ftyp") && b.iter().any(|b| &b.0 == b"moov")
    })
}

type Mp4Box = ([u8; 4], Range<u64>);

fn boxes(r: &mut (impl Read + Seek), start: u64, end: u64) -> Option<Vec<Mp4Box>> {
    let mut out = vec![];
    let mut at = start;
    while at < end {
        let mut h = [0; 16];
        r.seek(SeekFrom::Start(at)).ok()?;
        r.read_exact(&mut h[..8]).ok()?;
        let mut len = u32::from_be_bytes(h[..4].try_into().ok()?) as u64;
        let mut head = 8;
        if len == 1 {
            r.read_exact(&mut h[8..]).ok()?;
            len = u64::from_be_bytes(h[8..].try_into().ok()?);
            head = 16;
        }
        if len < head || len > end - at {
            return None;
        }
        out.push((h[4..8].try_into().ok()?, at + head..at + len));
        at += len;
    }
    Some(out)
}

/// Size of the video at the end of a photo, 0 if there is none. The label in
/// the file is not trusted: some programs drop the video but keep the label.
pub fn video_size(path: &Path) -> u64 {
    find(path).unwrap_or(0)
}

fn find(path: &Path) -> Option<u64> {
    let f = File::open(path).ok()?;
    let size = f.metadata().ok()?.len();
    let mut r = BufReader::new(f);
    let x = xmp_range(&mut r)?;
    let mut buf = vec![0; (x.end - x.start) as usize];
    r.seek(SeekFrom::Start(x.start)).ok()?;
    r.read_exact(&mut buf).ok()?;
    let xmp = String::from_utf8_lossy(&buf);
    if !FLAGS.iter().any(|f| xmp.contains(f)) {
        return None;
    }
    let told = video_entries(&xmp)
        .into_iter()
        .filter_map(|e| number_after(&xmp[e], ":Length"))
        .chain(number_after(&xmp, "MicroVideoOffset"));
    for len in told {
        if len > 16 && len < size && is_video(&mut r, size - len, size) {
            return Some(len);
        }
    }
    // The length is wrong or missing: look for the video itself.
    let mut all = vec![];
    r.seek(SeekFrom::Start(0)).ok()?;
    r.read_to_end(&mut all).ok()?;
    let mut c = io::Cursor::new(&all);
    all.windows(4)
        .enumerate()
        .filter(|(i, w)| *i > x.end as usize && *w == b"ftyp")
        .map(|(i, _)| i as u64 - 4)
        .find(|&at| is_video(&mut c, at, size))
        .map(|at| size - at)
}

// ---------------------------------------------------------------- removing

/// The same photo without its video. Picture, HDR layer, date and place are
/// copied byte for byte; the labels for the video are blanked in place.
fn without_video(data: &[u8], video: u64) -> Option<Vec<u8>> {
    let mut out = data[..data.len().checked_sub(video as usize)?].to_vec();
    let x = xmp_range(&mut io::Cursor::new(data))?;
    let x = &mut out[x.start as usize..x.end as usize];
    let text = String::from_utf8(x.to_vec()).ok()?;
    for e in video_entries(&text) {
        x[e].fill(b' ');
    }
    for f in FLAGS {
        for (i, _) in text.match_indices(f) {
            let one = i + f.find('1')?;
            x[one] = b'0';
        }
    }
    Some(out)
}

/// Remove the video from a photo. The original goes to the trash, but only
/// after the new file is complete on disk and has been checked.
pub fn remove_video(path: &Path) -> Result<u64, String> {
    let err = |e: io::Error| e.to_string();
    let data = fs::read(path).map_err(err)?;
    let video = video_size(path);
    if video == 0 {
        return Err("no video found".into());
    }
    let new = without_video(&data, video).ok_or("unexpected file structure")?;
    let name = path.file_name().unwrap_or_default().to_string_lossy();
    // Nextcloud ignores names of the form "~*.tmp".
    let tmp = path.with_file_name(format!("~{name}.tmp"));
    let written = (|| {
        let mut f = File::create(&tmp)?;
        f.write_all(&new)?;
        f.sync_all()?;
        fs::set_permissions(&tmp, fs::metadata(path)?.permissions())?;
        let size = |p: &Path| {
            image::ImageReader::open(p)?
                .with_guessed_format()?
                .into_dimensions()
                .map_err(io::Error::other)
        };
        if fs::read(&tmp)? != new || size(&tmp)? != size(path)? {
            return Err(io::Error::other("the new file is damaged"));
        }
        // Somebody may have changed the photo in the meantime.
        if fs::read(path)? != data {
            return Err(io::Error::other("the photo changed in the meantime"));
        }
        Ok(())
    })()
    .map_err(err)
    .and_then(|()| platform::trash(&[path.to_owned()]));
    if let Err(e) = written {
        let _ = fs::remove_file(&tmp);
        return Err(e);
    }
    if fs::rename(&tmp, path).is_err() {
        fs::copy(&tmp, path)
            .map_err(|e| format!("{e}. The photo is now called {}", tmp.display()))?;
        let _ = fs::remove_file(&tmp);
    }
    Ok(video)
}

// ---------------------------------------------------------------- playing

pub struct Frame {
    /// Seconds
    pub at: f64,
    pub w: usize,
    pub h: usize,
    pub rgba: Vec<u8>,
}

/// Size and quarter turns (clockwise) of the first picture track
fn main_track(mp4: &Path) -> Option<(usize, usize, u8)> {
    let mut r = BufReader::new(File::open(mp4).ok()?);
    let end = r.get_ref().metadata().ok()?.len();
    let find = |r: &mut BufReader<File>, inside: Range<u64>, name: &[u8; 4]| {
        let b = boxes(r, inside.start, inside.end)?;
        b.into_iter().find(|b| &b.0 == name).map(|b| b.1)
    };
    let moov = find(&mut r, 0..end, b"moov")?;
    for (name, trak) in boxes(&mut r, moov.start, moov.end)? {
        if &name != b"trak" {
            continue;
        }
        let mdia = find(&mut r, trak.clone(), b"mdia")?;
        let hdlr = find(&mut r, mdia, b"hdlr")?;
        let mut kind = [0; 4];
        r.seek(SeekFrom::Start(hdlr.start + 8)).ok()?;
        r.read_exact(&mut kind).ok()?;
        if &kind != b"vide" {
            continue;
        }
        let tkhd = find(&mut r, trak, b"tkhd")?;
        let mut b = vec![0; (tkhd.end - tkhd.start) as usize];
        r.seek(SeekFrom::Start(tkhd.start)).ok()?;
        r.read_exact(&mut b).ok()?;
        let at = if b[0] == 1 { 52 } else { 40 };
        let int = |i: usize| -> Option<i32> {
            Some(i32::from_be_bytes(
                b.get(at + i * 4..at + i * 4 + 4)?.try_into().ok()?,
            ))
        };
        let turns = match (int(0)?.signum(), int(1)?.signum()) {
            (0, 1) => 1,
            (-1, 0) => 2,
            (0, -1) => 3,
            _ => 0,
        };
        let side = |i| Some((int(i)? >> 16) as usize);
        return Some((side(9)?, side(10)?, turns));
    }
    None
}

fn turned(f: Frame, turns: u8) -> Frame {
    let img = image::RgbaImage::from_raw(f.w as u32, f.h as u32, f.rgba)
        .expect("decoders deliver complete frames");
    let img = match turns {
        1 => image::imageops::rotate90(&img),
        2 => image::imageops::rotate180(&img),
        3 => image::imageops::rotate270(&img),
        _ => img,
    };
    Frame {
        at: f.at,
        w: img.width() as usize,
        h: img.height() as usize,
        rgba: img.into_raw(),
    }
}

/// Decode with the system's own decoder. `sink` gets upright frames in order
/// and returns false to stop.
pub fn decode(mp4: &Path, sink: &mut dyn FnMut(Frame) -> bool) -> Result<(), String> {
    let (w, h, turns) = main_track(mp4).ok_or("not a video")?;
    let mut n = 0;
    let r = system::decode(mp4, (w, h), &mut |f| {
        n += 1;
        // Some decoders already turn the picture.
        let raw = (f.w, f.h) == (w, h) || w == h;
        sink(if raw { turned(f, turns) } else { f })
    });
    match r {
        Ok(()) if n == 0 => Err("no pictures in the video".into()),
        // A damaged end does not matter once something was shown.
        Err(_) if n > 0 => Ok(()),
        r => r,
    }
}

/// Copy the video out of a photo.
pub fn extract(photo: &Path, dir: &Path) -> Result<PathBuf, String> {
    let copy = || {
        let video = video_size(photo);
        if video == 0 {
            return Err(io::Error::other("no video found"));
        }
        fs::create_dir_all(dir)?;
        let name = photo.file_stem().unwrap_or_default().to_string_lossy();
        let out = dir.join(format!("{name}.mp4"));
        let mut f = File::open(photo)?;
        f.seek(SeekFrom::End(-(video as i64)))?;
        io::copy(&mut f, &mut File::create(&out)?)?;
        Ok(out)
    };
    copy().map_err(|e| e.to_string())
}

/// Shows a motion photo's video once.
pub struct Player {
    pub photo: PathBuf,
    rx: Receiver<Result<Frame, String>>,
    next: Option<Frame>,
    began: Option<(Instant, f64)>,
    tex: Option<TextureHandle>,
}

pub enum Step {
    Playing,
    Over,
    Failed(String),
}

impl Player {
    pub fn start(ctx: &Context, photo: &Path, dir: PathBuf) -> Self {
        let (tx, rx) = bounded(4);
        let (path, ctx) = (photo.to_owned(), ctx.clone());
        std::thread::spawn(move || {
            let r = extract(&path, &dir).and_then(|mp4| {
                let r = decode(&mp4, &mut |f| {
                    let go = tx.send(Ok(f)).is_ok();
                    ctx.request_repaint();
                    go
                });
                let _ = fs::remove_file(&mp4);
                r
            });
            if let Err(e) = r {
                let _ = tx.send(Err(e));
            }
            drop(tx);
            ctx.request_repaint();
        });
        Self {
            photo: photo.to_owned(),
            rx,
            next: None,
            began: None,
            tex: None,
        }
    }

    pub fn step(&mut self, ctx: &Context) -> Step {
        let mut show = None;
        loop {
            if self.next.is_none() {
                match self.rx.try_recv() {
                    Ok(Ok(f)) => self.next = Some(f),
                    Ok(Err(e)) => return Step::Failed(e),
                    Err(TryRecvError::Empty) => break,
                    Err(TryRecvError::Disconnected) if show.is_some() => break,
                    Err(TryRecvError::Disconnected) => return Step::Over,
                }
            }
            let f = self.next.as_ref().unwrap();
            let (t, first) = *self.began.get_or_insert((Instant::now(), f.at));
            let wait = f.at - first - t.elapsed().as_secs_f64();
            if wait > 0.001 {
                ctx.request_repaint_after(Duration::from_secs_f64(wait));
                break;
            }
            show = self.next.take(); // late frames are skipped
        }
        if let Some(f) = show {
            let img = ColorImage::from_rgba_unmultiplied([f.w, f.h], &f.rgba);
            match &mut self.tex {
                Some(t) => t.set(img, TextureOptions::LINEAR),
                None => self.tex = Some(ctx.load_texture("video", img, TextureOptions::LINEAR)),
            }
            ctx.request_repaint_after(Duration::from_millis(15));
        }
        Step::Playing
    }

    pub fn picture(&self) -> Option<&TextureHandle> {
        self.tex.as_ref()
    }
}

/// Blue, green, red, unused → red, green, blue, opaque
#[cfg(any(windows, target_os = "macos"))]
fn rgba_from_bgra(line: &[u8], out: &mut Vec<u8>) {
    for p in line.chunks_exact(4) {
        out.extend([p[2], p[1], p[0], 255]);
    }
}

#[cfg(target_os = "macos")]
mod system {
    use super::Frame;
    use objc2::{rc::autoreleasepool, runtime::AnyObject};
    use objc2_av_foundation::{
        AVAssetReader, AVAssetReaderTrackOutput, AVMediaTypeVideo, AVURLAsset,
    };
    use objc2_core_video::{
        CVPixelBufferGetBaseAddress, CVPixelBufferGetBytesPerRow, CVPixelBufferGetHeight,
        CVPixelBufferGetWidth, CVPixelBufferLockBaseAddress, CVPixelBufferLockFlags,
        CVPixelBufferUnlockBaseAddress, kCVPixelBufferPixelFormatTypeKey,
        kCVPixelFormatType_32BGRA,
    };
    use objc2_foundation::{NSDictionary, NSNumber, NSString, NSURL};
    use std::path::Path;

    pub fn decode(
        mp4: &Path,
        _: (usize, usize),
        sink: &mut dyn FnMut(Frame) -> bool,
    ) -> Result<(), String> {
        autoreleasepool(|_| unsafe {
            let url = NSURL::fileURLWithPath(&NSString::from_str(&mp4.to_string_lossy()));
            let asset = AVURLAsset::URLAssetWithURL_options(&url, None);
            #[allow(deprecated)] // the replacement needs macOS 12
            let tracks = asset.tracksWithMediaType(AVMediaTypeVideo.ok_or("no AVFoundation")?);
            let track = tracks.firstObject().ok_or("no picture track")?;
            let reader = AVAssetReader::assetReaderWithAsset_error(&asset)
                .map_err(|e| e.localizedDescription().to_string())?;
            // CFString and NSString are the same object type.
            let key = &*(kCVPixelBufferPixelFormatTypeKey as *const _ as *const NSString);
            let format = NSNumber::new_u32(kCVPixelFormatType_32BGRA);
            let format: &AnyObject = &format;
            let settings = NSDictionary::from_slices(&[key], &[format]);
            let output = AVAssetReaderTrackOutput::assetReaderTrackOutputWithTrack_outputSettings(
                &track,
                Some(&settings),
            );
            output.setAlwaysCopiesSampleData(false);
            reader.addOutput(&output);
            let problem = || reader.error().map(|e| e.localizedDescription().to_string());
            if !reader.startReading() {
                return Err(problem().unwrap_or("cannot read the video".into()));
            }
            loop {
                let more = autoreleasepool(|_| {
                    let Some(sample) = output.copyNextSampleBuffer() else {
                        return false;
                    };
                    let Some(px) = sample.image_buffer() else {
                        return true;
                    };
                    let at = sample.presentation_time_stamp().seconds();
                    let flags = CVPixelBufferLockFlags::ReadOnly;
                    if CVPixelBufferLockBaseAddress(&px, flags) != 0 {
                        return true;
                    }
                    let (w, h) = (CVPixelBufferGetWidth(&px), CVPixelBufferGetHeight(&px));
                    let stride = CVPixelBufferGetBytesPerRow(&px);
                    let base = CVPixelBufferGetBaseAddress(&px) as *const u8;
                    let mut rgba = Vec::with_capacity(w * h * 4);
                    if !base.is_null() {
                        for y in 0..h {
                            let line = std::slice::from_raw_parts(base.add(y * stride), w * 4);
                            super::rgba_from_bgra(line, &mut rgba);
                        }
                    }
                    CVPixelBufferUnlockBaseAddress(&px, flags);
                    rgba.len() != w * h * 4 || sink(Frame { at, w, h, rgba })
                });
                if !more {
                    return problem().map_or(Ok(()), Err);
                }
            }
        })
    }
}

#[cfg(windows)]
mod system {
    use super::Frame;
    use std::path::Path;
    use windows::Win32::Foundation::HMODULE;
    use windows::Win32::Graphics::Direct3D::D3D_DRIVER_TYPE_HARDWARE;
    use windows::Win32::Graphics::Direct3D11::{
        D3D11_CREATE_DEVICE_BGRA_SUPPORT, D3D11_CREATE_DEVICE_VIDEO_SUPPORT, D3D11_SDK_VERSION,
        D3D11CreateDevice, ID3D11Multithread,
    };
    use windows::Win32::Media::MediaFoundation::*;
    use windows::Win32::System::Com::{COINIT_MULTITHREADED, CoInitializeEx};
    use windows::core::{HSTRING, Interface, Result};

    pub fn decode(
        mp4: &Path,
        size: (usize, usize),
        sink: &mut dyn FnMut(Frame) -> bool,
    ) -> std::result::Result<(), String> {
        unsafe {
            let _ = CoInitializeEx(None, COINIT_MULTITHREADED);
            MFStartup(MF_VERSION, MFSTARTUP_LITE).map_err(|e| e.to_string())?;
        }
        let mut n = 0;
        let mut count = |f| {
            n += 1;
            sink(f)
        };
        // First without the graphics card, which works on every computer that
        // has a software decoder; some HEVC decoders need the card.
        let mut r = unsafe { read(mp4, size, false, &mut count) };
        if r.is_err() && n == 0 {
            r = unsafe { read(mp4, size, true, &mut |f| sink(f)) };
        }
        unsafe {
            let _ = MFShutdown();
        }
        r.map_err(|e| e.to_string())
    }

    unsafe fn read(
        mp4: &Path,
        size: (usize, usize),
        graphics: bool,
        sink: &mut dyn FnMut(Frame) -> bool,
    ) -> Result<()> {
        unsafe {
            let mut attributes = None;
            MFCreateAttributes(&mut attributes, 3)?;
            let attributes: IMFAttributes = attributes.unwrap();
            if graphics {
                let mut device = None;
                D3D11CreateDevice(
                    None,
                    D3D_DRIVER_TYPE_HARDWARE,
                    HMODULE::default(),
                    D3D11_CREATE_DEVICE_VIDEO_SUPPORT | D3D11_CREATE_DEVICE_BGRA_SUPPORT,
                    None,
                    D3D11_SDK_VERSION,
                    Some(&mut device),
                    None,
                    None,
                )?;
                let device = device.unwrap();
                let _ = device
                    .cast::<ID3D11Multithread>()?
                    .SetMultithreadProtected(true);
                let (mut token, mut manager) = (0, None);
                MFCreateDXGIDeviceManager(&mut token, &mut manager)?;
                let manager: IMFDXGIDeviceManager = manager.unwrap();
                manager.ResetDevice(&device, token)?;
                attributes.SetUnknown(&MF_SOURCE_READER_D3D_MANAGER, &manager)?;
                attributes.SetUINT32(&MF_SOURCE_READER_ENABLE_ADVANCED_VIDEO_PROCESSING, 1)?;
            } else {
                attributes.SetUINT32(&MF_SOURCE_READER_ENABLE_VIDEO_PROCESSING, 1)?;
            }
            let reader = MFCreateSourceReaderFromURL(&HSTRING::from(mp4), &attributes)?;

            // Pixel phones store a second, nearly empty picture track.
            let mut stream = MF_SOURCE_READER_FIRST_VIDEO_STREAM.0 as u32;
            for i in 0..16 {
                let Ok(native) = reader.GetNativeMediaType(i, 0) else {
                    break;
                };
                let video = native.GetGUID(&MF_MT_MAJOR_TYPE)? == MFMediaType_Video;
                if video && frame_size(&native).is_ok_and(|s| s == size) {
                    stream = i;
                    break;
                }
            }
            reader.SetStreamSelection(MF_SOURCE_READER_ALL_STREAMS.0 as u32, false)?;
            reader.SetStreamSelection(stream, true)?;
            let want = MFCreateMediaType()?;
            want.SetGUID(&MF_MT_MAJOR_TYPE, &MFMediaType_Video)?;
            want.SetGUID(&MF_MT_SUBTYPE, &MFVideoFormat_RGB32)?;
            reader.SetCurrentMediaType(stream, None, &want)?;

            loop {
                let (mut flags, mut at, mut sample) = (0, 0, None);
                reader.ReadSample(
                    stream,
                    0,
                    None,
                    Some(&mut flags),
                    Some(&mut at),
                    Some(&mut sample),
                )?;
                if let Some(sample) = sample {
                    let now = reader.GetCurrentMediaType(stream)?;
                    let (w, h) = frame_size(&now)?;
                    // Negative: the bottom line comes first.
                    let stride = now
                        .GetUINT32(&MF_MT_DEFAULT_STRIDE)
                        .map_or(w as i32 * 4, |s| s as i32);
                    let line = stride.unsigned_abs() as usize;
                    let buffer = sample.ConvertToContiguousBuffer()?;
                    let (mut data, mut len) = (std::ptr::null_mut(), 0);
                    buffer.Lock(&mut data, None, Some(&mut len))?;
                    let mut rgba = Vec::with_capacity(w * h * 4);
                    if !data.is_null() && line >= w * 4 && len as usize >= line * h {
                        let data = std::slice::from_raw_parts(data, len as usize);
                        for y in 0..h {
                            let y = if stride < 0 { h - 1 - y } else { y };
                            super::rgba_from_bgra(&data[y * line..][..w * 4], &mut rgba);
                        }
                    }
                    buffer.Unlock()?;
                    let at = at as f64 / 1e7;
                    if rgba.len() == w * h * 4 && !sink(Frame { at, w, h, rgba }) {
                        return Ok(());
                    }
                }
                if flags & MF_SOURCE_READERF_ENDOFSTREAM.0 as u32 != 0 {
                    return Ok(());
                }
            }
        }
    }

    fn frame_size(t: &IMFMediaType) -> Result<(usize, usize)> {
        let s = unsafe { t.GetUINT64(&MF_MT_FRAME_SIZE)? };
        Ok(((s >> 32) as usize, s as u32 as usize))
    }
}

/// Only for development: uses an installed ffmpeg.
#[cfg(not(any(windows, target_os = "macos")))]
mod system {
    use super::Frame;
    use std::io::Read;
    use std::path::Path;
    use std::process::{Command, Stdio};

    pub fn decode(
        mp4: &Path,
        (w, h): (usize, usize),
        sink: &mut dyn FnMut(Frame) -> bool,
    ) -> Result<(), String> {
        let mut child = Command::new("ffmpeg")
            .args(["-v", "error", "-noautorotate", "-i"])
            .arg(mp4)
            .args([
                "-map", "0:v:0", "-r", "30", "-f", "rawvideo", "-pix_fmt", "rgba", "-",
            ])
            .stdout(Stdio::piped())
            .spawn()
            .map_err(|e| format!("ffmpeg: {e}"))?;
        let mut out = child.stdout.take().unwrap();
        for i in 0.. {
            let mut rgba = vec![0; w * h * 4];
            let at = i as f64 / 30.0;
            if out.read_exact(&mut rgba).is_err() || !sink(Frame { at, w, h, rgba }) {
                break;
            }
        }
        let _ = child.kill();
        let _ = child.wait();
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sample(name: &str) -> PathBuf {
        Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("tests/motion")
            .join(name)
    }

    #[test]
    fn finds_the_video() {
        let dir = tempfile::tempdir().unwrap();
        for name in ["h264.jpg", "h265.jpg"] {
            let video = video_size(&sample(name));
            assert!(video > 1000, "{name}");
            let data = fs::read(sample(name)).unwrap();
            // The label promises a video that is gone.
            let p = dir.path().join("gone.jpg");
            fs::write(&p, &data[..data.len() - video as usize]).unwrap();
            assert_eq!(video_size(&p), 0);
            // A wrong length in the label
            let text = format!("Item:Length=\"{video}\"");
            let at = data
                .windows(text.len())
                .position(|w| w == text.as_bytes())
                .unwrap();
            let mut wrong = data.clone();
            wrong[at + 13] = if wrong[at + 13] == b'9' { b'8' } else { b'9' };
            fs::write(&p, &wrong).unwrap();
            assert_eq!(video_size(&p), video);
            // Something unknown behind the video: hands off
            wrong.extend(b"unknown data");
            fs::write(&p, &wrong).unwrap();
            assert_eq!(video_size(&p), 0);
            assert!(remove_video(&p).is_err());
            assert_eq!(fs::read(&p).unwrap(), wrong);
        }
        assert_eq!(video_size(&sample("h265.mp4")), 0);
    }

    #[test]
    fn removing_keeps_everything_else() {
        for name in ["h264.jpg", "h265.jpg"] {
            let data = fs::read(sample(name)).unwrap();
            let video = video_size(&sample(name));
            let new = without_video(&data, video).unwrap();
            assert_eq!(new.len() as u64, data.len() as u64 - video);
            let x = xmp_range(&mut io::Cursor::new(&data)).unwrap();
            let (a, b) = (x.start as usize, x.end as usize);
            assert_eq!(new[..a], data[..a]);
            assert_eq!(new[b..], data[b..new.len()]);
            let text = std::str::from_utf8(&new[a..b]).unwrap();
            assert!(text.contains("MotionPhoto=\"0\"") && text.contains("GainMap"));
            assert!(!text.contains("video/mp4"));
            assert_eq!(
                text.matches("<rdf:li").count(),
                text.matches("</rdf:li>").count()
            );
            let show = |d: &[u8]| image::load_from_memory(d).unwrap();
            assert_eq!(show(&new), show(&data));
        }
    }

    #[test]
    fn older_labels() {
        let a = r#"<x GCamera:MicroVideo="1" GCamera:MicroVideoOffset="4711"/>"#;
        assert_eq!(number_after(a, "MicroVideoOffset"), Some(4711));
        let b = "<rdf:li><Item:Semantic>Primary</Item:Semantic><Item:Length>0</Item:Length></rdf:li>\
                 <rdf:li><Item:Semantic>MotionPhoto</Item:Semantic><Item:Length>42</Item:Length></rdf:li>";
        let e = video_entries(b);
        assert_eq!(e.len(), 1);
        assert_eq!(number_after(&b[e[0].clone()], ":Length"), Some(42));
    }

    /// The film shows red, green / blue, white, stored lying on its side.
    fn plays(name: &str) -> Result<(), String> {
        let dir = tempfile::tempdir().unwrap();
        let mp4 = extract(&sample(name), dir.path())?;
        let mut last = -1.0;
        let mut n = 0;
        decode(&mp4, &mut |f| {
            assert!(f.at > last, "{} after {last}", f.at);
            (last, n) = (f.at, n + 1);
            assert_eq!((f.w, f.h), (240, 320));
            let at = |x: usize, y: usize| {
                let i = (y * f.w + x) * 4;
                [f.rgba[i], f.rgba[i + 1], f.rgba[i + 2]].map(|c| c > 128)
            };
            assert_eq!(at(60, 60), [true, false, false]);
            assert_eq!(at(180, 60), [false, true, false]);
            assert_eq!(at(60, 260), [false, false, true]);
            assert_eq!(at(180, 260), [true, true, true]);
            true
        })?;
        println!("{name}: {n} pictures, {last:.2} s");
        assert!(
            (28..=31).contains(&n) && (0.9..1.05).contains(&last),
            "{n} {last}"
        );
        Ok(())
    }

    /// Uses the real trash: `cargo test really_removes -- --ignored`
    #[test]
    #[ignore]
    fn really_removes() {
        let dir = tempfile::tempdir().unwrap();
        let p = dir.path().join("fotokiste test ä.jpg");
        fs::copy(sample("h265.jpg"), &p).unwrap();
        let video = remove_video(&p).unwrap();
        let old = fs::read(sample("h265.jpg")).unwrap();
        assert_eq!(fs::read(&p).unwrap(), without_video(&old, video).unwrap());
        assert_eq!(video_size(&p), 0);
        assert_eq!(fs::read_dir(dir.path()).unwrap().count(), 1);
    }

    /// Needs the system's decoders: `cargo test plays_ -- --ignored`
    #[test]
    #[ignore]
    fn plays_h264() {
        plays("h264.jpg").unwrap();
    }

    #[test]
    #[ignore]
    fn plays_h265() {
        plays("h265.jpg").unwrap();
    }
}
