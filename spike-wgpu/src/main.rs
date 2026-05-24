use std::time::Instant;

use wgpu::{
    util::DeviceExt, AddressMode, Color,
    CommandEncoderDescriptor, CompositeAlphaMode, CurrentSurfaceTexture, Extent3d, Face,
    FilterMode, IndexFormat, LoadOp, MultisampleState, Operations, Origin3d, PipelineCompilationOptions, PolygonMode,
    PrimitiveState, PrimitiveTopology, PresentMode, RenderPassColorAttachment,
    RenderPassDescriptor, RenderPipelineDescriptor, RequestAdapterOptions, ShaderSource,
    StoreOp, SurfaceConfiguration, TextureFormat,
    TextureUsages, TextureViewDescriptor, VertexBufferLayout, VertexFormat, VertexState,
};
use winit::{
    application::ApplicationHandler,
    event::WindowEvent,
    event_loop::{ActiveEventLoop, EventLoop},
    window::{Window, WindowId},
};

const WIDTH: u32 = 1920;
const HEIGHT: u32 = 1080;
const TARGET_FPS: u32 = 60;
const FRAME_BUDGET_MS: f64 = 1000.0 / TARGET_FPS as f64;
const BENCHMARK_SECS: u64 = 10;

#[repr(C)]
#[derive(Copy, Clone, bytemuck::Pod, bytemuck::Zeroable)]
struct Vertex {
    position: [f32; 2],
    tex_coords: [f32; 2],
}

const VERTICES: &[Vertex] = &[
    Vertex { position: [-1.0, -1.0], tex_coords: [0.0, 0.0] },
    Vertex { position: [1.0, -1.0], tex_coords: [1.0, 0.0] },
    Vertex { position: [1.0, 1.0], tex_coords: [1.0, 1.0] },
    Vertex { position: [-1.0, 1.0], tex_coords: [0.0, 1.0] },
];
const INDICES: &[u16] = &[0, 1, 2, 0, 2, 3];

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

struct Benchmark {
    samples: Vec<f64>,
    start: Instant,
    total_frames: usize,
    dropped: usize,
}

impl Benchmark {
    fn new() -> Self {
        Self { samples: Vec::new(), start: Instant::now(), total_frames: 0, dropped: 0 }
    }
    fn record(&mut self, ms: f64) {
        self.samples.push(ms);
        self.total_frames += 1;
        if ms > FRAME_BUDGET_MS * 2.0 { self.dropped += 1; }
    }
    fn report(&self) -> String {
        if self.samples.is_empty() { return "No data".into(); }
        let sum: f64 = self.samples.iter().sum();
        let avg = sum / self.samples.len() as f64;
        let min = self.samples.iter().cloned().fold(f64::INFINITY, f64::min);
        let max = self.samples.iter().cloned().fold(f64::NEG_INFINITY, f64::max);
        let mut s = self.samples.clone();
        s.sort_by(|a, b| a.partial_cmp(b).unwrap_or(std::cmp::Ordering::Equal));
        let p99 = s[(s.len() as f64 * 0.99).min(s.len() as f64 - 1.0) as usize];
        let elapsed = self.start.elapsed().as_secs_f64();
        let fps = if elapsed > 0.0 { self.total_frames as f64 / elapsed } else { 0.0 };
        format!(
            "Benchmark ({}s):\n  Frames: {}, Avg: {:.2}ms, Min: {:.2}ms, Max: {:.2}ms, P99: {:.2}ms\n  FPS: {:.1}, Dropped: {}\n  Budget ({}ms): {}",
            elapsed, self.total_frames, avg, min, max, p99, fps, self.dropped, FRAME_BUDGET_MS,
            if avg < 8.0 { "PASS" } else { "FAIL" }
        )
    }
}

/// Generate a test frame with a gradient pattern (simulating YUV420 → RGB conversion).
fn generate_test_frame(w: u32, h: u32) -> Vec<u8> {
    let mut data: Vec<u8> = Vec::with_capacity((w * h * 4) as usize);
    for y in 0..h {
        for x in 0..w {
            let y_val = ((x as f32 / w as f32 * 255.0 + y as f32 / h as f32 * 255.0) / 2.0) as u8;
            let r = (y_val as f32 * 1.164 + 0.0).clamp(0.0, 255.0) as u8;
            let g = (y_val as f32 * 1.164 - 0.391 * 128.0 - 0.813 * 128.0).clamp(0.0, 255.0) as u8;
            let b = (y_val as f32 * 1.164 + 1.596 * 128.0).clamp(0.0, 255.0) as u8;
            data.extend_from_slice(&[r, g, b, 255]);
        }
    }
    data
}

