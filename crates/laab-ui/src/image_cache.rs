//! Global in-memory LRU cache decoding vault media bytes into GPU-ready
//! [`gpui::RenderImage`] textures on a background Tokio pool.

use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::Arc;

use anyhow::{Result, anyhow};
use gpui::{App, BorrowAppContext, Global, Image, ImageFormat, RenderImage, SvgRenderer};
use laab_core::model::Message;
use laab_core::service::LaabService;
use lru::LruCache;

use crate::runtime::TokioBridge;

/// Default memory cap for decoded GPU textures (~128 MB).
pub const DEFAULT_MAX_BYTES: usize = 128 * 1024 * 1024;
/// Maximum long-edge pixels for chat bubble images (2× HiDPI for ~340–380px bubbles).
/// Pre-downscaling with Catmull-Rom prevents jagged text under D3D11 bilinear sampling.
pub const BUBBLE_MAX_DIM: u32 = 840;

/// Cache key identifying a decoded image asset.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
#[allow(dead_code)]
pub enum ImageKey {
    Avatar(String),
    MediaThumb(String),
    MediaBubble(String),
    MediaFull(String),
    Sticker(String),
    LocalFile(PathBuf),
    RemoteUrl(String),
}

/// Estimates the decoded RGBA/BGRA memory footprint of a [`RenderImage`].
pub fn estimate_bytes(image: &RenderImage) -> usize {
    let mut total = 0usize;
    for i in 0..image.frame_count() {
        let size = image.size(i);
        let w = size.width.0.max(0) as usize;
        let h = size.height.0.max(0) as usize;
        total = total.saturating_add(w.saturating_mul(h).saturating_mul(4));
    }
    total
}

/// Detects the image format from raw bytes, including SVG documents used in demo mode.
pub fn detect_image_format(bytes: &[u8]) -> Option<ImageFormat> {
    if let Ok(fmt) = image::guess_format(bytes) {
        return match fmt {
            image::ImageFormat::Png => Some(ImageFormat::Png),
            image::ImageFormat::Jpeg => Some(ImageFormat::Jpeg),
            image::ImageFormat::Gif => Some(ImageFormat::Gif),
            image::ImageFormat::WebP => Some(ImageFormat::Webp),
            image::ImageFormat::Bmp => Some(ImageFormat::Bmp),
            image::ImageFormat::Tiff => Some(ImageFormat::Tiff),
            image::ImageFormat::Ico => Some(ImageFormat::Ico),
            image::ImageFormat::Pnm => Some(ImageFormat::Pnm),
            _ => None,
        };
    }

    let trimmed = bytes.strip_prefix(&[0xEF, 0xBB, 0xBF]).unwrap_or(bytes);
    let prefix_len = trimmed.len().min(512);
    let head = String::from_utf8_lossy(&trimmed[..prefix_len])
        .trim_start()
        .to_ascii_lowercase();
    if head.starts_with("<svg") || (head.starts_with("<?xml") && head.contains("<svg")) {
        Some(ImageFormat::Svg)
    } else {
        None
    }
}

/// Decodes raw image bytes (PNG/JPEG/WebP/GIF/BMP/SVG) into a BGRA [`RenderImage`].
pub fn decode_to_render_image(
    bytes: Vec<u8>,
    svg_renderer: &SvgRenderer,
) -> Result<Arc<RenderImage>> {
    decode_to_render_image_max(bytes, svg_renderer, None)
}

/// Decodes raw image bytes, smoothly downscaling static raster images whose
/// longest side exceeds `max_dim` (using Catmull-Rom) so text stays crisp on
/// GPUI's single-pass D3D11 sampler without aliasing or excess VRAM use.
pub fn decode_to_render_image_max(
    bytes: Vec<u8>,
    svg_renderer: &SvgRenderer,
    max_dim: Option<u32>,
) -> Result<Arc<RenderImage>> {
    let format =
        detect_image_format(&bytes).ok_or_else(|| anyhow!("unsupported or unrecognized image"))?;
    if let Some(limit) = max_dim
        && limit > 0
        && !matches!(format, ImageFormat::Svg | ImageFormat::Gif)
        && let Ok(img) = image::load_from_memory(&bytes)
        && img.width().max(img.height()) > limit
    {
        let (rw, rh) = resized_dims(img.width(), img.height(), limit);
        let resized = downscale_rgba_if_needed(img, limit);
        let mut bgra = resized.into_raw();
        for px in bgra.chunks_exact_mut(4) {
            px.swap(0, 2);
        }
        let Some(bgra_buf) =
            image::ImageBuffer::<image::Rgba<u8>, Vec<u8>>::from_raw(rw, rh, bgra)
        else {
            return Image::from_bytes(format, bytes).to_image_data(svg_renderer.clone());
        };
        return Ok(Arc::new(RenderImage::new([image::Frame::new(bgra_buf)])));
    }
    Image::from_bytes(format, bytes).to_image_data(svg_renderer.clone())
}

