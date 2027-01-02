use anyhow::{Context as _, Result};
use etagere::{AtlasAllocator, size2};
use gpui::{
    AtlasBackend, AtlasInvalidationFlag, AtlasKey, AtlasState, AtlasTextureId, AtlasTextureKind,
    AtlasTextureList, AtlasTile, Bounds, DevicePixels, PlatformAtlas, Point, Size, TileId,
};
use gpui_util::collections::FxHashMap;
use parking_lot::Mutex;
use std::{borrow::Cow, ops, sync::Arc};
#[cfg(not(target_family = "wasm"))]
use std::{
    sync::atomic::{AtomicBool, Ordering},
    time::{Duration, Instant},
};

use crate::WgpuContext;
#[cfg(target_family = "wasm")]
use crate::canvases;
#[cfg(not(target_family = "wasm"))]
use crate::planar::{self, PlanarPainter, PlanarPicture};
#[cfg(not(target_family = "wasm"))]
use crate::spares::{KEPT_FOR, Spares};

const DEFAULT_ATLAS_SIZE: Size<DevicePixels> = Size {
    width: DevicePixels(1024),
    height: DevicePixels(1024),
};

/// Diddy patch: the first page of a kind. Much of what is drawn fits into it.
const FIRST_ATLAS_SIZE: Size<DevicePixels> = Size {
    width: DevicePixels(512),
    height: DevicePixels(512),
};

const DEDICATED_TEXTURE_THRESHOLD: i32 = 512;
/// Diddy patch: images above the size of an avatar come and go. On a shared page
/// they would leave holes that the avatars next to them keep alive.
const DEDICATED_IMAGE_THRESHOLD: i32 = 128;
const MAX_PACKED_TILES_PER_TEXTURE: u32 = 16_384;
/// Diddy patch: how much may go to the graphics driver ahead of the next frame. The driver keeps it
/// until then, also when the image is removed again and the window draws no frame.
const MAX_BYTES_AHEAD: usize = 32 << 20;

fn is_dedicated_size(size: Size<DevicePixels>, is_image: bool) -> bool {
    let threshold = if is_image {
        DEDICATED_IMAGE_THRESHOLD
    } else {
        DEDICATED_TEXTURE_THRESHOLD
    };
    size.width.0 > threshold || size.height.0 > threshold
}

/// The size of a new shared page for a tile of `size`; `first` if there is no other.
fn page_size(size: Size<DevicePixels>, first: bool) -> Size<DevicePixels> {
    let half = FIRST_ATLAS_SIZE.width.0 / 2;
    if first && size.width.0 <= half && size.height.0 <= half {
        FIRST_ATLAS_SIZE
    } else {
        DEFAULT_ATLAS_SIZE
    }
}

fn device_size_to_etagere(size: Size<DevicePixels>) -> etagere::Size {
    size2(size.width.0, size.height.0)
}

fn etagere_point_to_device(point: etagere::Point) -> Point<DevicePixels> {
    Point {
        x: DevicePixels(point.x),
        y: DevicePixels(point.y),
    }
}

#[cfg(not(target_family = "wasm"))]
#[derive(Default)]
struct ReclaimPollState {
    running: bool,
    pending: Option<Arc<AtomicBool>>,
    stopped: bool,
}

/// Diddy patch: the textures of images that were just removed. A thread drops them in time.
#[cfg(not(target_family = "wasm"))]
struct SpareTextures {
    /// By format, width and height.
    spares: Spares<(wgpu::TextureFormat, u32, u32), (wgpu::Texture, wgpu::TextureView)>,
    /// What the planes of a picture went through (`planar.rs`), by width and height.
    planes: Spares<(u32, u32), wgpu::Texture>,
    watched: bool,
}

#[cfg(not(target_family = "wasm"))]
impl SpareTextures {
    fn new() -> Arc<Mutex<Self>> {
        Arc::new(Mutex::new(Self {
            spares: Spares::new(),
            planes: Spares::new(),
            watched: false,
        }))
    }

    fn is_empty(&self) -> bool {
        self.spares.is_empty() && self.planes.is_empty()
    }

    /// Whether any was dropped.
    fn drop_old(&mut self, now: Instant) -> bool {
        let images = self.spares.drop_old(now);
        self.planes.drop_old(now) || images
    }

    /// Whether any was dropped.
    fn clear(&mut self) -> bool {
        let images = self.spares.clear();
        self.planes.clear() || images
    }
}

pub struct WgpuAtlas {
    state: Mutex<AtlasState<WgpuAtlasTextures>>,
    glyphs_invalidated: AtlasInvalidationFlag,
}

#[cfg(not(target_family = "wasm"))]
impl Drop for WgpuAtlas {
    fn drop(&mut self) {
        self.state.lock().backend.reclaim_poll.lock().stopped = true;
    }
}

struct PendingUpload {
    bounds: Bounds<DevicePixels>,
    data: Vec<u8>,
}

struct WgpuAtlasTextures {
    device: Arc<wgpu::Device>,
    queue: Arc<wgpu::Queue>,
    max_texture_size: u32,
    color_texture_format: wgpu::TextureFormat,
    storage: WgpuAtlasStorage,
    pending_uploads: FxHashMap<(AtlasTextureId, u32), PendingUpload>,
    /// Diddy patch: see `MAX_BYTES_AHEAD`.
    bytes_ahead: usize,
    /// Diddy patch: the graphics card converts the planes of videos, see `planar.rs`.
    converts_planes: bool,
    /// Made for the first picture that needs it.
    #[cfg(not(target_family = "wasm"))]
    planar_painter: Option<PlanarPainter>,
    next_texture_generation: u64,
    dropped_textures: bool,
    dropped_texture_count: u64,
    #[cfg(not(target_family = "wasm"))]
    reclaim_poll: Arc<Mutex<ReclaimPollState>>,
    #[cfg(not(target_family = "wasm"))]
    spare_textures: Arc<Mutex<SpareTextures>>,
}

pub struct WgpuTextureInfo {
    pub view: wgpu::TextureView,
    /// Distinguishes new textures that reuse an [`AtlasTextureId`].
    pub generation: u64,
}

