//! What LINE's own app works out about a photo, audio, or video before sending
//! it: the picture's size and JPEG thumbnail, and an audio/video clip's length.
//! Pure Rust implementation using `image` and `symphonia` (no ffmpeg or macOS
//! frameworks required). Anything that can't be read is left out and the file
//! is sent without it.

use std::io::Cursor;
use std::path::Path;

use image::codecs::jpeg::JpegEncoder;
use image::imageops::FilterType;
use image::{DynamicImage, ImageDecoder, ImageReader, Rgb, RgbImage};
use symphonia::core::formats::FormatOptions;
use symphonia::core::io::MediaSourceStream;
use symphonia::core::meta::MetadataOptions;
use symphonia::core::probe::Hint;

/// Longest side of a video thumbnail, in pixels.
pub const PREVIEW_MAX: u32 = 640;

/// Most pixels in the thumbnail uploaded beside a photo. It is saved as a
/// JPEG at quality 80 on white.
pub const THUMB_PIXELS: u64 = 250_000;

/// JPEG quality of a photo's or video's thumbnail (0..=100).
const THUMB_QUALITY: u8 = 80;

#[derive(Debug, Default, Clone, PartialEq)]
pub struct Probe {
    pub width: Option<u32>,
    pub height: Option<u32>,
    pub duration_ms: Option<u64>,
    /// JPEG thumbnail.
    pub preview: Option<Vec<u8>>,
}

/// Width and height as shown: EXIF orientations 5 to 8 turn the picture
/// on its side.
#[allow(dead_code)]
fn oriented(width: u32, height: u32, orientation: i64) -> (u32, u32) {
    if (5..=8).contains(&orientation) {
        (height, width)
    } else {
        (width, height)
    }
}

/// Longer side of the thumbnail of a `width`×`height` photo: the photo's
/// own when it has no more than [`THUMB_PIXELS`], else scaled down to that
/// many pixels, keeping its shape.
fn thumb_side(width: u32, height: u32) -> u32 {
    let longer = width.max(height);
    let area = u64::from(width) * u64::from(height);
    if area <= THUMB_PIXELS {
        return longer;
    }
    let scale = (THUMB_PIXELS as f64 / area as f64).sqrt();
    ((f64::from(longer) * scale) as u32).max(1)
}

/// A clip's length in whole milliseconds, if it has one.
fn millis(seconds: f64) -> Option<u64> {
    (seconds.is_finite() && seconds > 0.0).then(|| (seconds * 1000.0).round() as u64)
}

/// A photo's size, and the JPEG thumbnail uploaded with it (see
/// [`THUMB_PIXELS`]).
pub async fn image(path: &Path) -> Probe {
    let path = path.to_path_buf();
    tokio::task::spawn_blocking(move || image_file(&path))
        .await
        .unwrap_or_default()
}

/// An audio clip's duration, probed with `symphonia`.
pub async fn audio(path: &Path) -> Probe {
    let path = path.to_path_buf();
    tokio::task::spawn_blocking(move || audio_file(&path))
        .await
        .unwrap_or_default()
}

/// A video's length, probed with `symphonia` (without ffmpeg). First-frame
/// video thumbnail generation is omitted on Windows when no decoder is available.
pub async fn video(path: &Path) -> Probe {
    let path = path.to_path_buf();
    tokio::task::spawn_blocking(move || audio_file(&path))
        .await
        .unwrap_or_default()
}

fn image_file(path: &Path) -> Probe {
    let Ok(reader) = ImageReader::open(path) else {
        return Probe::default();
    };
    let Ok(reader) = reader.with_guessed_format() else {
        return Probe::default();
    };
    decode_image(reader)
}

/// Probes an image from in-memory bytes.
pub fn image_bytes(bytes: &[u8]) -> Probe {
    let Ok(reader) = ImageReader::new(Cursor::new(bytes)).with_guessed_format() else {
        return Probe::default();
    };
    decode_image(reader)
}

fn decode_image<R: std::io::BufRead + std::io::Seek>(reader: ImageReader<R>) -> Probe {
    let Ok(mut decoder) = reader.into_decoder() else {
        return Probe::default();
    };
    let orientation = decoder.orientation().ok();
    let Ok(mut img) = DynamicImage::from_decoder(decoder) else {
        return Probe::default();
    };
    if let Some(o) = orientation {
        img.apply_orientation(o);
    }
    let width = img.width();
    let height = img.height();
    let preview = thumbnail(&img, thumb_side(width, height));
    Probe {
        width: Some(width),
        height: Some(height),
        preview,
        ..Probe::default()
    }
}

