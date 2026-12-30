// This Source Code Form is subject to the terms of the Mozilla Public
// License, v. 2.0. If a copy of the MPL was not distributed with this
// file, You can obtain one at https://mozilla.org/MPL/2.0/.

//! Reading photo facts (date, size, orientation), decoding, and rotating.

use chrono::{DateTime, Local, NaiveDate, NaiveDateTime};
use image::{DynamicImage, ImageReader, RgbImage, metadata::Orientation};
use std::fs::{self, File};
use std::io::{self, BufReader, Read, Seek, SeekFrom, Write};
use std::path::{Path, PathBuf};

const EXTS: &[&str] = &[
    "jpg", "jpeg", "jpe", "png", "gif", "webp", "bmp", "tif", "tiff", "heic", "heif",
];

pub fn ext(path: &Path) -> String {
    path.extension()
        .map(|e| e.to_string_lossy().to_lowercase())
        .unwrap_or_default()
}

pub fn is_photo(path: &Path) -> bool {
    EXTS.contains(&ext(path).as_str())
}

fn is_heic(path: &Path) -> bool {
    matches!(ext(path).as_str(), "heic" | "heif")
}

fn is_jpeg_name(path: &Path) -> bool {
    matches!(ext(path).as_str(), "jpg" | "jpeg" | "jpe")
}

pub fn can_rotate(path: &Path) -> bool {
    is_jpeg_name(path) || ext(path) == "png"
}

pub struct Facts {
    /// Seconds, camera wall-clock time (no time zone).
    pub taken: i64,
    /// The date is only the file's modification time.
    pub guessed: bool,
    /// Size as displayed, i.e. after applying the orientation.
    pub w: u32,
    pub h: u32,
    pub gps: Option<(f64, f64)>,
    /// Size of the video in a motion photo
    pub video: u64,
}

/// For files that are only in the cloud: reading them would download them.
pub fn facts_from_name(path: &Path, mtime_ms: i64) -> Facts {
    let taken = path
        .file_stem()
        .and_then(|s| date_from_name(&s.to_string_lossy()));
    Facts {
        guessed: taken.is_none(),
        taken: taken.unwrap_or_else(|| local_seconds(mtime_ms)),
        w: 4,
        h: 3,
        gps: None,
        video: 0,
    }
}

pub fn read_facts(path: &Path, mtime_ms: i64) -> Facts {
    let mut taken = None;
    let mut orient = 1;
    let mut dims = None;
    let mut gps = None;
    if let Ok(f) = File::open(path) {
        let mut r = BufReader::with_capacity(64 * 1024, f);
        if let Ok(ex) = exif::Reader::new().read_from_container(&mut r) {
            use exif::{In, Tag, Value};
            for tag in [Tag::DateTimeOriginal, Tag::DateTimeDigitized, Tag::DateTime] {
                if let Some(Value::Ascii(v)) = ex.get_field(tag, In::PRIMARY).map(|f| &f.value)
                    && let Some(d) = v.first().and_then(|s| parse_exif_date(s))
                {
                    taken = Some(d);
                    break;
                }
            }
            gps = read_gps(&ex);
            let num = |t| {
                ex.get_field(t, In::PRIMARY)
                    .and_then(|f| f.value.get_uint(0))
            };
            orient = num(Tag::Orientation).unwrap_or(1);
            if is_heic(path)
                && let (Some(w), Some(h)) = (num(Tag::PixelXDimension), num(Tag::PixelYDimension))
            {
                dims = Some((w, h));
            }
        }
    }
    let (mut w, mut h) = dims
        .or_else(|| {
            ImageReader::open(path)
                .ok()?
                .with_guessed_format()
                .ok()?
                .into_dimensions()
                .ok()
        })
        .filter(|d| d.0 > 0 && d.1 > 0)
        .unwrap_or((4, 3));
    if (5..=8).contains(&orient) {
        std::mem::swap(&mut w, &mut h);
    }
    let taken = taken.or_else(|| date_from_name(&path.file_stem()?.to_string_lossy()));
    Facts {
        guessed: taken.is_none(),
        taken: taken.unwrap_or_else(|| local_seconds(mtime_ms)),
        w,
        h,
        gps,
        video: if is_jpeg_name(path) {
            crate::motion::video_size(path)
        } else {
            0
        },
    }
}

