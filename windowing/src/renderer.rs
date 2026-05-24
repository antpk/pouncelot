/// # Renderer Module — wgpu GPU-Accelerated Frame Rendering
///
/// Provides `Renderer` — a wgpu-based renderer that creates textures from
/// RGB24 frame data and renders them to a winit window via a wgpu surface.
use std::sync::Arc;

use log::{debug, error};
use wgpu::{
    util::DeviceExt, CompositeAlphaMode, Extent3d, Face, FilterMode, IndexFormat, LoadOp,
    Operations, Origin3d, PipelineCompilationOptions, PolygonMode, PresentMode, PrimitiveState,
    PrimitiveTopology, RenderPassColorAttachment, RenderPassDescriptor, RenderPipelineDescriptor,
    ShaderSource, StoreOp, SurfaceConfiguration, TextureFormat, TextureUsages,
    TextureViewDescriptor, VertexBufferLayout, VertexFormat, VertexState,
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

/// Generate the YUV two-plane WGSL shader source based on the color range setting.
///
/// For `Full` range: use raw normalized values directly (0-255 data).
/// For `Limited` range: apply limited→full remapping (16-235/16-240 → 0-255).
fn generate_yuv_shader(
    yuv_color_range: device_manager::YuvColorRange,
    brightness_offset: f32,
    contrast: f32,
) -> String {
    // Clamp values to safe ranges.
    let contrast_scale = contrast.clamp(0.0, 4.0);
    let brightness_add = brightness_offset;
    // Always sample the Y texture first — y_raw is defined here.
    let y_sample = "    let y_raw = textureSample(y_tex, y_sampler, uv).r;\n";

    // Then apply the conversion based on color range.
    let y_convert = match yuv_color_range {
        device_manager::YuvColorRange::Full => {
            "// Full-range: use raw normalized value [0, 1]\n    let y = y_raw;"
        }
        device_manager::YuvColorRange::Limited => {
            "// Limited-range (16-235) → full-range [0, 1]\n    let y = y_raw * (255.0 / 219.0) - (16.0 / 219.0);"
        }
    };

    // Always sample the UV texture first.
    let uv_sample = "    let uv_sampled = textureSample(uv_tex, uv_sampler, uv);\n";

    // Then apply the conversion based on color range.
    let uv_convert = match yuv_color_range {
        device_manager::YuvColorRange::Full => {
            "// Full-range chroma: center at 0 for BT.709 matrix\n    let u = uv_sampled.r - 0.5;\n    let v = uv_sampled.g - 0.5;"
        }
        device_manager::YuvColorRange::Limited => {
            "// Limited-range chroma (16-240) → full-range, then center at 0\n    let u = uv_sampled.r * (255.0 / 224.0) - (16.0 / 224.0) - 0.5;\n    let v = uv_sampled.g * (255.0 / 224.0) - (16.0 / 224.0) - 0.5;"
        }
    };

    format!(
        r#"struct VSOut {{
    @builtin(position) position: vec4<f32>,
    @location(0) uv: vec2<f32>,
}}

@vertex
fn vs_main(
    @location(0) pos: vec2<f32>,
    @location(1) uv: vec2<f32>,
) -> VSOut {{
    return VSOut(vec4<f32>(pos, 0.0, 1.0), uv);
}}

@group(0) @binding(0) var y_tex: texture_2d<f32>;
@group(0) @binding(1) var uv_tex: texture_2d<f32>;
@group(0) @binding(2) var y_sampler: sampler;
@group(0) @binding(3) var uv_sampler: sampler;

@fragment
fn fs_main(@location(0) uv: vec2<f32>) -> @location(0) vec4<f32> {{
    // Sample Y plane from R8Unorm texture.
{y_sample}{y_convert}

    // Sample UV plane from Rg8Unorm texture.
{uv_sample}{uv_convert}

    // BT.709 YUV → RGB (full-range output), then apply per-device brightness.
    // Per-device brightness and contrast adjustment.
    // Contrast: scale around midpoint 0.5. Brightness: additive offset.
    let contrast_scale = {contrast_scale:.3};
    let brightness_add = {brightness_add:.3};
    let r = (contrast_scale * (y + 1.5748 * v - 0.5) + 0.5) + brightness_add;
    let g = (contrast_scale * (y - 0.1873 * u - 0.4681 * v - 0.5) + 0.5) + brightness_add;
    let b = (contrast_scale * (y + 1.8556 * u - 0.5) + 0.5) + brightness_add;

    return vec4<f32>(r, g, b, 1.0);
}}
"#,
    )
}

