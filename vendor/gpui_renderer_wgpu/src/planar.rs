//! Diddy patch: images whose picture is still in the planes the video decoder made (I420). The
//! graphics card converts and scales them, where pixels would have to be made by the processor and
//! copied as four bytes each.

use std::num::NonZeroU64;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Weak};

use gpui::{ImageId, RenderImage};
use parking_lot::Mutex;

/// One plane of 8-bit samples.
#[derive(Clone, Copy)]
pub struct Plane<'a> {
    /// Long enough for all rows; the last one needs no padding.
    pub data: &'a [u8],
    /// From one row to the next, at least as long as a row.
    pub stride: u32,
}

/// A picture in BT.601 limited range, whose colours have half the size, rounded up.
#[derive(Clone, Copy)]
pub struct Planes<'a> {
    pub width: u32,
    pub height: u32,
    pub y: Plane<'a>,
    pub u: Plane<'a>,
    pub v: Plane<'a>,
}

/// What [`show_planes`] shows.
pub trait PlanarPicture: Send + Sync {
    fn planes(&self) -> Option<Planes<'_>>;
    /// The picture converted by the processor in this size, for when the graphics card does not.
    fn bgra(&self, width: u32, height: u32) -> Option<Vec<u8>>;
}

/// Where the planes are in their texture: the brightness, and below it the colours side by side.
struct Packing {
    size: (u32, u32),
    colours: (u32, u32),
}

impl Packing {
    fn new(width: u32, height: u32) -> Self {
        let colours = (width.div_ceil(2), height.div_ceil(2));
        Self {
            // An odd width has one column less than its colours.
            size: (colours.0 * 2, height + colours.1),
            colours,
        }
    }
}

impl Planes<'_> {
    /// The size of the texture that [`PlanarPainter::paint`] needs.
    pub fn texture_size(&self) -> (u32, u32) {
        Packing::new(self.width, self.height).size
    }
}

struct Shown {
    id: ImageId,
    /// The picture is let go of after its image.
    image: Weak<RenderImage>,
    picture: Arc<dyn PlanarPicture>,
    size: (u32, u32),
}

static SHOWN: Mutex<Vec<Shown>> = Mutex::new(Vec::new());
static CONVERTS: AtomicBool = AtomicBool::new(false);

/// Whether the graphics card converts planes. Where it does not, [`show_planes`] has the processor
/// do it on the thread that draws: better hand over pixels then.
pub fn converts_planes() -> bool {
    CONVERTS.load(Ordering::Relaxed)
}

pub(crate) fn set_converts_planes(converts: bool) {
    CONVERTS.store(converts, Ordering::Relaxed);
}

/// Whether a graphics card with this type, whose images can be used like this, is to convert planes.
/// A software one would only do the processor's work in a slower way.
pub fn can_convert_planes(device: wgpu::DeviceType, usages: wgpu::TextureUsages) -> bool {
    device != wgpu::DeviceType::Cpu && usages.contains(wgpu::TextureUsages::RENDER_ATTACHMENT)
}

/// Draws `picture` in `width` by `height` for `image`. The image's own pixels are never shown; its
/// size only says the proportions. The picture is read when the image is first drawn, and again if
/// its texture was lost; it is dropped soon after the image.
pub fn show_planes(
    image: &Arc<RenderImage>,
    picture: Arc<dyn PlanarPicture>,
    width: u32,
    height: u32,
) {
    let mut shown = SHOWN.lock();
    shown.retain(|shown| shown.image.strong_count() > 0);
    shown.push(Shown {
        id: image.id,
        image: Arc::downgrade(image),
        picture,
        size: (width, height),
    });
}

/// Lets go of the pictures whose images are gone.
pub(crate) fn forget_dropped() {
    SHOWN
        .lock()
        .retain(|shown| shown.image.strong_count() > 0);
}

/// The picture of `image`, if it has one, and the size to draw it in.
pub(crate) fn picture_of(image: ImageId) -> Option<(Arc<dyn PlanarPicture>, (u32, u32))> {
    let shown = SHOWN.lock();
    let shown = shown.iter().find(|shown| shown.id == image)?;
    Some((Arc::clone(&shown.picture), shown.size))
}

/// Converts planes to a texture that can be drawn to.
pub struct PlanarPainter {
    pipeline: wgpu::RenderPipeline,
    bindings: wgpu::BindGroupLayout,
}