fn resized_dims(width: u32, height: u32, max_dim: u32) -> (u32, u32) {
    let longest = width.max(height);
    if longest == 0 || longest <= max_dim {
        return (width.max(1), height.max(1));
    }
    let scale = max_dim as f64 / longest as f64;
    let w = ((width as f64 * scale).round() as u32).max(1);
    let h = ((height as f64 * scale).round() as u32).max(1);
    (w, h)
}

fn downscale_rgba_if_needed(img: image::DynamicImage, max_dim: u32) -> image::RgbaImage {
    let (w, h) = resized_dims(img.width(), img.height(), max_dim);
    let rgba = img.to_rgba8();
    if w == rgba.width() && h == rgba.height() {
        return rgba;
    }
    image::imageops::resize(&rgba, w, h, image::imageops::FilterType::CatmullRom)
}

/// Global GPUI image cache with byte-budgeted LRU eviction and in-flight deduplication.
pub struct ImageCache {
    service: Option<LaabService>,
    bridge: Option<TokioBridge>,
    svg_renderer: SvgRenderer,
    entries: LruCache<ImageKey, Arc<RenderImage>>,
    sizes: HashMap<ImageKey, usize>,
    in_flight: HashSet<ImageKey>,
    failed: HashSet<ImageKey>,
    current_bytes: usize,
    max_bytes: usize,
    generation: u64,
}

impl Global for ImageCache {}

impl ImageCache {
    /// Creates a cache wired to `laab-core`'s service, Tokio bridge, and SVG renderer.
    pub fn new(
        service: LaabService,
        bridge: TokioBridge,
        svg_renderer: SvgRenderer,
        max_bytes: usize,
    ) -> Self {
        Self {
            service: Some(service),
            bridge: Some(bridge),
            svg_renderer,
            entries: LruCache::unbounded(),
            sizes: HashMap::new(),
            in_flight: HashSet::new(),
            failed: HashSet::new(),
            current_bytes: 0,
            max_bytes,
            generation: 0,
        }
    }

    /// Creates a standalone in-memory cache (for unit tests).
    #[cfg(test)]
    pub fn memory_only(max_bytes: usize) -> Self {
        Self {
            service: None,
            bridge: None,
            svg_renderer: SvgRenderer::new(Arc::new(())),
            entries: LruCache::unbounded(),
            sizes: HashMap::new(),
            in_flight: HashSet::new(),
            failed: HashSet::new(),
            current_bytes: 0,
            max_bytes,
            generation: 0,
        }
    }

    /// Returns a cached image and marks it as most-recently-used.
    pub fn get(&mut self, key: &ImageKey) -> Option<Arc<RenderImage>> {
        self.entries.get(key).cloned()
    }

    /// Inserts a decoded image, evicting least-recently-used entries if over budget.
    /// Returns `false` if the single image exceeds `max_bytes` and was not cached.
    pub fn insert(&mut self, key: ImageKey, image: Arc<RenderImage>) -> bool {
        let bytes = estimate_bytes(&image);
        if bytes > self.max_bytes {
            return false;
        }
        if let Some(old_bytes) = self.sizes.remove(&key) {
            self.current_bytes = self.current_bytes.saturating_sub(old_bytes);
            self.entries.pop(&key);
        }
        while self.current_bytes.saturating_add(bytes) > self.max_bytes && !self.entries.is_empty()
        {
            if let Some((evicted_key, _)) = self.entries.pop_lru()
                && let Some(evicted_bytes) = self.sizes.remove(&evicted_key)
            {
                self.current_bytes = self.current_bytes.saturating_sub(evicted_bytes);
            }
        }
        self.entries.put(key.clone(), image);
        self.sizes.insert(key, bytes);
        self.current_bytes = self.current_bytes.saturating_add(bytes);
        true
    }

