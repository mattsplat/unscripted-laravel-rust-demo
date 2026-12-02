//! Image editing before upload: crop, resize and filter in the browser; upload only the result.
//!
//! The page reads the picked file and hands its bytes to this component (`image-picked`). Here,
//! in the browser, Rust's `image` crate decodes it, and every change of a setting makes a new
//! JPEG from the original: crop, resize, rotate, filters, quality. Nothing reaches the server
//! until "Upload", which sends only that JPEG, so a phone on a bad connection sends kilobytes, not
//! megabytes, and editing works offline.
//!
//! The decoded photo and the JPEG are kept out of the component's state (in `WORK`, below):
//! state goes through JSON on every `u-model` change and to the page on every render, so it holds
//! only the settings, the sizes and two small previews.
//!
//! Showing "Processing…": the wasm runs on the page's thread, so a long synchronous action shows
//! nothing until it's done (and `updated` hooks don't mark the component busy for `u-loading`).
//! So a change sets `processing`, renders, and asks the page (`image-editor:process`) to call back
//! (`image-editor:run`) once the browser has painted; the work happens then.

use std::cell::RefCell;
use std::io::Cursor;

use base64::Engine as _;
use base64::engine::general_purpose::STANDARD as BASE64;
use image::codecs::jpeg::JpegEncoder;
use image::{DynamicImage, ImageDecoder, ImageReader, RgbImage};
use serde::{Deserialize, Serialize};
use unscripted_ui::{Component, ServerError, actions, server};

/// The largest photo the page sends us, and the largest JPEG the server takes. The JPEG goes as
/// base64 in a JSON body, and Laravel for Rust refuses bodies over 2 MB (`413`) unless the app
/// raises it, so about 1.3 MB of JPEG is what fits.
const MAX_INPUT: usize = 8 * 1024 * 1024;
const MAX_UPLOAD: usize = 1_400_000;
/// The decoded photo is scaled down to this on its long side once, when picked: the output is at
/// most 2560 px wide, and every change then starts from a smaller image.
const WORKING_SIDE: u32 = 4096;

/// What a change can set. The template binds these with `u-model="settings.…"`.
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq)]
#[serde(default)]
pub struct Settings {
    /// The output's width at most, in pixels (it's never scaled up).
    pub max_width: u32,
    /// `none`, `square`, `16:9` or `4:3`, as the output is shown (after rotating).
    pub crop: String,
    /// Clockwise: 0, 90, 180 or 270.
    pub rotate: u32,
    pub grayscale: bool,
    /// -100 to 100.
    pub brightness: i32,
    /// -100 to 100.
    pub contrast: i32,
    /// 0 (none) to 5: the blur's sigma, in output pixels.
    pub blur: u32,
    /// JPEG quality, 30 to 95.
    pub quality: u8,
}

impl Default for Settings {
    fn default() -> Self {
        Self {
            max_width: 1280,
            crop: "none".into(),
            rotate: 0,
            grayscale: false,
            brightness: 0,
            contrast: 0,
            blur: 0,
            quality: 75,
        }
    }
}

/// A picture's size: in pixels, and in bytes.
#[derive(Serialize, Deserialize, Clone, Debug, Default, PartialEq)]
pub struct Info {
    pub width: u32,
    pub height: u32,
    pub bytes: usize,
    /// `bytes`, to read: "84 KB".
    pub size: String,
}

impl Info {
    fn new(width: u32, height: u32, bytes: usize) -> Self {
        Self {
            width,
            height,
            bytes,
            size: size(bytes),
        }
    }
}

/// What the server says it kept.
#[derive(Serialize, Deserialize, Clone, Debug, Default, PartialEq)]
pub struct Saved {
    pub id: u64,
    pub width: u32,
    pub height: u32,
    pub bytes: usize,
    /// The photo's size before editing, as the page said: for "84 KB instead of 3.1 MB".
    pub instead_of: usize,
    /// To read: "84 KB", "3.1 MB".
    pub size: String,
    pub instead_of_size: String,
}

/// The page's `image-picked` event: the file's name and its bytes, base64.
#[derive(Deserialize)]
pub struct Picked {
    #[serde(default)]
    name: String,
    #[serde(default)]
    data: String,
}

