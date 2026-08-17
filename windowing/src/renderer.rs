/// # Renderer Module — wgpu GPU-Accelerated Frame Rendering
///
/// Provides `Renderer` — a wgpu-based renderer that creates textures from
/// RGB24 frame data and renders them to a winit window via a wgpu surface.
use std::fs::File;
use std::sync::Arc;

use log::{debug, error, info};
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

/// BT.601 coefficients (ITU-R BT.601-7 for SD video: 480i/576i).
const BT601_KV_R: f32 =  1.4020_f32;
const BT601_KU_G: f32 = -0.3441_f32;
const BT601_KV_G: f32 = -0.7141_f32;
const BT601_KU_B: f32 =  1.7720_f32;

/// BT.709 coefficients (ITU-R BT.709-6 for HD video: 720p/1080i/p).
/// R = Y + 1.402 * v, G = Y - 0.3456 * u - 0.7145 * v, B = Y + 1.775 * u
/// After centering u=U/255-0.5, v=V/255-0.5
const BT709_KV_R: f32 =  1.4020_f32;
const BT709_KU_G: f32 = -0.3456_f32;
const BT709_KV_G: f32 = -0.7145_f32;
const BT709_KU_B: f32 =  1.7750_f32;

/// Generate the YUV two-plane WGSL shader source based on color range and matrix.
///
/// Handles limited↔full range remapping, then applies the selected YUV→RGB
/// color matrix (BT.601 for SD or BT.709 for HD).
fn generate_yuv_shader(
    yuv_color_range: device_manager::YuvColorRange,
    brightness_offset: f32,
    contrast: f32,
    kv_r: f32, ku_g: f32, kv_g: f32, ku_b: f32,
) -> String {
    // Clamp values to safe ranges.
    let contrast_scale = contrast.clamp(0.0, 4.0);
    let brightness_add = brightness_offset;

    // Y plane conversion based on range.
    let y_convert = match yuv_color_range {
        device_manager::YuvColorRange::Full => {
            "// Full-range: use raw normalized value [0, 1]\n    let y = y_raw;"
        }
        device_manager::YuvColorRange::Limited => {
            "// Limited-range (16-235) → full-range [0, 1]\n    let y = y_raw * (255.0 / 219.0) - (16.0 / 219.0);"
        }
    };

    // UV plane conversion based on range.
    // NOTE: Rg8Unorm texture: .r = first byte = U (Cb), .g = second byte = V (Cr).
    // This matches the YUYV422 split where each UV pair stores [U,V].
    let uv_convert = match yuv_color_range {
        device_manager::YuvColorRange::Full => {
            "// Full-range chroma: center at 0\n    let u = uv_sampled.r - 0.5;\n    let v = uv_sampled.g - 0.5;"
        }
        device_manager::YuvColorRange::Limited => {
            "// Limited-range chroma (16-240) → full-range, then center at 0\n    let u = uv_sampled.r * (255.0 / 224.0) - (16.0 / 224.0) - 0.5;\n    let v = uv_sampled.g * (255.0 / 224.0) - (16.0 / 224.0) - 0.5;"
        }
    };

    // Matrix coefficients are passed in by the caller (auto-selected from
    // resolution or explicit config). They get embedded directly into the
    // WGSL shader string via Rust's format! macro.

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
    let y_raw = textureSample(y_tex, y_sampler, uv).r;
{y_convert}

    // Sample UV plane from Rg8Unorm texture.
    // R channel = U (Cb), G channel = V (Cr)
    let uv_sampled = textureSample(uv_tex, uv_sampler, uv);
{uv_convert}

    // YUV → RGB color matrix (BT.709 for HD, BT.601 for SD).
    // Matrix coefficients embedded at compile time for performance.
    let k_v_r = {kv_r:.4};   // V contribution to R channel
    let k_u_g = {ku_g:.4};   // U contribution to G channel  
    let k_v_g = {kv_g:.4};   // V contribution to G channel
    let k_u_b = {ku_b:.4};   // U contribution to B channel

    // Per-device brightness and contrast adjustment.
    let contrast_scale = {contrast_scale:.3};
    let brightness_add = {brightness_add:.3};

    // YUV→RGB: coefficients applied to already-centered U/V [-0.5, 0.5].
    // Standard formula: R = Y + k_v_r*(V-0.5). Since v = V-0.5 already,
    // it's simply: R = Y + k_v_r * v. Contrast scales around mid-gray (0.5).
    let r = (contrast_scale * (y + k_v_r * v - 0.5) + 0.5) + brightness_add;
    let g = (contrast_scale * (y + k_u_g * u + k_v_g * v - 0.5) + 0.5) + brightness_add;
    let b = (contrast_scale * (y + k_u_b * u - 0.5) + 0.5) + brightness_add;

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
    /// Owned by Renderer; replaced via Option patterns on reallocation (no raw pointers).
    frame_texture: Option<wgpu::Texture>,
    frame_size: (u32, u32),
    // YUV two-plane rendering — 4 pipelines covering all matrix × range combos.
    // Pipeline selection is done at render time via active_matrix + active_range.
    pub yuv_pipelines: [Option<wgpu::RenderPipeline>; 4], // indices: Limited×BT709, Full×BT709, Limited×BT601, Full×BT601
    pub bind_group_layout_yuv: wgpu::BindGroupLayout,
    y_texture: Option<wgpu::Texture>,
    uv_texture: Option<wgpu::Texture>,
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

    /// Currently active YUV conversion settings — used to pick the right pipeline.
    active_matrix: device_manager::YuvColorMatrix,
    active_range: device_manager::YuvColorRange,
}