impl PlanarPainter {
    /// For targets of this format.
    pub fn new(device: &wgpu::Device, format: wgpu::TextureFormat) -> Self {
        let module = device.create_shader_module(wgpu::ShaderModuleDescriptor {
            label: Some("planar"),
            source: wgpu::ShaderSource::Wgsl(include_str!("planar.wgsl").into()),
        });
        let bindings = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
            label: Some("planar_bindings"),
            entries: &[
                wgpu::BindGroupLayoutEntry {
                    binding: 0,
                    visibility: wgpu::ShaderStages::FRAGMENT,
                    ty: wgpu::BindingType::Buffer {
                        ty: wgpu::BufferBindingType::Uniform,
                        has_dynamic_offset: false,
                        min_binding_size: NonZeroU64::new(std::mem::size_of::<[u32; 4]>() as u64),
                    },
                    count: None,
                },
                wgpu::BindGroupLayoutEntry {
                    binding: 1,
                    visibility: wgpu::ShaderStages::FRAGMENT,
                    ty: wgpu::BindingType::Texture {
                        sample_type: wgpu::TextureSampleType::Float { filterable: false },
                        view_dimension: wgpu::TextureViewDimension::D2,
                        multisampled: false,
                    },
                    count: None,
                },
            ],
        });
        let layout = device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
            label: Some("planar_layout"),
            bind_group_layouts: &[Some(&bindings)],
            immediate_size: 0,
        });
        let pipeline = device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
            label: Some("planar"),
            layout: Some(&layout),
            vertex: wgpu::VertexState {
                module: &module,
                entry_point: Some("vs_planar"),
                buffers: &[],
                compilation_options: wgpu::PipelineCompilationOptions::default(),
            },
            fragment: Some(wgpu::FragmentState {
                module: &module,
                entry_point: Some("fs_planar"),
                targets: &[Some(wgpu::ColorTargetState {
                    format,
                    blend: None,
                    write_mask: wgpu::ColorWrites::ALL,
                })],
                compilation_options: wgpu::PipelineCompilationOptions::default(),
            }),
            primitive: wgpu::PrimitiveState::default(),
            depth_stencil: None,
            multisample: wgpu::MultisampleState::default(),
            multiview_mask: None,
            cache: None,
        });
        Self { pipeline, bindings }
    }

    /// A texture for planes, of [`Planes::texture_size`].
    pub fn texture(device: &wgpu::Device, (width, height): (u32, u32)) -> wgpu::Texture {
        device.create_texture(&wgpu::TextureDescriptor {
            label: Some("planes"),
            size: wgpu::Extent3d {
                width,
                height,
                depth_or_array_layers: 1,
            },
            mip_level_count: 1,
            sample_count: 1,
            dimension: wgpu::TextureDimension::D2,
            format: wgpu::TextureFormat::R8Unorm,
            usage: wgpu::TextureUsages::TEXTURE_BINDING | wgpu::TextureUsages::COPY_DST,
            view_formats: &[],
            texture_binding_view_dimension: None,
        })
    }

    /// Fills the whole `target`, which has `size`, by way of `texture`. The planes are copied and
    /// the work is submitted before this returns, so both can be used for the next picture.
    pub fn paint(
        &self,
        device: &wgpu::Device,
        queue: &wgpu::Queue,
        planes: &Planes<'_>,
        texture: &wgpu::Texture,
        target: &wgpu::TextureView,
        size: (u32, u32),
    ) {
        let packing = Packing::new(planes.width, planes.height);
        let (across, down) = packing.colours;
        write(
            queue,
            texture,
            planes.y,
            (0, 0),
            (planes.width, planes.height),
        );
        write(queue, texture, planes.u, (0, planes.height), (across, down));
        write(
            queue,
            texture,
            planes.v,
            (across, planes.height),
            (across, down),
        );

        let sizes = [planes.width, planes.height, size.0, size.1];
        let buffer = device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("planar_sizes"),
            size: std::mem::size_of_val(&sizes) as u64,
            usage: wgpu::BufferUsages::UNIFORM | wgpu::BufferUsages::COPY_DST,
            mapped_at_creation: false,
        });
        queue.write_buffer(&buffer, 0, bytemuck::cast_slice(&sizes));
        let view = texture.create_view(&wgpu::TextureViewDescriptor::default());
        let bindings = device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: Some("planar_bindings"),
            layout: &self.bindings,
            entries: &[
                wgpu::BindGroupEntry {
                    binding: 0,
                    resource: buffer.as_entire_binding(),
                },
                wgpu::BindGroupEntry {
                    binding: 1,
                    resource: wgpu::BindingResource::TextureView(&view),
                },
            ],
        });

        let mut encoder = device.create_command_encoder(&wgpu::CommandEncoderDescriptor {
            label: Some("planar"),
        });
        {
            let mut pass = encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
                label: Some("planar"),
                color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                    view: target,
                    resolve_target: None,
                    ops: wgpu::Operations {
                        load: wgpu::LoadOp::Clear(wgpu::Color::BLACK),
                        store: wgpu::StoreOp::Store,
                    },
                    depth_slice: None,
                })],
                ..Default::default()
            });
            pass.set_pipeline(&self.pipeline);
            pass.set_bind_group(0, &bindings, &[]);
            pass.draw(0..3, 0..1);
        }
        queue.submit(Some(encoder.finish()));
    }
}

fn write(
    queue: &wgpu::Queue,
    texture: &wgpu::Texture,
    plane: Plane<'_>,
    (x, y): (u32, u32),
    (width, height): (u32, u32),
) {
    queue.write_texture(
        wgpu::TexelCopyTextureInfo {
            texture,
            mip_level: 0,
            origin: wgpu::Origin3d { x, y, z: 0 },
            aspect: wgpu::TextureAspect::All,
        },
        plane.data,
        wgpu::TexelCopyBufferLayout {
            offset: 0,
            bytes_per_row: Some(plane.stride),
            rows_per_image: None,
        },
        wgpu::Extent3d {
            width,
            height,
            depth_or_array_layers: 1,
        },
    );
}
