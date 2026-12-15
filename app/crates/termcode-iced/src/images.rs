//! Images for the chat: from the clipboard or a dropped file, kept in the image store
//! (`$XDG_DATA_HOME/throbac/images`, 0700 / files 0600), sent to Claude as base64.
//!
//! Clean-up (by itself, and a button in Settings): an image goes when it is
//! older than `KEEP_DAYS` and nothing points at it. In use means its id (or a path to it) is in
//! one of throbac's own files (`assets.json`, `pins.json`, `notes.json`, `workspaces.json`,
//! any other `.json` beside them, the notes' texts) or held by the app now (a draft's chips, the
//! annotator, the assets in memory). A file that can't be read stops the clean-up: nothing is
//! removed. Only the store's own files (`img-<n>-<n>.png|jpg|webp`, regular files directly in
//! the folder) are ever removed.

use std::io::{self, Read, Write};
#[cfg(unix)]
use std::os::unix::fs::{DirBuilderExt, OpenOptionsExt, PermissionsExt};
use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::sync::atomic::{AtomicU32, Ordering};
use std::time::Duration;

use image::{ImageFormat, ImageReader};

/// The most Claude takes per image (after downscaling).
pub const MAX_BYTES: usize = 3_500_000;
/// The longer side is downscaled to this.
const MAX_SIDE: u32 = 2000;
/// Clipboard output read at most.
const CLIP_CAP: usize = 20 * 1024 * 1024;
const CLIP_WAIT: Duration = Duration::from_secs(2);
/// Thumbnails keep at most this height.
pub const THUMB_H: u32 = 120;

/// An image in the store, ready to attach.
#[derive(Debug, Clone, PartialEq)]
pub struct Stored {
    pub id: String,
    pub path: PathBuf,
    pub media_type: &'static str,
    /// "pasted" or "dropped", for the Assets list.
    pub from: &'static str,
}

/// `$XDG_DATA_HOME/throbac/images`, else `~/.local/share/throbac/images`; on Windows
/// `%APPDATA%\throbac\images`.
pub fn dir() -> PathBuf {
    termcode_core::platform::data_home().unwrap_or_else(|| PathBuf::from(".local/share")).join("throbac").join("images")
}

fn ext(media_type: &str) -> &'static str {
    match media_type {
        "image/jpeg" => "jpg",
        "image/webp" => "webp",
        _ => "png",
    }
}

/// The stored file for `id`, if there is one.
pub fn path_of(id: &str) -> Option<PathBuf> {
    let d = dir();
    ["png", "jpg", "webp"].iter().map(|e| d.join(format!("{id}.{e}"))).find(|p| p.is_file())
}

/// The clipboard's image, if it offers one; Err with a message for the toast when neither
/// wl-clipboard nor xclip is installed, or the tool failed. Text-only clipboards cost one
/// type listing. Windows: the clipboard's bitmap (a screenshot, an image copied in a browser),
/// else the first image among files copied in Explorer.
#[cfg(not(windows))]
pub fn from_clipboard() -> Result<Option<Vec<u8>>, String> {
    from_clipboard_with("wl-paste", "xclip")
}

#[cfg(windows)]
pub fn from_clipboard() -> Result<Option<Vec<u8>>, String> {
    let mut cb = arboard::Clipboard::new().map_err(|e| format!("The clipboard can't be read: {e}"))?;
    match cb.get_image() {
        Ok(img) => {
            let (w, h) = (img.width as u32, img.height as u32);
            let rgba = image::RgbaImage::from_raw(w, h, img.bytes.into_owned()).ok_or("The clipboard image is damaged.")?;
            return Ok(Some(png_of(rgba)));
        }
        Err(arboard::Error::ContentNotAvailable) => {}
        Err(e) => return Err(format!("The clipboard image can't be read: {e}")),
    }
    for f in cb.get().file_list().unwrap_or_default() {
        if let Some(r) = read_image_file(&f) {
            return r.map(Some).map_err(|e| format!("{}: {e}", f.display()));
        }
    }
    Ok(None)
}