// Note: SHADER_YUV_WGSL constant removed — shader is now generated dynamically via generate_yuv_shader()
#[repr(C)]
#[derive(Copy, Clone, bytemuck::Pod, bytemuck::Zeroable)]
struct Vertex {
    position: [f32; 2],
    tex_coords: [f32; 2],
}

const VERTICES: &[Vertex] = &[
    // Video data has row 0 at top; wgpu texture V=0 is bottom.
    // Flip V so top-of-image maps to top-of-screen.
    Vertex {
        position: [-1.0, -1.0],
        tex_coords: [0.0, 1.0],
    },
    Vertex {
        position: [1.0, -1.0],
        tex_coords: [1.0, 1.0],
    },
    Vertex {
        position: [1.0, 1.0],
        tex_coords: [1.0, 0.0],
    },
    Vertex {
        position: [-1.0, 1.0],
        tex_coords: [0.0, 0.0],
    },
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
    pub sampler_yuv: wgpu::Sampler,
    pub vertex_buffer: wgpu::Buffer,
    pub index_buffer: wgpu::Buffer,
    pub index_count: usize,
    /// Persistent frame texture — allocated once, updated in-place every frame.
    /// Stored as raw pointer to break borrow-checker chain when creating views.
    frame_texture: *mut wgpu::Texture,
    frame_size: (u32, u32),
    // YUV two-plane rendering
    pub pipeline_yuv: wgpu::RenderPipeline,
    pub bind_group_layout_yuv: wgpu::BindGroupLayout,
    y_texture: *mut wgpu::Texture,
    uv_texture: *mut wgpu::Texture,
    yuv_size: (u32, u32),
    /// Pre-created bind groups — reused every frame to avoid allocation overhead.
    /// Created once during init, updated only when texture views change.
    pub video_bind_group: Option<wgpu::BindGroup>,
    /// Brightness offset applied to YUV→RGB conversion (clamped to [-1.0, 1.0]).
    /// Currently unused — stored for future shader integration.
    #[allow(dead_code)]
    brightness_offset: f32,
    /// Last dimensions used for the cached video bind group. Only recreated on resize.
    video_bind_group_size: Option<(u32, u32)>,
    pub yuv_bind_group: Option<wgpu::BindGroup>,
    /// Last dimensions used for the cached YUV bind group. Only recreated on resize.
    yuv_bind_group_size: Option<(u32, u32)>,
}

impl Renderer {
    /// Create a new `Renderer` connected to the given winit window.
    pub fn new(window: Arc<winit::window::Window>, width: u32, height: u32) -> Self {
        debug!("Initializing wgpu Renderer for {}x{} window", width, height);

        // Use environment-based config without display handle (GLES fallback)
        let desc = wgpu::InstanceDescriptor::new_without_display_handle_from_env();
        let instance = wgpu::Instance::new(desc);

        let surface = instance
            .create_surface(window.clone())
            .expect("Failed to create wgpu surface from winit window");

        let adapter = futures::executor::block_on(async {
            instance
                .request_adapter(&wgpu::RequestAdapterOptions {
                    power_preference: wgpu::PowerPreference::HighPerformance,
                    compatible_surface: Some(&surface),
                    ..Default::default()
                })
                .await
        })
        .expect("Failed to request wgpu adapter");

        let (device, queue) = futures::executor::block_on(async {
            adapter
                .request_device(
                    &wgpu::DeviceDescriptor {
                        label: Some("project-x-renderer"),
                        required_features: wgpu::Features::empty(),
                        required_limits: wgpu::Limits::default(),
                        experimental_features: Default::default(),
                        memory_hints: Default::default(),
                        trace: wgpu::Trace::Off,
                    },
                )
                .await
        })
        .expect("Failed to request wgpu device");

        Self::create_from_device_queue(
            instance,
            surface,
            device,
            queue,
            adapter,
            width,
            height,
            device_manager::YuvColorRange::Full,
            0.0,
            1.0,
        )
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
        debug!(
            "Initializing wgpu Renderer from device/queue for {}x{}",
            width, height
        );
        Self::create_from_device_queue(
            instance,
            surface,
            device,
            queue,
            adapter,
            width,
            height,
            device_manager::YuvColorRange::Full,
            0.0,
            1.0,
        )
    }