fn read_gps(ex: &exif::Exif) -> Option<(f64, f64)> {
    use exif::{In, Tag, Value};
    let read = |value: Tag, side: Tag, negative: u8, limit: f64| {
        let Value::Rational(v) = &ex.get_field(value, In::PRIMARY)?.value else {
            return None;
        };
        let part = |i: usize| v.get(i).map_or(0.0, |r| r.to_f64());
        let deg = v.first()?.to_f64() + part(1) / 60.0 + part(2) / 3600.0;
        let flip = match ex.get_field(side, In::PRIMARY).map(|f| &f.value) {
            Some(Value::Ascii(s)) => s
                .first()
                .and_then(|s| s.first())
                .is_some_and(|c| c.eq_ignore_ascii_case(&negative)),
            _ => false,
        };
        (deg.is_finite() && deg <= limit).then_some(if flip { -deg } else { deg })
    };
    let lat = read(Tag::GPSLatitude, Tag::GPSLatitudeRef, b'S', 90.0)?;
    let lon = read(Tag::GPSLongitude, Tag::GPSLongitudeRef, b'W', 180.0)?;
    // Phones without a fix write zeros.
    ((lat, lon) != (0.0, 0.0)).then_some((lat, lon))
}

fn local_seconds(ms: i64) -> i64 {
    DateTime::from_timestamp_millis(ms)
        .map(|d| d.with_timezone(&Local).naive_local().and_utc().timestamp())
        .unwrap_or(0)
}

fn plausible(d: NaiveDateTime) -> Option<i64> {
    use chrono::Datelike;
    (1900..=2100)
        .contains(&d.year())
        .then(|| d.and_utc().timestamp())
}

fn parse_exif_date(raw: &[u8]) -> Option<i64> {
    let s = std::str::from_utf8(raw).ok()?.trim_matches(['\0', ' ']);
    let s = s.get(..19)?;
    plausible(NaiveDateTime::parse_from_str(s, "%Y:%m:%d %H:%M:%S").ok()?)
}

/// Phone and messenger names such as IMG_20260504_101500 or IMG-20260504-WA0001.
fn date_from_name(name: &str) -> Option<i64> {
    let b = name.as_bytes();
    let digits = |from: usize, len: usize| -> Option<u32> {
        let s = b.get(from..from + len)?;
        s.iter().all(u8::is_ascii_digit).then_some(())?;
        std::str::from_utf8(s).ok()?.parse().ok()
    };
    for i in 0..b.len() {
        if i > 0 && b[i - 1].is_ascii_digit() {
            continue;
        }
        let Some(y) = digits(i, 4).filter(|y| (1990..=2099).contains(y)) else {
            continue;
        };
        let (m, d, end) = match b.get(i + 4) {
            Some(b'-' | b'_' | b'.') => (digits(i + 5, 2), digits(i + 8, 2), i + 10),
            _ => (digits(i + 4, 2), digits(i + 6, 2), i + 8),
        };
        let (Some(m), Some(d)) = (m, d) else { continue };
        let Some(date) = NaiveDate::from_ymd_opt(y as i32, m, d) else {
            continue;
        };
        if b.get(end).is_some_and(u8::is_ascii_digit) {
            continue;
        }
        let time = (|| {
            let t = end + 1;
            date.and_hms_opt(digits(t, 2)?, digits(t + 2, 2)?, digits(t + 4, 2)?)
        })();
        return plausible(time.or_else(|| date.and_hms_opt(12, 0, 0))?);
    }
    None
}

// ---------------------------------------------------------------- decoding

fn exif_orientation(path: &Path) -> u8 {
    File::open(path)
        .ok()
        .and_then(|f| {
            exif::Reader::new()
                .read_from_container(&mut BufReader::new(f))
                .ok()
        })
        .and_then(|e| {
            e.get_field(exif::Tag::Orientation, exif::In::PRIMARY)?
                .value
                .get_uint(0)
        })
        .map_or(1, |v| v as u8)
}

/// Decode a photo upright. `min_side` allows a cheaper, reduced decode: the
/// result is then at least that large on its short side (or full size).
pub fn decode(path: &Path, min_side: Option<u32>) -> Result<DynamicImage, String> {
    if is_heic(path) {
        return decode_heic(path);
    }
    let mut img = match min_side {
        Some(side) if is_jpeg_name(path) => decode_jpeg_reduced(path, side),
        _ => None,
    }
    .map_or_else(|| decode_any(path), Ok)?;
    if let Some(o) = Orientation::from_exif(exif_orientation(path)) {
        img.apply_orientation(o);
    }
    Ok(img)
}