#[derive(Clone, Copy, PartialEq)]
enum Mode { SolidColor, TestPattern }

struct State {
    window: Option<Window>,
    device: Option<std::sync::Arc<wgpu::Device>>,
    queue: Option<std::sync::Arc<wgpu::Queue>>,
    surface: Option<wgpu::Surface<'static>>,
    config: Option<SurfaceConfiguration>,
    pipeline: Option<std::sync::Arc<wgpu::RenderPipeline>>,
    bgl: Option<std::sync::Arc<wgpu::BindGroupLayout>>,
    bind_group: Option<wgpu::BindGroup>,
    vb: Option<wgpu::Buffer>,
    ib: Option<wgpu::Buffer>,
    sampler: Option<wgpu::Sampler>,
    frame_tex: Option<wgpu::Texture>,
    mode: Mode,
    color_phase: usize,
    frame_count: usize,
    cached_pattern: Option<Vec<u8>>,
    benchmark: Benchmark,
    benchmark_active: bool,
    report: String,
    size: (u32, u32),
}

impl State {
    fn new() -> Self {
        Self {
            window: None, device: None, queue: None, surface: None, config: None,
            pipeline: None, bgl: None, bind_group: None, vb: None, ib: None,
            sampler: None, frame_tex: None, mode: Mode::SolidColor, color_phase: 0,
            frame_count: 0, cached_pattern: None,
            benchmark: Benchmark::new(), benchmark_active: false, report: String::new(),
            size: (WIDTH, HEIGHT),
        }
    }