/// A clipboard bitmap as PNG, already at Claude's size: downscaled to 2000 px here, while it's
/// still pixels, so `prepare` doesn't decode and encode it a second time.
#[cfg_attr(not(windows), allow(dead_code))]
fn png_of(rgba: image::RgbaImage) -> Vec<u8> {
    let img = image::DynamicImage::ImageRgba8(rgba);
    let img =
        if img.width().max(img.height()) > MAX_SIDE { img.resize(MAX_SIDE, MAX_SIDE, image::imageops::FilterType::Triangle) } else { img };
    let mut png = Vec::new();
    // Encoding RGBA pixels into memory can't fail; an empty result would read as a bad image.
    let _ = img.write_to(&mut io::Cursor::new(&mut png), ImageFormat::Png);
    png
}

/// Windows: the clipboard holds a bitmap (what Claude Code's own Alt+V paste reads). Cheap: asks
/// for the format without opening the clipboard, so it's fine on the UI thread.
#[cfg(windows)]
pub fn clipboard_has_bitmap() -> bool {
    #[link(name = "user32")]
    unsafe extern "system" {
        fn IsClipboardFormatAvailable(format: u32) -> i32;
    }
    const CF_BITMAP: u32 = 2;
    const CF_DIB: u32 = 8;
    const CF_DIBV5: u32 = 17;
    // SAFETY: reads a flag; no clipboard handle is opened or held.
    [CF_BITMAP, CF_DIB, CF_DIBV5].into_iter().any(|f| unsafe { IsClipboardFormatAvailable(f) } != 0)
}

#[cfg_attr(windows, allow(dead_code))]
fn from_clipboard_with(wl_paste: &str, xclip: &str) -> Result<Option<Vec<u8>>, String> {
    big_buffers_unmapped();
    const WANT: [&str; 3] = ["image/png", "image/jpeg", "image/webp"];
    let pick = |types: Vec<u8>| {
        let types = String::from_utf8_lossy(&types).into_owned();
        WANT.into_iter().find(|w| types.lines().any(|l| l.trim() == *w))
    };
    let wayland = std::env::var_os("WAYLAND_DISPLAY").is_some_and(|v| !v.is_empty());
    if wayland {
        match run(wl_paste, &["--list-types"]) {
            Ok(types) => {
                let Some(t) = pick(types) else { return Ok(None) };
                return run(wl_paste, &["--no-newline", "--type", t]).map(Some).map_err(|e| e.to_string());
            }
            Err(e) if e.kind() != io::ErrorKind::NotFound => return Err(e.to_string()),
            Err(_) => {} // No wl-clipboard: try xclip (XWayland).
        }
    }
    match run(xclip, &["-selection", "clipboard", "-t", "TARGETS", "-o"]) {
        Ok(types) => {
            let Some(t) = pick(types) else { return Ok(None) };
            run(xclip, &["-selection", "clipboard", "-t", t, "-o"]).map(Some).map_err(|e| e.to_string())
        }
        Err(e) if e.kind() == io::ErrorKind::NotFound => Err("Pasting images needs wl-clipboard or xclip.".into()),
        // xclip exits 1 when the clipboard is empty or has no owner: no image then.
        Err(e) if e.kind() == io::ErrorKind::Other => Ok(None),
        Err(e) => Err(e.to_string()),
    }
}

/// Runs a clipboard tool: argv only, stdin from /dev/null, killed after 2 s or past 20 MB.
#[cfg_attr(windows, allow(dead_code))]
fn run(cmd: &str, args: &[&str]) -> io::Result<Vec<u8>> {
    let mut child =
        termcode_core::platform::command(cmd).args(args).stdin(Stdio::null()).stdout(Stdio::piped()).stderr(Stdio::null()).spawn()?;
    let mut out = child.stdout.take().expect("piped");
    let (tx, rx) = std::sync::mpsc::channel();
    std::thread::spawn(move || {
        let mut buf = Vec::new();
        let r = out.by_ref().take(CLIP_CAP as u64 + 1).read_to_end(&mut buf).map(|_| buf);
        let _ = tx.send(r);
    });
    let got = rx.recv_timeout(CLIP_WAIT);
    let fail = |child: &mut std::process::Child, kind, what: &str| {
        let _ = child.kill();
        let _ = child.wait();
        Err(io::Error::new(kind, what.to_owned()))
    };
    let buf = match got {
        Err(_) => return fail(&mut child, io::ErrorKind::TimedOut, &format!("{cmd} took over 2 s.")),
        Ok(Err(e)) => return fail(&mut child, e.kind(), &e.to_string()),
        Ok(Ok(b)) if b.len() > CLIP_CAP => return fail(&mut child, io::ErrorKind::InvalidData, "The clipboard image is over 20 MB."),
        Ok(Ok(b)) => b,
    };
    // Its stdout is closed, so it exits about now; still bounded.
    let deadline = std::time::Instant::now() + CLIP_WAIT;
    let status = loop {
        if let Some(s) = child.try_wait()? {
            break s;
        }
        if std::time::Instant::now() > deadline {
            return fail(&mut child, io::ErrorKind::TimedOut, &format!("{cmd} took over 2 s."));
        }
        std::thread::sleep(Duration::from_millis(10));
    };
    if !status.success() {
        return Err(io::Error::other(format!("{cmd} failed.")));
    }
    Ok(buf)
}