#[derive(Serialize, Deserialize, Default, Component)]
#[component(
    template = "templates/image_editor.html",
    layout = "demos.image_editor"
)]
pub struct ImageEditor {
    pub settings: Settings,
    /// The picked file's name.
    name: String,
    original: Option<Info>,
    output: Option<Info>,
    /// How much smaller the output is than the original, in percent.
    saved_percent: i64,
    /// Data URLs: the original, small, and the output, as it will look (at most 640 px wide).
    before: String,
    after: String,
    /// How long decoding took, and the last change.
    decode_ms: u64,
    process_ms: u64,
    /// A change is waiting for the page to paint "Processing…".
    processing: bool,
    problem: Option<String>,
    uploaded: Option<Saved>,
    /// Said after an upload that couldn't reach the server.
    offline_note: Option<String>,
}

/// The photo and the current JPEG, in the browser. One editor per page, and the browser has one
/// thread, so a thread-local is enough.
struct Work {
    image: DynamicImage,
    jpeg: Vec<u8>,
}

thread_local! {
    static WORK: RefCell<Option<Work>> = const { RefCell::new(None) };
}

#[actions]
impl ImageEditor {
    /// The page read a file.
    #[on("image-picked")]
    pub fn picked(&mut self, file: Picked) {
        let started = std::time::Instant::now();
        // Raw base64, or a data URL.
        let data = file
            .data
            .split_once(',')
            .map_or(file.data.as_str(), |(_, data)| data);
        let result = BASE64
            .decode(data.trim())
            .map_err(|_| "That file couldn't be read.".to_owned())
            .and_then(|bytes| {
                if bytes.len() > MAX_INPUT {
                    return Err(format!(
                        "That's {}: pick a photo under {}.",
                        size(bytes.len()),
                        size(MAX_INPUT)
                    ));
                }
                decode(&bytes)
            });
        let (image, info) = match result {
            Ok(decoded) => decoded,
            Err(error) => {
                self.problem = Some(error);
                unscripted_ui::dispatch("image-editor:done", ());
                return;
            }
        };
        let working = shrink(image, WORKING_SIDE);
        self.decode_ms = started.elapsed().as_millis() as u64;
        self.before = preview(&working, 320);
        self.name = if file.name.is_empty() {
            "photo.jpg".into()
        } else {
            file.name
        };
        self.original = Some(info);
        self.problem = None;
        self.uploaded = None;
        self.offline_note = None;
        WORK.with(|w| {
            *w.borrow_mut() = Some(Work {
                image: working,
                jpeg: Vec::new(),
            })
        });
        self.run();
        unscripted_ui::dispatch("image-editor:done", ());
    }

    /// In the browser, after `u-model` changes a setting.
    fn updated(&mut self, field: &str) {
        if field.starts_with("settings") {
            self.clamp();
            self.schedule();
        }
    }

    pub fn rotate_left(&mut self) {
        self.settings.rotate = (self.settings.rotate + 270) % 360;
        self.schedule();
    }

    pub fn rotate_right(&mut self) {
        self.settings.rotate = (self.settings.rotate + 90) % 360;
        self.schedule();
    }

    pub fn reset(&mut self) {
        self.settings = Settings::default();
        self.schedule();
    }

    /// Makes the output again, once the page has painted "Processing…". Changes that came
    /// meanwhile are all in `settings`, so one run does for them all.
    #[on("image-editor:run")]
    pub fn run(&mut self) {
        self.processing = false;
        let started = std::time::Instant::now();
        let settings = self.settings.clone();
        let made = WORK.with(|w| {
            let mut work = w.borrow_mut();
            let work = work.as_mut()?;
            Some(process(&work.image, &settings).map(|(image, jpeg)| {
                let info = Info::new(image.width(), image.height(), jpeg.len());
                let after = output_preview(&image, &jpeg, settings.quality);
                work.jpeg = jpeg;
                (info, after)
            }))
        });
        match made {
            None => {}
            Some(Ok((info, after))) => {
                let original = self.original.as_ref().map_or(0, |o| o.bytes).max(1);
                self.saved_percent =
                    100 - (info.bytes as f64 * 100.0 / original as f64).round() as i64;
                self.output = Some(info);
                self.after = after;
                self.process_ms = started.elapsed().as_millis() as u64;
                self.problem = None;
            }
            Some(Err(error)) => self.problem = Some(error),
        }
    }

