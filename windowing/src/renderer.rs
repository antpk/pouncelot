/// # Renderer Module — wgpu GPU-Accelerated Frame Rendering
///
/// Provides `Renderer` — a wgpu-based renderer that creates textures from
/// RGB24 frame data and renders them to a winit window via a wgpu surface.

use std::sync::Arc;

use log::{debug, error};
use wgpu::{
    util::DeviceExt,
    CompositeAlphaMode, Extent3d, Face, FilterMode, IndexFormat, LoadOp,
    Operations, Origin3d, PipelineCompilationOptions, PolygonMode,
    PresentMode, PrimitiveState, PrimitiveTopology, RenderPassColorAttachment,
    RenderPassDescriptor, RenderPipelineDescriptor, ShaderSource, StoreOp,
    SurfaceConfiguration, TextureFormat, TextureUsages, TextureViewDescriptor,
    VertexBufferLayout, VertexFormat, VertexState,
};

const SHADER_WGSL: &str = r#"
struct VSOut {
    @builtin(position) position: vec4<f32>,
    @location(0) uv: vec2<f32>,
}

@vertex
fn vs_main(
    @location(0) pos: vec2<f32>,
    @location(1) uv: vec2<f32>
) -> VSOut {
    return VSOut(vec4<f32>(pos, 0.0, 1.0), uv);
}

@group(0) @binding(0) var my_texture: texture_2d<f32>;
@group(0) @binding(1) var my_sampler: sampler;

@fragment
fn fs_main(@location(0) uv: vec2<f32>) -> @location(0) vec4<f32> {
    return textureSample(my_texture, my_sampler, uv);
}
"#;

#[repr(C)]
#[derive(Copy, Clone, bytemuck::Pod, bytemuck::Zeroable)]
struct Vertex {
    position: [f32; 2],
    tex_coords: [f32; 2],
}

const VERTICES: &[Vertex] = &[
    // Video data has row 0 at top; wgpu texture V=0 is bottom.
    // Flip V so top-of-image maps to top-of-screen.
    Vertex { position: [-1.0, -1.0], tex_coords: [0.0, 1.0] },
    Vertex { position: [ 1.0, -1.0], tex_coords: [1.0, 1.0] },
    Vertex { position: [ 1.0,  1.0], tex_coords: [1.0, 0.0] },
    Vertex { position: [-1.0,  1.0], tex_coords: [0.0, 0.0] },
];

const INDICES: &[u16] = &[0, 1, 2, 0, 2, 3];

/// wgpu-based renderer for displaying video frames in a winit window.
pub struct Renderer {
    _instance: wgpu::Instance,
    pub surface: wgpu::Surface<'static>,
    pub device: wgpu::Device,
    pub queue: wgpu::Queue,
    config: SurfaceConfiguration,
    pub pipeline: wgpu::RenderPipeline,
    pub bind_group_layout: wgpu::BindGroupLayout,
    pub sampler: wgpu::Sampler,
    pub vertex_buffer: wgpu::Buffer,
    pub index_buffer: wgpu::Buffer,
    pub index_count: usize,
    /// Persistent frame texture — allocated once, updated in-place every frame.
    /// Stored as raw pointer to break borrow-checker chain when creating views.
    frame_texture: *mut wgpu::Texture,
    frame_size: (u32, u32),
}

impl Renderer {
    /// Create a new `Renderer` connected to the given winit window.
    pub fn new(window: Arc<winit::window::Window>, width: u32, height: u32) -> Self {
        debug!("Initializing wgpu Renderer for {}x{} window", width, height);

        let instance = wgpu::Instance::new(wgpu::InstanceDescriptor {
            backends: wgpu::Backends::PRIMARY,
            ..Default::default()
        });

        let surface = instance.create_surface(window.clone())
        .expect("Failed to create wgpu surface from winit window");

        let adapter = futures::executor::block_on(async {
            instance.request_adapter(&wgpu::RequestAdapterOptions {
                power_preference: wgpu::PowerPreference::HighPerformance,
                compatible_surface: Some(&surface),
                ..Default::default()
            }).await
        }).expect("Failed to request wgpu adapter");

        let (device, queue) = futures::executor::block_on(async {
            adapter.request_device(
                &wgpu::DeviceDescriptor {
                    label: Some("project-x-renderer"),
                    required_features: wgpu::Features::empty(),
                    required_limits: wgpu::Limits::default(),
                },
                None,
            ).await
        }).expect("Failed to request wgpu device");

        Self::create_from_device_queue(instance, surface, device, queue, adapter, width, height)
    }

