//! Videos that the graphics card converts on Linux look like those the processor converts: what
//! `vendor/gpui_renderer_wgpu` adds to GPUI's renderer. That crate is not part of the workspace, so
//! its own tests do not run.
#![cfg(target_os = "linux")]

use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};

use diddy_core::{I420, i420_to_bgra};
use gpui::{AtlasKey, PlatformAtlas as _, RenderImage, RenderImageParams};
use gpui_renderer_wgpu::wgpu::{self, DeviceType, TextureUsages};
use gpui_renderer_wgpu::{
    PlanarPainter, PlanarPicture, Plane, Planes, WgpuAtlas, can_convert_planes, converts_planes,
    show_planes,
};

/// Rows are longer than the picture, and what is in between is never shown.
const PADDING: u32 = 7;

struct Picture {
    width: u32,
    height: u32,
    y: Vec<u8>,
    u: Vec<u8>,
    v: Vec<u8>,
    /// How often the processor converted it.
    converted: AtomicUsize,
}

impl Picture {
    /// Sharp edges in the brightness, and colours that change slowly in both directions.
    fn new(width: u32, height: u32) -> Self {
        let plane = |width: u32, height: u32, sample: &dyn Fn(u32, u32) -> u32| {
            let mut data = Vec::new();
            for y in 0..height {
                data.extend((0..width).map(|x| sample(x, y) as u8));
                data.extend([255; PADDING as usize]);
            }
            // The last row needs none.
            data.truncate(data.len() - PADDING as usize);
            data
        };
        let (across, down) = (width.div_ceil(2), height.div_ceil(2));
        Self {
            width,
            height,
            y: plane(width, height, &|x, y| {
                if (x / 3 + y / 5).is_multiple_of(2) {
                    60
                } else {
                    190
                }
            }),
            u: plane(across, down, &|x, _| 80 + 90 * x / across),
            v: plane(across, down, &|_, y| 170 - 90 * y / down),
            converted: AtomicUsize::new(0),
        }
    }

    fn by_the_processor(&self, size: (u32, u32)) -> Vec<u8> {
        let (stride_y, stride) = (self.width + PADDING, self.width.div_ceil(2) + PADDING);
        let image = I420 {
            width: self.width,
            height: self.height,
            y: &self.y,
            u: &self.u,
            v: &self.v,
            stride_y,
            stride_u: stride,
            stride_v: stride,
        };
        i420_to_bgra(&image, size).expect("whole").bgra
    }
}

impl PlanarPicture for Picture {
    fn planes(&self) -> Option<Planes<'_>> {
        let stride = self.width.div_ceil(2) + PADDING;
        let plane = |data, stride| Plane { data, stride };
        Some(Planes {
            width: self.width,
            height: self.height,
            y: plane(&self.y, self.width + PADDING),
            u: plane(&self.u, stride),
            v: plane(&self.v, stride),
        })
    }

    fn bgra(&self, width: u32, height: u32) -> Option<Vec<u8>> {
        self.converted.fetch_add(1, Ordering::Relaxed);
        Some(self.by_the_processor((width, height)))
    }
}

/// Any graphics card, also one in software. `None` on a machine without, which CI must not be.
fn graphics_card() -> Option<(Arc<wgpu::Device>, Arc<wgpu::Queue>)> {
    let instance = gpui_renderer_wgpu::WgpuContext::instance(
        wgpu::Backends::VULKAN | wgpu::Backends::GL,
        None,
    );
    let found = gpui::block_on(async {
        let adapter = instance
            .request_adapter(&wgpu::RequestAdapterOptions::default())
            .await
            .map_err(|error| error.to_string())?;
        println!("drawn by {:?}", adapter.get_info());
        let limits = wgpu::Limits::downlevel_webgl2_defaults().using_resolution(adapter.limits());
        adapter
            .request_device(&wgpu::DeviceDescriptor {
                required_limits: limits,
                ..Default::default()
            })
            .await
            .map_err(|error| error.to_string())
    });
    match found {
        // An error that nobody expects panics.
        Ok((device, queue)) => Some((Arc::new(device), Arc::new(queue))),
        Err(error) => {
            assert!(std::env::var_os("CI").is_none(), "no graphics: {error}");
            println!("skipped, no graphics: {error}");
            None
        }
    }
}