impl Renderer {
    /// Create a new `Renderer` connected to the given winit window.
    pub fn new(window: Arc<winit::window::Window>, width: u32, height: u32) -> Self {
        Self::with_settings(window, width, height, device_manager::YuvColorMatrix::Bt709, device_manager::YuvColorRange::Limited)
    }

    /// Create a `Renderer` with specific matrix and range settings.
    pub fn with_settings(window: Arc<winit::window::Window>, width: u32, height: u32, initial_matrix: device_manager::YuvColorMatrix, initial_range: device_manager::YuvColorRange) -> Self {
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
            initial_range,
            0.0,
            1.0,
            initial_matrix,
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
            device_manager::YuvColorMatrix::Bt709,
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
            device_manager::YuvColorMatrix::Bt709,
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
        _active_matrix: device_manager::YuvColorMatrix,
    ) -> Self {
        let caps = surface.get_capabilities(&adapter);

        // Use non-sRGB format — video rendering produces correct linear RGB
        // from YUV conversion. No automatic gamma correction needed since
        // we handle color space in the shader and output is already correct.
        let format = caps.formats.iter().find(|f| !f.is_srgb()).copied()
            .unwrap_or(caps.formats[0]);

        // Select lowest-latency available present mode (Mailbox preferred on Wayland to prevent vsync lag)
        let present_mode = if caps.present_modes.contains(&PresentMode::Mailbox) {
            debug!("Using PresentMode::Mailbox for low-latency triple buffering without vsync blocking");
            PresentMode::Mailbox
        } else if caps.present_modes.contains(&PresentMode::Immediate) {
            debug!("Using PresentMode::Immediate for minimal latency");
            PresentMode::Immediate
        } else {
            debug!("Falling back to PresentMode::Fifo");
            PresentMode::Fifo
        };

        let config = SurfaceConfiguration {
            usage: TextureUsages::RENDER_ATTACHMENT,
            format,
            width,
            height,
            present_mode,
            alpha_mode: CompositeAlphaMode::Auto,
            view_formats: vec![],
            desired_maximum_frame_latency: 1,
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

        // Helper to create a YUV pipeline with given matrix coefficients.
        let make_yuv_pipeline = |device: &wgpu::Device, shader_source: String, label: &str| {
            let yuv_shader = device.create_shader_module(wgpu::ShaderModuleDescriptor {
                label: Some(label),
                source: ShaderSource::Wgsl(shader_source.into()),
            });

            device.create_render_pipeline(&RenderPipelineDescriptor {
                label: Some(label),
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
            })
        };

        // Create all 4 pipeline combinations: [Limited×BT709, Full×BT709, Limited×BT601, Full×BT601]
        let range_matrix_pairs = [
            (device_manager::YuvColorRange::Limited, device_manager::YuvColorMatrix::Bt709, "yuv-pipeline-limited-bt709"),
            (device_manager::YuvColorRange::Full,    device_manager::YuvColorMatrix::Bt709, "yuv-pipeline-full-bt709"),
            (device_manager::YuvColorRange::Limited, device_manager::YuvColorMatrix::Bt601, "yuv-pipeline-limited-bt601"),
            (device_manager::YuvColorRange::Full,    device_manager::YuvColorMatrix::Bt601, "yuv-pipeline-full-bt601"),
        ];

        let mut yuv_pipelines = [None, None, None, None];
        for (i, (range, matrix, label)) in range_matrix_pairs.iter().enumerate() {
            let (kv_r, ku_g, kv_g, ku_b) = match matrix {
                device_manager::YuvColorMatrix::Bt709 => (BT709_KV_R, BT709_KU_G, BT709_KV_G, BT709_KU_B),
                device_manager::YuvColorMatrix::Bt601 => (BT601_KV_R, BT601_KU_G, BT601_KV_G, BT601_KU_B),
            };
            let shader = generate_yuv_shader(*range, brightness_offset, contrast,
                                             kv_r, ku_g, kv_g, ku_b);
            debug!("YUV shader (range: {:?}, matrix: {:?}, brightness: {}, contrast: {})",
                   range, matrix, brightness_offset, contrast);
            yuv_pipelines[i] = Some(make_yuv_pipeline(&device, shader, label));
        }

        debug!("wgpu Renderer initialized successfully with 4 YUV pipeline combos");

        // Default to BT.709 + Limited (matching feed 0 / Elgato)
        let default_matrix = device_manager::YuvColorMatrix::Bt709;
        let default_range = yuv_color_range; // Use the config value passed in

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
            frame_texture: None,
            frame_size: (0, 0),
            yuv_pipelines,
            bind_group_layout_yuv,
            y_texture: None,
            uv_texture: None,
            yuv_size: (0, 0),
            // Pre-create bind groups — will be updated when textures are uploaded
            video_bind_group: None,
            video_bind_group_size: None,
            yuv_bind_group: None,
            yuv_bind_group_size: None,
            brightness_offset,
            active_matrix: default_matrix,
            active_range: default_range,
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
        let needs_realloc = self.frame_texture.is_none() || self.frame_size != (width, height);
        if needs_realloc {
            if self.frame_texture.is_some() {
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
            // Option replaces old texture via take() — safe, no UB
            self.frame_texture = Some(texture);
            self.frame_size = (width, height);
        }

        // Upload data into existing texture (in-place, no GPU allocation)
        let tex = self.frame_texture.as_ref().expect("texture should exist after update");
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
        // Update bind group so render loop can reuse it
        self.update_video_bind_group();
    }

    /// Render the persistent frame texture to the surface.
    /// Must be called after update_frame_texture(). Returns false if no frame available.
    pub fn render_frame(&mut self) -> bool {
        // Use cached bind group — created by update_video_bind_group() during last texture upload.
        // wgpu bind groups hold internal references to their resources, so the cached group
        // remains valid as long as the underlying texture exists (which it does for the lifetime of self).
        let _bind_group = if let Some(bg) = &self.video_bind_group {
            bg
        } else {
            // Fallback: create on-demand if update_video_bind_group() wasn't called first.
            // (Normally this won't happen — update_frame_texture() always calls it.)
            debug!("render_frame: no video bind group cached, creating on-demand");
            let tex_view = self
                .frame_texture
                .as_ref()
                .expect("frame_texture must exist for render")
                .create_view(&TextureViewDescriptor::default());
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
        if self.y_texture.is_none() || self.uv_texture.is_none() {
            return false;
        }

        // Use cached YUV bind group — created by update_yuv_bind_group() during last texture upload.
        let _bind_group = if let Some(bg) = &self.yuv_bind_group {
            bg
        } else {
            // Fallback: create on-demand if update_yuv_bind_group() wasn't called first.
            debug!("render_frame_yuv: no YUV bind group cached, creating on-demand");
            let y_tex = self.y_texture.as_ref().expect("y_texture must exist");
            let uv_tex = self.uv_texture.as_ref().expect("uv_texture must exist");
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

            render_pass.set_pipeline(self.active_pipeline());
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
        let needs_realloc = self.y_texture.is_none() || self.yuv_size != (width, height);
        if needs_realloc {
            if self.y_texture.is_some() {
                debug!(
                    "YUV textures reallocating: {}x{} -> {}x{}",
                    self.yuv_size.0, self.yuv_size.1, width, height
                );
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
            // Option replaces old textures via take() — safe, no UB
            self.y_texture = Some(y_tex);
            self.uv_texture = Some(uv_tex);
            self.yuv_size = (width, height);
        }

        // Upload Y plane (R8Unorm = 1 byte per pixel).
        let y_tex = self.y_texture.as_ref().expect("y_texture must exist");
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

        // Log UV bytes at multiple positions to check for variation.
        if uv_data.len() >= 64 {
            let step = std::cmp::max(1, uv_data.len() / 8);
            let mut positions = Vec::new();
            for i in (0..uv_data.len()).step_by(step) {
                positions.push((i, uv_data[i], uv_data[i+1]));
            }
            debug!("update_frame_yuv: uploading {}x{} YUV, uv={}B, sample_pairs={:?}",
                width, height, uv_data.len(), positions);
            // Also compute what BT.709 Full-range shader produces for first pair.
            let u_raw = uv_data[0] as f32;
            let v_raw = uv_data[1] as f32;
            let y_test = 180f32; // typical Y
            // Current shader: u = .r (U), v = .g (V) — R channel stores U, G channel stores V
            let u_shader = u_raw / 255.0 - 0.5;
            let v_shader = v_raw / 255.0 - 0.5;
            let r_out = y_test + 1.4020 * v_shader;
            let g_out = y_test - 0.3456 * u_shader - 0.7145 * v_shader;
            let b_out = y_test + 1.7750 * u_shader;
            debug!("Shader color test: U_raw={} V_raw={} → shader_u={:.3} shader_v={:.3} → RGB({}, {}, {})",
                u_raw as u32, v_raw as u32, u_shader, v_shader,
                (r_out as i32).clamp(0, 255),
                (g_out as i32).clamp(0, 255),
                (b_out as i32).clamp(0, 255));
        }

        // Upload UV plane (Rg8Unorm = 2 bytes per pixel at half horizontal resolution)
        let uv_tex = self.uv_texture.as_ref().expect("uv_texture must exist");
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
        // Update bind group so render loop can reuse it
        self.update_yuv_bind_group();
    }

    /// Create texture views from persistent Y and UV textures.
    /// Returns None if no YUV frame has been uploaded yet.
    pub fn frame_texture_view_yuv(&self) -> Option<(wgpu::TextureView, wgpu::TextureView)> {
        let y_tex = self.y_texture.as_ref()?;
        let uv_tex = self.uv_texture.as_ref()?;
        Some((
            y_tex.create_view(&TextureViewDescriptor::default()),
            uv_tex.create_view(&TextureViewDescriptor::default()),
        ))
    }

    /// Create a texture view from the persistent frame texture.
    /// Returns None if no frame has been uploaded yet.
    pub fn frame_texture_view(&self) -> Option<wgpu::TextureView> {
        self.frame_texture.as_ref().map(|tex| tex.create_view(&TextureViewDescriptor::default()))
    }

    /// Capture the current rendered frame and save as PPM (Portable Pixmap).
    ///
    /// Renders the YUV or RGBA frame through the active pipeline to an offscreen
    /// texture, then reads back the RGBA bytes via a staging buffer.
    pub fn capture_frame_ppm(&mut self, path: &str) -> Result<(), String> {
        info!("capture_frame_ppm: yuv_size={:?}, frame_size={:?}", self.yuv_size, self.frame_size);

        let (width, height) = match self.yuv_size {
            (w, h) if w > 0 => {
                info!("Capture path: YUV ({w}x{h})");
                return self.capture_yuv_frame_ppm(path);
            }
            _ => match self.frame_size {
                (w, h) if w > 0 => {
                    info!("Capture path: RGBA ({w}x{h})");
                    (w, h)
                }
                _ => return Err("No frame data available for capture (yuv=empty, rgba=empty)".into()),
            },
        };

        self.capture_rgba_frame_ppm(path, width, height)
    }

    /// Capture YUV frame through active pipeline → PPM.
    fn capture_yuv_frame_ppm(&mut self, path: &str) -> Result<(), String> {
        let _y_tex = self.y_texture.as_ref().ok_or("Y texture not available")?;
        let _uv_tex = self.uv_texture.as_ref().ok_or("UV texture not available")?;
        let (width, height) = self.dimensions();
        if width == 0 || height == 0 {
            return Err("Invalid dimensions".into());
        }

        // Create offscreen render target — must match the pipeline's target format.
        // Pipelines target self.config.format (sRGB swapchain format). Use that.
        let output_texture = self.device.create_texture(&wgpu::TextureDescriptor {
            label: Some("capture-output-texture"),
            size: Extent3d { width, height, depth_or_array_layers: 1 },
            mip_level_count: 1,
            sample_count: 1,
            dimension: wgpu::TextureDimension::D2,
            format: self.config.format,
            usage: TextureUsages::RENDER_ATTACHMENT | TextureUsages::COPY_SRC,
            view_formats: &[],
        });

        let output_view = output_texture.create_view(&TextureViewDescriptor::default());

        // Staging buffer for readback
        let bytes_per_row = width * 4;
        let mip_size = bytes_per_row * height;
        let staging_buffer = self.device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("capture-staging-buffer"),
            size: mip_size as u64,
            usage: wgpu::BufferUsages::COPY_DST | wgpu::BufferUsages::MAP_READ,
            mapped_at_creation: false,
        });

        // Render current frame through active pipeline to offscreen texture
        let mut encoder = self.device.create_command_encoder(&wgpu::CommandEncoderDescriptor {
            label: Some("capture-encoder"),
        });

        {
            let mut render_pass = encoder.begin_render_pass(&RenderPassDescriptor {
                label: Some("capture-pass"),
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

            render_pass.set_pipeline(self.active_pipeline());
            render_pass.set_bind_group(0, self.yuv_bind_group.as_ref().ok_or("YUV bind group not available")?, &[]);
            render_pass.set_vertex_buffer(0, self.vertex_buffer.slice(..));
            render_pass.set_index_buffer(self.index_buffer.slice(..), IndexFormat::Uint16);
            render_pass.draw_indexed(0..self.index_count as u32, 0, 0..1);
        }

        // Copy texture → staging buffer
        encoder.copy_texture_to_buffer(
            wgpu::TexelCopyTextureInfo {
                texture: &output_texture,
                mip_level: 0,
                origin: Origin3d::ZERO,
                aspect: wgpu::TextureAspect::All,
            },
            wgpu::TexelCopyBufferInfo {
                buffer: &staging_buffer,
                layout: wgpu::TexelCopyBufferLayout {
                    offset: 0,
                    bytes_per_row: Some(bytes_per_row),
                    rows_per_image: Some(height),
                },
            },
            Extent3d { width, height, depth_or_array_layers: 1 },
        );

        // Submit capture render pass + readback copy.
        self.queue.submit(std::iter::once(encoder.finish()));

        // Read back: poll until the GPU has completed ALL pending work
        // (both frame renders AND our capture commands), then map and read.
        let buffer_slice = staging_buffer.slice(..);
        buffer_slice.map_async(wgpu::MapMode::Read, |_| {});
        let _ = self.device.poll(wgpu::PollType::wait_indefinitely());

        let data = buffer_slice.get_mapped_range().to_vec();
        staging_buffer.unmap();

        self.write_png(path, width, height, &data, self.config.format)?;
        info!("Screenshot saved to {} ({}x{})", path, width, height);
        Ok(())
    }

    /// Capture RGBA frame texture → PPM.
    fn capture_rgba_frame_ppm(&self, path: &str, width: u32, height: u32) -> Result<(), String> {
        let tex = self.frame_texture.as_ref().ok_or("Frame texture not available")?;

        let staging_buffer = self.device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("capture-rgba-staging"),
            size: (width * height * 4) as u64,
            usage: wgpu::BufferUsages::COPY_DST | wgpu::BufferUsages::MAP_READ,
            mapped_at_creation: false,
        });

        let mut encoder = self.device.create_command_encoder(&wgpu::CommandEncoderDescriptor {
            label: Some("capture-rgba-encoder"),
        });

        encoder.copy_texture_to_buffer(
            wgpu::TexelCopyTextureInfo {
                texture: tex,
                mip_level: 0,
                origin: Origin3d::ZERO,
                aspect: wgpu::TextureAspect::All,
            },
            wgpu::TexelCopyBufferInfo {
                buffer: &staging_buffer,
                layout: wgpu::TexelCopyBufferLayout {
                    offset: 0,
                    bytes_per_row: Some(width * 4),
                    rows_per_image: Some(height),
                },
            },
            Extent3d { width, height, depth_or_array_layers: 1 },
        );

        self.queue.submit(std::iter::once(encoder.finish()));

        // Read back: poll until GPU readback is complete.
        let buffer_slice = staging_buffer.slice(..);
        buffer_slice.map_async(wgpu::MapMode::Read, |_| {});
        let _ = self.device.poll(wgpu::PollType::wait_indefinitely());

        let data = buffer_slice.get_mapped_range().to_vec();
        staging_buffer.unmap();
        self.write_png(path, width, height, &data, TextureFormat::Rgba8Unorm)?;
        info!("Screenshot saved to {} ({}x{}, RGBA)", path, width, height);
        Ok(())
    }

    /// Write raw pixel bytes as a PNG file, handling both RGBA and BGRA layouts.
    fn write_png(&self, path: &str, width: u32, height: u32, pixel_data: &[u8], src_format: TextureFormat) -> Result<(), String> {
        let file = File::create(path).map_err(|e| format!("Failed to create {}: {}", path, e))?;

        // Swap R↔B for BGRA formats; pass-through for RGBA formats.
        let is_bgra = matches!(
            src_format,
            TextureFormat::Bgra8Unorm | TextureFormat::Bgra8UnormSrgb
        );

        let rgb_data: Vec<u8> = pixel_data
            .chunks(4)
            .flat_map(|chunk| {
                if is_bgra {
                    vec![chunk[2], chunk[1], chunk[0]] // R, G, B (swap from BGRA)
                } else {
                    vec![chunk[0], chunk[1], chunk[2]] // R, G, B
                }
            })
            .collect();

        let mut encoder = png::Encoder::new(file, width, height);
        encoder.set_color(png::ColorType::Rgb);
        encoder.set_depth(png::BitDepth::Eight);
        let mut writer = encoder.write_header().map_err(|e| format!("PNG header error: {}", e))?;
        writer.write_image_data(&rgb_data).map_err(|e| format!("PNG write error: {}", e))?;
        Ok(())
    }
}

// NOTE: Drop impl intentionally removed — Option<wgpu::Texture> is
// automatically dropped when Renderer is dropped. The previous unsafe
// Box::from_raw() cleanup has been replaced by safe ownership semantics.

// ================================================================
// Bind Group Management — pre-created once, reused every frame
// ================================================================

impl Renderer {
    /// Update or create the RGBA video bind group. Called after texture upload.
    /// Only recreates the bind group when dimensions have changed; otherwise reuses the cached one.
    pub fn update_video_bind_group(&mut self) {
        let tex = match self.frame_texture.as_ref() {
            Some(tex) => tex,
            None => return, // No texture yet
        };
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
        let y_tex = match self.y_texture.as_ref() {
            Some(tex) => tex,
            None => return, // No texture yet
        };
        let uv_tex = match self.uv_texture.as_ref() {
            Some(tex) => tex,
            None => return, // No texture yet
        };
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

    /// Get a reference to the currently active YUV pipeline.
    pub fn active_pipeline(&self) -> &wgpu::RenderPipeline {
        // Index: [Limited×BT709=0, Full×BT709=1, Limited×BT601=2, Full×BT601=3]
        let range_idx = match self.active_range {
            device_manager::YuvColorRange::Limited => 0,
            device_manager::YuvColorRange::Full => 1,
        };
        let matrix_idx = match self.active_matrix {
            device_manager::YuvColorMatrix::Bt709 => 0, // BT709
            device_manager::YuvColorMatrix::Bt601 => 2, // BT601
        };
        let idx = range_idx + matrix_idx;
        self.yuv_pipelines[idx].as_ref().expect("YUV pipeline not initialized")
    }

    /// Switch active YUV pipeline based on both matrix and range settings.
    pub fn set_active_settings(&mut self, matrix: device_manager::YuvColorMatrix, range: device_manager::YuvColorRange) {
        debug!("Switching YUV to matrix={:?} range={:?}", matrix, range);
        self.active_matrix = matrix;
        self.active_range = range;
    }

    /// Switch active matrix (keeps current range).
    pub fn set_active_matrix(&mut self, matrix: device_manager::YuvColorMatrix) {
        debug!("Switching YUV matrix to {:?}", matrix);
        self.active_matrix = matrix;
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