    /// Removes a single key from the cache and failed set.
    #[allow(dead_code)]
    pub fn invalidate(&mut self, key: &ImageKey) {
        if let Some(bytes) = self.sizes.remove(key) {
            self.current_bytes = self.current_bytes.saturating_sub(bytes);
        }
        self.entries.pop(key);
        self.failed.remove(key);
    }

    /// Drops all cached images and resets failure markers.
    /// Bumps generation so stale in-flight decodes do not repopulate the cache.
    pub fn clear(&mut self) {
        self.entries.clear();
        self.sizes.clear();
        self.in_flight.clear();
        self.failed.clear();
        self.current_bytes = 0;
        self.generation = self.generation.wrapping_add(1);
    }

    #[allow(dead_code)]
    pub fn current_bytes(&self) -> usize {
        self.current_bytes
    }

    #[allow(dead_code)]
    pub fn len(&self) -> usize {
        self.entries.len()
    }

    #[allow(dead_code)]
    pub fn is_empty(&self) -> bool {
        self.entries.is_empty()
    }

    #[allow(dead_code)]
    pub fn is_in_flight(&self, key: &ImageKey) -> bool {
        self.in_flight.contains(key)
    }

    #[allow(dead_code)]
    pub fn is_failed(&self, key: &ImageKey) -> bool {
        self.failed.contains(key)
    }

    fn finish_load(
        &mut self,
        key: ImageKey,
        generation: u64,
        result: Result<Arc<RenderImage>>,
    ) -> bool {
        if self.generation != generation {
            return false;
        }
        self.in_flight.remove(&key);
        match result {
            Ok(image) => {
                self.failed.remove(&key);
                self.insert(key, image)
            }
            Err(err) => {
                tracing::debug!(?key, "image load failed: {err:#}");
                self.failed.insert(key);
                false
            }
        }
    }
}

/// Initializes the global [`ImageCache`] once at application startup.
pub fn init(service: LaabService, bridge: TokioBridge, cx: &mut App) {
    let svg_renderer = cx.svg_renderer();
    cx.set_global(ImageCache::new(
        service,
        bridge,
        svg_renderer,
        DEFAULT_MAX_BYTES,
    ));
}

/// Clears the global [`ImageCache`] if initialized.
pub fn clear_global(cx: &mut App) {
    if cx.has_global::<ImageCache>() {
        cx.update_global::<ImageCache, _>(|cache, _| cache.clear());
        cx.refresh_windows();
    }
}

/// Convenience helper for fetching a cached user/group/bot avatar by `mid`.
pub fn get_avatar(mid: &str, cx: &mut App) -> Option<Arc<RenderImage>> {
    if mid.is_empty() {
        return None;
    }
    get_or_load(ImageKey::Avatar(mid.to_string()), cx)
}

/// Convenience helper for fetching a cached message media thumbnail by message ID.
#[allow(dead_code)]
pub fn get_media_thumb(msg_id: &str, cx: &mut App) -> Option<Arc<RenderImage>> {
    if msg_id.is_empty() {
        return None;
    }
    get_or_load(ImageKey::MediaThumb(msg_id.to_string()), cx)
}

/// Convenience helper for fetching a cached sticker image by sticker ID.
pub fn get_sticker(sticker_id: &str, cx: &mut App) -> Option<Arc<RenderImage>> {
    if sticker_id.is_empty() {
        return None;
    }
    get_or_load(ImageKey::Sticker(sticker_id.to_string()), cx)
}

/// Convenience helper for fetching a local image file (plain demo SVG or vault-encrypted).
pub fn get_local_file(path: &Path, cx: &mut App) -> Option<Arc<RenderImage>> {
    if path.as_os_str().is_empty() {
        return None;
    }
    get_or_load(ImageKey::LocalFile(path.to_path_buf()), cx)
}

