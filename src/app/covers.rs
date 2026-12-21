//! Pictures: the small ones of list rows and playlists, and the grid
//! thumbnails of home cards, loaded in the background. Decoding happens on
//! worker threads and yields pixel buffers (which can cross threads); the
//! interface turns them into images.

use std::collections::VecDeque;
use std::io::Cursor;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Condvar, Mutex};
use std::time::Duration;

use image::{DynamicImage, GenericImageView, RgbaImage};
use sha2::{Digest, Sha256};
use slint::{Rgba8Pixel, SharedPixelBuffer};

use crate::{crash, player};

const COVER_NAMES: &[&str] = &["cover", "folder", "front", "album", "albumart"];
const IMAGE_EXTS: &[&str] = &["jpg", "jpeg", "png", "webp", "gif", "bmp"];

/// The bytes of the picture in a song's folder: cover, folder, front, album or
/// albumart…, then any image.
pub fn folder_art(song: &str) -> Option<Vec<u8>> {
    let dir = Path::new(song).parent()?;
    let mut any: Option<PathBuf> = None;
    let mut best = COVER_NAMES.len() + 1;
    let mut pick: Option<PathBuf> = None;
    let mut entries: Vec<_> = std::fs::read_dir(dir).ok()?.flatten().collect();
    entries.sort_by_key(|e| e.file_name());
    for e in entries {
        let p = e.path();
        let ext = p
            .extension()
            .map(|x| x.to_string_lossy().to_lowercase())
            .unwrap_or_default();
        if !IMAGE_EXTS.contains(&ext.as_str()) || e.file_type().map(|t| t.is_dir()).unwrap_or(true)
        {
            continue;
        }
        let stem = p
            .file_stem()
            .map(|s| s.to_string_lossy().to_lowercase())
            .unwrap_or_default();
        if any.is_none() {
            any = Some(p.clone());
        }
        for (i, n) in COVER_NAMES.iter().enumerate() {
            if (stem == *n || (*n == "albumart" && stem.starts_with(n))) && i < best {
                best = i;
                pick = Some(p.clone());
            }
        }
    }
    std::fs::read(pick.or(any)?).ok()
}

/// The picture a track carries in its tags.
pub fn tag_picture(path: &str) -> Option<Vec<u8>> {
    let p = player::Player::open(Path::new(path)).ok()?;
    p.pictures().into_iter().next().map(|pic| pic.data)
}

/// A track's picture: its tags', else its folder's.
pub fn picture_of(path: &str) -> Option<Vec<u8>> {
    tag_picture(path)
        .filter(|d| !d.is_empty())
        .or_else(|| folder_art(path))
}

pub fn decode(raw: &[u8]) -> Option<DynamicImage> {
    image::load_from_memory(raw).ok()
}

pub fn to_buffer(img: &DynamicImage) -> SharedPixelBuffer<Rgba8Pixel> {
    let rgba = img.to_rgba8();
    SharedPixelBuffer::<Rgba8Pixel>::clone_from_slice(rgba.as_raw(), rgba.width(), rgba.height())
}

/// A picture scaled to fit in `max` pixels.
pub fn scaled(raw: &[u8], max: u32) -> Option<SharedPixelBuffer<Rgba8Pixel>> {
    let img = decode(raw)?;
    let (w, h) = img.dimensions();
    let img = if w.max(h) > max {
        img.thumbnail(max, max)
    } else {
        img
    };
    Some(to_buffer(&img))
}

/// A card's picture: the different pictures of its first tracks, four at most, as one
/// square picture. One picture fills it; two share it side by side; three have the first
/// on the left, tall; four make a grid. None when no track has a picture.
pub fn make_grid(paths: &[String]) -> Option<RgbaImage> {
    let mut pics: Vec<DynamicImage> = Vec::new();
    let mut seen = std::collections::HashSet::new();
    for p in paths {
        if pics.len() == 4 {
            break;
        }
        let Some(raw) = picture_of(p) else { continue };
        // The tracks of an album carry the same picture: it counts once.
        if !seen.insert(Sha256::digest(&raw)[..8].to_vec()) {
            continue;
        }
        if let Some(img) = decode(&raw) {
            pics.push(img);
        }
    }
    compose(&pics)
}