/// Fits the image to Claude's limits: as-is when it already fits, else downscaled to 2000 px on
/// the longer side (JPEG stays JPEG, the rest becomes PNG). Err when it's not a PNG, JPEG or WebP
/// image, or still over 3.5 MB.
pub fn prepare(bytes: Vec<u8>) -> Result<(Vec<u8>, &'static str), String> {
    let reader = ImageReader::new(io::Cursor::new(&bytes)).with_guessed_format().map_err(|e| e.to_string())?;
    let (format, media) = match reader.format() {
        Some(ImageFormat::Png) => (ImageFormat::Png, "image/png"),
        Some(ImageFormat::Jpeg) => (ImageFormat::Jpeg, "image/jpeg"),
        Some(ImageFormat::WebP) => (ImageFormat::WebP, "image/webp"),
        _ => return Err("Only PNG, JPEG and WebP images can be attached.".into()),
    };
    let (w, h) = reader.into_dimensions().map_err(|e| format!("The image can't be read: {e}"))?;
    if w.max(h) <= MAX_SIDE && bytes.len() <= MAX_BYTES {
        return Ok((bytes, media));
    }
    let img = image::load_from_memory_with_format(&bytes, format).map_err(|e| format!("The image can't be read: {e}"))?;
    drop(bytes);
    let img = if w.max(h) > MAX_SIDE { img.resize(MAX_SIDE, MAX_SIDE, image::imageops::FilterType::Triangle) } else { img };
    let mut out = io::Cursor::new(Vec::new());
    let media = if format == ImageFormat::Jpeg {
        img.to_rgb8().write_with_encoder(image::codecs::jpeg::JpegEncoder::new_with_quality(&mut out, 85)).map(|_| "image/jpeg")
    } else {
        img.write_to(&mut out, ImageFormat::Png).map(|_| "image/png")
    }
    .map_err(|e| e.to_string())?;
    let out = out.into_inner();
    if out.len() > MAX_BYTES {
        return Err(format!("It's {:.1} MB even at 2000 px; Claude takes up to 3.5 MB.", out.len() as f64 / 1e6));
    }
    Ok((out, media))
}

/// Writes the image into the store: the folder 0700, the file 0600 (no modes on Windows).
pub fn store(bytes: &[u8], media_type: &'static str, from: &'static str) -> io::Result<Stored> {
    static N: AtomicU32 = AtomicU32::new(0);
    let d = dir();
    let mut b = std::fs::DirBuilder::new();
    b.recursive(true);
    #[cfg(unix)]
    b.mode(0o700);
    b.create(&d)?;
    #[cfg(unix)]
    std::fs::set_permissions(&d, std::fs::Permissions::from_mode(0o700))?;
    let ms = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map_or(0, |t| t.as_millis());
    let id = format!("img-{ms}-{}", N.fetch_add(1, Ordering::Relaxed) + 1);
    let path = d.join(format!("{id}.{}", ext(media_type)));
    let mut o = std::fs::OpenOptions::new();
    o.write(true).create_new(true);
    #[cfg(unix)]
    o.mode(0o600);
    let mut f = o.open(&path)?;
    f.write_all(bytes)?;
    Ok(Stored { id, path, media_type, from })
}

/// Clipboard or file bytes → prepared → stored. Run off the UI thread.
pub fn take(bytes: Vec<u8>, from: &'static str) -> Result<Stored, String> {
    big_buffers_unmapped();
    prepare(bytes).and_then(|(bytes, media)| store(&bytes, media, from).map_err(|e| format!("The image store can't be written: {e}")))
}