fn decode_any(path: &Path) -> Result<DynamicImage, String> {
    let mut r = ImageReader::open(path)
        .map_err(|e| e.to_string())?
        .with_guessed_format()
        .map_err(|e| e.to_string())?;
    let mut limits = image::Limits::default();
    limits.max_alloc = Some(2 << 30);
    r.limits(limits);
    r.decode().map_err(|e| e.to_string())
}

fn decode_jpeg_reduced(path: &Path, side: u32) -> Option<DynamicImage> {
    let mut d = jpeg_decoder::Decoder::new(BufReader::new(File::open(path).ok()?));
    d.read_info().ok()?;
    let i = d.info()?;
    let (w, h) = (i.width as u32, i.height as u32);
    let f = (side as f32 / w.min(h) as f32).min(1.0);
    let (w, h) = d
        .scale((w as f32 * f).ceil() as u16, (h as f32 * f).ceil() as u16)
        .ok()?;
    let px = d.decode().ok()?;
    match i.pixel_format {
        jpeg_decoder::PixelFormat::RGB24 => {
            RgbImage::from_raw(w as u32, h as u32, px).map(DynamicImage::ImageRgb8)
        }
        jpeg_decoder::PixelFormat::L8 => {
            image::GrayImage::from_raw(w as u32, h as u32, px).map(DynamicImage::ImageLuma8)
        }
        _ => None,
    }
}

/// macOS reads HEIC itself, so its own converter does the work there.
#[cfg(target_os = "macos")]
fn decode_heic(path: &Path) -> Result<DynamicImage, String> {
    use std::sync::atomic::{AtomicU32, Ordering};
    static N: AtomicU32 = AtomicU32::new(0);
    let tmp = std::env::temp_dir().join(format!(
        "fotokiste-{}-{}.jpg",
        std::process::id(),
        N.fetch_add(1, Ordering::Relaxed)
    ));
    let out = std::process::Command::new("/usr/bin/sips")
        .args(["-s", "format", "jpeg", "-s", "formatOptions", "90"])
        .arg(path)
        .arg("--out")
        .arg(&tmp)
        .output()
        .map_err(|e| e.to_string())?;
    let img = if out.status.success() {
        decode(&tmp, None)
    } else {
        Err("sips could not read the file".into())
    };
    let _ = fs::remove_file(&tmp);
    img
}

#[cfg(not(target_os = "macos"))]
fn decode_heic(_: &Path) -> Result<DynamicImage, String> {
    Err("HEIC is not supported on this system yet".into())
}

pub fn resize(img: &DynamicImage, w: u32, h: u32) -> RgbImage {
    let src = DynamicImage::ImageRgb8(flatten(img));
    if (src.width(), src.height()) == (w, h) {
        return src.into_rgb8();
    }
    let mut dst = DynamicImage::new_rgb8(w.max(1), h.max(1));
    match fast_image_resize::Resizer::new().resize(&src, &mut dst, None) {
        Ok(()) => dst.into_rgb8(),
        Err(_) => src.thumbnail_exact(w.max(1), h.max(1)).into_rgb8(),
    }
}

/// Transparent areas become white, like on paper.
pub fn flatten(img: &DynamicImage) -> RgbImage {
    if !img.color().has_alpha() {
        return img.to_rgb8();
    }
    let rgba = img.to_rgba8();
    RgbImage::from_fn(rgba.width(), rgba.height(), |x, y| {
        let [r, g, b, a] = rgba.get_pixel(x, y).0;
        let f = |c: u8| ((c as u32 * a as u32 + 255 * (255 - a as u32)) / 255) as u8;
        image::Rgb([f(r), f(g), f(b)])
    })
}

// ---------------------------------------------------------------- rotating

/// EXIF orientation after another quarter turn.
fn turned(o: u16, clockwise: bool) -> u16 {
    const CYCLES: [[u16; 4]; 2] = [[1, 6, 3, 8], [2, 7, 4, 5]];
    for c in CYCLES {
        if let Some(i) = c.iter().position(|&x| x == o) {
            return c[(i + if clockwise { 1 } else { 3 }) % 4];
        }
    }
    if clockwise { 6 } else { 8 }
}