impl WgpuAtlas {
    pub fn new(
        device: Arc<wgpu::Device>,
        queue: Arc<wgpu::Queue>,
        color_texture_format: wgpu::TextureFormat,
    ) -> Self {
        let max_texture_size = device.limits().max_texture_dimension_2d;
        let state = AtlasState::new(WgpuAtlasTextures {
            device,
            queue,
            max_texture_size,
            color_texture_format,
            storage: WgpuAtlasStorage::default(),
            pending_uploads: FxHashMap::default(),
            bytes_ahead: 0,
            converts_planes: false,
            #[cfg(not(target_family = "wasm"))]
            planar_painter: None,
            next_texture_generation: 0,
            dropped_textures: false,
            dropped_texture_count: 0,
            #[cfg(not(target_family = "wasm"))]
            reclaim_poll: Arc::new(Mutex::new(ReclaimPollState::default())),
            #[cfg(not(target_family = "wasm"))]
            spare_textures: SpareTextures::new(),
        });
        let glyphs_invalidated = state.glyphs_invalidated_flag();
        WgpuAtlas {
            state: Mutex::new(state),
            glyphs_invalidated,
        }
    }

    pub fn from_context(context: &WgpuContext) -> Self {
        let atlas = Self::new(
            context.device.clone(),
            context.queue.clone(),
            context.color_texture_format(),
        );
        #[cfg(not(target_family = "wasm"))]
        atlas.convert_planes(context.can_convert_planes());
        atlas
    }

    /// Diddy patch: whether the graphics card is to convert the planes of videos. For an atlas
    /// without images: the textures it has already may not allow it.
    #[cfg(not(target_family = "wasm"))]
    pub fn convert_planes(&self, convert: bool) {
        self.state.lock().backend.convert_planes(convert);
    }

    pub fn before_frame(&self) {
        self.state.lock().backend.flush_uploads();
    }

    pub fn take_dropped_textures(&self) -> bool {
        std::mem::take(&mut self.state.lock().backend.dropped_textures)
    }

    #[cfg(not(target_family = "wasm"))]
    pub fn schedule_reclaim_poll(&self) {
        let (device, queue, reclaim_poll) = {
            let lock = self.state.lock();
            (
                Arc::clone(&lock.backend.device),
                Arc::clone(&lock.backend.queue),
                Arc::clone(&lock.backend.reclaim_poll),
            )
        };
        Self::schedule_reclaim_poll_with(device, queue, reclaim_poll);
    }

    #[cfg(not(target_family = "wasm"))]
    fn schedule_reclaim_poll_with(
        device: Arc<wgpu::Device>,
        queue: Arc<wgpu::Queue>,
        reclaim_poll: Arc<Mutex<ReclaimPollState>>,
    ) {
        let done = Arc::new(AtomicBool::new(false));
        queue.on_submitted_work_done({
            let done = Arc::clone(&done);
            move || {
                done.store(true, Ordering::Release);
            }
        });

        let mut state = reclaim_poll.lock();
        if state.stopped {
            return;
        }
        state.pending = Some(done);
        if state.running {
            return;
        }
        state.running = true;
        drop(state);

        if let Err(error) = std::thread::Builder::new()
            .name("wgpu-atlas-reclaim".to_owned())
            .spawn({
                let reclaim_poll = Arc::clone(&reclaim_poll);
                move || {
                    loop {
                        let mut target_done = {
                            let mut state = reclaim_poll.lock();
                            if state.stopped {
                                state.running = false;
                                break;
                            }
                            let Some(done) = state.pending.take() else {
                                state.running = false;
                                break;
                            };
                            done
                        };
                        let mut delay_ms = 16u64;
                        loop {
                            if target_done.load(Ordering::Acquire) {
                                break;
                            }
                            std::thread::sleep(Duration::from_millis(delay_ms));
                            {
                                let mut state = reclaim_poll.lock();
                                if state.stopped {
                                    state.running = false;
                                    return;
                                }
                            }
                            match device.poll(wgpu::PollType::Poll) {
                                Ok(wgpu::PollStatus::QueueEmpty) => break,
                                Ok(_) => {
                                    if target_done.load(Ordering::Acquire) {
                                        break;
                                    }
                                    let mut state = reclaim_poll.lock();
                                    if state.stopped {
                                        state.running = false;
                                        return;
                                    }
                                    if let Some(newer_done) = state.pending.take() {
                                        target_done = newer_done;
                                        delay_ms = 16;
                                    } else {
                                        delay_ms = (delay_ms * 2).min(250);
                                    }
                                }
                                Err(error) => {
                                    log::debug!("wgpu atlas reclaim poll stopped: {error}");
                                    reclaim_poll.lock().running = false;
                                    return;
                                }
                            }
                        }
                    }
                }
            })
        {
            log::warn!("failed to spawn wgpu atlas reclaim thread: {error}");
            reclaim_poll.lock().running = false;
        }
    }

    /// Returns the view backing `id`, or `None` once every tile in it has been
    /// removed. A scene can still reference such a texture when a cached view
    /// replays a paint from before the image was dropped, so callers must skip
    /// those sprites rather than assume the texture exists.
    pub fn get_texture_info(&self, id: AtlasTextureId) -> Option<WgpuTextureInfo> {
        let lock = self.state.lock();
        let texture = lock.backend.storage.get(id)?;
        Some(WgpuTextureInfo {
            view: texture.view.clone(),
            generation: texture.generation,
        })
    }

    /// Clears all cached textures and tiles, forcing them to be recreated.
    /// Use this for incremental recovery when the device is still valid.
    pub fn clear(&self) {
        self.state.lock().clear(|textures| {
            textures.dropped_textures |= textures.storage.has_live_textures();
            #[cfg(not(target_family = "wasm"))]
            {
                textures.dropped_textures |= textures.spare_textures.lock().clear();
            }
            textures.storage = WgpuAtlasStorage::default();
            textures.pending_uploads.clear();
        });
    }

    /// Handles device lost by clearing all textures and cached tiles.
    /// The atlas will lazily recreate textures as needed on subsequent frames.
    pub fn handle_device_lost(&self, context: &WgpuContext) {
        self.state.lock().clear(|textures| {
            textures.device = context.device.clone();
            textures.queue = context.queue.clone();
            textures.color_texture_format = context.color_texture_format();
            textures.storage = WgpuAtlasStorage::default();
            textures.pending_uploads.clear();
            textures.dropped_textures = false;
            #[cfg(not(target_family = "wasm"))]
            {
                textures.reclaim_poll.lock().stopped = true;
                textures.reclaim_poll = Arc::new(Mutex::new(ReclaimPollState::default()));
                textures.spare_textures = SpareTextures::new();
                textures.convert_planes(context.can_convert_planes());
            }
        });
    }
}