/// The middle of a picture, cut to the shape of a `w` by `h` cell and scaled to it.
fn fit(img: &DynamicImage, w: u32, h: u32) -> RgbaImage {
    let (iw, ih) = img.dimensions();
    // The largest part of the picture with the cell's proportions.
    let (cw, ch) = if iw as u64 * h as u64 > ih as u64 * w as u64 {
        ((ih as u64 * w as u64 / h as u64) as u32, ih)
    } else {
        (iw, (iw as u64 * h as u64 / w as u64) as u32)
    };
    let (cw, ch) = (cw.clamp(1, iw), ch.clamp(1, ih));
    img.crop_imm((iw - cw) / 2, (ih - ch) / 2, cw, ch)
        .resize_exact(w, h, image::imageops::FilterType::Triangle)
        .to_rgba8()
}

/// Lays 1 to 4 pictures out in a square (see `make_grid`).
pub fn compose(pics: &[DynamicImage]) -> Option<RgbaImage> {
    const SIDE: u32 = 256;
    const HALF: u32 = SIDE / 2;
    let mut out = RgbaImage::new(SIDE, SIDE);
    let mut put = |img: &DynamicImage, x: u32, y: u32, w: u32, h: u32| {
        image::imageops::overlay(&mut out, &fit(img, w, h), x as i64, y as i64);
    };
    match pics {
        [] => return None,
        [a] => put(a, 0, 0, SIDE, SIDE),
        [a, b] => {
            put(a, 0, 0, HALF, SIDE);
            put(b, HALF, 0, HALF, SIDE);
        }
        [a, b, c] => {
            put(a, 0, 0, HALF, SIDE);
            put(b, HALF, 0, HALF, HALF);
            put(c, HALF, HALF, HALF, HALF);
        }
        [a, b, c, d, ..] => {
            put(a, 0, 0, HALF, HALF);
            put(b, HALF, 0, HALF, HALF);
            put(c, 0, HALF, HALF, HALF);
            put(d, HALF, HALF, HALF, HALF);
        }
    }
    Some(out)
}

/// Where grid thumbnails are kept.
fn slug(s: &str) -> String {
    s.chars()
        .map(|c| if c.is_ascii_alphanumeric() { c } else { '_' })
        .collect()
}

pub fn grid_key(name: &str, paths: &[String]) -> String {
    // "v2": the layout of the picture changed; older saved ones are not used.
    let h = Sha256::digest(format!("v2\n{}", paths.join("\n")).as_bytes());
    let hex: String = h[..8].iter().map(|b| format!("{b:02x}")).collect();
    format!("{name}|{hex}")
}

fn thumb_file(dir: &Path, name: &str, key: &str) -> PathBuf {
    let sum = key.split_once('|').map(|x| x.1).unwrap_or("");
    dir.join(format!("{}-{sum}.png", slug(name)))
}

/// Saves a thumbnail, replacing the older ones of the playlist.
fn save_thumb(file: &Path, name: &str, img: &RgbaImage) {
    let Some(dir) = file.parent() else { return };
    let _ = std::fs::create_dir_all(dir);
    let mut buf = Vec::new();
    if img
        .write_to(&mut Cursor::new(&mut buf), image::ImageFormat::Png)
        .is_err()
    {
        return;
    }
    let prefix = format!("{}-", slug(name));
    let tmp = file.with_extension("png.tmp");
    if std::fs::write(&tmp, buf).is_err() || std::fs::rename(&tmp, file).is_err() {
        return;
    }
    if let Ok(rd) = std::fs::read_dir(dir) {
        for e in rd.flatten() {
            let n = e.file_name().to_string_lossy().into_owned();
            if n.starts_with(&prefix) && n.ends_with(".png") && e.path() != file {
                let _ = std::fs::remove_file(e.path());
            }
        }
    }
}