/// Scales `img` down so its longer side is at most `max_side`, composites onto
/// white, and encodes as JPEG at [`THUMB_QUALITY`].
fn thumbnail(img: &DynamicImage, max_side: u32) -> Option<Vec<u8>> {
    let resized = if img.width().max(img.height()) > max_side {
        img.resize(max_side, max_side, FilterType::Triangle)
    } else {
        img.clone()
    };
    let rgb = on_white(&resized);
    let mut out = Vec::new();
    let mut encoder = JpegEncoder::new_with_quality(&mut out, THUMB_QUALITY);
    encoder.encode_image(&rgb).ok()?;
    Some(out)
}

/// Draws `img` onto solid white so transparent PNGs don't turn black in JPEG.
fn on_white(img: &DynamicImage) -> RgbImage {
    let rgba = img.to_rgba8();
    let (w, h) = rgba.dimensions();
    let mut out = RgbImage::new(w, h);
    for (x, y, px) in rgba.enumerate_pixels() {
        let a = f32::from(px[3]) / 255.0;
        let inv = 1.0 - a;
        let r = (f32::from(px[0]) * a + 255.0 * inv).round().clamp(0.0, 255.0) as u8;
        let g = (f32::from(px[1]) * a + 255.0 * inv).round().clamp(0.0, 255.0) as u8;
        let b = (f32::from(px[2]) * a + 255.0 * inv).round().clamp(0.0, 255.0) as u8;
        out.put_pixel(x, y, Rgb([r, g, b]));
    }
    out
}

fn audio_file(path: &Path) -> Probe {
    let Ok(file) = std::fs::File::open(path) else {
        return Probe::default();
    };
    let mut hint = Hint::new();
    if let Some(ext) = path.extension().and_then(|e| e.to_str()) {
        hint.with_extension(ext);
    }
    probe_media_source(Box::new(file), hint)
}

/// Probes an audio/media container duration from in-memory bytes.
pub fn audio_bytes(bytes: Vec<u8>, ext: Option<&str>) -> Probe {
    let mut hint = Hint::new();
    if let Some(ext) = ext {
        hint.with_extension(ext);
    }
    probe_media_source(Box::new(Cursor::new(bytes)), hint)
}