    /// Sends the JPEG, and only it.
    pub async fn upload(&mut self) -> Result<(), ServerError> {
        self.offline_note = None;
        let jpeg = WORK
            .with(|w| w.borrow().as_ref().map(|work| work.jpeg.clone()))
            .unwrap_or_default();
        if jpeg.is_empty() {
            self.problem = Some("Pick a photo first.".into());
            return Ok(());
        }
        if jpeg.len() > MAX_UPLOAD {
            let message = format!(
                "The result is {}; the server takes up to {}. Lower the max width or the quality.",
                size(jpeg.len()),
                size(MAX_UPLOAD)
            );
            return Err(ServerError::invalid("upload", message));
        }
        let instead_of = self.original.as_ref().map_or(0, |o| o.bytes);
        match save(self.name.clone(), BASE64.encode(&jpeg), instead_of).await {
            Ok(saved) => {
                self.uploaded = Some(saved);
                Ok(())
            }
            Err(error) if error.is_offline() => {
                self.offline_note = Some(
                    "You're offline. Your edit is still here: upload again when you're back."
                        .into(),
                );
                Ok(())
            }
            Err(error) => Err(error),
        }
    }

    #[on("online")]
    pub fn back_online(&mut self) {
        if self.offline_note.is_some() {
            self.offline_note = Some("You're back online: upload now.".into());
        }
    }
}

impl ImageEditor {
    /// Marks the output as out of date, and asks the page to call `run` after it paints.
    fn schedule(&mut self) {
        self.uploaded = None;
        if self.original.is_some() && !self.processing {
            self.processing = true;
            unscripted_ui::dispatch("image-editor:process", ());
        }
    }

    /// Keeps settings from the page in range: state belongs to the user.
    fn clamp(&mut self) {
        let s = &mut self.settings;
        s.max_width = s.max_width.clamp(160, 2560);
        s.rotate = (s.rotate / 90 % 4) * 90;
        s.brightness = s.brightness.clamp(-100, 100);
        s.contrast = s.contrast.clamp(-100, 100);
        s.blur = s.blur.min(5);
        s.quality = s.quality.clamp(30, 95);
        if !matches!(s.crop.as_str(), "none" | "square" | "16:9" | "4:3") {
            s.crop = "none".into();
        }
    }
}

// ---- The pipeline: plain functions, the same natively (for the tests) and in the browser ---------

/// Decodes a photo, turned as its EXIF orientation says (phones save them sideways), and its size.
pub fn decode(bytes: &[u8]) -> Result<(DynamicImage, Info), String> {
    let unreadable = |_| "That isn't a photo this can read (JPEG or PNG).".to_owned();
    let reader = ImageReader::new(Cursor::new(bytes))
        .with_guessed_format()
        .map_err(|_| "That file couldn't be read.".to_owned())?;
    let mut decoder = reader.into_decoder().map_err(unreadable)?;
    let orientation = decoder
        .orientation()
        .unwrap_or(image::metadata::Orientation::NoTransforms);
    let mut image = DynamicImage::from_decoder(decoder).map_err(unreadable)?;
    image.apply_orientation(orientation);
    let info = Info::new(image.width(), image.height(), bytes.len());
    Ok((flatten(image), info))
}

/// JPEG has no transparency: put see-through pixels on white, and drop to 8-bit RGB (or gray).
fn flatten(image: DynamicImage) -> DynamicImage {
    match image {
        DynamicImage::ImageRgb8(_) | DynamicImage::ImageLuma8(_) => image,
        image if image.color().has_alpha() => {
            let rgba = image.into_rgba8();
            let mut rgb = RgbImage::new(rgba.width(), rgba.height());
            for (to, from) in rgb.pixels_mut().zip(rgba.pixels()) {
                let a = u32::from(from[3]);
                for c in 0..3 {
                    to[c] = ((u32::from(from[c]) * a + 255 * (255 - a)) / 255) as u8;
                }
            }
            DynamicImage::ImageRgb8(rgb)
        }
        image => DynamicImage::ImageRgb8(image.into_rgb8()),
    }
}

/// Scales down so the long side is at most `side`.
fn shrink(image: DynamicImage, side: u32) -> DynamicImage {
    if image.width().max(image.height()) <= side {
        image
    } else {
        image.thumbnail(side, side)
    }
}