/// Convenience helper for fetching a remote `http(s)` image (e.g. Flex cards, OG thumbnails).
pub fn get_remote_url(url: &str, cx: &mut App) -> Option<Arc<RenderImage>> {
    if !(url.starts_with("https://") || url.starts_with("http://")) {
        return None;
    }
    get_or_load(ImageKey::RemoteUrl(url.to_string()), cx)
}

/// Loads the best preview image for a message:
/// - For non-video messages with a local `image_path` (demo SVG or cached file), loads that file.
/// - Otherwise prefers already-cached `MediaFull` over `MediaThumb` when `full` is `false`.
pub fn get_message_image(msg: &Message, full: bool, cx: &mut App) -> Option<Arc<RenderImage>> {
    if msg.content_type != "VIDEO"
        && let Some(path) = msg.image_path.as_deref()
        && !path.is_empty()
    {
        return get_local_file(Path::new(path), cx);
    }
    if full {
        get_or_load(ImageKey::MediaFull(msg.id.clone()), cx)
    } else {
        if cx.has_global::<ImageCache>()
            && let Some(full_img) = cx.update_global::<ImageCache, _>(|cache, _| {
                cache.get(&ImageKey::MediaFull(msg.id.clone()))
            })
        {
            return Some(full_img);
        }
        get_or_load(ImageKey::MediaThumb(msg.id.clone()), cx)
    }
}

/// Loads a crisp, Catmull-Rom downscaled full image for chat bubbles (max
/// [`BUBBLE_MAX_DIM`] px long edge). If the crisp image is still downloading,
/// falls back to an already-cached `MediaThumb` (without kicking off a blurry
/// low-res download unnecessarily).
pub fn get_message_bubble_image(msg: &Message, cx: &mut App) -> Option<Arc<RenderImage>> {
    if msg.content_type != "VIDEO"
        && let Some(path) = msg.image_path.as_deref()
        && !path.is_empty()
    {
        return get_local_file(Path::new(path), cx);
    }
    if msg.content_type == "VIDEO" {
        return get_message_image(msg, false, cx);
    }
    if let Some(bubble) = get_or_load(ImageKey::MediaBubble(msg.id.clone()), cx) {
        return Some(bubble);
    }
    if cx.has_global::<ImageCache>() {
        return cx.update_global::<ImageCache, _>(|cache, _| {
            cache
                .get(&ImageKey::MediaFull(msg.id.clone()))
                .or_else(|| cache.get(&ImageKey::MediaThumb(msg.id.clone())))
        });
    }
    None
}

/// Returns the cached [`RenderImage`] for `key`, or schedules a deduplicated
/// background load from `laab-core` and refreshes windows once decoded.
pub fn get_or_load(key: ImageKey, cx: &mut App) -> Option<Arc<RenderImage>> {
    if !cx.has_global::<ImageCache>() {
        return None;
    }

    enum LookupOutcome {
        Hit(Arc<RenderImage>),
        Start(Box<(LaabService, TokioBridge, SvgRenderer, u64)>),
        Skip,
    }

    let outcome = cx.update_global::<ImageCache, _>(|cache, _| {
        if let Some(hit) = cache.get(&key) {
            return LookupOutcome::Hit(hit);
        }
        if cache.in_flight.contains(&key) || cache.failed.contains(&key) {
            return LookupOutcome::Skip;
        }
        let (Some(service), Some(bridge)) = (cache.service.clone(), cache.bridge.clone()) else {
            return LookupOutcome::Skip;
        };
        cache.in_flight.insert(key.clone());
        LookupOutcome::Start(Box::new((
            service,
            bridge,
            cache.svg_renderer.clone(),
            cache.generation,
        )))
    });

    let (service, bridge, svg_renderer, generation) = match outcome {
        LookupOutcome::Hit(hit) => return Some(hit),
        LookupOutcome::Skip => return None,
        LookupOutcome::Start(ctx) => *ctx,
    };
    let load_key = key.clone();
    let max_dim = match &load_key {
        ImageKey::MediaBubble(_) => Some(BUBBLE_MAX_DIM),
        _ => None,
    };
    let task = bridge.spawn(async move {
        let bytes = fetch_bytes(&service, &load_key).await?;
        tokio::task::spawn_blocking(move || decode_to_render_image_max(bytes, &svg_renderer, max_dim))
            .await
            .map_err(|e| anyhow!("decode task failed: {e}"))?
    });

    cx.spawn(async move |cx| {
        let result = match task.await {
            Ok(inner) => inner,
            Err(err) => Err(anyhow!("image fetch task failed: {err}")),
        };
        cx.update(|cx| {
            if cx.has_global::<ImageCache>() {
                let updated = cx.update_global::<ImageCache, _>(|cache, _| {
                    cache.finish_load(key, generation, result)
                });
                if updated {
                    cx.refresh_windows();
                }
            }
        });
    })
    .detach();

    None
}