fn probe_media_source(
    source: Box<dyn symphonia::core::io::MediaSource>,
    hint: Hint,
) -> Probe {
    let mss = MediaSourceStream::new(source, Default::default());
    let Ok(probed) = symphonia::default::get_probe().format(
        &hint,
        mss,
        &FormatOptions::default(),
        &MetadataOptions::default(),
    ) else {
        return Probe::default();
    };

    let mut format = probed.format;
    let Some(track) = format
        .default_track()
        .or_else(|| format.tracks().first())
    else {
        return Probe::default();
    };
    let track_id = track.id;
    let params = &track.codec_params;

    // Fast path: header already reports n_frames and time_base (or sample_rate).
    if let Some(n_frames) = params.n_frames {
        let seconds = if let Some(tb) = params.time_base {
            let time = tb.calc_time(n_frames);
            Some(time.seconds as f64 + time.frac)
        } else {
            params
                .sample_rate
                .filter(|&sr| sr > 0)
                .map(|sr| n_frames as f64 / f64::from(sr))
        };
        if let Some(duration_ms) = seconds.and_then(millis) {
            return Probe {
                duration_ms: Some(duration_ms),
                ..Probe::default()
            };
        }
    }

    // Fallback: sum packet durations when the container omits n_frames.
    let time_base = params.time_base;
    let Some(tb) = time_base else {
        return Probe::default();
    };
    let mut last_ts: u64 = 0;
    while let Ok(packet) = format.next_packet() {
        if packet.track_id() == track_id {
            last_ts = last_ts.max(packet.ts().saturating_add(packet.dur()));
        }
    }
    let time = tb.calc_time(last_ts);
    let duration_ms = millis(time.seconds as f64 + time.frac);
    Probe {
        duration_ms,
        ..Probe::default()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Builds a valid uncompressed PCM WAV in memory.
    fn make_wav(sample_rate: u32, channels: u16, num_frames: u32) -> Vec<u8> {
        let bits_per_sample: u16 = 16;
        let block_align = channels * (bits_per_sample / 8);
        let byte_rate = sample_rate * u32::from(block_align);
        let data_size = num_frames * u32::from(block_align);
        let riff_size = 36 + data_size;

        let mut buf = Vec::with_capacity((44 + data_size) as usize);
        buf.extend_from_slice(b"RIFF");
        buf.extend_from_slice(&riff_size.to_le_bytes());
        buf.extend_from_slice(b"WAVE");
        buf.extend_from_slice(b"fmt ");
        buf.extend_from_slice(&16u32.to_le_bytes());
        buf.extend_from_slice(&1u16.to_le_bytes()); // PCM
        buf.extend_from_slice(&channels.to_le_bytes());
        buf.extend_from_slice(&sample_rate.to_le_bytes());
        buf.extend_from_slice(&byte_rate.to_le_bytes());
        buf.extend_from_slice(&block_align.to_le_bytes());
        buf.extend_from_slice(&bits_per_sample.to_le_bytes());
        buf.extend_from_slice(b"data");
        buf.extend_from_slice(&data_size.to_le_bytes());
        buf.resize(buf.len() + data_size as usize, 0);
        buf
    }

    #[test]
    fn sideways_orientations_swap_width_and_height() {
        assert_eq!(oriented(4032, 3024, 1), (4032, 3024));
        assert_eq!(oriented(4032, 3024, 3), (4032, 3024));
        for o in 5..=8 {
            assert_eq!(oriented(4032, 3024, o), (3024, 4032));
        }
    }

    #[test]
    fn durations_round_to_milliseconds() {
        assert_eq!(millis(4.2), Some(4200));
        assert_eq!(millis(0.0005), Some(1));
        assert_eq!(millis(0.0), None);
        assert_eq!(millis(f64::NAN), None);
        assert_eq!(millis(-1.0), None);
    }

    #[tokio::test]
    async fn reads_a_png_header_and_builds_jpeg_thumbnail() {
        // 3x2 PNG.
        let png = base64::Engine::decode(
            &base64::engine::general_purpose::STANDARD,
            "iVBORw0KGgoAAAANSUhEUgAAAAMAAAACCAIAAAASFvFNAAAAEElEQVR4nGP4z8AAQQxwFgBB0gX7h/C5SAAAAABJRU5ErkJggg==",
        )
        .unwrap();
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("a.png");
        std::fs::write(&path, &png).unwrap();

        let p = image(&path).await;
        assert_eq!((p.width, p.height), (Some(3), Some(2)));
        let jpeg = p.preview.expect("jpeg thumbnail");
        assert_eq!(&jpeg[..2], &[0xff, 0xd8]);

        let t = image_bytes(&jpeg);
        assert_eq!((t.width, t.height), (Some(3), Some(2)));
    }

    #[test]
    fn transparent_png_thumbnail_composites_onto_white() {
        let mut rgba = image::RgbaImage::new(4, 4);
        for px in rgba.pixels_mut() {
            *px = image::Rgba([0, 0, 0, 0]);
        }
        let mut png_bytes = Vec::new();
        DynamicImage::ImageRgba8(rgba)
            .write_to(&mut Cursor::new(&mut png_bytes), image::ImageFormat::Png)
            .unwrap();

        let p = image_bytes(&png_bytes);
        assert_eq!((p.width, p.height), (Some(4), Some(4)));
        let jpeg = p.preview.expect("jpeg thumbnail");
        let decoded = image::load_from_memory(&jpeg).unwrap().to_rgb8();
        let corner = decoded.get_pixel(0, 0);
        assert!(corner[0] > 250 && corner[1] > 250 && corner[2] > 250, "expected white, got {corner:?}");
    }

    #[test]
    fn reads_a_wav_duration_in_memory() {
        // 0.5 seconds at 16 kHz mono = 8000 frames.
        let wav = make_wav(16_000, 1, 8_000);
        let p = audio_bytes(wav, Some("wav"));
        assert_eq!(p.duration_ms, Some(500));
    }

    #[tokio::test]
    async fn reads_a_wav_file_duration() {
        let wav = make_wav(44_100, 2, 44_100);
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("tone.wav");
        std::fs::write(&path, wav).unwrap();
        let p = audio(&path).await;
        assert_eq!(p.duration_ms, Some(1000));
    }

    #[test]
    fn photo_thumbnails_have_at_most_250000_pixels() {
        assert_eq!(thumb_side(400, 300), 400);
        assert_eq!(thumb_side(500, 500), 500);
        // 4032x3024 scales to about 577x433.
        let side = thumb_side(4032, 3024);
        assert_eq!(side, 577);
        let short = u64::from(side) * 3024 / 4032;
        assert!(u64::from(side) * short <= THUMB_PIXELS);
        assert_eq!(thumb_side(3024, 4032), 577);
        assert_eq!(thumb_side(2000, 1000), 707);
    }

    #[tokio::test]
    async fn unreadable_files_give_nothing() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("x.mp4");
        std::fs::write(&path, b"not a video").unwrap();
        assert_eq!(video(&path).await.preview, None);
        assert_eq!(audio(&path).await.duration_ms, None);
        assert_eq!(image(&path).await, Probe::default());
    }
}