/// Rotate a file by a quarter turn. JPEG pixels are never re-compressed: only
/// the orientation note inside the file changes.
pub fn rotate(path: &Path, clockwise: bool) -> io::Result<()> {
    let mut head = [0u8; 8];
    File::open(path)?.read_exact(&mut head)?;
    if head.starts_with(&[0xFF, 0xD8]) {
        rotate_jpeg(path, clockwise)
    } else if head == *b"\x89PNG\r\n\x1a\n" {
        // PNG is lossless, so turning the pixels costs no quality.
        let img = decode_any(path).map_err(io::Error::other)?;
        let img = if clockwise {
            img.rotate90()
        } else {
            img.rotate270()
        };
        let mut buf = io::Cursor::new(Vec::new());
        img.write_to(&mut buf, image::ImageFormat::Png)
            .map_err(io::Error::other)?;
        replace_file(path, buf.get_ref())
    } else {
        Err(io::Error::new(io::ErrorKind::Unsupported, "file type"))
    }
}

enum Patch {
    /// Overwrite two bytes in place.
    InPlace(usize, [u8; 2]),
    Rewrite(Vec<u8>),
}

fn rotate_jpeg(path: &Path, clockwise: bool) -> io::Result<()> {
    let data = fs::read(path)?;
    match jpeg_patch(&data, clockwise)
        .ok_or_else(|| io::Error::new(io::ErrorKind::InvalidData, "unexpected JPEG structure"))?
    {
        Patch::InPlace(at, bytes) => {
            let mut f = fs::OpenOptions::new().write(true).open(path)?;
            f.seek(SeekFrom::Start(at as u64))?;
            f.write_all(&bytes)?;
            // The size is unchanged, so sync clients rely on a new time stamp.
            f.set_modified(std::time::SystemTime::now())?;
            f.sync_all()
        }
        Patch::Rewrite(new) => replace_file(path, &new),
    }
}

fn jpeg_patch(d: &[u8], clockwise: bool) -> Option<Patch> {
    let mut at = 2;
    let mut insert_at = 2;
    while *d.get(at)? == 0xFF {
        let marker = *d.get(at + 1)?;
        if marker == 0xFF {
            at += 1;
            continue;
        }
        if marker == 0xDA || marker == 0xD9 {
            break;
        }
        let len = u16::from_be_bytes([*d.get(at + 2)?, *d.get(at + 3)?]) as usize;
        let end = at + 2 + len;
        if len < 2 || end > d.len() {
            return None;
        }
        if marker == 0xE0 {
            insert_at = end;
        }
        if marker == 0xE1 && d[at + 4..end].starts_with(b"Exif\0\0") {
            return patch_exif(d, at, end, clockwise);
        }
        at = end;
    }
    // No EXIF block yet: add a minimal one.
    let o = turned(1, clockwise) as u8;
    #[rustfmt::skip]
    let tiff = [
        b'M', b'M', 0, 42, 0, 0, 0, 8,
        0, 1, 0x01, 0x12, 0, 3, 0, 0, 0, 1, 0, o, 0, 0,
        0, 0, 0, 0,
    ];
    let mut out = Vec::with_capacity(d.len() + 40);
    out.extend_from_slice(&d[..insert_at]);
    out.extend_from_slice(&[0xFF, 0xE1]);
    out.extend_from_slice(&((2 + 6 + tiff.len()) as u16).to_be_bytes());
    out.extend_from_slice(b"Exif\0\0");
    out.extend_from_slice(&tiff);
    out.extend_from_slice(&d[insert_at..]);
    Some(Patch::Rewrite(out))
}