    async fn init(&mut self, window: Window) {
        let window_ptr = Box::into_raw(Box::new(window));
        let window_ref = unsafe { &*window_ptr };

        let instance = wgpu::Instance::new(
            wgpu::InstanceDescriptor::new_without_display_handle_from_env(),
        );
        let surface = instance.create_surface(window_ref).unwrap();
        let adapter = instance.request_adapter(&RequestAdapterOptions {
            power_preference: wgpu::PowerPreference::HighPerformance,
            compatible_surface: Some(&surface), ..Default::default()
        }).await.unwrap();

        let (device, queue) = adapter
            .request_device(
                &wgpu::DeviceDescriptor {
                    label: Some("spike"),
                    required_features: wgpu::Features::empty(),
                    required_limits: wgpu::Limits::downlevel_webgl2_defaults(),
                    experimental_features: Default::default(),
                    memory_hints: Default::default(),
                    trace: wgpu::Trace::Off,
                },
            )
            .await
            .unwrap();
        let device = std::sync::Arc::new(device);
        let queue = std::sync::Arc::new(queue);

        let caps = surface.get_capabilities(&adapter);
        let format = caps.formats.iter().find(|f| f.is_srgb()).copied().unwrap_or(caps.formats[0]);

        let config = SurfaceConfiguration {
            usage: TextureUsages::RENDER_ATTACHMENT, format, width: self.size.0,
            height: self.size.1, present_mode: PresentMode::Fifo,
            alpha_mode: CompositeAlphaMode::Auto, view_formats: vec![],
            desired_maximum_frame_latency: 2,
        };
        surface.configure(&device, &config);

        let vb = device.create_buffer_init(&wgpu::util::BufferInitDescriptor {
            label: Some("vertices"), contents: bytemuck::cast_slice(VERTICES),
            usage: wgpu::BufferUsages::VERTEX | wgpu::BufferUsages::COPY_DST,
        });
        let ib = device.create_buffer_init(&wgpu::util::BufferInitDescriptor {
            label: Some("indices"), contents: bytemuck::cast_slice(INDICES),
            usage: wgpu::BufferUsages::INDEX | wgpu::BufferUsages::COPY_DST,
        });
        let sampler = device.create_sampler(&wgpu::SamplerDescriptor {
            mag_filter: FilterMode::Linear, min_filter: FilterMode::Linear,
            address_mode_u: AddressMode::ClampToEdge,
            address_mode_v: AddressMode::ClampToEdge,
            address_mode_w: AddressMode::ClampToEdge, ..Default::default()
        });

        let bgl = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
            label: Some("bgl"), entries: &[
                wgpu::BindGroupLayoutEntry {
                    binding: 0, visibility: wgpu::ShaderStages::FRAGMENT,
                    ty: wgpu::BindingType::Texture { multisampled: false,
                        view_dimension: wgpu::TextureViewDimension::D2,
                        sample_type: wgpu::TextureSampleType::Float { filterable: true },
                    }, count: None,
                },
                wgpu::BindGroupLayoutEntry {
                    binding: 1, visibility: wgpu::ShaderStages::FRAGMENT,
                    ty: wgpu::BindingType::Sampler(wgpu::SamplerBindingType::Filtering),
                    count: None,
                },
            ],
        });

        let blue: [u8; 4] = [0, 0, 255, 255];
        let data: Vec<u8> = std::iter::repeat(blue).take((WIDTH * HEIGHT) as usize).flatten().collect();
        let tex = device.create_texture(&wgpu::TextureDescriptor {
            label: Some("frame"), size: Extent3d { width: WIDTH, height: HEIGHT, depth_or_array_layers: 1 },
            mip_level_count: 1, sample_count: 1, dimension: wgpu::TextureDimension::D2,
            format: TextureFormat::Rgba8UnormSrgb,
            usage: TextureUsages::TEXTURE_BINDING | TextureUsages::COPY_DST, view_formats: &[],
        });
        queue.write_texture(
            wgpu::TexelCopyTextureInfo { texture: &tex, mip_level: 0, origin: Origin3d::ZERO, aspect: wgpu::TextureAspect::All },
            &data,
            wgpu::TexelCopyBufferLayout { offset: 0, bytes_per_row: Some(WIDTH * 4), rows_per_image: Some(HEIGHT) },
            Extent3d { width: WIDTH, height: HEIGHT, depth_or_array_layers: 1 },
        );

        let view = tex.create_view(&TextureViewDescriptor::default());
        let bg = device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: Some("bg"), layout: &bgl, entries: &[
                wgpu::BindGroupEntry { binding: 0, resource: wgpu::BindingResource::TextureView(&view) },
                wgpu::BindGroupEntry { binding: 1, resource: wgpu::BindingResource::Sampler(&sampler) },
            ],
        });

        let shader = device.create_shader_module(wgpu::ShaderModuleDescriptor {
            label: Some("shader"), source: ShaderSource::Wgsl(SHADER_WGSL.into()),
        });
        let pl = device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
            label: Some("pl"), bind_group_layouts: &[Some(&bgl)],
            immediate_size: Default::default(),
        });
        let pipeline = device.create_render_pipeline(&RenderPipelineDescriptor {
            label: Some("pipeline"), layout: Some(&pl),
            vertex: VertexState {
                module: &shader, entry_point: Some("vs_main"),
                buffers: &[VertexBufferLayout {
                    array_stride: std::mem::size_of::<Vertex>() as u64,
                    step_mode: wgpu::VertexStepMode::Vertex,
                    attributes: &[
                        wgpu::VertexAttribute { offset: 0, shader_location: 0, format: VertexFormat::Float32x2 },
                        wgpu::VertexAttribute { offset: 8, shader_location: 1, format: VertexFormat::Float32x2 },
                    ],
                }],
                compilation_options: PipelineCompilationOptions::default(),
            },
            fragment: Some(wgpu::FragmentState {
                module: &shader, entry_point: Some("fs_main"),
                targets: &[Some(wgpu::ColorTargetState {
                    format, blend: Some(wgpu::BlendState::REPLACE),
                    write_mask: wgpu::ColorWrites::ALL,
                })],
                compilation_options: PipelineCompilationOptions::default(),
            }),
            primitive: PrimitiveState {
                topology: PrimitiveTopology::TriangleList, front_face: wgpu::FrontFace::Ccw,
                cull_mode: Some(Face::Back), polygon_mode: PolygonMode::Fill,
                ..Default::default()
            },
            depth_stencil: None,
            multisample: MultisampleState::default(),
            multiview_mask: None,
            cache: None,
        });

        self.window = Some(unsafe { *Box::from_raw(window_ptr) });
        self.device = Some(device);
        self.queue = Some(queue);
        self.surface = Some(surface);
        self.config = Some(config);
        self.pipeline = Some(std::sync::Arc::new(pipeline));
        self.bgl = Some(std::sync::Arc::new(bgl));
        self.bind_group = Some(bg);
        self.vb = Some(vb);
        self.ib = Some(ib);
        self.sampler = Some(sampler);
        self.frame_tex = Some(tex);

        println!("\n=== wgpu Spike Initialized ===");
        println!("Adapter: {} ({:?})", adapter.get_info().name, adapter.get_info().backend);
        println!("Format: {:?}", format);
        println!("AC-1: wgpu surface from window ✓");
        println!("\nControls: [1] Solid [2] Test Pattern [3] Benchmark [R] Reset [Esc] Quit\n");
    }

    fn update_bg(&mut self, view: &wgpu::TextureView) {
        if let (Some(device), Some(bgl), Some(sampler)) = (&self.device, &self.bgl, &self.sampler) {
            let bg = device.create_bind_group(&wgpu::BindGroupDescriptor {
                label: Some("bg2"), layout: bgl, entries: &[
                    wgpu::BindGroupEntry { binding: 0, resource: wgpu::BindingResource::TextureView(view) },
                    wgpu::BindGroupEntry { binding: 1, resource: wgpu::BindingResource::Sampler(sampler) },
                ],
            });
            self.bind_group = Some(bg);
        }
    }

    fn render_solid(&mut self, r: u8, g: u8, b: u8) {
        if let (Some(queue), Some(tex)) = (&self.queue, &self.frame_tex) {
            let px: [u8; 4] = [r, g, b, 255];
            let data: Vec<u8> = std::iter::repeat(px).take((WIDTH * HEIGHT) as usize).flatten().collect();
            queue.write_texture(
                wgpu::TexelCopyTextureInfo { texture: tex, mip_level: 0, origin: Origin3d::ZERO, aspect: wgpu::TextureAspect::All },
                &data,
                wgpu::TexelCopyBufferLayout { offset: 0, bytes_per_row: Some(WIDTH * 4), rows_per_image: Some(HEIGHT) },
                Extent3d { width: WIDTH, height: HEIGHT, depth_or_array_layers: 1 },
            );
            let view = tex.create_view(&TextureViewDescriptor::default());
            self.update_bg(&view);
        }
    }

    fn render_test_pattern(&mut self) {
        // Cache the pattern to avoid regenerating 8MB every frame
        if self.cached_pattern.is_none() {
            self.cached_pattern = Some(generate_test_frame(WIDTH, HEIGHT));
        }
        if let (Some(queue), Some(tex), Some(pattern)) = (&self.queue, &self.frame_tex, &self.cached_pattern) {
            queue.write_texture(
                wgpu::TexelCopyTextureInfo { texture: tex, mip_level: 0, origin: Origin3d::ZERO, aspect: wgpu::TextureAspect::All },
                pattern,
                wgpu::TexelCopyBufferLayout { offset: 0, bytes_per_row: Some(WIDTH * 4), rows_per_image: Some(HEIGHT) },
                Extent3d { width: WIDTH, height: HEIGHT, depth_or_array_layers: 1 },
            );
            let view = tex.create_view(&TextureViewDescriptor::default());
            self.update_bg(&view);
        }
    }

    fn render_frame(&mut self) -> f64 {
        let t0 = Instant::now();
        let surface = self.surface.as_ref().unwrap();
        let device = self.device.as_ref().unwrap();
        let queue = self.queue.as_ref().unwrap();
        let pipeline = self.pipeline.as_ref().unwrap();
        let bg = self.bind_group.as_ref().unwrap();
        let vb = self.vb.as_ref().unwrap();
        let ib = self.ib.as_ref().unwrap();

        let frame = match surface.get_current_texture() {
            CurrentSurfaceTexture::Success(f) => f,
            _ => return t0.elapsed().as_secs_f64() * 1000.0,
        };
        let view = frame.texture.create_view(&TextureViewDescriptor::default());
        let mut enc = device.create_command_encoder(&CommandEncoderDescriptor { label: Some("enc") });
        {
            let mut p = enc.begin_render_pass(&RenderPassDescriptor {
                label: Some("pass"),
                color_attachments: &[Some(RenderPassColorAttachment {
                    view: &view, resolve_target: None,
                    ops: Operations { load: LoadOp::Clear(Color::BLACK), store: StoreOp::Store },
                        depth_slice: None,
                    })],
                    depth_stencil_attachment: None,
                    timestamp_writes: None, occlusion_query_set: None,
                    multiview_mask: None,
                });
            p.set_pipeline(pipeline);
            p.set_bind_group(0, bg, &[]);
            p.set_vertex_buffer(0, vb.slice(..));
            p.set_index_buffer(ib.slice(..), IndexFormat::Uint16);
            p.draw_indexed(0..INDICES.len() as u32, 0, 0..1);
        }
        queue.submit(std::iter::once(enc.finish()));
        frame.present();
        t0.elapsed().as_secs_f64() * 1000.0
    }
}