impl PlatformAtlas for WgpuAtlas {
    fn get_or_insert_with<'a>(
        &self,
        key: AtlasKey,
        build: &mut dyn FnMut() -> Result<Option<(Size<DevicePixels>, Cow<'a, [u8]>)>>,
    ) -> Result<Option<AtlasTile>> {
        // Diddy patch: the picture may still be in its planes, see `planar.rs`.
        #[cfg(not(target_family = "wasm"))]
        {
            let image = match &key {
                AtlasKey::Image(params) => Some(params.image_id),
                _ => None,
            };
            let mut shown = None;
            let mut state = self.state.lock();
            let tile = state.get_or_insert_with(key, &mut || {
                shown = image.and_then(planar::picture_of);
                let Some((_, (width, height))) = &shown else {
                    return build();
                };
                let size = Size {
                    width: DevicePixels(*width as i32),
                    height: DevicePixels(*height as i32),
                };
                Ok(Some((size, Cow::Borrowed(&[]))))
            })?;
            if let (Some((picture, size)), Some(tile)) = (shown, &tile) {
                state.backend.show_planes(&*picture, size, tile);
            }
            Ok(tile)
        }
        // Diddy patch: the picture may be on a canvas, see `canvases.rs`.
        #[cfg(target_family = "wasm")]
        {
            let image = canvases::image_of(&key);
            let mut canvas = None;
            let mut state = self.state.lock();
            let tile = state.get_or_insert_with(key, &mut || {
                canvas = image.and_then(canvases::canvas_of);
                let Some(canvas) = &canvas else {
                    return build();
                };
                let size = Size {
                    width: DevicePixels(canvas.width() as i32),
                    height: DevicePixels(canvas.height() as i32),
                };
                Ok(Some((size, Cow::Borrowed(&[]))))
            })?;
            if let (Some(canvas), Some(tile)) = (canvas, &tile) {
                state.backend.copy_canvas(canvas, tile);
            }
            Ok(tile)
        }
    }

    fn remove(&self, key: &AtlasKey) {
        #[cfg(not(target_family = "wasm"))]
        let reclaim_targets = {
            let mut lock = self.state.lock();
            let dropped_before = lock.backend.dropped_texture_count;
            lock.remove(key);
            (lock.backend.dropped_texture_count != dropped_before).then(|| {
                (
                    Arc::clone(&lock.backend.device),
                    Arc::clone(&lock.backend.queue),
                    Arc::clone(&lock.backend.reclaim_poll),
                )
            })
        };
        #[cfg(target_family = "wasm")]
        self.state.lock().remove(key);
        #[cfg(not(target_family = "wasm"))]
        if let Some((device, queue, reclaim_poll)) = reclaim_targets {
            match device.poll(wgpu::PollType::Poll) {
                Ok(wgpu::PollStatus::QueueEmpty) => {}
                Ok(_) => Self::schedule_reclaim_poll_with(device, queue, reclaim_poll),
                Err(error) => log::debug!("wgpu atlas remove poll skipped: {error}"),
            }
        }
    }

    fn remove_where(&self, predicate: &mut dyn FnMut(&AtlasKey) -> bool) {
        #[cfg(not(target_family = "wasm"))]
        let reclaim_targets = {
            let mut lock = self.state.lock();
            let dropped_before = lock.backend.dropped_texture_count;
            lock.remove_where(predicate);
            (lock.backend.dropped_texture_count != dropped_before).then(|| {
                (
                    Arc::clone(&lock.backend.device),
                    Arc::clone(&lock.backend.queue),
                    Arc::clone(&lock.backend.reclaim_poll),
                )
            })
        };
        #[cfg(target_family = "wasm")]
        self.state.lock().remove_where(predicate);
        #[cfg(not(target_family = "wasm"))]
        if let Some((device, queue, reclaim_poll)) = reclaim_targets {
            match device.poll(wgpu::PollType::Poll) {
                Ok(wgpu::PollStatus::QueueEmpty) => {}
                Ok(_) => Self::schedule_reclaim_poll_with(device, queue, reclaim_poll),
                Err(error) => log::debug!("wgpu atlas remove_where poll skipped: {error}"),
            }
        }
    }

    fn texture_bytes(&self, texture_id: AtlasTextureId) -> usize {
        self.state.lock().texture_bytes(texture_id)
    }

    fn take_glyphs_invalidated(&self) -> bool {
        self.glyphs_invalidated.take()
    }
}

impl AtlasBackend for WgpuAtlasTextures {
    fn insert(
        &mut self,
        kind: AtlasTextureKind,
        is_image: bool,
        size: Size<DevicePixels>,
        bytes: &[u8],
    ) -> Result<AtlasTile> {
        let tile = self
            .allocate(size, kind, is_image)
            .context("failed to allocate")?;
        // Diddy patch: no bytes for what `copy_canvas` and `show_planes` bring.
        if !bytes.is_empty() {
            self.upload_texture(tile.texture_id, tile.tile_id, tile.bounds, bytes);
        }
        Ok(tile)
    }

    fn remove(&mut self, tile: AtlasTile) {
        let id = tile.texture_id;
        let Some(texture_slot) = self.storage[id.kind].textures.get_mut(id.index as usize) else {
            return;
        };

        if let Some(mut texture) = texture_slot.take() {
            self.pending_uploads.remove(&(id, tile.tile_id.0));
            texture.allocator.deallocate(tile.tile_id.into());
            texture.decrement_ref_count();
            if texture.is_unreferenced() {
                self.storage[id.kind]
                    .free_list
                    .push(texture.id.index as usize);
                if self.drop_texture(texture) {
                    self.dropped_textures = true;
                    self.dropped_texture_count = self.dropped_texture_count.wrapping_add(1);
                }
            } else {
                *texture_slot = Some(texture);
            }
        }
    }

    fn texture_bytes(&self, texture_id: AtlasTextureId) -> usize {
        self.storage
            .get(texture_id)
            .map_or(0, |texture| texture.byte_size)
    }
}

impl WgpuAtlasTextures {
    fn allocate(
        &mut self,
        size: Size<DevicePixels>,
        texture_kind: AtlasTextureKind,
        is_image: bool,
    ) -> Option<AtlasTile> {
        let max_texture_size = self.max_texture_size as i32;
        if size.width.0 <= 0
            || size.height.0 <= 0
            || size.width.0 > max_texture_size
            || size.height.0 > max_texture_size
        {
            return None;
        }
        let dedicated = is_dedicated_size(size, is_image);
        if !dedicated {
            let textures = &mut self.storage[texture_kind];

            if let Some(tile) = textures
                .iter_mut()
                .rev()
                .filter(|texture| !texture.dedicated && texture.is_image == is_image)
                .find_map(|texture| texture.allocate(size))
            {
                return Some(tile);
            }
        }

        let texture = self.push_texture(size, texture_kind, dedicated, is_image);
        texture.allocate(size)
    }