fn patch_exif(d: &[u8], seg: usize, end: usize, clockwise: bool) -> Option<Patch> {
    let base = seg + 10;
    let t = d.get(base..end)?;
    let little = match t.get(..2)? {
        b"II" => true,
        b"MM" => false,
        _ => return None,
    };
    let get = |at: usize| -> Option<u16> {
        let b = [*t.get(at)?, *t.get(at + 1)?];
        Some(if little {
            u16::from_le_bytes(b)
        } else {
            u16::from_be_bytes(b)
        })
    };
    let put = |v: u16| {
        if little {
            v.to_le_bytes()
        } else {
            v.to_be_bytes()
        }
    };
    let put32 = |v: u32| {
        if little {
            v.to_le_bytes()
        } else {
            v.to_be_bytes()
        }
    };
    let b: [u8; 4] = t.get(4..8)?.try_into().ok()?;
    let ifd = if little {
        u32::from_le_bytes(b)
    } else {
        u32::from_be_bytes(b)
    } as usize;
    let n = get(ifd)? as usize;
    let entries = t.get(ifd + 2..ifd + 2 + n * 12)?;
    for i in 0..n {
        let e = ifd + 2 + i * 12;
        if get(e)? == 0x0112 {
            return Some(Patch::InPlace(
                base + e + 8,
                put(turned(get(e + 8)?, clockwise)),
            ));
        }
    }
    // Append a copy of the directory with the extra entry. All other data
    // keeps its position, so nothing (maker notes included) breaks.
    let next = t.get(ifd + 2 + n * 12..ifd + 6 + n * 12)?;
    let mut new_t = t.to_vec();
    if new_t.len() % 2 == 1 {
        new_t.push(0);
    }
    let new_ifd = new_t.len() as u32;
    new_t.extend(put(n as u16 + 1));
    let mut added = false;
    let add = |out: &mut Vec<u8>| {
        out.extend(put(0x0112));
        out.extend(put(3));
        out.extend(put32(1));
        out.extend(put(turned(1, clockwise)));
        out.extend([0, 0]);
    };
    for (i, e) in entries.chunks(12).enumerate() {
        if !added && get(ifd + 2 + i * 12)? > 0x0112 {
            add(&mut new_t);
            added = true;
        }
        new_t.extend_from_slice(e);
    }
    if !added {
        add(&mut new_t);
    }
    new_t.extend_from_slice(next);
    new_t[4..8].copy_from_slice(&put32(new_ifd));
    let len = u16::try_from(2 + 6 + new_t.len()).ok()?;
    let mut out = Vec::with_capacity(d.len() + 256);
    out.extend_from_slice(&d[..seg + 2]);
    out.extend_from_slice(&len.to_be_bytes());
    out.extend_from_slice(b"Exif\0\0");
    out.extend_from_slice(&new_t);
    out.extend_from_slice(&d[end..]);
    Some(Patch::Rewrite(out))
}