/// Big image buffers go straight back to the OS when freed. glibc's mmap threshold otherwise
/// rises after the first big free, and later decode buffers stay in a thread arena's top chunk
/// (measured: one 17 MB PNG kept idle RSS ~50 MB higher; `malloc_trim` doesn't reach that).
/// Fixing it at 1 MiB affects only allocations that big, app-wide.
fn big_buffers_unmapped() {
    #[cfg(target_env = "gnu")]
    {
        static ONCE: std::sync::Once = std::sync::Once::new();
        unsafe extern "C" {
            fn mallopt(param: i32, value: i32) -> i32;
        }
        const M_MMAP_THRESHOLD: i32 = -3;
        // SAFETY: mallopt only changes glibc's allocation policy.
        ONCE.call_once(|| unsafe {
            mallopt(M_MMAP_THRESHOLD, 1 << 20);
        });
    }
}

/// A dropped file that is an image (by its first bytes), read whole; None otherwise.
pub fn read_image_file(path: &Path) -> Option<io::Result<Vec<u8>>> {
    let mut head = [0u8; 16];
    let n = std::fs::File::open(path).and_then(|mut f| f.read(&mut head)).ok()?;
    matches!(image::guess_format(&head[..n]), Ok(ImageFormat::Png | ImageFormat::Jpeg | ImageFormat::WebP)).then(
        || match std::fs::metadata(path) {
            Ok(m) if m.len() as usize > CLIP_CAP => Err(io::Error::new(io::ErrorKind::InvalidData, "The image is over 20 MB.")),
            _ => std::fs::read(path),
        },
    )
}

/// The stored image as base64, for the prompt.
pub fn base64(path: &Path) -> io::Result<String> {
    use base64::Engine;
    Ok(base64::engine::general_purpose::STANDARD.encode(std::fs::read(path)?))
}

/// Width, height and RGBA pixels.
pub type Rgba = (u32, u32, Vec<u8>);

/// A thumbnail at most 120 px high (and 360 wide) as RGBA; the full bitmap is dropped here.
/// An image file's width and height, from its header (nothing decoded).
pub fn dims(path: &Path) -> Option<(u32, u32)> {
    ImageReader::open(path).ok()?.with_guessed_format().ok()?.into_dimensions().ok()
}

pub fn thumb(path: &Path) -> Option<Rgba> {
    big_buffers_unmapped();
    let img = ImageReader::open(path).ok()?.with_guessed_format().ok()?.decode().ok()?;
    let t = if img.height() > THUMB_H || img.width() > 3 * THUMB_H { img.thumbnail(3 * THUMB_H, THUMB_H) } else { img };
    let t = t.to_rgba8();
    Some((t.width(), t.height(), t.into_raw()))
}

/// Unused images older than this many days are removed.
pub const KEEP_DAYS: u64 = 30;

/// An image in the store.
#[derive(Debug, Clone, PartialEq)]
pub struct Entry {
    pub path: PathBuf,
    pub id: String,
    pub bytes: u64,
    pub modified: std::time::SystemTime,
}

/// The id of a file name the store wrote (`img-<ms>-<n>.<png|jpg|webp>`); None for anything else.
fn store_id(name: &str) -> Option<&str> {
    let (id, ext) = name.rsplit_once('.')?;
    let nums = id.strip_prefix("img-")?;
    let (ms, n) = nums.split_once('-')?;
    let digits = |s: &str| !s.is_empty() && s.bytes().all(|b| b.is_ascii_digit());
    (["png", "jpg", "webp"].contains(&ext) && digits(ms) && digits(n)).then_some(id)
}

/// The store's own images in `dir`: regular files (not links) named as `store` names them.
pub fn entries(dir: &Path) -> Vec<Entry> {
    let Ok(read) = std::fs::read_dir(dir) else { return Vec::new() };
    read.flatten()
        .filter_map(|e| {
            let name = e.file_name().into_string().ok()?;
            let id = store_id(&name)?.to_owned();
            let meta = std::fs::symlink_metadata(e.path()).ok().filter(std::fs::Metadata::is_file)?;
            Some(Entry { path: e.path(), id, bytes: meta.len(), modified: meta.modified().ok()? })
        })
        .collect()
}

/// How many images the store holds, and their size.
pub fn stats(dir: &Path) -> (usize, u64) {
    let all = entries(dir);
    (all.len(), all.iter().map(|e| e.bytes).sum())
}