/// What a loader is asked for.
#[derive(Clone, Debug)]
pub enum Job {
    /// The small picture of one track (the key is its path).
    Row(String),
    /// The first picture found among the paths: a playlist's thumbnail.
    First(String, Vec<String>),
    /// A card's grid, named and keyed (see `grid_key`).
    Grid {
        name: String,
        key: String,
        paths: Vec<String>,
    },
}

/// What a loader found: a picture, or none.
pub struct Loaded {
    pub key: String,
    pub grid: bool,
    pub pixels: Option<SharedPixelBuffer<Rgba8Pixel>>,
}

/// A stack of jobs served newest first (what is on screen was asked for last),
/// by a few worker threads.
pub struct Loader {
    q: Mutex<VecDeque<Job>>,
    cv: Condvar,
}

impl Loader {
    /// Starts the workers; `deliver` runs on a worker for each result.
    pub fn start(
        thumb_dir: PathBuf,
        delay: Duration,
        deliver: Arc<dyn Fn(Loaded) + Send + Sync>,
    ) -> Arc<Loader> {
        let l = Arc::new(Loader {
            q: Mutex::new(VecDeque::new()),
            cv: Condvar::new(),
        });
        for _ in 0..3 {
            let (l, dir, deliver) = (l.clone(), thumb_dir.clone(), deliver.clone());
            crash::spawn("cover loader", move || {
                // The window opens before the loaders take the processors.
                std::thread::sleep(delay);
                loop {
                    let job = {
                        let mut q = l.q.lock().unwrap_or_else(|e| e.into_inner());
                        loop {
                            if let Some(j) = q.pop_back() {
                                break j;
                            }
                            q = l.cv.wait(q).unwrap_or_else(|e| e.into_inner());
                        }
                    };
                    let key = match &job {
                        Job::Row(p) => p.clone(),
                        Job::First(k, _) => k.clone(),
                        Job::Grid { key, .. } => key.clone(),
                    };
                    let grid = matches!(job, Job::Grid { .. });
                    let pixels = crash::guard("cover", || load(&job, &dir)).flatten();
                    deliver(Loaded { key, grid, pixels });
                    // What the decoders freed goes back when nothing more is waiting.
                    if l.q.lock().unwrap_or_else(|e| e.into_inner()).is_empty() {
                        crate::core::trim();
                    }
                }
            });
        }
        l
    }

    pub fn push(&self, j: Job) {
        let mut q = self.q.lock().unwrap_or_else(|e| e.into_inner());
        if q.len() > 4096 {
            q.pop_front();
        }
        q.push_back(j);
        drop(q);
        self.cv.notify_one();
    }
}