    fn push_texture(
        &mut self,
        min_size: Size<DevicePixels>,
        kind: AtlasTextureKind,
        dedicated: bool,
        is_image: bool,
    ) -> &mut WgpuAtlasTexture {
        let max_texture_size = self.max_texture_size as i32;
        let max_atlas_size = Size {
            width: DevicePixels(max_texture_size),
            height: DevicePixels(max_texture_size),
        };

        let size = if dedicated {
            min_size.min(&max_atlas_size)
        } else {
            let first = !self.storage[kind]
                .iter_mut()
                .any(|texture| !texture.dedicated && texture.is_image == is_image);
            page_size(min_size, first).min(&max_atlas_size)
        };
        let format = match kind {
            AtlasTextureKind::Monochrome => wgpu::TextureFormat::R8Unorm,
            AtlasTextureKind::Subpixel | AtlasTextureKind::Polychrome => self.color_texture_format,
        };
        let bytes_per_pixel = match format {
            wgpu::TextureFormat::R8Unorm => 1usize,
            _ => 4usize,
        };
        let byte_size = (size.width.0 as usize)
            .saturating_mul(size.height.0 as usize)
            .saturating_mul(bytes_per_pixel);

        let mut usage = wgpu::TextureUsages::TEXTURE_BINDING | wgpu::TextureUsages::COPY_DST;
        // Diddy patch: WebGPU only copies a canvas to a texture that could be drawn to.
        // Planes are converted by drawing to it.
        if is_image && (cfg!(target_family = "wasm") || self.converts_planes) {
            usage |= wgpu::TextureUsages::RENDER_ATTACHMENT;
        }

        let (width, height) = (size.width.0 as u32, size.height.0 as u32);
        let spare = (dedicated && is_image)
            .then(|| self.take_spare(format, width, height))
            .flatten();
        let (texture, view) = spare.unwrap_or_else(|| {
            let texture = self.device.create_texture(&wgpu::TextureDescriptor {
                label: Some("atlas"),
                size: wgpu::Extent3d {
                    width,
                    height,
                    depth_or_array_layers: 1,
                },
                mip_level_count: 1,
                sample_count: 1,
                dimension: wgpu::TextureDimension::D2,
                format,
                usage,
                view_formats: &[],
                texture_binding_view_dimension: None,
            });
            let view = texture.create_view(&wgpu::TextureViewDescriptor::default());
            (texture, view)
        });

        let texture_list = &mut self.storage[kind];
        let index = texture_list.free_list.pop();
        let generation = self.next_texture_generation;
        self.next_texture_generation = self.next_texture_generation.wrapping_add(1);

        let atlas_texture = WgpuAtlasTexture {
            id: AtlasTextureId {
                index: index.unwrap_or(texture_list.textures.len()) as u32,
                kind,
            },
            generation,
            dedicated,
            is_image,
            byte_size,
            allocator: AtlasAllocator::new(device_size_to_etagere(size)),
            format,
            texture,
            view,
            live_atlas_keys: 0,
        };

        if let Some(ix) = index {
            texture_list.textures[ix] = Some(atlas_texture);
            texture_list
                .textures
                .get_mut(ix)
                .and_then(|t| t.as_mut())
                .expect("texture must exist")
        } else {
            texture_list.textures.push(Some(atlas_texture));
            texture_list
                .textures
                .last_mut()
                .and_then(|t| t.as_mut())
                .expect("texture must exist")
        }
    }

    fn upload_texture(
        &mut self,
        id: AtlasTextureId,
        tile_id: TileId,
        bounds: Bounds<DevicePixels>,
        bytes: &[u8],
    ) {
        // Diddy patch: a picture or a frame of a video that has a texture to itself goes there
        // without another copy. The queue writes it before the next frame is drawn, and after all
        // that were submitted, which may still read what the texture showed before.
        if let Some(texture) = self.storage.get(id)
            && texture.dedicated
            && texture.is_image
            && !needs_swizzle(texture.format)
            && self.bytes_ahead.saturating_add(bytes.len()) <= MAX_BYTES_AHEAD
        {
            self.bytes_ahead += bytes.len();
            texture.write(&self.queue, bounds, bytes);
            return;
        }

        let data = self
            .storage
            .get(id)
            .map(|texture| swizzle_upload_data(bytes, texture.format).into_owned())
            .unwrap_or_else(|| bytes.to_vec());

        self.pending_uploads
            .insert((id, tile_id.0), PendingUpload { bounds, data });
    }

    /// Diddy patch: the browser copies `canvas` to `tile` and puts the colours in the order of the
    /// texture. Transparency comes as in the pixels of other images: not premultiplied.
    #[cfg(target_family = "wasm")]
    fn copy_canvas(&self, canvas: web_sys::HtmlCanvasElement, tile: &AtlasTile) {
        let Some(texture) = self.storage.get(tile.texture_id) else {
            return;
        };
        self.queue.copy_external_image_to_texture(
            &wgpu::CopyExternalImageSourceInfo {
                source: wgpu::ExternalImageSource::HTMLCanvasElement(canvas),
                origin: wgpu::Origin2d::ZERO,
                flip_y: false,
            },
            wgpu::CopyExternalImageDestInfo {
                texture: &texture.texture,
                mip_level: 0,
                origin: wgpu::Origin3d {
                    x: tile.bounds.origin.x.0 as u32,
                    y: tile.bounds.origin.y.0 as u32,
                    z: 0,
                },
                aspect: wgpu::TextureAspect::All,
                color_space: wgpu::PredefinedColorSpace::Srgb,
                premultiplied_alpha: false,
            },
            wgpu::Extent3d {
                width: tile.bounds.size.width.0 as u32,
                height: tile.bounds.size.height.0 as u32,
                depth_or_array_layers: 1,
            },
        );
    }

    #[cfg(not(target_family = "wasm"))]
    fn convert_planes(&mut self, convert: bool) {
        self.converts_planes = convert;
        self.planar_painter = None;
        planar::set_converts_planes(convert);
    }

    /// Diddy patch: brings `picture` to `tile`, which has `size`.
    #[cfg(not(target_family = "wasm"))]
    fn show_planes(&mut self, picture: &dyn PlanarPicture, size: (u32, u32), tile: &AtlasTile) {
        if self.converts_planes {
            match self.draw_planes(picture, size, tile) {
                Ok(true) => return,
                Ok(false) => {}
                Err(error) => {
                    log::warn!("The processor converts videos from now on: {error:#}");
                    self.convert_planes(false);
                }
            }
        }
        // Never what the texture showed before.
        let bgra = picture
            .bgra(size.0, size.1)
            .unwrap_or_else(|| vec![0; size.0 as usize * size.1 as usize * 4]);
        self.upload_texture(tile.texture_id, tile.tile_id, tile.bounds, &bgra);
    }