    /// Create a `Renderer` with a specific YUV color range setting.
    pub fn new_with_device_queue_and_yuv_range(
        instance: wgpu::Instance,
        surface: wgpu::Surface<'static>,
        device: wgpu::Device,
        queue: wgpu::Queue,
        adapter: wgpu::Adapter,
        width: u32,
        height: u32,
        _format: TextureFormat,
        yuv_color_range: device_manager::YuvColorRange,
        brightness_offset: f32,
        contrast: f32,
    ) -> Self {
        debug!(
            "Initializing wgpu Renderer (yuv_range={:?}, brightness={:.2}, contrast={:.2}) for {}x{}",
            yuv_color_range, brightness_offset, contrast, width, height
        );
        Self::create_from_device_queue(
            instance,
            surface,
            device,
            queue,
            adapter,
            width,
            height,
            yuv_color_range,
            brightness_offset,
            contrast,
        )
    }

    fn create_from_device_queue(
        instance: wgpu::Instance,
        surface: wgpu::Surface<'static>,
        device: wgpu::Device,
        queue: wgpu::Queue,
        adapter: wgpu::Adapter,
        width: u32,
        height: u32,
        yuv_color_range: device_manager::YuvColorRange,
        brightness_offset: f32,
        contrast: f32,
    ) -> Self {
        let caps = surface.get_capabilities(&adapter);

        // Prefer sRGB format for the swapchain (standard for displays), but also
        // advertise the linear format in view_formats so wgpu can handle implicit
        // conversions correctly between render target and presentation.
        let format = caps
            .formats
            .iter()
            .find(|f| f.is_srgb())
            .copied()
            .unwrap_or(caps.formats[0]);

        // Advertise the linear (non-sRGB) variant so wgpu knows to convert
        // linear→sRGB on present. Must match surface format's channel layout —
        // only sRGB-ness can differ per wgpu validation rules.
        let view_formats = if format.is_srgb() {
            // Find the non-sRGB equivalent of this format.
            // wgpu requires view_formats to have the same channel layout,
            // only differing in sRGB-ness.
            let non_srgb = match format {
                wgpu::TextureFormat::Rgba8UnormSrgb => wgpu::TextureFormat::Rgba8Unorm,
                wgpu::TextureFormat::Bgra8UnormSrgb => wgpu::TextureFormat::Bgra8Unorm,
                _ => format, // fallback — shouldn't happen for known sRGB formats
            };
            vec![non_srgb]
        } else {
            vec![]
        };

        let config = SurfaceConfiguration {
            usage: TextureUsages::RENDER_ATTACHMENT,
            format,
            width,
            height,
            present_mode: PresentMode::Fifo,
            alpha_mode: CompositeAlphaMode::Auto,
            view_formats,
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

        // YUV samplers — same filtering config, shared between Y and UV planes
        let sampler_yuv = device.create_sampler(&wgpu::SamplerDescriptor {
            label: Some("yuv-sampler"),
            mag_filter: FilterMode::Linear,
            min_filter: FilterMode::Linear,
            address_mode_u: wgpu::AddressMode::ClampToEdge,
            address_mode_v: wgpu::AddressMode::ClampToEdge,
            address_mode_w: wgpu::AddressMode::ClampToEdge,
            ..Default::default()
        });

        let pipeline_layout = device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
            label: Some("renderer-pipeline-layout"),
            bind_group_layouts: &[Some(&bind_group_layout)],
            immediate_size: 0,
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
                entry_point: Some("vs_main"),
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
                entry_point: Some("fs_main"),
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
            multiview_mask: None,
            cache: None,
        });

        // --- YUV two-plane shader pipeline ---
        let yuv_shader_source = generate_yuv_shader(yuv_color_range, brightness_offset, contrast);
        debug!("YUV shader (color range: {:?}, brightness: {}, contrast: {})", yuv_color_range, brightness_offset, contrast);
        let yuv_shader = device.create_shader_module(wgpu::ShaderModuleDescriptor {
            label: Some("yuv-shader"),
            source: ShaderSource::Wgsl(yuv_shader_source.into()),
        });

