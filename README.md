# Fotokiste

A simple, fast photo library for **Windows and macOS**. It shows the photos in
folders you choose. No account, no cloud, no import.

![Fotokiste](docs/screenshot.png)

- **All photos at once**, by month, newest first. Jump through the years on the right.
- **Just folders.** Point it at your Nextcloud, or any other folder. New, changed and
  removed photos appear by themselves.
- **Drag and drop** photos into Word, mail, a browser or a chat. The other program always gets
  a copy. Select several to drag them together.
- **Copy and paste** with Ctrl/Cmd+C: as a file and as a picture, so nearly every program accepts it.
- **Map** of where your photos were taken. Photos are grouped in piles that split up as you zoom
  in, and the grid beside it shows the photos of the area in view.
- **Duplicates:** finds identical copies, smaller versions of the same photo (for example from
  messengers) and RAW files that also exist as a finished picture. You decide for every group
  which copy stays and see each folder. Nothing is marked in advance.
- **Motion photos** from Android phones: play them, or remove the video from many photos at once
  to save space. The picture, its HDR layer, date and place stay exactly as they are.
- **Rotate** without quality loss, and **delete** to the trash / recycle bin.
- Light and dark, English and German.

## Install

Download from the [releases](../../releases) page.

- **Windows:** start `Fotokiste.exe`. There is no installer. Windows may warn about an
  unknown publisher: *More info → Run anyway*.
- **macOS 11 or later:** unzip, move `Fotokiste.app` to Applications and open it. The app is not
  notarised by Apple, so the first start is blocked. Allow it under
  *System Settings → Privacy & Security → Open Anyway*.

## Keys

| Key | Action |
| --- | --- |
| Click / Esc | open a photo / go back |
| ← → | previous, next photo |
| Mouse wheel, double click | zoom in the large view |
| Ctrl/Cmd + click, Shift + click | select |
| Ctrl/Cmd + A, C | select all, copy |
| Ctrl/Cmd + B | hide or show the folder bar |
| P | play a motion photo |
| R, Shift + R | rotate right, left |
| Del | delete (asks first) |

## Good to know

- Photos are only changed when you rotate or delete them. If the folder is synchronised, that
  change reaches your other devices too.
- Rotating a JPEG changes only the orientation note inside the file. Rotating a PNG rewrites the
  picture without loss but drops embedded extra information.
- Two copies count as the same photo if the files are identical, or if the pictures match closely
  in every part. Shots of a series with different times are left alone. RAW files are matched by
  name and time, and are listed only next to a finished picture.
- When a video is removed, the original photo goes to the trash. The space is free once you empty
  it. Photos whose video cannot be recognised with certainty are left alone.
- Videos are played by the system's own decoder, without sound. On Windows, HEVC videos (Pixel
  phones use them) need the *HEVC Video Extensions* from the Microsoft Store.
- Formats: JPEG, PNG, WebP, GIF (first image), BMP, TIFF, and on macOS also HEIC. On Windows HEIC
  photos appear as a placeholder but can still be dragged and copied as files. Separate video files are not shown.
- Files that exist only in the cloud are not downloaded until you open them.
- Small previews are stored in the system's cache folder and can be deleted at any time.
- Fotokiste goes online only for the map, and only while you have it open: the *Map* button, or
  the small map you can switch on in the large view. It then loads map pictures from
  [OpenStreetMap](https://www.openstreetmap.org), whose server can see which area you look at.
  Your photos and their exact places are never sent. Another map server can be set as `map_url`
  in `settings.json`.
- The map needs photos with a stored place. Many messengers remove it, and phones store it only
  if the camera may use the location.

## Build

Install [Rust](https://rustup.rs), then `cargo run --release`.
`sh packaging/mac-app.sh` makes the macOS app.

## Built with

[egui](https://github.com/emilk/egui),
[drag-rs](https://github.com/crabnebula-dev/drag-rs),
[image](https://github.com/image-rs/image),
[Inter](https://rsms.me/inter/) (OFL) and
[Phosphor Icons](https://phosphoricons.com) (MIT). Map data ©
[OpenStreetMap contributors](https://www.openstreetmap.org/copyright). Written with the help of Claude.

## Licence

[Mozilla Public License 2.0](LICENSE). You may use, change and share Fotokiste, also as part of
other programs. If you pass on a version in which you changed Fotokiste's files, you must share
those files under the same licence. The bundled fonts keep their own licences, see
[licenses](licenses). The libraries in the program are listed in
[THIRD-PARTY-LICENSES.txt](THIRD-PARTY-LICENSES.txt).