    /// Has the graphics card convert `picture`. `false` if this one is not for it.
    #[cfg(not(target_family = "wasm"))]
    fn draw_planes(
        &mut self,
        picture: &dyn PlanarPicture,
        size: (u32, u32),
        tile: &AtlasTile,
    ) -> Result<bool> {
        let Some(planes) = picture.planes() else {
            return Ok(false);
        };
        // On a shared page it would draw over the other images.
        let Some(target) = self
            .storage
            .get(tile.texture_id)
            .filter(|texture| texture.dedicated)
            .map(|texture| texture.view.clone())
        else {
            return Ok(false);
        };
        let texture_size = planes.texture_size();
        if texture_size.0.max(texture_size.1) > self.max_texture_size {
            return Ok(false);
        }

        // Nothing may return before they are popped again, the last one first.
        let scopes = [
            wgpu::ErrorFilter::Internal,
            wgpu::ErrorFilter::OutOfMemory,
            wgpu::ErrorFilter::Validation,
        ]
        .map(|filter| self.device.push_error_scope(filter));
        let spare = self.spare_textures.lock().planes.take(&texture_size);
        let texture =
            spare.unwrap_or_else(|| PlanarPainter::texture(&self.device, texture_size));
        self.planar_painter
            .get_or_insert_with(|| PlanarPainter::new(&self.device, self.color_texture_format))
            .paint(&self.device, &self.queue, &planes, &texture, &target, size);
        let error = scopes.into_iter().rev().fold(None, |first, scope| {
            let error = gpui::block_on(scope.pop());
            first.or(error)
        });
        if let Some(error) = error {
            anyhow::bail!("converting planes: {error}");
        }

        // The queue writes the next planes after this picture was drawn.
        let bytes = texture_size.0 as usize * texture_size.1 as usize;
        let mut textures = self.spare_textures.lock();
        let mut dropped = textures
            .planes
            .keep(texture_size, bytes, texture, Instant::now());
        dropped |= self.drop_spares_later(&mut textures);
        drop(textures);
        self.dropped_textures |= dropped;
        Ok(true)
    }

    fn flush_uploads(&mut self) {
        self.bytes_ahead = 0;
        for ((id, _), upload) in self.pending_uploads.drain() {
            let Some(texture) = self.storage.get(id) else {
                continue;
            };
            texture.write(&self.queue, upload.bounds, &upload.data);
        }
    }

    #[cfg(target_family = "wasm")]
    fn take_spare(
        &self,
        _format: wgpu::TextureFormat,
        _width: u32,
        _height: u32,
    ) -> Option<(wgpu::Texture, wgpu::TextureView)> {
        None
    }

    /// Diddy patch: the texture of an image that was just removed. Nobody else has it: frames find
    /// their textures by id when they are drawn, and those already submitted are done with it
    /// before the queue writes to it.
    #[cfg(not(target_family = "wasm"))]
    fn take_spare(
        &self,
        format: wgpu::TextureFormat,
        width: u32,
        height: u32,
    ) -> Option<(wgpu::Texture, wgpu::TextureView)> {
        let mut textures = self.spare_textures.lock();
        textures.spares.take(&(format, width, height))
    }

    #[cfg(target_family = "wasm")]
    fn drop_texture(&self, _texture: WgpuAtlasTexture) -> bool {
        true
    }

    /// Diddy patch: keeps the texture of an image for a moment instead, for the next one of its
    /// size. Whether any texture was dropped, this one or another. The browser has no thread that
    /// would drop them when no more frames are drawn, so none is kept there.
    #[cfg(not(target_family = "wasm"))]
    fn drop_texture(&self, texture: WgpuAtlasTexture) -> bool {
        if !texture.dedicated || !texture.is_image {
            return true;
        }
        let kind = (
            texture.format,
            texture.texture.width(),
            texture.texture.height(),
        );
        let mut textures = self.spare_textures.lock();
        let mut dropped = textures.spares.keep(
            kind,
            texture.byte_size,
            (texture.texture, texture.view),
            Instant::now(),
        );
        dropped |= self.drop_spares_later(&mut textures);
        dropped
    }

    /// Diddy patch: sees to it that the spare textures go in time. Whether they had to go at once.
    #[cfg(not(target_family = "wasm"))]
    fn drop_spares_later(&self, textures: &mut SpareTextures) -> bool {
        if textures.watched || textures.is_empty() {
            return false;
        }
        textures.watched = self.watch_spares();
        !textures.watched && textures.clear()
    }

    /// Starts the thread that drops the spare textures, and ends when there are none. Whether that
    /// worked.
    #[cfg(not(target_family = "wasm"))]
    fn watch_spares(&self) -> bool {
        // Nothing here may keep the graphics context after its last window.
        let device = Arc::downgrade(&self.device);
        let queue = Arc::downgrade(&self.queue);
        let textures = Arc::downgrade(&self.spare_textures);
        let reclaim_poll = Arc::clone(&self.reclaim_poll);
        let watch = move || {
            loop {
                std::thread::sleep(KEPT_FOR / 2);
                // An image that is gone left its texture here, so its planes go as well.
                planar::forget_dropped();
                let Some(textures) = textures.upgrade() else {
                    break;
                };
                let (dropped, watched) = {
                    let mut textures = textures.lock();
                    let dropped = textures.drop_old(Instant::now());
                    textures.watched = !textures.is_empty();
                    (dropped, textures.watched)
                };
                if dropped && let (Some(device), Some(queue)) = (device.upgrade(), queue.upgrade())
                {
                    WgpuAtlas::schedule_reclaim_poll_with(device, queue, Arc::clone(&reclaim_poll));
                }
                if !watched {
                    break;
                }
            }
        };
        let thread = std::thread::Builder::new().name("wgpu-atlas-spares".to_owned());
        match thread.spawn(watch) {
            Ok(_) => true,
            Err(error) => {
                log::warn!("failed to spawn wgpu atlas spares thread: {error}");
                false
            }
        }
    }
}

#[derive(Default)]
struct WgpuAtlasStorage {
    monochrome_textures: AtlasTextureList<WgpuAtlasTexture>,
    subpixel_textures: AtlasTextureList<WgpuAtlasTexture>,
    polychrome_textures: AtlasTextureList<WgpuAtlasTexture>,
}

impl ops::Index<AtlasTextureKind> for WgpuAtlasStorage {
    type Output = AtlasTextureList<WgpuAtlasTexture>;
    fn index(&self, kind: AtlasTextureKind) -> &Self::Output {
        match kind {
            AtlasTextureKind::Monochrome => &self.monochrome_textures,
            AtlasTextureKind::Subpixel => &self.subpixel_textures,
            AtlasTextureKind::Polychrome => &self.polychrome_textures,
        }
    }
}