/// The output: cropped, resized, rotated, filtered, and as a JPEG.
pub fn process(original: &DynamicImage, s: &Settings) -> Result<(DynamicImage, Vec<u8>), String> {
    let sideways = s.rotate == 90 || s.rotate == 270;
    let (w, h) = (original.width(), original.height());

    // Crop to the shape as it will be seen, so before rotating a sideways one, the other way up.
    let mut image = match aspect(&s.crop) {
        Some(shape) => {
            let shape = if sideways { 1.0 / shape } else { shape };
            let (cw, ch) = if f64::from(w) / f64::from(h) > shape {
                (((f64::from(h) * shape).round() as u32).clamp(1, w), h)
            } else {
                (w, ((f64::from(w) / shape).round() as u32).clamp(1, h))
            };
            original.crop_imm((w - cw) / 2, (h - ch) / 2, cw, ch)
        }
        None => original.clone(),
    };

    // Resize, so the width after rotating is at most `max_width`. Never larger.
    let (w, h) = (image.width(), image.height());
    let across = if sideways { h } else { w };
    let max = s.max_width.max(1);
    if across > max {
        let scale = f64::from(max) / f64::from(across);
        let nw = ((f64::from(w) * scale).round() as u32).max(1);
        let nh = ((f64::from(h) * scale).round() as u32).max(1);
        image = image.thumbnail_exact(nw, nh);
    }

    image = match s.rotate {
        90 => image.rotate90(),
        180 => image.rotate180(),
        270 => image.rotate270(),
        _ => image,
    };
    if s.grayscale {
        image = DynamicImage::ImageLuma8(image.to_luma8());
    }
    if s.brightness != 0 {
        image = image.brighten(s.brightness);
    }
    if s.contrast != 0 {
        image = image.adjust_contrast(s.contrast as f32);
    }
    if s.blur > 0 {
        image = image.fast_blur(s.blur as f32);
    }
    let jpeg = jpeg(&image, s.quality)?;
    Ok((image, jpeg))
}

fn aspect(crop: &str) -> Option<f64> {
    match crop {
        "square" => Some(1.0),
        "16:9" => Some(16.0 / 9.0),
        "4:3" => Some(4.0 / 3.0),
        _ => None,
    }
}

pub fn jpeg(image: &DynamicImage, quality: u8) -> Result<Vec<u8>, String> {
    let mut bytes = Vec::new();
    let encoder = JpegEncoder::new_with_quality(&mut bytes, quality.clamp(1, 100));
    match image {
        DynamicImage::ImageLuma8(_) | DynamicImage::ImageRgb8(_) => {
            image.write_with_encoder(encoder)
        }
        other => DynamicImage::ImageRgb8(other.to_rgb8()).write_with_encoder(encoder),
    }
    .map_err(|error| format!("Couldn't make the JPEG: {error}"))?;
    Ok(bytes)
}

/// A small JPEG data URL of `image`, at most `width` wide, for the template.
fn preview(image: &DynamicImage, width: u32) -> String {
    let small = if image.width() > width {
        image.thumbnail(width, u32::MAX)
    } else {
        image.clone()
    };
    data_url(&jpeg(&small, 80).unwrap_or_default())
}

/// The output as it will look: the JPEG itself when it's small, so its quality shows; else a
/// 640 px copy at the same quality.
fn output_preview(image: &DynamicImage, jpeg_bytes: &[u8], quality: u8) -> String {
    if image.width() <= 800 && jpeg_bytes.len() <= 150 * 1024 {
        return data_url(jpeg_bytes);
    }
    let small = image.thumbnail(640, u32::MAX);
    data_url(&jpeg(&small, quality).unwrap_or_default())
}

fn data_url(jpeg: &[u8]) -> String {
    format!("data:image/jpeg;base64,{}", BASE64.encode(jpeg))
}

/// 3.1 MB, 84 KB.
pub fn size(bytes: usize) -> String {
    if bytes >= 1024 * 1024 {
        format!("{:.1} MB", bytes as f64 / (1024.0 * 1024.0))
    } else if bytes >= 1024 {
        format!("{} KB", (bytes as f64 / 1024.0).round())
    } else {
        format!("{bytes} bytes")
    }
}

// ---- The server ----------------------------------------------------------------------------------