/// Write next to the original and swap, so a crash never leaves half a photo.
fn replace_file(path: &Path, data: &[u8]) -> io::Result<()> {
    let dir = path.parent().unwrap_or(Path::new("."));
    // Nextcloud ignores names of the form "~*.tmp".
    let tmp: PathBuf = dir.join(format!("~fotokiste-{}.tmp", std::process::id()));
    let res = (|| {
        let mut f = File::create(&tmp)?;
        f.write_all(data)?;
        f.sync_all()?;
        fs::set_permissions(&tmp, fs::metadata(path)?.permissions())?;
        fs::rename(&tmp, path)
    })();
    if res.is_err() {
        let _ = fs::remove_file(&tmp);
    }
    res
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sample() -> DynamicImage {
        DynamicImage::ImageRgb8(RgbImage::from_fn(64, 32, |x, y| {
            image::Rgb(if x < 32 && y < 16 {
                [250, 10, 10]
            } else {
                [10, 10, 250]
            })
        }))
    }

    fn near(a: &DynamicImage, b: &DynamicImage) -> bool {
        let (a, b) = (a.to_rgb8(), b.to_rgb8());
        a.dimensions() == b.dimensions()
            && a.as_raw()
                .iter()
                .zip(b.as_raw())
                .all(|(x, y)| x.abs_diff(*y) < 60)
    }

    #[test]
    fn turn_table_matches_real_rotation() {
        for o in 1..=8u8 {
            let mut now = sample();
            now.apply_orientation(Orientation::from_exif(o).unwrap());
            let mut next = sample();
            next.apply_orientation(Orientation::from_exif(turned(o as u16, true) as u8).unwrap());
            assert_eq!(now.rotate90(), next, "orientation {o}");
            assert_eq!(turned(turned(o as u16, true), false), o as u16);
        }
    }

    #[test]
    fn rotates_jpeg_without_exif_and_back() {
        let dir = tempfile::tempdir().unwrap();
        let p = dir.path().join("a.jpg");
        sample().save(&p).unwrap();
        let before = decode(&p, None).unwrap();
        rotate(&p, true).unwrap();
        assert!(near(&decode(&p, None).unwrap(), &before.rotate90()));
        for _ in 0..3 {
            rotate(&p, true).unwrap();
        }
        assert_eq!(decode(&p, None).unwrap(), before);
        rotate(&p, false).unwrap();
        assert!(near(&decode(&p, None).unwrap(), &before.rotate270()));
        assert_eq!(fs::read_dir(dir.path()).unwrap().count(), 1);
    }

    #[test]
    fn adds_orientation_and_keeps_other_exif() {
        for little in [true, false] {
            let dir = tempfile::tempdir().unwrap();
            let p = dir.path().join("a.jpg");
            sample().save(&p).unwrap();
            let d = fs::read(&p).unwrap();
            let p16 = |v: u16| {
                if little {
                    v.to_le_bytes()
                } else {
                    v.to_be_bytes()
                }
            };
            let p32 = |v: u32| {
                if little {
                    v.to_le_bytes()
                } else {
                    v.to_be_bytes()
                }
            };
            let mut t = if little {
                b"II".to_vec()
            } else {
                b"MM".to_vec()
            };
            t.extend(p16(42));
            t.extend(p32(8));
            t.extend(p16(1));
            t.extend(p16(0x0132)); // DateTime
            t.extend(p16(2));
            t.extend(p32(20));
            t.extend(p32(26));
            t.extend(p32(0));
            t.extend(b"2021:05:06 07:08:09\0");
            let mut out = d[..2].to_vec();
            out.extend([0xFF, 0xE1]);
            out.extend(((t.len() + 8) as u16).to_be_bytes());
            out.extend(b"Exif\0\0");
            out.extend(&t);
            out.extend(&d[2..]);
            fs::write(&p, out).unwrap();
            let before = read_facts(&p, 0);
            assert!(!before.guessed);
            rotate(&p, true).unwrap();
            let after = read_facts(&p, 0);
            assert_eq!(after.taken, before.taken);
            assert_eq!((after.w, after.h), (32, 64));
            rotate(&p, false).unwrap();
            assert_eq!(read_facts(&p, 0).w, 64);
        }
    }

    #[test]
    fn reads_the_place() {
        use exif::{Field, In, Rational, Tag, Value, experimental::Writer};
        let place = |lat: [u32; 3], ns: &str, lon: [u32; 3], ew: &str| {
            let r = |v: [u32; 3]| {
                Value::Rational(v.iter().map(|&n| Rational { num: n, denom: 10 }).collect())
            };
            let a = |s: &str| Value::Ascii(vec![s.as_bytes().to_vec()]);
            let fields = [
                (Tag::GPSLatitudeRef, a(ns)),
                (Tag::GPSLatitude, r(lat)),
                (Tag::GPSLongitudeRef, a(ew)),
                (Tag::GPSLongitude, r(lon)),
            ]
            .map(|(tag, value)| Field {
                tag,
                ifd_num: In::PRIMARY,
                value,
            });
            let mut w = Writer::new();
            fields.iter().for_each(|f| w.push_field(f));
            let mut t = io::Cursor::new(vec![]);
            w.write(&mut t, false).unwrap();
            read_gps(&exif::Reader::new().read_raw(t.into_inner()).unwrap())
        };
        let (lat, lon) = place([470, 480, 360], "N", [130, 30, 0], "E").unwrap();
        assert!((lat - 47.81).abs() < 1e-9 && (lon - 13.05).abs() < 1e-9);
        let (lat, lon) = place([330, 0, 0], "S", [700, 300, 0], "W").unwrap();
        assert_eq!((lat, lon), (-33.0, -70.5));
        assert_eq!(place([0; 3], "N", [0; 3], "E"), None);
        assert_eq!(place([9990, 0, 0], "N", [130, 0, 0], "E"), None);
    }

    #[test]
    fn rotates_png() {
        let dir = tempfile::tempdir().unwrap();
        let p = dir.path().join("a.png");
        sample().save(&p).unwrap();
        rotate(&p, true).unwrap();
        assert_eq!(decode(&p, None).unwrap(), sample().rotate90());
    }

    #[test]
    fn dates_from_names() {
        let day = |s| {
            date_from_name(s).map(|t| {
                DateTime::from_timestamp(t, 0)
                    .unwrap()
                    .format("%F %T")
                    .to_string()
            })
        };
        assert_eq!(day("IMG_20260504_101500").unwrap(), "2026-05-04 10:15:00");
        assert_eq!(
            day("PXL_20260504_101500123").unwrap(),
            "2026-05-04 10:15:00"
        );
        assert_eq!(day("IMG-20260504-WA0001").unwrap(), "2026-05-04 12:00:00");
        assert_eq!(day("2026-05-04 beach").unwrap(), "2026-05-04 12:00:00");
        assert_eq!(day("DSC_2040"), None);
        assert_eq!(day("20269999"), None);
        assert_eq!(day("Grüße 1"), None);
    }
}