impl ops::IndexMut<AtlasTextureKind> for WgpuAtlasStorage {
    fn index_mut(&mut self, kind: AtlasTextureKind) -> &mut Self::Output {
        match kind {
            AtlasTextureKind::Monochrome => &mut self.monochrome_textures,
            AtlasTextureKind::Subpixel => &mut self.subpixel_textures,
            AtlasTextureKind::Polychrome => &mut self.polychrome_textures,
        }
    }
}

impl WgpuAtlasStorage {
    fn get(&self, id: AtlasTextureId) -> Option<&WgpuAtlasTexture> {
        self[id.kind]
            .textures
            .get(id.index as usize)
            .and_then(|t| t.as_ref())
    }

    fn has_live_textures(&self) -> bool {
        self.monochrome_textures
            .textures
            .iter()
            .any(Option::is_some)
            || self.subpixel_textures.textures.iter().any(Option::is_some)
            || self
                .polychrome_textures
                .textures
                .iter()
                .any(Option::is_some)
    }
}

struct WgpuAtlasTexture {
    id: AtlasTextureId,
    generation: u64,
    dedicated: bool,
    is_image: bool,
    byte_size: usize,
    allocator: AtlasAllocator,
    texture: wgpu::Texture,
    view: wgpu::TextureView,
    format: wgpu::TextureFormat,
    live_atlas_keys: u32,
}

impl WgpuAtlasTexture {
    fn allocate(&mut self, size: Size<DevicePixels>) -> Option<AtlasTile> {
        if !self.dedicated && self.live_atlas_keys >= MAX_PACKED_TILES_PER_TEXTURE {
            return None;
        }
        let allocation = self.allocator.allocate(device_size_to_etagere(size))?;
        let tile = AtlasTile {
            texture_id: self.id,
            tile_id: allocation.id.into(),
            padding: 0,
            bounds: Bounds {
                origin: etagere_point_to_device(allocation.rectangle.min),
                size,
            },
        };
        self.live_atlas_keys += 1;
        Some(tile)
    }

    fn write(&self, queue: &wgpu::Queue, bounds: Bounds<DevicePixels>, data: &[u8]) {
        queue.write_texture(
            wgpu::TexelCopyTextureInfo {
                texture: &self.texture,
                mip_level: 0,
                origin: wgpu::Origin3d {
                    x: bounds.origin.x.0 as u32,
                    y: bounds.origin.y.0 as u32,
                    z: 0,
                },
                aspect: wgpu::TextureAspect::All,
            },
            data,
            wgpu::TexelCopyBufferLayout {
                offset: 0,
                bytes_per_row: Some(bounds.size.width.0 as u32 * self.bytes_per_pixel() as u32),
                rows_per_image: None,
            },
            wgpu::Extent3d {
                width: bounds.size.width.0 as u32,
                height: bounds.size.height.0 as u32,
                depth_or_array_layers: 1,
            },
        );
    }

    fn bytes_per_pixel(&self) -> u8 {
        match self.format {
            wgpu::TextureFormat::R8Unorm => 1,
            wgpu::TextureFormat::Bgra8Unorm | wgpu::TextureFormat::Rgba8Unorm => 4,
            _ => 4,
        }
    }

    fn decrement_ref_count(&mut self) {
        self.live_atlas_keys -= 1;
    }

    fn is_unreferenced(&self) -> bool {
        self.live_atlas_keys == 0
    }
}

fn needs_swizzle(format: wgpu::TextureFormat) -> bool {
    format == wgpu::TextureFormat::Rgba8Unorm
}

fn swizzle_upload_data<'a>(bytes: &'a [u8], format: wgpu::TextureFormat) -> Cow<'a, [u8]> {
    if !needs_swizzle(format) {
        return Cow::Borrowed(bytes);
    }
    let mut data = bytes.to_vec();
    for pixel in data.chunks_exact_mut(4) {
        pixel.swap(0, 2);
    }
    Cow::Owned(data)
}

#[cfg(all(test, not(target_family = "wasm")))]
mod tests {
    use super::*;
    use gpui::block_on;
    use gpui::{ImageId, RenderImageParams};
    use std::sync::Arc;

    fn test_device_and_queue() -> anyhow::Result<(Arc<wgpu::Device>, Arc<wgpu::Queue>)> {
        block_on(async {
            let instance = wgpu::Instance::new(wgpu::InstanceDescriptor {
                backends: wgpu::Backends::all(),
                flags: wgpu::InstanceFlags::default(),
                backend_options: wgpu::BackendOptions::default(),
                memory_budget_thresholds: wgpu::MemoryBudgetThresholds::default(),
                display: None,
            });
            let adapter = instance
                .request_adapter(&wgpu::RequestAdapterOptions {
                    power_preference: wgpu::PowerPreference::LowPower,
                    compatible_surface: None,
                    force_fallback_adapter: false,
                    apply_limit_buckets: false,
                })
                .await
                .map_err(|error| anyhow::anyhow!("failed to request adapter: {error}"))?;
            let (device, queue) = adapter
                .request_device(&wgpu::DeviceDescriptor {
                    label: Some("wgpu_atlas_test_device"),
                    required_features: wgpu::Features::empty(),
                    required_limits: wgpu::Limits::downlevel_defaults()
                        .using_resolution(adapter.limits())
                        .using_alignment(adapter.limits()),
                    memory_hints: wgpu::MemoryHints::MemoryUsage,
                    trace: wgpu::Trace::Off,
                    experimental_features: wgpu::ExperimentalFeatures::disabled(),
                    default_queue: wgpu::QueueDescriptor::default(),
                })
                .await
                .map_err(|error| anyhow::anyhow!("failed to request device: {error}"))?;
            Ok((Arc::new(device), Arc::new(queue)))
        })
    }

    #[test]
    fn before_frame_skips_uploads_for_removed_texture() -> anyhow::Result<()> {
        let (device, queue) = test_device_and_queue()?;

        let atlas = WgpuAtlas::new(device, queue, wgpu::TextureFormat::Bgra8Unorm);
        let key = AtlasKey::Image(RenderImageParams {
            image_id: ImageId(1),
            frame_index: 0,
        });
        let size = Size {
            width: DevicePixels(1),
            height: DevicePixels(1),
        };
        let mut build = || Ok(Some((size, Cow::Owned(vec![0, 0, 0, 255]))));

        // Regression test: before the fix, this panicked in flush_uploads
        atlas
            .get_or_insert_with(key.clone(), &mut build)?
            .expect("tile should be created");
        atlas.remove(&key);
        atlas.before_frame();
        Ok(())
    }