/// "12 KB", "3.4 MB", "1.2 GB".
pub fn size_words(n: u64) -> String {
    let kb = n as f64 / 1024.0;
    if kb < 1024.0 {
        format!("{} KB", kb.ceil() as u64)
    } else if kb < 1024.0 * 1024.0 {
        format!("{:.1} MB", kb / 1024.0)
    } else {
        format!("{:.1} GB", kb / 1024.0 / 1024.0)
    }
}

/// Old enough to go: last written at least `KEEP_DAYS` before `now`.
pub fn stale(modified: std::time::SystemTime, now: std::time::SystemTime) -> bool {
    now.duration_since(modified).is_ok_and(|age| age >= Duration::from_secs(KEEP_DAYS * 86_400))
}

/// Everything throbac's own files say, as one text to search for ids: each `.json` in `data`
/// (throbac's data folder) and each file in `data/notes`. Err when one can't be read: then
/// nothing may be removed. A missing folder is fine (nothing points anywhere).
pub fn references(data: &Path) -> Result<String, String> {
    let mut hay = String::new();
    let mut read_all = |dir: &Path, only_json: bool| -> Result<(), String> {
        let list = match std::fs::read_dir(dir) {
            Ok(l) => l,
            Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(()),
            Err(e) => return Err(format!("{}: {e}", dir.display())),
        };
        for e in list {
            let e = e.map_err(|e| format!("{}: {e}", dir.display()))?;
            let path = e.path();
            if !path.is_file() || (only_json && path.extension().is_none_or(|x| x != "json")) {
                continue;
            }
            let bytes = std::fs::read(&path).map_err(|e| format!("{}: {e}", path.display()))?;
            hay.push_str(&String::from_utf8_lossy(&bytes));
            hay.push('\n');
        }
        Ok(())
    };
    read_all(data, true)?;
    read_all(&data.join("notes"), false)?;
    Ok(hay)
}

/// `hay` names image `id` (as itself, or in a file name or path): not followed by another digit,
/// so `img-1-1` isn't taken for `img-1-12`.
fn mentions(hay: &str, id: &str) -> bool {
    hay.match_indices(id).any(|(at, _)| !hay[at + id.len()..].starts_with(|c: char| c.is_ascii_digit()))
}

/// What a clean-up would remove: the store's images in `dir` that are `stale` and named by
/// neither `live` (what the app holds now: ids, its lists as JSON) nor throbac's files in
/// `data`. Err (nothing to remove) when those files can't be read.
pub fn unused(dir: &Path, data: &Path, live: &str, now: std::time::SystemTime) -> Result<Vec<Entry>, String> {
    let hay = references(data)? + live;
    Ok(entries(dir).into_iter().filter(|e| stale(e.modified, now) && !mentions(&hay, &e.id)).collect())
}

/// Removes `list` (from `unused`): only regular files directly in `dir`. Returns how many went
/// and their size.
pub fn remove(dir: &Path, list: &[Entry]) -> (usize, u64) {
    let mut done = (0, 0);
    for e in list {
        let inside = e.path.parent() == Some(dir) && e.path.file_name().and_then(|n| n.to_str()).and_then(store_id) == Some(e.id.as_str());
        let file = std::fs::symlink_metadata(&e.path).is_ok_and(|m| m.is_file());
        if inside && file && std::fs::remove_file(&e.path).is_ok() {
            done.0 += 1;
            done.1 += e.bytes;
        }
    }
    done
}

/// The whole clean-up, off the UI thread: unused images out of the store. Ok(how many, bytes).
pub fn clean(live: &str) -> Result<(usize, u64), String> {
    let data = dir().parent().map(Path::to_path_buf).ok_or("no data folder")?;
    let list = unused(&dir(), &data, live, std::time::SystemTime::now())?;
    Ok(remove(&dir(), &list))
}