/// Keeps an edited photo. Anyone can call this with anything, so it checks the bytes really are
/// an image, and not too big, before keeping them.
#[server]
pub async fn save(
    name: String,
    jpeg_base64: String,
    instead_of: usize,
) -> Result<Saved, ServerError> {
    // A base64 string is 4/3 of its bytes: refuse a huge one before decoding it.
    if jpeg_base64.len() > MAX_UPLOAD / 3 * 4 + 4 {
        return Err(ServerError::invalid(
            "upload",
            format!("That's over {}: make it smaller first.", size(MAX_UPLOAD)),
        ));
    }
    let bytes = BASE64
        .decode(jpeg_base64.trim())
        .map_err(|_| ServerError::invalid("upload", "That upload wasn't readable."))?;
    if bytes.len() > MAX_UPLOAD {
        return Err(ServerError::invalid(
            "upload",
            format!("That's over {}: make it smaller first.", size(MAX_UPLOAD)),
        ));
    }
    let format = image::guess_format(&bytes)
        .map_err(|_| ServerError::invalid("upload", "That isn't an image."))?;
    if !matches!(format, image::ImageFormat::Jpeg | image::ImageFormat::Png) {
        return Err(ServerError::invalid("upload", "Only JPEG or PNG, please."));
    }
    let image = image::load_from_memory_with_format(&bytes, format)
        .map_err(|_| ServerError::invalid("upload", "That isn't an image."))?;
    Ok(store::keep(
        &name,
        &bytes,
        image.width(),
        image.height(),
        instead_of,
    ))
}

/// What the server keeps: each upload's size, in memory, and its bytes in the temp directory.
#[cfg(not(target_arch = "wasm32"))]
mod store {
    use std::sync::{LazyLock, Mutex};

    use super::Saved;

    static KEPT: LazyLock<Mutex<Vec<(String, Saved)>>> = LazyLock::new(Default::default);