    #[test]
    fn remove_deallocates_tile_space_for_reuse() -> anyhow::Result<()> {
        let (device, queue) = test_device_and_queue()?;
        let atlas = WgpuAtlas::new(device, queue, wgpu::TextureFormat::Bgra8Unorm);

        let small = Size {
            width: DevicePixels(64),
            height: DevicePixels(64),
        };
        let medium = Size {
            width: DevicePixels(128),
            height: DevicePixels(128),
        };

        let make_key = |image_id: usize| {
            AtlasKey::Image(RenderImageParams {
                image_id: ImageId(image_id),
                frame_index: 0,
            })
        };
        let insert = |key: AtlasKey, size: Size<DevicePixels>| {
            let byte_count = (size.width.0 as usize) * (size.height.0 as usize) * 4;
            atlas
                .get_or_insert_with(key, &mut || {
                    Ok(Some((size, Cow::Owned(vec![0u8; byte_count]))))
                })
                .expect("allocation should succeed")
                .expect("callback returns Some")
        };

        let keeper_key = make_key(1);
        let medium_key_a = make_key(2);
        let medium_key_b = make_key(3);
        let medium_key_c = make_key(4);

        let keeper_tile = insert(keeper_key, small);
        let tile_a = insert(medium_key_a.clone(), medium);
        let tile_b = insert(medium_key_b, medium);
        assert_eq!(keeper_tile.texture_id, tile_a.texture_id);
        assert_eq!(keeper_tile.texture_id, tile_b.texture_id);

        atlas.remove(&medium_key_a);
        let tile_c = insert(medium_key_c, medium);
        assert_eq!(tile_c.texture_id, keeper_tile.texture_id);
        Ok(())
    }

    #[test]
    fn reused_texture_id_has_new_generation() -> anyhow::Result<()> {
        let (device, queue) = test_device_and_queue()?;
        let atlas = WgpuAtlas::new(device, queue, wgpu::TextureFormat::Bgra8Unorm);
        let size = Size {
            width: DevicePixels(700),
            height: DevicePixels(700),
        };
        let make_key = |image_id| {
            AtlasKey::Image(RenderImageParams {
                image_id: ImageId(image_id),
                frame_index: 0,
            })
        };
        let insert = |key: AtlasKey| {
            atlas
                .get_or_insert_with(key, &mut || {
                    Ok(Some((
                        size,
                        Cow::Owned(vec![0; size.width.0 as usize * size.height.0 as usize * 4]),
                    )))
                })
                .expect("allocation should succeed")
                .expect("callback returns Some")
        };

        let first_key = make_key(1);
        let first_tile = insert(first_key.clone());
        let first_generation = atlas
            .get_texture_info(first_tile.texture_id)
            .context("first texture should exist")?
            .generation;
        atlas.remove(&first_key);
        assert!(atlas.get_texture_info(first_tile.texture_id).is_none());

        let second_tile = insert(make_key(2));
        let second_generation = atlas
            .get_texture_info(second_tile.texture_id)
            .context("second texture should exist")?
            .generation;

        assert_eq!(second_tile.texture_id, first_tile.texture_id);
        assert_ne!(second_generation, first_generation);
        Ok(())
    }

    #[test]
    fn swizzle_upload_data_preserves_bgra_uploads() {
        let input = vec![0x10, 0x20, 0x30, 0x40];
        assert_eq!(
            swizzle_upload_data(&input, wgpu::TextureFormat::Bgra8Unorm).as_ref(),
            input.as_slice()
        );
    }

    #[test]
    fn swizzle_upload_data_converts_bgra_to_rgba() {
        let input = vec![0x10, 0x20, 0x30, 0x40, 0xAA, 0xBB, 0xCC, 0xDD];
        assert_eq!(
            swizzle_upload_data(&input, wgpu::TextureFormat::Rgba8Unorm).as_ref(),
            &[0x30, 0x20, 0x10, 0x40, 0xCC, 0xBB, 0xAA, 0xDD]
        );
    }

    #[test]
    fn pages_start_small_and_pictures_get_their_own_texture() {
        let square = |side| Size {
            width: DevicePixels(side),
            height: DevicePixels(side),
        };
        assert_eq!(page_size(square(96), true), FIRST_ATLAS_SIZE);
        assert_eq!(page_size(square(96), false), DEFAULT_ATLAS_SIZE);
        assert_eq!(page_size(square(300), true), DEFAULT_ATLAS_SIZE);
        assert!(!is_dedicated_size(square(128), true));
        assert!(is_dedicated_size(square(129), true));
        assert!(!is_dedicated_size(square(512), false));
    }

    #[test]
    fn oversized_tiles_use_dedicated_exact_size_textures() -> anyhow::Result<()> {
        let (device, queue) = test_device_and_queue()?;
        let atlas = WgpuAtlas::new(device, queue, wgpu::TextureFormat::Bgra8Unorm);

        let wide = Size {
            width: DevicePixels(1400),
            height: DevicePixels(300),
        };
        let small = Size {
            width: DevicePixels(32),
            height: DevicePixels(32),
        };

        let wide_key = AtlasKey::Image(RenderImageParams {
            image_id: ImageId(1),
            frame_index: 0,
        });
        let small_key = AtlasKey::Image(RenderImageParams {
            image_id: ImageId(2),
            frame_index: 0,
        });

        let wide_tile = atlas
            .get_or_insert_with(wide_key.clone(), &mut || {
                Ok(Some((wide, Cow::Owned(vec![0u8; 1400 * 300 * 4]))))
            })?
            .context("wide tile should be allocated")?;
        let small_tile = atlas
            .get_or_insert_with(small_key, &mut || {
                Ok(Some((small, Cow::Owned(vec![0u8; 32 * 32 * 4]))))
            })?
            .context("small tile should be allocated")?;

        assert_ne!(wide_tile.texture_id, small_tile.texture_id);
        {
            let lock = atlas.state.lock();
            let wide_texture = lock
                .backend
                .storage
                .get(wide_tile.texture_id)
                .context("wide texture should exist")?;
            assert_eq!(wide_texture.texture.width(), 1400);
            assert_eq!(wide_texture.texture.height(), 300);
        }

        assert!(!atlas.take_dropped_textures());
        atlas.remove(&wide_key);
        assert!(atlas.get_texture_info(wide_tile.texture_id).is_none());
        assert!(atlas.get_texture_info(small_tile.texture_id).is_some());
        // Diddy patch: kept for the next image of this size.
        assert!(!atlas.take_dropped_textures());
        atlas.clear();
        assert!(atlas.take_dropped_textures());
        assert!(!atlas.take_dropped_textures());
        Ok(())
    }