/// What `clean` would remove now: how many, and their size.
pub fn cleanable(live: &str) -> Result<(usize, u64), String> {
    let data = dir().parent().map(Path::to_path_buf).ok_or("no data folder")?;
    let list = unused(&dir(), &data, live, std::time::SystemTime::now())?;
    Ok((list.len(), list.iter().map(|e| e.bytes).sum()))
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::{Duration, SystemTime};

    /// A scratch data folder under app/target, never the real one.
    fn scratch(name: &str) -> PathBuf {
        let d =
            PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../target/test-tmp").join(format!("images-{}-{name}", std::process::id()));
        let _ = std::fs::remove_dir_all(&d);
        std::fs::create_dir_all(d.join("images")).unwrap();
        d
    }

    /// An image file in `store`, last written `days` ago.
    fn image(store: &Path, name: &str, days: u64) -> PathBuf {
        let p = store.join(name);
        std::fs::write(&p, [0u8; 100]).unwrap();
        let f = std::fs::File::options().write(true).open(&p).unwrap();
        f.set_modified(SystemTime::now() - Duration::from_secs(days * 86_400 + 60)).unwrap();
        p
    }

    #[test]
    fn store_names_only() {
        assert_eq!(store_id("img-1764000000000-3.png"), Some("img-1764000000000-3"));
        assert_eq!(store_id("img-1-1.webp"), Some("img-1-1"));
        assert_eq!(store_id("img-1-1.gif"), None);
        assert_eq!(store_id("img-x-1.png"), None);
        assert_eq!(store_id("notes.json"), None);
        assert_eq!(store_id("img-1-.png"), None);
    }

    #[test]
    fn age_rule() {
        let now = SystemTime::now();
        let day = Duration::from_secs(86_400);
        assert!(!stale(now - day * 29, now));
        assert!(stale(now - day * 30, now));
        assert!(stale(now - day * 400, now));
        assert!(!stale(now + day, now), "a clock that went back keeps it");
        assert_eq!(size_words(100), "1 KB");
        assert_eq!(size_words(5 * 1024 * 1024 + 300_000), "5.3 MB");
    }

    #[test]
    fn references_keep_images() {
        let data = scratch("refs");
        let store = data.join("images");
        let in_assets = image(&store, "img-100-1.png", 40);
        let in_pin_path = image(&store, "img-100-2.jpg", 40);
        let in_note = image(&store, "img-100-3.webp", 40);
        let live = image(&store, "img-100-4.png", 40);
        let young = image(&store, "img-100-5.png", 3);
        let unused = image(&store, "img-100-12.png", 40);
        let not_ours = image(&store, "photo.png", 400);
        std::fs::write(data.join("assets.json"), r#"[{"image": "img-100-1", "name": "Image #1"}]"#).unwrap();
        std::fs::write(
            data.join("pins.json"),
            format!(r#"[{{"text": "see {}"}}]"#, in_pin_path.display().to_string().replace('\\', "\\\\")),
        )
        .unwrap();
        std::fs::create_dir_all(data.join("notes")).unwrap();
        std::fs::write(data.join("notes").join("n1.md"), "![shot](img-100-3.webp)").unwrap();
        // Backups and other files beside them don't count.
        std::fs::write(data.join("workspaces.json.bak"), "img-100-12").unwrap();
        let list = super::unused(&store, &data, "img-100-4\n", SystemTime::now()).unwrap();
        assert_eq!(list.iter().map(|e| e.id.as_str()).collect::<Vec<_>>(), ["img-100-12"], "img-100-1 in assets doesn't hold img-100-12");
        assert_eq!(remove(&store, &list), (1, 100));
        assert!(!unused.exists());
        for kept in [&in_assets, &in_pin_path, &in_note, &live, &young, &not_ours] {
            assert!(kept.exists(), "{} kept", kept.display());
        }
        assert_eq!(stats(&store), (5, 500), "photo.png isn't the store's");
        std::fs::remove_dir_all(&data).unwrap();
    }

    #[test]
    fn unreadable_references_remove_nothing() {
        let data = scratch("unreadable");
        let store = data.join("images");
        image(&store, "img-200-1.png", 40);
        // A folder named like a json file can't be read as one: but it isn't a file, so skipped;
        // an unreadable notes folder (a file in its place) stops the clean-up.
        std::fs::write(data.join("notes"), "not a folder").unwrap();
        assert!(super::unused(&store, &data, "", SystemTime::now()).is_err());
        // Nothing removed by `remove` outside the store either.
        let outside = Entry { path: data.join("assets.json"), id: "img-1-1".into(), bytes: 1, modified: SystemTime::now() };
        std::fs::write(&outside.path, "[]").unwrap();
        assert_eq!(remove(&store, std::slice::from_ref(&outside)), (0, 0));
        assert!(outside.path.exists());
        std::fs::remove_dir_all(&data).unwrap();
    }

    /// Timing probe, by hand only: `cargo test --release -p termcode-iced clipboard_timing --
    /// --ignored --nocapture` with an image on the clipboard. Reads it; stores nothing.
    #[cfg(windows)]
    #[test]
    #[ignore]
    fn clipboard_timing() {
        let t = std::time::Instant::now();
        let got = from_clipboard().unwrap().expect("no image on the clipboard");
        let read = t.elapsed();
        let t = std::time::Instant::now();
        let (out, media) = prepare(got.clone()).unwrap();
        println!("from_clipboard {read:?} ({} bytes), prepare {:?} ({} bytes {media})", got.len(), t.elapsed(), out.len());
    }

    /// Timing probe, by hand only: a full-screen-sized screenshot through the paste path.
    #[test]
    #[ignore]
    fn screenshot_timing() {
        let (w, h) = (2560, 1440);
        let rgba =
            image::RgbaImage::from_fn(w, h, |x, y| image::Rgba([(x / 7 % 256) as u8, (y / 5 % 256) as u8, ((x ^ y) % 256) as u8, 255]));
        let t = std::time::Instant::now();
        let png = png_of(rgba);
        let enc = t.elapsed();
        let t = std::time::Instant::now();
        let (out, media) = prepare(png.clone()).unwrap();
        println!("encode {enc:?} ({} bytes), prepare {:?} ({} bytes {media})", png.len(), t.elapsed(), out.len());
    }

    fn png(w: u32, h: u32) -> Vec<u8> {
        let img = image::RgbImage::from_fn(w, h, |x, y| image::Rgb([(x % 256) as u8, (y % 256) as u8, ((x * y) % 256) as u8]));
        let mut out = io::Cursor::new(Vec::new());
        img.write_to(&mut out, ImageFormat::Png).unwrap();
        out.into_inner()
    }

    #[test]
    fn prepare_keeps_small_and_downscales_big() {
        let small = png(40, 30);
        assert_eq!(prepare(small.clone()).unwrap(), (small, "image/png"));
        let (big, media) = prepare(png(3000, 1000)).unwrap();
        assert_eq!(media, "image/png");
        let r = ImageReader::new(io::Cursor::new(big)).with_guessed_format().unwrap();
        assert_eq!(r.into_dimensions().unwrap(), (2000, 667));
        assert!(prepare(b"just text".to_vec()).is_err());
    }

    #[test]
    fn missing_tools_and_non_images() {
        let none = "throbac-test-no-such-tool";
        assert_eq!(from_clipboard_with(none, none), Err("Pasting images needs wl-clipboard or xclip.".into()));
        let tmp = std::env::temp_dir().join(format!("throbac-drop-test-{}", std::process::id()));
        std::fs::create_dir(&tmp).unwrap();
        let (img, txt) = (tmp.join("a.bin"), tmp.join("notes.txt"));
        std::fs::write(&img, png(4, 4)).unwrap();
        std::fs::write(&txt, "hello").unwrap();
        // Sniffed by content, not by name; a folder isn't an image.
        assert!(matches!(read_image_file(&img), Some(Ok(b)) if b.len() > 8));
        assert!(read_image_file(&txt).is_none());
        assert!(read_image_file(&tmp).is_none());
        for p in [&img, &txt] {
            std::fs::remove_file(p).unwrap();
        }
        std::fs::remove_dir(&tmp).unwrap();
    }

    /// Redirects the store with XDG_DATA_HOME, which Windows doesn't use.
    #[cfg(unix)]
    #[test]
    fn store_is_private_and_thumbs_are_small() {
        let tmp = std::env::temp_dir().join(format!("throbac-img-test-{}", std::process::id()));
        // SAFETY: this crate's tests don't read XDG_DATA_HOME on other threads.
        unsafe { std::env::set_var("XDG_DATA_HOME", &tmp) };
        let s = take(png(600, 400), "pasted").unwrap();
        let mode = |p: &Path| std::fs::metadata(p).unwrap().permissions().mode() & 0o777;
        assert_eq!(mode(&dir()), 0o700);
        assert_eq!(mode(&s.path), 0o600);
        assert_eq!(path_of(&s.id), Some(s.path.clone()));
        let (w, h, px) = thumb(&s.path).unwrap();
        assert_eq!((w, h, px.len()), (180, 120, 180 * 120 * 4));
        assert!(!base64(&s.path).unwrap().is_empty());
        std::fs::remove_file(&s.path).unwrap();
        std::fs::remove_dir(dir()).unwrap();
        std::fs::remove_dir(tmp.join("throbac")).unwrap();
        std::fs::remove_dir(&tmp).unwrap();
    }
}