    pub fn keep(name: &str, bytes: &[u8], width: u32, height: u32, instead_of: usize) -> Saved {
        let mut kept = KEPT.lock().unwrap_or_else(|poisoned| poisoned.into_inner());
        let saved = Saved {
            id: kept.len() as u64 + 1,
            width,
            height,
            bytes: bytes.len(),
            instead_of,
            size: super::size(bytes.len()),
            instead_of_size: super::size(instead_of),
        };
        let dir = std::env::temp_dir().join("unscripted-image-editor");
        if std::fs::create_dir_all(&dir).is_ok() {
            let _ = std::fs::write(dir.join(format!("{}.jpg", saved.id)), bytes);
        }
        let name: String = name.chars().filter(|c| !c.is_control()).take(120).collect();
        kept.push((name, saved.clone()));
        saved
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use image::{ImageFormat, Rgb, Rgba, RgbaImage};

    /// A 3000 x 2000 gradient, as PNG bytes: big, like a phone photo.
    fn photo() -> Vec<u8> {
        let image = RgbImage::from_fn(3000, 2000, |x, y| {
            Rgb([(x % 256) as u8, (y % 256) as u8, ((x + y) % 256) as u8])
        });
        let mut bytes = Vec::new();
        DynamicImage::ImageRgb8(image)
            .write_to(&mut Cursor::new(&mut bytes), ImageFormat::Png)
            .unwrap();
        bytes
    }

    #[test]
    fn it_resizes_to_the_max_width() {
        let (image, info) = decode(&photo()).unwrap();
        assert_eq!((info.width, info.height), (3000, 2000));
        let (out, jpeg) = process(&image, &Settings::default()).unwrap();
        assert_eq!((out.width(), out.height()), (1280, 853));
        assert!(
            jpeg.len() < info.bytes / 4,
            "{} vs {}",
            jpeg.len(),
            info.bytes
        );
        let (back, _) = decode(&jpeg).unwrap();
        assert_eq!((back.width(), back.height()), (1280, 853));
    }

    #[test]
    fn it_never_scales_up() {
        let (image, _) = decode(&photo()).unwrap();
        let small = image.thumbnail(400, 400);
        let (out, _) = process(&small, &Settings::default()).unwrap();
        assert_eq!(out.width(), 400);
    }

    #[test]
    fn it_crops_then_rotates() {
        let (image, _) = decode(&photo()).unwrap();
        let s = Settings {
            crop: "square".into(),
            max_width: 500,
            ..Settings::default()
        };
        let (out, _) = process(&image, &s).unwrap();
        assert_eq!((out.width(), out.height()), (500, 500));

        // 16:9 as seen, after a quarter turn: the width is still the long side.
        let s = Settings {
            crop: "16:9".into(),
            rotate: 90,
            max_width: 1600,
            ..Settings::default()
        };
        let (out, _) = process(&image, &s).unwrap();
        assert_eq!(out.width(), 1600);
        assert_eq!(out.height(), 900);

        // No crop, turned: 2000 wide before the max width.
        let s = Settings {
            rotate: 270,
            max_width: 2560,
            ..Settings::default()
        };
        let (out, _) = process(&image, &s).unwrap();
        assert_eq!((out.width(), out.height()), (2000, 3000));
    }

    #[test]
    fn filters_and_quality_change_the_output() {
        let (image, _) = decode(&photo()).unwrap();
        let plain = process(&image, &Settings::default()).unwrap().1;
        let low = process(
            &image,
            &Settings {
                quality: 30,
                ..Settings::default()
            },
        )
        .unwrap()
        .1;
        assert!(low.len() < plain.len());
        let gray = process(
            &image,
            &Settings {
                grayscale: true,
                brightness: 20,
                contrast: 30,
                blur: 2,
                ..Settings::default()
            },
        )
        .unwrap();
        assert!(matches!(gray.0, DynamicImage::ImageLuma8(_)));
        assert!(gray.1.len() < plain.len());
    }

    #[test]
    fn transparency_goes_on_white() {
        let image = RgbaImage::from_pixel(10, 10, Rgba([0, 0, 0, 0]));
        let mut bytes = Vec::new();
        DynamicImage::ImageRgba8(image)
            .write_to(&mut Cursor::new(&mut bytes), ImageFormat::Png)
            .unwrap();
        let (decoded, _) = decode(&bytes).unwrap();
        assert_eq!(decoded.to_rgb8().get_pixel(5, 5), &Rgb([255, 255, 255]));
    }

    #[test]
    fn it_refuses_what_isnt_an_image() {
        assert!(decode(b"not an image at all").is_err());
    }

    #[test]
    fn the_server_checks_what_it_keeps() {
        let run = |f| futures_lite(f);
        let (image, _) = decode(&photo()).unwrap();
        let jpeg = process(&image, &Settings::default()).unwrap().1;
        let saved = run(save("a.jpg".into(), BASE64.encode(&jpeg), 123)).unwrap();
        assert_eq!(
            (saved.width, saved.height, saved.bytes, saved.instead_of),
            (1280, 853, jpeg.len(), 123)
        );

        let error = run(save(
            "a.jpg".into(),
            BASE64.encode(b"<script>hi</script>"),
            0,
        ))
        .unwrap_err();
        assert_eq!(error.status, 422);
        assert!(error.errors.contains_key("upload"));
        let error = run(save("a.jpg".into(), "not base64!!".into(), 0)).unwrap_err();
        assert_eq!(error.status, 422);
        let error = run(save("a.jpg".into(), "A".repeat(2_000_000), 0)).unwrap_err();
        assert!(error.message.contains("over"));
    }

    /// Polls a future that never waits (the server function doesn't) to its end.
    fn futures_lite<T>(future: impl std::future::Future<Output = T>) -> T {
        use std::task::{Context, Poll, Waker};
        let mut future = std::pin::pin!(future);
        match future
            .as_mut()
            .poll(&mut Context::from_waker(Waker::noop()))
        {
            Poll::Ready(value) => value,
            Poll::Pending => panic!("the server function waited"),
        }
    }

    #[test]
    fn the_component_edits_and_uploads() {
        use serde_json::json;
        let mut editor = futures_lite(unscripted_ui::testing::test::<ImageEditor>(json!({})));
        assert!(editor.html().contains("Pick a photo above"));

        let picked = json!({ "name": "big.png", "data": BASE64.encode(photo()) });
        futures_lite(editor.call("picked", json!([picked])));
        editor
            .assert_dispatched("image-editor:done")
            .assert_see("3000 × 2000")
            .assert_see("1280 × 853")
            .assert_see("smaller");

        futures_lite(editor.set("settings.max_width", 400));
        editor
            .assert_dispatched("image-editor:process")
            .assert_see("Processing…");
        futures_lite(editor.call("run", json!([])));
        editor
            .assert_see("400 × 267")
            .assert_dont_see("Processing…");

        futures_lite(editor.call("rotate_right", json!([])));
        futures_lite(editor.call("run", json!([])));
        editor.assert_see("400 × 600"); // still 400 wide, turned

        futures_lite(editor.call("upload", json!([])));
        editor
            .assert_has_no_errors()
            .assert_see("Uploaded")
            .assert_see("instead of");

        // A file that isn't an image says so, and keeps the photo there was.
        let junk = json!({ "name": "x.png", "data": BASE64.encode(b"nope") });
        futures_lite(editor.call("picked", json!([junk])));
        editor
            .assert_see("isn&#x27;t a photo")
            .assert_see("400 × 600");
    }

    #[test]
    fn sizes_read_well() {
        assert_eq!(size(86_016), "84 KB");
        assert_eq!(size(3_250_586), "3.1 MB");
        assert_eq!(size(500), "500 bytes");
    }
}