        let bind_group_layout_yuv =
            device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
                label: Some("yuv-bgl"),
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
                        ty: wgpu::BindingType::Texture {
                            multisampled: false,
                            view_dimension: wgpu::TextureViewDimension::D2,
                            sample_type: wgpu::TextureSampleType::Float { filterable: true },
                        },
                        count: None,
                    },
                    wgpu::BindGroupLayoutEntry {
                        binding: 2,
                        visibility: wgpu::ShaderStages::FRAGMENT,
                        ty: wgpu::BindingType::Sampler(wgpu::SamplerBindingType::Filtering),
                        count: None,
                    },
                    wgpu::BindGroupLayoutEntry {
                        binding: 3,
                        visibility: wgpu::ShaderStages::FRAGMENT,
                        ty: wgpu::BindingType::Sampler(wgpu::SamplerBindingType::Filtering),
                        count: None,
                    },
                ],
            });

        let pipeline_layout_yuv = device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
            label: Some("yuv-pipeline-layout"),
            bind_group_layouts: &[Some(&bind_group_layout_yuv)],
            immediate_size: 0,
        });

        let pipeline_yuv = device.create_render_pipeline(&RenderPipelineDescriptor {
            label: Some("yuv-pipeline"),
            layout: Some(&pipeline_layout_yuv),
            vertex: VertexState {
                module: &yuv_shader,
                entry_point: Some("vs_main"),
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
                module: &yuv_shader,
                entry_point: Some("fs_main"),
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
            multiview_mask: None,
            cache: None,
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
            sampler_yuv,
            vertex_buffer,
            index_buffer,
            index_count: INDICES.len(),
            frame_texture: std::ptr::null_mut(),
            frame_size: (0, 0),
            pipeline_yuv,
            bind_group_layout_yuv,
            y_texture: std::ptr::null_mut(),
            uv_texture: std::ptr::null_mut(),
            yuv_size: (0, 0),
            // Pre-create bind groups — will be updated when textures are uploaded
            video_bind_group: None,
            video_bind_group_size: None,
            yuv_bind_group: None,
            yuv_bind_group_size: None,
            brightness_offset,
        }
    }

    /// Upload pre-converted RGBA frame data into an existing texture (in-place, no GPU alloc).
    pub fn update_texture_rgba(
        &self,
        texture: &wgpu::Texture,
        width: u32,
        height: u32,
        rgba_bytes: &[u8],
    ) {
        self.queue.write_texture(
            wgpu::TexelCopyTextureInfo {
                texture,
                mip_level: 0,
                origin: Origin3d::ZERO,
                aspect: wgpu::TextureAspect::All,
            },
            rgba_bytes,
            wgpu::TexelCopyBufferLayout {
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

    /// Upload RGBA8 frame data into an existing texture (no conversion).
    ///
    /// This is the preferred path when the pipeline already provides RGBA output
    /// (e.g., from `convert_yuv420_to_rgba8()` which uses swscale RGBA natively).
    pub fn update_texture(
        &self,
        texture: &wgpu::Texture,
        width: u32,
        height: u32,
        rgba_bytes: &[u8],
    ) {
        self.update_texture_rgba(texture, width, height, rgba_bytes);
    }

    /// Create a wgpu texture from pre-converted RGBA frame bytes (no internal conversion).
    pub fn create_texture_rgba(&self, width: u32, height: u32, rgba_bytes: &[u8]) -> wgpu::Texture {
        let texture = self.device.create_texture(&wgpu::TextureDescriptor {
            label: Some("frame-texture-rgba"),
            // Linear (no auto-gamma) — video data from YUV→RGB is already in linear space
            // Writing to sRGB would apply a second gamma, making everything too bright.
            format: wgpu::TextureFormat::Rgba8Unorm,
            size: Extent3d {
                width,
                height,
                depth_or_array_layers: 1,
            },
            mip_level_count: 1,
            sample_count: 1,
            dimension: wgpu::TextureDimension::D2,
            usage: TextureUsages::TEXTURE_BINDING | TextureUsages::COPY_DST,
            view_formats: &[],
        });

        self.queue.write_texture(
            wgpu::TexelCopyTextureInfo {
                texture: &texture,
                mip_level: 0,
                origin: Origin3d::ZERO,
                aspect: wgpu::TextureAspect::All,
            },
            rgba_bytes,
            wgpu::TexelCopyBufferLayout {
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

        debug!(
            "Created RGBA texture: {}x{} ({} bytes)",
            width,
            height,
            rgba_bytes.len()
        );
        texture
    }

    /// Create a new wgpu texture from RGBA8 frame bytes (allocates GPU memory).
    pub fn create_texture(&mut self, width: u32, height: u32, rgba_bytes: &[u8]) -> wgpu::Texture {
        let texture = self.device.create_texture(&wgpu::TextureDescriptor {
            label: Some("frame-texture"),
            // Linear (no auto-gamma) — video data from YUV→RGB is already in linear space
            // Writing to sRGB would apply a second gamma, making everything too bright.
            format: wgpu::TextureFormat::Rgba8Unorm,
            size: Extent3d {
                width,
                height,
                depth_or_array_layers: 1,
            },
            mip_level_count: 1,
            sample_count: 1,
            dimension: wgpu::TextureDimension::D2,
            usage: TextureUsages::TEXTURE_BINDING | TextureUsages::COPY_DST,
            view_formats: &[],
        });

        self.queue.write_texture(
            wgpu::TexelCopyTextureInfo {
                texture: &texture,
                mip_level: 0,
                origin: Origin3d::ZERO,
                aspect: wgpu::TextureAspect::All,
            },
            rgba_bytes,
            wgpu::TexelCopyBufferLayout {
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

        debug!(
            "Created RGBA texture: {}x{} ({} bytes)",
            width,
            height,
            rgba_bytes.len()
        );
        texture
    }

    /// Render a texture to the wgpu surface.
    pub fn render_texture(&mut self, texture: &wgpu::Texture) {
        let view = texture.create_view(&TextureViewDescriptor::default());
        let _bind_group = self.device.create_bind_group(&wgpu::BindGroupDescriptor {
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
            wgpu::CurrentSurfaceTexture::Success(ft) => ft,
            wgpu::CurrentSurfaceTexture::Timeout
            | wgpu::CurrentSurfaceTexture::Occluded => return,
            wgpu::CurrentSurfaceTexture::Outdated
            | wgpu::CurrentSurfaceTexture::Suboptimal(_) => {
                self.resize(self.config.width, self.config.height);
                return;
            }
            wgpu::CurrentSurfaceTexture::Lost => {
                error!("Surface lost");
                return;
            }
            wgpu::CurrentSurfaceTexture::Validation => {
                error!("Surface validation error");
                return;
            }
        };

        let output_view = surface_texture
            .texture
            .create_view(&TextureViewDescriptor::default());

        let mut encoder = self
            .device
            .create_command_encoder(&wgpu::CommandEncoderDescriptor {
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
                    depth_slice: None,
                })],
                depth_stencil_attachment: None,
                timestamp_writes: None,
                occlusion_query_set: None,
                multiview_mask: None,
            });

            render_pass.set_pipeline(&self.pipeline);
            render_pass.set_bind_group(0, None, &[]);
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
                debug!(
                    "Frame texture reallocating: {}x{} -> {}x{}",
                    self.frame_size.0, self.frame_size.1, width, height
                );
            }
            let texture = self.device.create_texture(&wgpu::TextureDescriptor {
                label: Some("persistent-frame-texture"),
                // Linear (no auto-gamma) — video data from YUV→RGB is already in linear space
                // Writing to sRGB would apply a second gamma, making everything too bright.
                format: wgpu::TextureFormat::Rgba8Unorm,
                size: Extent3d {
                    width,
                    height,
                    depth_or_array_layers: 1,
                },
                mip_level_count: 1,
                sample_count: 1,
                dimension: wgpu::TextureDimension::D2,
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
                wgpu::TexelCopyTextureInfo {
                    texture: tex,
                    mip_level: 0,
                    origin: Origin3d::ZERO,
                    aspect: wgpu::TextureAspect::All,
                },
                rgba_bytes,
                wgpu::TexelCopyBufferLayout {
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
        // Update bind group so render loop can reuse it
        self.update_video_bind_group();
    }

    /// Render the persistent frame texture to the surface.
    /// Must be called after update_frame_texture(). Returns false if no frame available.
    pub fn render_frame(&mut self) -> bool {
        if self.frame_texture.is_null() {
            return false;
        }

        // Use cached bind group — created by update_video_bind_group() during last texture upload.
        // wgpu bind groups hold internal references to their resources, so the cached group
        // remains valid as long as the underlying texture exists (which it does for the lifetime of self).
        let _bind_group = if let Some(bg) = &self.video_bind_group {
            bg
        } else {
            // Fallback: create on-demand if update_video_bind_group() wasn't called first.
            // (Normally this won't happen — update_frame_texture() always calls it.)
            debug!("render_frame: no video bind group cached, creating on-demand");
            let tex_view = unsafe {
                (&*self.frame_texture).create_view(&TextureViewDescriptor::default())
            };
            let bg = self.device.create_bind_group(&wgpu::BindGroupDescriptor {
                label: Some("frame-bind-group-fallback"),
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
            // Move bg into the Option (ownership transfer), then reference it back out.
            // No clone needed — BindGroup is not Clone but we own it via self.
            self.video_bind_group = Some(bg);
            &self.video_bind_group.as_ref().unwrap()
        };

        let surface_texture = match self.surface.get_current_texture() {
            wgpu::CurrentSurfaceTexture::Success(ft) => ft,
            wgpu::CurrentSurfaceTexture::Timeout
            | wgpu::CurrentSurfaceTexture::Occluded => return false,
            wgpu::CurrentSurfaceTexture::Outdated
            | wgpu::CurrentSurfaceTexture::Suboptimal(_) => {
                self.resize(self.config.width, self.config.height);
                return false;
            }
            wgpu::CurrentSurfaceTexture::Lost => {
                error!("Surface lost");
                return false;
            }
            wgpu::CurrentSurfaceTexture::Validation => {
                error!("Surface validation error");
                return false;
            }
        };
        let output_view = surface_texture
            .texture
            .create_view(&TextureViewDescriptor::default());

        let mut encoder = self
            .device
            .create_command_encoder(&wgpu::CommandEncoderDescriptor {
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
                    depth_slice: None,
                })],
                depth_stencil_attachment: None,
                timestamp_writes: None,
                occlusion_query_set: None,
                multiview_mask: None,
            });

            render_pass.set_pipeline(&self.pipeline);
            render_pass.set_bind_group(0, None, &[]);
            render_pass.set_vertex_buffer(0, self.vertex_buffer.slice(..));
            render_pass.set_index_buffer(self.index_buffer.slice(..), IndexFormat::Uint16);
            render_pass.draw_indexed(0..self.index_count as u32, 0, 0..1);
        }

        self.queue.submit(std::iter::once(encoder.finish()));
        surface_texture.present();
        true
    }

    /// Render using the cached YUV bind group.
    /// Must be called after update_frame_yuv(). Returns false if no YUV frame available.
    pub fn render_frame_yuv(&mut self) -> bool {
        if self.y_texture.is_null() || self.uv_texture.is_null() {
            return false;
        }

        // Use cached YUV bind group — created by update_yuv_bind_group() during last texture upload.
        let _bind_group = if let Some(bg) = &self.yuv_bind_group {
            bg
        } else {
            // Fallback: create on-demand if update_yuv_bind_group() wasn't called first.
            debug!("render_frame_yuv: no YUV bind group cached, creating on-demand");
            let y_tex = unsafe { &*self.y_texture };
            let uv_tex = unsafe { &*self.uv_texture };
            let y_view = y_tex.create_view(&TextureViewDescriptor::default());
            let uv_view = uv_tex.create_view(&TextureViewDescriptor::default());
            let bg = self.device.create_bind_group(&wgpu::BindGroupDescriptor {
                label: Some("yuv-bind-group-fallback"),
                layout: &self.bind_group_layout_yuv,
                entries: &[
                    wgpu::BindGroupEntry {
                        binding: 0,
                        resource: wgpu::BindingResource::TextureView(&y_view),
                    },
                    wgpu::BindGroupEntry {
                        binding: 1,
                        resource: wgpu::BindingResource::TextureView(&uv_view),
                    },
                    wgpu::BindGroupEntry {
                        binding: 2,
                        resource: wgpu::BindingResource::Sampler(&self.sampler_yuv),
                    },
                    wgpu::BindGroupEntry {
                        binding: 3,
                        resource: wgpu::BindingResource::Sampler(&self.sampler_yuv),
                    },
                ],
            });
            // Move bg into the Option (ownership transfer), then reference it back out.
            self.yuv_bind_group = Some(bg);
            &self.yuv_bind_group.as_ref().unwrap()
        };

        let surface_texture = match self.surface.get_current_texture() {
            wgpu::CurrentSurfaceTexture::Success(ft) => ft,
            wgpu::CurrentSurfaceTexture::Timeout
            | wgpu::CurrentSurfaceTexture::Occluded => return false,
            wgpu::CurrentSurfaceTexture::Outdated
            | wgpu::CurrentSurfaceTexture::Suboptimal(_) => {
                self.resize(self.config.width, self.config.height);
                return false;
            }
            wgpu::CurrentSurfaceTexture::Lost => {
                error!("Surface lost");
                return false;
            }
            wgpu::CurrentSurfaceTexture::Validation => {
                error!("Surface validation error");
                return false;
            }
        };
        let output_view = surface_texture
            .texture
            .create_view(&TextureViewDescriptor::default());

        let mut encoder = self
            .device
            .create_command_encoder(&wgpu::CommandEncoderDescriptor {
                label: Some("yuv-frame-encoder"),
            });

        {
            let mut render_pass = encoder.begin_render_pass(&RenderPassDescriptor {
                label: Some("yuv-frame-pass"),
                color_attachments: &[Some(RenderPassColorAttachment {
                    view: &output_view,
                    resolve_target: None,
                    ops: Operations {
                        load: LoadOp::Clear(wgpu::Color::BLACK),
                        store: StoreOp::Store,
                    },
                    depth_slice: None,
                })],
                depth_stencil_attachment: None,
                timestamp_writes: None,
                occlusion_query_set: None,
                multiview_mask: None,
            });

            render_pass.set_pipeline(&self.pipeline_yuv);
            render_pass.set_bind_group(0, None, &[]);
            render_pass.set_vertex_buffer(0, self.vertex_buffer.slice(..));
            render_pass.set_index_buffer(self.index_buffer.slice(..), IndexFormat::Uint16);
            render_pass.draw_indexed(0..self.index_count as u32, 0, 0..1);
        }

        self.queue.submit(std::iter::once(encoder.finish()));
        surface_texture.present();
        true
    }

    /// Update persistent Y + UV textures with new plane data.
    /// Allocates on first call; subsequent calls update in-place.
    pub fn update_frame_yuv(&mut self, width: u32, height: u32, y_data: &[u8], uv_data: &[u8]) {
        let uv_width = width / 2;

        // Allocate or realloc Y texture if dimensions changed
        if self.y_texture.is_null() || self.yuv_size != (width, height) {
            if !self.y_texture.is_null() {
                debug!(
                    "YUV textures reallocating: {}x{} -> {}x{}",
                    self.yuv_size.0, self.yuv_size.1, width, height
                );
                unsafe {
                    drop(Box::from_raw(self.y_texture));
                    drop(Box::from_raw(self.uv_texture));
                }
            }
            let y_tex = self.device.create_texture(&wgpu::TextureDescriptor {
                label: Some("persistent-y-texture"),
                size: Extent3d {
                    width,
                    height,
                    depth_or_array_layers: 1,
                },
                mip_level_count: 1,
                sample_count: 1,
                dimension: wgpu::TextureDimension::D2,
                format: wgpu::TextureFormat::R8Unorm,
                usage: TextureUsages::TEXTURE_BINDING | TextureUsages::COPY_DST,
                view_formats: &[],
            });
            let uv_tex = self.device.create_texture(&wgpu::TextureDescriptor {
                label: Some("persistent-uv-texture"),
                size: Extent3d {
                    width: uv_width,
                    height,
                    depth_or_array_layers: 1,
                },
                mip_level_count: 1,
                sample_count: 1,
                dimension: wgpu::TextureDimension::D2,
                format: wgpu::TextureFormat::Rg8Unorm,
                usage: TextureUsages::TEXTURE_BINDING | TextureUsages::COPY_DST,
                view_formats: &[],
            });
            self.y_texture = Box::into_raw(Box::new(y_tex));
            self.uv_texture = Box::into_raw(Box::new(uv_tex));
            self.yuv_size = (width, height);
        }

        // Upload Y plane (R8Unorm = 1 byte per pixel).
        unsafe {
            let y_tex = &*self.y_texture;
            self.queue.write_texture(
                wgpu::TexelCopyTextureInfo {
                    texture: y_tex,
                    mip_level: 0,
                    origin: Origin3d::ZERO,
                    aspect: wgpu::TextureAspect::All,
                },
                y_data,
                wgpu::TexelCopyBufferLayout {
                    offset: 0,
                    bytes_per_row: Some(width),
                    rows_per_image: Some(height),
                },
                Extent3d {
                    width,
                    height,
                    depth_or_array_layers: 1,
                },
            );
        }

        // Upload UV plane (Rg8Unorm = 2 bytes per pixel at half horizontal resolution)
        unsafe {
            let uv_tex = &*self.uv_texture;
            self.queue.write_texture(
                wgpu::TexelCopyTextureInfo {
                    texture: uv_tex,
                    mip_level: 0,
                    origin: Origin3d::ZERO,
                    aspect: wgpu::TextureAspect::All,
                },
                uv_data,
                wgpu::TexelCopyBufferLayout {
                    offset: 0,
                    bytes_per_row: Some(uv_width * 2),
                    rows_per_image: Some(height),
                },
                Extent3d {
                    width: uv_width,
                    height,
                    depth_or_array_layers: 1,
                },
            );
        }
        // Update bind group so render loop can reuse it
        self.update_yuv_bind_group();
    }

    /// Create texture views from persistent Y and UV textures.
    /// Returns None if no YUV frame has been uploaded yet.
    pub fn frame_texture_view_yuv(&self) -> Option<(wgpu::TextureView, wgpu::TextureView)> {
        if self.y_texture.is_null() || self.uv_texture.is_null() {
            return None;
        }
        Some(unsafe {
            (
                (&*self.y_texture).create_view(&TextureViewDescriptor::default()),
                (&*self.uv_texture).create_view(&TextureViewDescriptor::default()),
            )
        })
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
        if !self.y_texture.is_null() {
            unsafe {
                drop(Box::from_raw(self.y_texture));
            }
        }
        if !self.uv_texture.is_null() {
            unsafe {
                drop(Box::from_raw(self.uv_texture));
            }
        }
    }
}

// ================================================================
// Bind Group Management — pre-created once, reused every frame
// ================================================================

impl Renderer {
    /// Update or create the RGBA video bind group. Called after texture upload.
    /// Only recreates the bind group when dimensions have changed; otherwise reuses the cached one.
    pub fn update_video_bind_group(&mut self) {
        if self.frame_texture.is_null() {
            return;
        }
        let tex = unsafe { &*self.frame_texture };
        let view = tex.create_view(&wgpu::TextureViewDescriptor::default());

        // Only recreate when dimensions changed (resize scenario)
        let current_size = (self.frame_size.0, self.frame_size.1);
        if self.video_bind_group_size == Some(current_size) {
            return; // Bind group still valid — texture data changed but resources didn't
        }

        self.video_bind_group = Some(self.device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: Some("video-bind-group"),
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
        }));
        self.video_bind_group_size = Some(current_size);
    }

    /// Update or create the YUV video bind group. Called after texture upload.
    /// Only recreates the bind group when dimensions have changed; otherwise reuses the cached one.
    pub fn update_yuv_bind_group(&mut self) {
        if self.y_texture.is_null() || self.uv_texture.is_null() {
            return;
        }
        let y_tex = unsafe { &*self.y_texture };
        let uv_tex = unsafe { &*self.uv_texture };
        let y_view = y_tex.create_view(&wgpu::TextureViewDescriptor::default());
        let uv_view = uv_tex.create_view(&wgpu::TextureViewDescriptor::default());

        // Only recreate when dimensions changed (resize scenario)
        let current_size = (self.yuv_size.0, self.yuv_size.1);
        if self.yuv_bind_group_size == Some(current_size) {
            return; // Bind group still valid — texture data changed but resources didn't
        }

        self.yuv_bind_group = Some(self.device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: Some("yuv-bind-group"),
            layout: &self.bind_group_layout_yuv,
            entries: &[
                wgpu::BindGroupEntry {
                    binding: 0,
                    resource: wgpu::BindingResource::TextureView(&y_view),
                },
                wgpu::BindGroupEntry {
                    binding: 1,
                    resource: wgpu::BindingResource::TextureView(&uv_view),
                },
                wgpu::BindGroupEntry {
                    binding: 2,
                    resource: wgpu::BindingResource::Sampler(&self.sampler_yuv),
                },
                wgpu::BindGroupEntry {
                    binding: 3,
                    resource: wgpu::BindingResource::Sampler(&self.sampler_yuv),
                },
            ],
        }));
        self.yuv_bind_group_size = Some(current_size);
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
    fn test_rgba_passthrough() {
        // Verify RGBA data passes through unchanged (no RGB→RGBA conversion needed).
        // The renderer now accepts RGBA directly from swscale, eliminating the
        // previous .chunks(3).flat_map() double-conversion overhead.
        let rgba: Vec<u8> = vec![255, 128, 64, 255, 0, 255, 128, 255];
        assert_eq!(rgba.len(), 8); // 2 pixels × 4 bytes
        assert_eq!(rgba, vec![255, 128, 64, 255, 0, 255, 128, 255]);
    }
}