/// `picture` in `size` as the graphics card converts it, in BGRA.
fn by_the_graphics_card(
    device: &wgpu::Device,
    queue: &wgpu::Queue,
    picture: &Picture,
    (width, height): (u32, u32),
) -> Vec<u8> {
    let format = wgpu::TextureFormat::Rgba8Unorm;
    let extent = wgpu::Extent3d {
        width,
        height,
        depth_or_array_layers: 1,
    };
    let target = device.create_texture(&wgpu::TextureDescriptor {
        label: None,
        size: extent,
        mip_level_count: 1,
        sample_count: 1,
        dimension: wgpu::TextureDimension::D2,
        format,
        usage: TextureUsages::RENDER_ATTACHMENT | TextureUsages::COPY_SRC,
        view_formats: &[],
        texture_binding_view_dimension: None,
    });
    let planes = picture.planes().expect("planes");
    PlanarPainter::new(device, format).paint(
        device,
        queue,
        &planes,
        &PlanarPainter::texture(device, planes.texture_size()),
        &target.create_view(&wgpu::TextureViewDescriptor::default()),
        (width, height),
    );

    let row = (width * 4).next_multiple_of(wgpu::COPY_BYTES_PER_ROW_ALIGNMENT);
    let pixels = device.create_buffer(&wgpu::BufferDescriptor {
        label: None,
        size: u64::from(row * height),
        usage: wgpu::BufferUsages::COPY_DST | wgpu::BufferUsages::MAP_READ,
        mapped_at_creation: false,
    });
    let mut encoder = device.create_command_encoder(&wgpu::CommandEncoderDescriptor::default());
    encoder.copy_texture_to_buffer(
        target.as_image_copy(),
        wgpu::TexelCopyBufferInfo {
            buffer: &pixels,
            layout: wgpu::TexelCopyBufferLayout {
                offset: 0,
                bytes_per_row: Some(row),
                rows_per_image: None,
            },
        },
        extent,
    );
    queue.submit(Some(encoder.finish()));
    pixels
        .slice(..)
        .map_async(wgpu::MapMode::Read, |mapped| mapped.expect("mapped"));
    device
        .poll(wgpu::PollType::wait_indefinitely())
        .expect("drawn");
    let mapped = pixels.slice(..).get_mapped_range().expect("mapped");
    let mut bgra = Vec::new();
    for row in mapped.chunks_exact(row as usize) {
        for pixel in row[..width as usize * 4].as_chunks::<4>().0 {
            bgra.extend([pixel[2], pixel[1], pixel[0], pixel[3]]);
        }
    }
    bgra
}

#[test]
fn the_graphics_card_and_the_processor_make_the_same_picture() {
    let Some((device, queue)) = graphics_card() else {
        return;
    };
    for (whole, size) in [
        // As it is, somewhat and much smaller, with odd sides and out of proportion.
        ((256, 144), (256, 144)),
        ((256, 144), (200, 112)),
        ((256, 144), (77, 43)),
        ((255, 143), (255, 143)),
        ((255, 143), (131, 74)),
        ((320, 200), (40, 90)),
    ] {
        let picture = Picture::new(whole.0, whole.1);
        let expected = picture.by_the_processor(size);
        let drawn = by_the_graphics_card(&device, &queue, &picture, size);
        assert_eq!(drawn.len(), expected.len());
        let pairs = drawn.iter().zip(&expected).enumerate();
        let (off, at) = pairs
            .map(|(at, (a, b))| (a.abs_diff(*b), at / 4))
            .max()
            .expect("pixels");
        // Each rounds in its own way, and the processor does not blend the colours of a whole one.
        let place = (at as u32 % size.0, at as u32 / size.0);
        assert!(
            off <= 6,
            "{whole:?} in {size:?} is off by {off} at {place:?}"
        );
    }
}

#[test]
fn an_image_shows_its_planes_and_lets_go_of_them() {
    assert!(!converts_planes(), "no window yet");
    let Some((device, queue)) = graphics_card() else {
        return;
    };
    let atlas = WgpuAtlas::new(device, queue, wgpu::TextureFormat::Rgba8Unorm);
    atlas.convert_planes(true);
    assert!(converts_planes());

    let picture = Arc::new(Picture::new(256, 144));
    let converted = || picture.converted.load(Ordering::Relaxed);
    let image = Arc::new(RenderImage::new(Vec::new()));
    let key = AtlasKey::Image(RenderImageParams {
        image_id: image.id,
        frame_index: 0,
    });
    let draw = || {
        let tile = atlas
            .get_or_insert_with(key.clone(), &mut || {
                panic!("its own pixels are never shown")
            })
            .expect("drawn")
            .expect("a tile");
        (tile.bounds.size.width.0, tile.bounds.size.height.0)
    };
    show_planes(&image, picture.clone(), 200, 112);
    for _ in 0..3 {
        assert_eq!(draw(), (200, 112));
        // Its texture may go and come back, also as a spare one.
        atlas.remove(&key);
    }
    assert!(converts_planes(), "it worked");
    assert_eq!(converted(), 0);

    // Too small for a texture of its own, which the other images on the page would suffer from.
    let small = Arc::new(RenderImage::new(Vec::new()));
    show_planes(&small, picture.clone(), 64, 36);
    let small_key = AtlasKey::Image(RenderImageParams {
        image_id: small.id,
        frame_index: 0,
    });
    let tile =
        atlas.get_or_insert_with(small_key, &mut || panic!("its own pixels are never shown"));
    assert!(tile.expect("drawn").is_some());
    assert_eq!(converted(), 1);

    // Without the graphics card the same image is still there.
    atlas.convert_planes(false);
    assert!(!converts_planes());
    assert_eq!(draw(), (200, 112));
    assert_eq!(converted(), 2);

    assert_eq!(Arc::strong_count(&picture), 3);
    drop((image, small));
    let next = Arc::new(RenderImage::new(Vec::new()));
    show_planes(&next, Arc::new(Picture::new(4, 4)), 4, 4);
    assert_eq!(Arc::strong_count(&picture), 1, "gone with its images");
}

#[test]
fn a_software_renderer_leaves_it_to_the_processor() {
    let drawable = TextureUsages::TEXTURE_BINDING | TextureUsages::RENDER_ATTACHMENT;
    for card in [
        DeviceType::DiscreteGpu,
        DeviceType::IntegratedGpu,
        DeviceType::VirtualGpu,
        DeviceType::Other,
    ] {
        assert!(can_convert_planes(card, drawable));
        assert!(!can_convert_planes(card, TextureUsages::TEXTURE_BINDING));
    }
    assert!(!can_convert_planes(DeviceType::Cpu, drawable));
}