fn load(job: &Job, thumb_dir: &Path) -> Option<SharedPixelBuffer<Rgba8Pixel>> {
    match job {
        Job::Row(p) => scaled(&picture_of(p)?, 80),
        Job::First(_, paths) => {
            for p in paths {
                if let Some(raw) = picture_of(p) {
                    if let Some(b) = scaled(&raw, 80) {
                        return Some(b);
                    }
                }
            }
            None
        }
        Job::Grid { name, key, paths } => {
            let file = thumb_file(thumb_dir, name, key);
            if let Ok(data) = std::fs::read(&file) {
                if let Some(img) = decode(&data) {
                    return Some(to_buffer(&img));
                }
            }
            let img = make_grid(paths)?;
            save_thumb(&file, name, &img);
            Some(to_buffer(&DynamicImage::ImageRgba8(img)))
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn png(w: u32, h: u32, c: [u8; 4]) -> Vec<u8> {
        let img = RgbaImage::from_pixel(w, h, image::Rgba(c));
        let mut buf = Vec::new();
        img.write_to(&mut Cursor::new(&mut buf), image::ImageFormat::Png)
            .unwrap();
        buf
    }

    #[test]
    fn folder_art_prefers_cover_names() {
        let d = std::env::temp_dir().join(format!("mozvox-art-{}", std::process::id()));
        std::fs::create_dir_all(&d).unwrap();
        std::fs::write(d.join("a-random.png"), png(4, 4, [1, 1, 1, 255])).unwrap();
        let song = d.join("s.xm").to_string_lossy().into_owned();
        assert_eq!(folder_art(&song).unwrap(), png(4, 4, [1, 1, 1, 255]));
        std::fs::write(d.join("Folder.JPG"), png(4, 4, [2, 2, 2, 255])).unwrap();
        std::fs::write(d.join("cover.png"), png(4, 4, [3, 3, 3, 255])).unwrap();
        assert_eq!(folder_art(&song).unwrap(), png(4, 4, [3, 3, 3, 255]));
        assert!(folder_art("/nonexistent/x.xm").is_none());
        std::fs::remove_dir_all(d).ok();
    }

    #[test]
    fn scaling_keeps_small_pictures_and_shrinks_big_ones() {
        let b = scaled(&png(40, 20, [9, 9, 9, 255]), 80).unwrap();
        assert_eq!((b.width(), b.height()), (40, 20));
        let b = scaled(&png(400, 200, [9, 9, 9, 255]), 80).unwrap();
        assert_eq!((b.width(), b.height()), (80, 40));
        assert!(scaled(b"not an image", 80).is_none());
    }

    fn solid(c: [u8; 4]) -> DynamicImage {
        DynamicImage::ImageRgba8(RgbaImage::from_pixel(40, 20, image::Rgba(c)))
    }

    #[test]
    fn pictures_fill_the_square_without_gaps() {
        let (r, g, b, y) = (
            [255, 0, 0, 255],
            [0, 255, 0, 255],
            [0, 0, 255, 255],
            [255, 255, 0, 255],
        );
        assert!(compose(&[]).is_none());
        let px = |img: &RgbaImage, x, y| img.get_pixel(x, y).0;
        let one = compose(&[solid(r)]).unwrap();
        assert_eq!(
            (one.width(), px(&one, 3, 3), px(&one, 250, 250)),
            (256, r, r)
        );
        let two = compose(&[solid(r), solid(g)]).unwrap();
        assert_eq!((px(&two, 10, 200), px(&two, 200, 10)), (r, g));
        let three = compose(&[solid(r), solid(g), solid(b)]).unwrap();
        assert_eq!(
            (
                px(&three, 10, 250),
                px(&three, 200, 10),
                px(&three, 200, 250)
            ),
            (r, g, b)
        );
        let four = compose(&[solid(r), solid(g), solid(b), solid(y)]).unwrap();
        assert_eq!(
            (
                px(&four, 10, 10),
                px(&four, 200, 10),
                px(&four, 10, 200),
                px(&four, 200, 200)
            ),
            (r, g, b, y)
        );
        // No cell is left empty (transparent).
        for img in [&one, &two, &three, &four] {
            assert!(img.pixels().all(|p| p.0[3] == 255));
        }
    }

    #[test]
    fn grid_keys_follow_the_tracks() {
        let a = grid_key("Mix", &["/a".into(), "/b".into()]);
        assert_eq!(a, grid_key("Mix", &["/a".into(), "/b".into()]));
        assert_ne!(a, grid_key("Mix", &["/a".into()]));
        assert!(a.starts_with("Mix|"));
        let f = thumb_file(Path::new("/t"), "Mix & 1", &a);
        assert_eq!(f.parent(), Some(Path::new("/t")));
        assert!(
            f.file_name()
                .unwrap()
                .to_string_lossy()
                .starts_with("Mix___1-")
        );
    }
}