struct App { state: Option<State> }

impl ApplicationHandler for App {
    fn resumed(&mut self, el: &ActiveEventLoop) {
        let window = el.create_window(
            winit::window::WindowAttributes::default()
                .with_title("Project X — wgpu Spike")
                .with_inner_size(winit::dpi::LogicalSize::new(WIDTH as f64, HEIGHT as f64))
        ).unwrap();
        let mut s = State::new();
        futures::executor::block_on(s.init(window));
        self.state = Some(s);
    }

    fn window_event(&mut self, el: &ActiveEventLoop, _id: WindowId, event: WindowEvent) {
        let s = self.state.as_mut().unwrap();
        match event {
            WindowEvent::CloseRequested => el.exit(),
            WindowEvent::KeyboardInput { event: ke, .. } => {
                use winit::event::ElementState;
                if ke.state == ElementState::Pressed {
                    if let winit::keyboard::Key::Character(c) = &ke.logical_key {
                        match c.as_str() {
                            "1" => { println!("\n>>> AC-1: Solid Color\n"); s.mode = Mode::SolidColor; s.color_phase = 0; }
                            "2" => { println!("\n>>> AC-2: Test Pattern (cached)\n"); s.mode = Mode::TestPattern; s.cached_pattern = None; }
                            "3" => {
                                println!("\n>>> Starting 10s benchmark (AC-4,5)\n");
                                s.benchmark = Benchmark::new(); s.benchmark_active = true; s.report.clear();
                            }
                            "r" | "R" => {
                                println!("\n>>> Benchmark reset\n");
                                s.benchmark = Benchmark::new(); s.report.clear();
                            }
                            _ => {}
                        }
                    }
                    if matches!(&ke.logical_key, winit::keyboard::Key::Named(winit::keyboard::NamedKey::Escape)) {
                        el.exit();
                    }
                }
            }
            WindowEvent::Resized(sz) => {
                if let (Some(d), Some(surf), Some(cfg)) = (&s.device, &s.surface, &mut s.config) {
                    cfg.width = sz.width.max(1); cfg.height = sz.height.max(1);
                    s.size = (cfg.width, cfg.height);
                    surf.configure(d, cfg);
                }
            }
            WindowEvent::RedrawRequested => {
                match s.mode {
                    Mode::SolidColor => {
                        let colors = [(0,0,255),(255,0,0),(0,255,0),(255,255,0)];
                        let (r,g,b) = colors[s.color_phase % colors.len()];
                        s.render_solid(r, g, b);
                    }
                    Mode::TestPattern => s.render_test_pattern(),
                }
                let ms = s.render_frame();
                s.frame_count += 1;
                // Cycle colors every 60 frames (~1 second) instead of every frame
                if s.mode == Mode::SolidColor && s.frame_count % 60 == 0 {
                    s.color_phase += 1;
                }
                if s.benchmark_active {
                    s.benchmark.record(ms);
                    if s.benchmark.start.elapsed().as_secs() >= BENCHMARK_SECS {
                        s.benchmark_active = false;
                        s.report = s.benchmark.report();
                        println!("\n{}", s.report);
                    }
                }
                if let Some(w) = &s.window {
                    w.request_redraw();
                }
            }
            _ => {}
        }
    }
}

fn main() {
    env_logger::init();
    println!("╔══════════════════════════════════════════════════╗");
    println!("║     Project X — wgpu Frame Rendering Spike      ║");
    println!("║     Target: {}x{} @ {}fps                    ║", WIDTH, HEIGHT, TARGET_FPS);
    println!("║     Frame budget: {:.1} ms                      ║", FRAME_BUDGET_MS);
    println!("╚══════════════════════════════════════════════════╝\n");
    EventLoop::new().unwrap().run_app(&mut App { state: None }).unwrap();
    println!("\nSpike complete.");
}