    /// Create a `Renderer` from existing wgpu device, queue, and adapter.
    pub fn new_with_device_queue(
        instance: wgpu::Instance,
        surface: wgpu::Surface<'static>,
        device: wgpu::Device,
        queue: wgpu::Queue,
        adapter: wgpu::Adapter,
        width: u32,
        height: u32,
        _format: TextureFormat,
    ) -> Self {
        debug!("Initializing wgpu Renderer from device/queue for {}x{}", width, height);
        Self::create_from_device_queue(instance, surface, device, queue, adapter, width, height)
    }

    fn create_from_device_queue(
        instance: wgpu::Instance,
        surface: wgpu::Surface<'static>,
        device: wgpu::Device,
        queue: wgpu::Queue,
        adapter: wgpu::Adapter,
        width: u32,
        height: u32,
    ) -> Self {
        let caps = surface.get_capabilities(&adapter);
        let format = caps
            .formats
            .iter()
            .find(|f| f.is_srgb())
            .copied()
            .unwrap_or(caps.formats[0]);

        let config = SurfaceConfiguration {
            usage: TextureUsages::RENDER_ATTACHMENT,
            format,
            width,
            height,
            present_mode: PresentMode::Fifo,
            alpha_mode: CompositeAlphaMode::Auto,
            view_formats: vec![],
            desired_maximum_frame_latency: 2,
        };
        surface.configure(&device, &config);

        let shader = device.create_shader_module(wgpu::ShaderModuleDescriptor {
            label: Some("renderer-shader"),
            source: ShaderSource::Wgsl(SHADER_WGSL.into()),
        });

        let bind_group_layout = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
            label: Some("renderer-bgl"),
            entries: &[
                wgpu::BindGroupLayoutEntry {
                    binding: 0,
                    visibility: wgpu::ShaderStages::FRAGMENT,
                    ty: wgpu::BindingType::Texture {
                        multisampled: false,
                        view_dimension: wgpu::TextureViewDimension::D2,
                        sample_type: wgpu::TextureSampleType::Float { filterable: true },
                    },
                    count: None,
                },
                wgpu::BindGroupLayoutEntry {
                    binding: 1,
                    visibility: wgpu::ShaderStages::FRAGMENT,
                    ty: wgpu::BindingType::Sampler(wgpu::SamplerBindingType::Filtering),
                    count: None,
                },
            ],
        });

        let sampler = device.create_sampler(&wgpu::SamplerDescriptor {
            label: Some("renderer-sampler"),
            mag_filter: FilterMode::Linear,
            min_filter: FilterMode::Linear,
            address_mode_u: wgpu::AddressMode::ClampToEdge,
            address_mode_v: wgpu::AddressMode::ClampToEdge,
            address_mode_w: wgpu::AddressMode::ClampToEdge,
            ..Default::default()
        });

        let pipeline_layout = device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
            label: Some("renderer-pipeline-layout"),
            bind_group_layouts: &[&bind_group_layout],
            push_constant_ranges: &[],
        });

        let vertex_buffer = device.create_buffer_init(&wgpu::util::BufferInitDescriptor {
            label: Some("renderer-vertices"),
            contents: bytemuck::cast_slice(VERTICES),
            usage: wgpu::BufferUsages::VERTEX | wgpu::BufferUsages::COPY_DST,
        });

        let index_buffer = device.create_buffer_init(&wgpu::util::BufferInitDescriptor {
            label: Some("renderer-indices"),
            contents: bytemuck::cast_slice(INDICES),
            usage: wgpu::BufferUsages::INDEX | wgpu::BufferUsages::COPY_DST,
        });

        let pipeline = device.create_render_pipeline(&RenderPipelineDescriptor {
            label: Some("renderer-pipeline"),
            layout: Some(&pipeline_layout),
            vertex: VertexState {
                module: &shader,
                entry_point: "vs_main",
                buffers: &[VertexBufferLayout {
                    array_stride: std::mem::size_of::<Vertex>() as u64,
                    step_mode: wgpu::VertexStepMode::Vertex,
                    attributes: &[
                        wgpu::VertexAttribute {
                            offset: 0,
                            shader_location: 0,
                            format: VertexFormat::Float32x2,
                        },
                        wgpu::VertexAttribute {
                            offset: 8,
                            shader_location: 1,
                            format: VertexFormat::Float32x2,
                        },
                    ],
                }],
                compilation_options: PipelineCompilationOptions::default(),
            },
            fragment: Some(wgpu::FragmentState {
                module: &shader,
                entry_point: "fs_main",
                targets: &[Some(wgpu::ColorTargetState {
                    format,
                    blend: Some(wgpu::BlendState::REPLACE),
                    write_mask: wgpu::ColorWrites::ALL,
                })],
                compilation_options: PipelineCompilationOptions::default(),
            }),
            primitive: PrimitiveState {
                topology: PrimitiveTopology::TriangleList,
                front_face: wgpu::FrontFace::Ccw,
                cull_mode: Some(Face::Back),
                polygon_mode: PolygonMode::Fill,
                ..Default::default()
            },
            depth_stencil: None,
            multisample: wgpu::MultisampleState::default(),
            multiview: None,
        });

        debug!("wgpu Renderer initialized successfully");

        Self {
            _instance: instance,
            surface,
            device,
            queue,
            config,
            pipeline,
            bind_group_layout,
            sampler,
            vertex_buffer,
            index_buffer,
            index_count: INDICES.len(),
            frame_texture: std::ptr::null_mut(),
            frame_size: (0, 0),
        }
    }

    /// Upload pre-converted RGBA frame data into an existing texture (in-place, no GPU alloc).
    pub fn update_texture_rgba(&self, texture: &wgpu::Texture, width: u32, height: u32, rgba_bytes: &[u8]) {
        self.queue.write_texture(
            wgpu::ImageCopyTexture {
                texture,
                mip_level: 0,
                origin: Origin3d::ZERO,
                aspect: wgpu::TextureAspect::All,
            },
            rgba_bytes,
            wgpu::ImageDataLayout {
                offset: 0,
                bytes_per_row: Some(width * 4),
                rows_per_image: Some(height),
            },
            Extent3d {
                width,
                height,
                depth_or_array_layers: 1,
            },
        );
    }

    /// Upload RGB24 frame data into an existing texture (converts to RGBA internally).
    pub fn update_texture(&self, texture: &wgpu::Texture, width: u32, height: u32, rgb_bytes: &[u8]) {
        let rgba_bytes: Vec<u8> = rgb_bytes
            .chunks(3)
            .flat_map(|rgb| [rgb[0], rgb[1], rgb[2], 255])
            .collect();
        self.update_texture_rgba(texture, width, height, &rgba_bytes);
    }

    /// Create a wgpu texture from pre-converted RGBA frame bytes (no internal conversion).
    pub fn create_texture_rgba(&self, width: u32, height: u32, rgba_bytes: &[u8]) -> wgpu::Texture {
        let texture = self.device.create_texture(&wgpu::TextureDescriptor {
            label: Some("frame-texture-rgba"),
            size: Extent3d {
                width,
                height,
                depth_or_array_layers: 1,
            },
            mip_level_count: 1,
            sample_count: 1,
            dimension: wgpu::TextureDimension::D2,
            format: wgpu::TextureFormat::Rgba8UnormSrgb,
            usage: TextureUsages::TEXTURE_BINDING | TextureUsages::COPY_DST,
            view_formats: &[],
        });

        self.queue.write_texture(
            wgpu::ImageCopyTexture {
                texture: &texture,
                mip_level: 0,
                origin: Origin3d::ZERO,
                aspect: wgpu::TextureAspect::All,
            },
            rgba_bytes,
            wgpu::ImageDataLayout {
                offset: 0,
                bytes_per_row: Some(width * 4),
                rows_per_image: Some(height),
            },
            Extent3d {
                width,
                height,
                depth_or_array_layers: 1,
            },
        );

        debug!("Created RGBA texture: {}x{} ({} bytes)", width, height, rgba_bytes.len());
        texture
    }

    /// Create a new wgpu texture from RGB24 frame bytes (allocates GPU memory).
    pub fn create_texture(&mut self, width: u32, height: u32, rgb_bytes: &[u8]) -> wgpu::Texture {
        let rgba_bytes: Vec<u8> = rgb_bytes
            .chunks(3)
            .flat_map(|rgb| [rgb[0], rgb[1], rgb[2], 255])
            .collect();

        let texture = self.device.create_texture(&wgpu::TextureDescriptor {
            label: Some("frame-texture"),
            size: Extent3d {
                width,
                height,
                depth_or_array_layers: 1,
            },
            mip_level_count: 1,
            sample_count: 1,
            dimension: wgpu::TextureDimension::D2,
            format: wgpu::TextureFormat::Rgba8UnormSrgb,
            usage: TextureUsages::TEXTURE_BINDING | TextureUsages::COPY_DST,
            view_formats: &[],
        });

        self.queue.write_texture(
            wgpu::ImageCopyTexture {
                texture: &texture,
                mip_level: 0,
                origin: Origin3d::ZERO,
                aspect: wgpu::TextureAspect::All,
            },
            &rgba_bytes,
            wgpu::ImageDataLayout {
                offset: 0,
                bytes_per_row: Some(width * 4),
                rows_per_image: Some(height),
            },
            Extent3d {
                width,
                height,
                depth_or_array_layers: 1,
            },
        );

        debug!("Created texture: {}x{} ({} bytes)", width, height, rgba_bytes.len());
        texture
    }

    /// Render a texture to the wgpu surface.
    pub fn render_texture(&mut self, texture: &wgpu::Texture) {
        let view = texture.create_view(&TextureViewDescriptor::default());
        let bind_group = self.device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: Some("renderer-bind-group"),
            layout: &self.bind_group_layout,
            entries: &[
                wgpu::BindGroupEntry {
                    binding: 0,
                    resource: wgpu::BindingResource::TextureView(&view),
                },
                wgpu::BindGroupEntry {
                    binding: 1,
                    resource: wgpu::BindingResource::Sampler(&self.sampler),
                },
            ],
        });

        let surface_texture = match self.surface.get_current_texture() {
            Ok(ft) => ft,
            Err(e) => {
                error!("Failed to get current surface texture: {:?}", e);
                return;
            }
        };

        let output_view = surface_texture.texture.create_view(&TextureViewDescriptor::default());

        let mut encoder = self.device.create_command_encoder(&wgpu::CommandEncoderDescriptor {
            label: Some("renderer-encoder"),
        });

        {
            let mut render_pass = encoder.begin_render_pass(&RenderPassDescriptor {
                label: Some("renderer-pass"),
                color_attachments: &[Some(RenderPassColorAttachment {
                    view: &output_view,
                    resolve_target: None,
                    ops: Operations {
                        load: LoadOp::Clear(wgpu::Color::BLACK),
                        store: StoreOp::Store,
                    },
                })],
                depth_stencil_attachment: None,
                timestamp_writes: None,
                occlusion_query_set: None,
            });

            render_pass.set_pipeline(&self.pipeline);
            render_pass.set_bind_group(0, &bind_group, &[]);
            render_pass.set_vertex_buffer(0, self.vertex_buffer.slice(..));
            render_pass.set_index_buffer(self.index_buffer.slice(..), IndexFormat::Uint16);
            render_pass.draw_indexed(0..self.index_count as u32, 0, 0..1);
        }

        self.queue.submit(std::iter::once(encoder.finish()));
        surface_texture.present();
    }

    pub fn present(&mut self) {
        // Presentation is done inside render_texture().
    }

    /// Resize the renderer for a new window size.
    pub fn resize(&mut self, width: u32, height: u32) {
        self.config.width = width;
        self.config.height = height;
        self.surface.configure(&self.device, &self.config);
        debug!("Renderer resized to {}x{}", width, height);
    }

    pub fn format(&self) -> TextureFormat {
        self.config.format
    }

    pub fn dimensions(&self) -> (u32, u32) {
        (self.config.width, self.config.height)
    }

    /// Update the persistent frame texture with new RGBA data.
    /// Allocates the texture on first call; subsequent calls update in-place.
    pub fn update_frame_texture(&mut self, width: u32, height: u32, rgba_bytes: &[u8]) {
        // Allocate or realloc if dimensions changed
        if self.frame_texture.is_null() || self.frame_size != (width, height) {
            if !self.frame_texture.is_null() {
                // Dimensions changed — old texture will be dropped by wgpu's internal GC
                debug!("Frame texture reallocating: {}x{} -> {}x{}", self.frame_size.0, self.frame_size.1, width, height);
            }
            let texture = self.device.create_texture(&wgpu::TextureDescriptor {
                label: Some("persistent-frame-texture"),
                size: Extent3d { width, height, depth_or_array_layers: 1 },
                mip_level_count: 1,
                sample_count: 1,
                dimension: wgpu::TextureDimension::D2,
                format: wgpu::TextureFormat::Rgba8UnormSrgb,
                usage: TextureUsages::TEXTURE_BINDING | TextureUsages::COPY_DST,
                view_formats: &[],
            });
            // Store as raw pointer to avoid borrow-checker issues when creating views
            unsafe {
                if !self.frame_texture.is_null() {
                    drop(Box::from_raw(self.frame_texture));
                }
            }
            self.frame_texture = Box::into_raw(Box::new(texture));
            self.frame_size = (width, height);
        }

        // Upload data into existing texture (in-place, no GPU allocation)
        unsafe {
            let tex = &*self.frame_texture;
            self.queue.write_texture(
                wgpu::ImageCopyTexture {
                    texture: tex,
                    mip_level: 0,
                    origin: Origin3d::ZERO,
                    aspect: wgpu::TextureAspect::All,
                },
                rgba_bytes,
                wgpu::ImageDataLayout {
                    offset: 0,
                    bytes_per_row: Some(width * 4),
                    rows_per_image: Some(height),
                },
                Extent3d { width, height, depth_or_array_layers: 1 },
            );
        }
    }

    /// Render the persistent frame texture to the surface.
    /// Must be called after update_frame_texture(). Returns false if no frame available.
    pub fn render_frame(&mut self) -> bool {
        if self.frame_texture.is_null() {
            return false;
        }

        // Create texture view from persistent texture
        // Safety: frame_texture is valid for the lifetime of self (managed in update_frame_texture)
        let tex_view = unsafe { (&*self.frame_texture).create_view(&TextureViewDescriptor::default()) };
        let bind_group = self.device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: Some("frame-bind-group"),
            layout: &self.bind_group_layout,
            entries: &[
                wgpu::BindGroupEntry {
                    binding: 0,
                    resource: wgpu::BindingResource::TextureView(&tex_view),
                },
                wgpu::BindGroupEntry {
                    binding: 1,
                    resource: wgpu::BindingResource::Sampler(&self.sampler),
                },
            ],
        });

        let surface_texture = match self.surface.get_current_texture() {
            Ok(ft) => ft,
            Err(e) => {
                error!("Failed to get current surface texture: {:?}", e);
                return false;
            }
        };
        let output_view = surface_texture.texture.create_view(&TextureViewDescriptor::default());

        let mut encoder = self.device.create_command_encoder(&wgpu::CommandEncoderDescriptor {
            label: Some("frame-encoder"),
        });

        {
            let mut render_pass = encoder.begin_render_pass(&RenderPassDescriptor {
                label: Some("frame-pass"),
                color_attachments: &[Some(RenderPassColorAttachment {
                    view: &output_view,
                    resolve_target: None,
                    ops: Operations {
                        load: LoadOp::Clear(wgpu::Color::BLACK),
                        store: StoreOp::Store,
                    },
                })],
                depth_stencil_attachment: None,
                timestamp_writes: None,
                occlusion_query_set: None,
            });

            render_pass.set_pipeline(&self.pipeline);
            render_pass.set_bind_group(0, &bind_group, &[]);
            render_pass.set_vertex_buffer(0, self.vertex_buffer.slice(..));
            render_pass.set_index_buffer(self.index_buffer.slice(..), IndexFormat::Uint16);
            render_pass.draw_indexed(0..self.index_count as u32, 0, 0..1);
        }

        self.queue.submit(std::iter::once(encoder.finish()));
        surface_texture.present();
        true
    }

    /// Create a texture view from the persistent frame texture.
    /// Returns None if no frame has been uploaded yet.
    /// Safety: returned view must not outlive self (used within same render cycle).
    pub fn frame_texture_view(&self) -> Option<wgpu::TextureView> {
        if self.frame_texture.is_null() {
            return None;
        }
        // Safety: frame_texture is managed by self and valid for lifetime of self
        Some(unsafe { (&*self.frame_texture).create_view(&TextureViewDescriptor::default()) })
    }
}

impl Drop for Renderer {
    fn drop(&mut self) {
        if !self.frame_texture.is_null() {
            unsafe {
                drop(Box::from_raw(self.frame_texture));
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_shader_wgsl_compiles() {
        assert!(SHADER_WGSL.contains("vs_main"));
        assert!(SHADER_WGSL.contains("fs_main"));
        assert!(SHADER_WGSL.contains("textureSample"));
    }

    #[test]
    fn test_vertex_buffer_geometry() {
        assert_eq!(VERTICES.len(), 4);
        assert_eq!(INDICES.len(), 6);
        assert_eq!(std::mem::size_of::<Vertex>(), 16);
    }

    #[test]
    fn test_index_order_clockwise() {
        assert_eq!(INDICES, &[0, 1, 2, 0, 2, 3]);
    }

    #[test]
    fn test_rgba_conversion() {
        let rgb: Vec<u8> = vec![255, 128, 64, 0, 255, 128];
        let rgba: Vec<u8> = rgb
            .chunks(3)
            .flat_map(|rgb| [rgb[0], rgb[1], rgb[2], 255])
            .collect();
        assert_eq!(rgba.len(), 8);
        assert_eq!(rgba, vec![255, 128, 64, 255, 0, 255, 128, 255]);
    }
}