async fn fetch_bytes(service: &LaabService, key: &ImageKey) -> Result<Vec<u8>> {
    match key {
        ImageKey::Avatar(mid) => service.load_avatar_bytes(mid).await,
        ImageKey::MediaThumb(msg_id) => service.load_media_bytes(msg_id, true).await,
        ImageKey::MediaBubble(msg_id) | ImageKey::MediaFull(msg_id) => {
            service.load_media_bytes(msg_id, false).await
        }
        ImageKey::Sticker(sticker_id) => service.load_sticker_bytes(sticker_id).await,
        ImageKey::LocalFile(path) => {
            let path = path.clone();
            tokio::task::spawn_blocking(move || laab_core::media::read_cached_bytes(&path))
                .await
                .map_err(|e| anyhow!("local read join failed: {e}"))?
        }
        ImageKey::RemoteUrl(url) => {
            let client = reqwest::Client::builder()
                .timeout(std::time::Duration::from_secs(10))
                .build()?;
            let res = client.get(url).send().await?;
            if !res.status().is_success() {
                return Err(anyhow!("{} {url}", res.status()));
            }
            let bytes = res.bytes().await?.to_vec();
            if bytes.is_empty() {
                return Err(anyhow!("empty image response"));
            }
            Ok(bytes)
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use image::{Frame, ImageBuffer, Rgba};
    use std::io::Cursor;

    fn solid_render_image(width: u32, height: u32) -> Arc<RenderImage> {
        let buf = ImageBuffer::from_pixel(width, height, Rgba([10, 20, 30, 255]));
        Arc::new(RenderImage::new([Frame::new(buf)]))
    }

    fn make_png(width: u32, height: u32, rgba: [u8; 4]) -> Vec<u8> {
        let img = ImageBuffer::from_pixel(width, height, Rgba(rgba));
        let mut bytes = Vec::new();
        img.write_to(&mut Cursor::new(&mut bytes), image::ImageFormat::Png)
            .unwrap();
        bytes
    }

    #[test]
    fn downscales_large_raster_images_with_aspect_preserved() {
        assert_eq!(resized_dims(1680, 840, 840), (840, 420));
        assert_eq!(resized_dims(400, 300, 840), (400, 300));

        let renderer = SvgRenderer::new(Arc::new(()));
        let png = make_png(200, 100, [0x11, 0x22, 0x33, 0xFF]);
        let img = decode_to_render_image_max(png, &renderer, Some(80)).unwrap();
        let sz = img.size(0);
        assert_eq!((sz.width.0, sz.height.0), (80, 40));
        // BGRA byte order preserved after Catmull-Rom downscale.
        assert_eq!(&img.as_bytes(0).unwrap()[..4], &[0x33, 0x22, 0x11, 0xFF]);
    }

    #[test]
    fn lru_evicts_oldest_when_byte_budget_exceeded() {
        // Each 2x2 RGBA image is 16 bytes; budget fits 2 images (32 bytes).
        let mut cache = ImageCache::memory_only(32);
        let k1 = ImageKey::Avatar("u1".into());
        let k2 = ImageKey::Avatar("u2".into());
        let k3 = ImageKey::Avatar("u3".into());

        assert!(cache.insert(k1.clone(), solid_render_image(2, 2)));
        assert!(cache.insert(k2.clone(), solid_render_image(2, 2)));
        assert_eq!(cache.current_bytes(), 32);
        assert_eq!(cache.len(), 2);

        // Touch k1 so k2 becomes least-recently-used.
        assert!(cache.get(&k1).is_some());

        // Inserting k3 should evict k2 and keep k1 + k3.
        assert!(cache.insert(k3.clone(), solid_render_image(2, 2)));
        assert_eq!(cache.current_bytes(), 32);
        assert_eq!(cache.len(), 2);
        assert!(cache.get(&k1).is_some());
        assert!(cache.get(&k2).is_none());
        assert!(cache.get(&k3).is_some());
    }

    #[test]
    fn oversized_image_is_not_cached_and_does_not_evict_existing() {
        let mut cache = ImageCache::memory_only(32);
        let k1 = ImageKey::Avatar("u1".into());
        let huge = ImageKey::MediaFull("m1".into());

        assert!(cache.insert(k1.clone(), solid_render_image(2, 2)));
        // 4x4 RGBA = 64 bytes > 32 byte limit.
        assert!(!cache.insert(huge.clone(), solid_render_image(4, 4)));
        assert!(cache.get(&k1).is_some());
        assert!(cache.get(&huge).is_none());
        assert_eq!(cache.current_bytes(), 16);
    }

    #[test]
    fn clear_resets_bytes_and_ignores_stale_generation() {
        let mut cache = ImageCache::memory_only(64);
        let k1 = ImageKey::Avatar("u1".into());
        let old_gen = cache.generation;
        cache.in_flight.insert(k1.clone());

        cache.insert(k1.clone(), solid_render_image(2, 2));
        cache.clear();

        assert!(cache.is_empty());
        assert_eq!(cache.current_bytes(), 0);
        assert!(!cache.is_in_flight(&k1));
        assert!(!cache.finish_load(k1.clone(), old_gen, Ok(solid_render_image(2, 2))));
        assert!(cache.get(&k1).is_none());
    }

    #[test]
    fn detect_format_handles_png_jpeg_and_svg() {
        let png = make_png(1, 1, [255, 0, 0, 255]);
        assert_eq!(detect_image_format(&png), Some(ImageFormat::Png));
        assert_eq!(
            detect_image_format(br#"<svg xmlns="http://www.w3.org/2000/svg"></svg>"#),
            Some(ImageFormat::Svg)
        );
        assert_eq!(
            detect_image_format(br#"<?xml version="1.0"?><svg></svg>"#),
            Some(ImageFormat::Svg)
        );
        assert_eq!(detect_image_format(b"not an image"), None);
    }

    #[test]
    fn decode_png_produces_bgra_render_image() {
        let png = make_png(2, 2, [0x11, 0x22, 0x33, 0xFF]);
        let renderer = SvgRenderer::new(Arc::new(()));
        let img = decode_to_render_image(png, &renderer).unwrap();
        assert_eq!(img.frame_count(), 1);
        assert_eq!(img.size(0), gpui::size(2.into(), 2.into()));
        // GPUI RenderImage stores BGRA.
        assert_eq!(&img.as_bytes(0).unwrap()[..4], &[0x33, 0x22, 0x11, 0xFF]);
    }

    #[test]
    fn decode_svg_produces_render_image() {
        let svg = br##"<svg xmlns="http://www.w3.org/2000/svg" width="16" height="16"><rect width="16" height="16" fill="#2F9E6A"/></svg>"##.to_vec();
        let renderer = SvgRenderer::new(Arc::new(()));
        let img = decode_to_render_image(svg, &renderer).unwrap();
        assert_eq!(img.frame_count(), 1);
        assert!(estimate_bytes(&img) > 0);
        // Check BGRA color for #2F9E6A -> [0x6A, 0x9E, 0x2F, 0xFF].
        assert_eq!(&img.as_bytes(0).unwrap()[..4], &[0x6A, 0x9E, 0x2F, 0xFF]);
    }

    #[test]
    fn decode_demo_emoji_svg_avatar_succeeds() {
        let svg = r##"<svg xmlns="http://www.w3.org/2000/svg" width="160" height="160"><rect width="160" height="160" fill="#2F9E6A"/><text x="80" y="108" font-size="92" text-anchor="middle">🌱</text></svg>"##.as_bytes().to_vec();
        let renderer = SvgRenderer::new(Arc::new(()));
        let img = decode_to_render_image(svg, &renderer).unwrap();
        assert_eq!(img.frame_count(), 1);
        assert!(img.size(0).width.0 >= 160);
        assert!(img.size(0).height.0 >= 160);
    }
}