    #[test]
    fn transient_and_small_keeper_cycles_do_not_fragment_pages() -> anyhow::Result<()> {
        let (device, queue) = test_device_and_queue()?;
        let atlas = WgpuAtlas::new(device, queue, wgpu::TextureFormat::Bgra8Unorm);

        let make_key = |image_id: usize| {
            AtlasKey::Image(RenderImageParams {
                image_id: ImageId(image_id),
                frame_index: 0,
            })
        };
        let insert = |key: AtlasKey, size: Size<DevicePixels>| {
            let byte_count = (size.width.0 as usize) * (size.height.0 as usize) * 4;
            atlas
                .get_or_insert_with(key, &mut || {
                    Ok(Some((size, Cow::Owned(vec![0u8; byte_count]))))
                })
                .expect("allocation should succeed")
                .expect("callback returns Some")
        };

        for (base_id, transient_side) in [(0usize, 1000i32), (100usize, 128i32)] {
            let transient_size = Size {
                width: DevicePixels(transient_side),
                height: DevicePixels(transient_side),
            };
            let keeper_size = Size {
                width: DevicePixels(8),
                height: DevicePixels(8),
            };
            for step in 0..17 {
                let transient_key = make_key(base_id + step * 2);
                let keeper_key = make_key(base_id + step * 2 + 1);
                insert(transient_key.clone(), transient_size);
                insert(keeper_key, keeper_size);
                atlas.remove(&transient_key);
            }
        }

        let live_polychrome_textures = atlas
            .state
            .lock()
            .backend
            .storage
            .polychrome_textures
            .textures
            .iter()
            .filter(|slot| slot.is_some())
            .count();
        assert_eq!(live_polychrome_textures, 1);
        Ok(())
    }

    #[test]
    fn remove_cancels_pending_upload_on_shared_packed_texture() -> anyhow::Result<()> {
        let (device, queue) = test_device_and_queue()?;
        let atlas = WgpuAtlas::new(device, queue, wgpu::TextureFormat::Bgra8Unorm);

        let keeper_key = AtlasKey::Image(RenderImageParams {
            image_id: ImageId(1),
            frame_index: 0,
        });
        let transient_key = AtlasKey::Image(RenderImageParams {
            image_id: ImageId(2),
            frame_index: 0,
        });
        let small = Size {
            width: DevicePixels(32),
            height: DevicePixels(32),
        };

        let keeper_tile = atlas
            .get_or_insert_with(keeper_key, &mut || {
                Ok(Some((small, Cow::Owned(vec![0u8; 32 * 32 * 4]))))
            })?
            .context("keeper tile should be allocated")?;
        let transient_tile = atlas
            .get_or_insert_with(transient_key.clone(), &mut || {
                Ok(Some((small, Cow::Owned(vec![1u8; 32 * 32 * 4]))))
            })?
            .context("transient tile should be allocated")?;
        assert_eq!(keeper_tile.texture_id, transient_tile.texture_id);

        atlas.remove(&transient_key);
        let pending_uploads = &atlas.state.lock().backend.pending_uploads;
        assert_eq!(pending_uploads.len(), 1);
        assert!(pending_uploads.contains_key(&(keeper_tile.texture_id, keeper_tile.tile_id.0)));
        Ok(())
    }

    #[test]
    fn tiny_tile_churn_does_not_overlap_live_tile() -> anyhow::Result<()> {
        let (device, queue) = test_device_and_queue()?;
        let atlas = WgpuAtlas::new(device, queue, wgpu::TextureFormat::Bgra8Unorm);

        let total = 65_535usize;
        let tiny = Size {
            width: DevicePixels(1),
            height: DevicePixels(1),
        };
        let mut tiles = Vec::with_capacity(total);
        for index in 0..total {
            let key = AtlasKey::Image(RenderImageParams {
                image_id: ImageId(index + 1),
                frame_index: 0,
            });
            let tile = atlas
                .get_or_insert_with(key, &mut || {
                    Ok(Some((tiny, Cow::Borrowed(&[0u8, 0, 0, 255]))))
                })?
                .context("tiny tile should be allocated")?;
            tiles.push(tile);
        }

        let keeper_tile = *tiles.last().context("keeper tile should exist")?;
        for index in 0..(total - 1) {
            atlas.remove(&AtlasKey::Image(RenderImageParams {
                image_id: ImageId(index + 1),
                frame_index: 0,
            }));
        }

        let replacement = atlas
            .get_or_insert_with(
                AtlasKey::Image(RenderImageParams {
                    image_id: ImageId(total + 1),
                    frame_index: 0,
                }),
                &mut || Ok(Some((tiny, Cow::Borrowed(&[255u8, 0, 0, 255])))),
            )?
            .context("replacement tile should be allocated")?;

        if replacement.texture_id == keeper_tile.texture_id {
            assert_ne!(replacement.bounds.origin, keeper_tile.bounds.origin);
        }

        let mono_size = Size {
            width: DevicePixels(1),
            height: DevicePixels(8),
        };
        let mono_bytes = [255u8; 8];
        let mut mono_tiles = Vec::with_capacity(total);
        for index in 0..total {
            let key = AtlasKey::Svg(gpui::RenderSvgParams {
                path: gpui::SharedString::from(format!("g{index}")),
                size: mono_size,
            });
            let tile = atlas
                .get_or_insert_with(key, &mut || {
                    Ok(Some((mono_size, Cow::Borrowed(&mono_bytes))))
                })?
                .context("monochrome tile should be allocated")?;
            mono_tiles.push(tile);
        }

        let mono_keeper = *mono_tiles.last().context("mono keeper should exist")?;
        for index in 0..(total - 1) {
            atlas.remove(&AtlasKey::Svg(gpui::RenderSvgParams {
                path: gpui::SharedString::from(format!("g{index}")),
                size: mono_size,
            }));
        }

        let mono_replacement = atlas
            .get_or_insert_with(
                AtlasKey::Svg(gpui::RenderSvgParams {
                    path: gpui::SharedString::from("g_replacement"),
                    size: mono_size,
                }),
                &mut || Ok(Some((mono_size, Cow::Borrowed(&mono_bytes)))),
            )?
            .context("monochrome replacement should be allocated")?;

        if mono_replacement.texture_id == mono_keeper.texture_id {
            assert_ne!(mono_replacement.bounds.origin, mono_keeper.bounds.origin);
        }
        Ok(())
    }

    #[test]
    fn clear_reports_glyphs_invalidated_once() -> anyhow::Result<()> {
        let (device, queue) = test_device_and_queue()?;
        let atlas = WgpuAtlas::new(device, queue, wgpu::TextureFormat::Bgra8Unorm);

        assert!(!atlas.take_glyphs_invalidated());
        atlas.clear();
        assert!(atlas.take_glyphs_invalidated());
        assert!(!atlas.take_glyphs_invalidated());
        Ok(())
    }
}
