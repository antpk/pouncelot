//! Draws egui content into an offscreen texture and reads the pixels back.
//!
//! Shared by the picture tests in `tests/` and inside the crate
//! (`settings_snapshot_tests.rs`, `yuv_shader_tests.rs`), so that all pictures
//! are made the same way and can be compared before and after an update of the
//! drawing libraries.
#![allow(dead_code)] // each user takes its own part

use std::path::PathBuf;

/// The colour behind everything, in place of a video picture.
pub const BG: [u8; 4] = [40, 60, 90, 255];

const FORMAT: wgpu::TextureFormat = wgpu::TextureFormat::Rgba8Unorm;

/// What to draw, and the input for it.
pub struct Shot<'a> {
    /// Size in pixels. The width must be a multiple of 64 (texture readback).
    pub size: [u32; 2],
    /// Pixels per point, the scale factor of the monitor.
    pub scale: f32,
    /// How many egui passes; the picture is the last one. An egui Area spends
    /// its first pass measuring itself.
    pub passes: usize,
    /// Seconds between two passes. A press held for over 0.8 s is no click.
    pub step: f64,
    /// The input events of each pass.
    pub events: &'a dyn Fn(usize) -> Vec<egui::Event>,
}

impl Default for Shot<'_> {
    fn default() -> Self {
        Self { size: [1920, 1080], scale: 1.0, passes: 3, step: 1.0, events: &|_| Vec::new() }
    }
}

/// The graphics card, or llvmpipe. Without either the picture tests are
/// skipped, and say so.
pub fn gpu() -> Option<(wgpu::Device, wgpu::Queue)> {
    let instance = wgpu::Instance::new(wgpu::InstanceDescriptor::new_without_display_handle_from_env());
    let Ok(adapter) = futures::executor::block_on(instance.request_adapter(&wgpu::RequestAdapterOptions::default()))
    else {
        eprintln!("no wgpu adapter: this picture test is skipped");
        return None;
    };
    let gpu = futures::executor::block_on(adapter.request_device(&wgpu::DeviceDescriptor::default()));
    Some(gpu.expect("a device of the adapter"))
}

/// A press and release of the left button at `pos`, in passes 2 to 4. Needs
/// 8 passes of 0.2 s.
pub fn click(pos: egui::Pos2, pass: usize) -> Vec<egui::Event> {
    let button = |pressed| egui::Event::PointerButton {
        pos,
        button: egui::PointerButton::Primary,
        pressed,
        modifiers: egui::Modifiers::NONE,
    };
    match pass {
        2 => vec![egui::Event::PointerMoved(pos)],
        3 => vec![button(true)],
        4 => vec![button(false)],
        _ => Vec::new(),
    }
}

/// Runs `ui` for every pass of `shot` and returns tightly packed RGBA rows.
pub fn draw(device: &wgpu::Device, queue: &wgpu::Queue, shot: &Shot, ui: &mut dyn FnMut(&egui::Context)) -> Vec<u8> {
    let [w, h] = shot.size;
    let ctx = windowing::egui_look::new_context();
    let screen_rect =
        egui::Rect::from_min_size(egui::Pos2::ZERO, egui::vec2(w as f32 / shot.scale, h as f32 / shot.scale));
    let mut renderer = egui_wgpu::Renderer::new(device, FORMAT, egui_wgpu::RendererOptions::default());
    let mut last = None;
    for pass in 0..shot.passes {
        let mut raw = egui::RawInput {
            screen_rect: Some(screen_rect),
            time: Some(pass as f64 * shot.step),
            events: (shot.events)(pass),
            ..Default::default()
        };
        raw.viewports.entry(egui::ViewportId::ROOT).or_default().native_pixels_per_point = Some(shot.scale);
        let mut out = ctx.run_ui(raw, |root| ui(root.ctx()));
        // Texture uploads from every pass must be applied.
        for (id, deltas) in &out.textures_delta.set {
            for delta in deltas {
                renderer.update_texture(device, queue, *id, delta);
            }
        }
        out.textures_delta.clear();
        last = Some((out.shapes, out.pixels_per_point));
    }
    let (shapes, pixels_per_point) = last.expect("at least one egui pass");
    let jobs = ctx.tessellate(shapes, pixels_per_point);
    let screen = egui_wgpu::ScreenDescriptor { size_in_pixels: [w, h], pixels_per_point };

    let mut encoder = device.create_command_encoder(&wgpu::CommandEncoderDescriptor { label: None });
    let mut cmds = renderer.update_buffers(device, queue, &mut encoder, &jobs, &screen);
    cmds.push(encoder.finish());
    render_and_read(device, queue, shot.size, cmds, &mut |pass| renderer.render(pass, &jobs, &screen))
}

/// Submits `before`, lets `render` draw over the background colour and returns
/// tightly packed RGBA rows.
pub fn render_and_read(
    device: &wgpu::Device,
    queue: &wgpu::Queue,
    size: [u32; 2],
    before: Vec<wgpu::CommandBuffer>,
    render: &mut dyn FnMut(&mut wgpu::RenderPass<'static>),
) -> Vec<u8> {
    let [w, h] = size;
    assert_eq!(w % 64, 0, "the width must be a multiple of 64");
    let texture = device.create_texture(&wgpu::TextureDescriptor {
        label: Some("overlay-test-target"),
        size: wgpu::Extent3d { width: w, height: h, depth_or_array_layers: 1 },
        mip_level_count: 1,
        sample_count: 1,
        dimension: wgpu::TextureDimension::D2,
        format: FORMAT,
        usage: wgpu::TextureUsages::RENDER_ATTACHMENT | wgpu::TextureUsages::COPY_SRC,
        view_formats: &[],
    });
    let view = texture.create_view(&wgpu::TextureViewDescriptor::default());

    let mut encoder = device.create_command_encoder(&wgpu::CommandEncoderDescriptor { label: None });
    {
        let pass = encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
            label: Some("overlay-test-pass"),
            color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                view: &view,
                resolve_target: None,
                ops: wgpu::Operations {
                    load: wgpu::LoadOp::Clear(wgpu::Color {
                        r: BG[0] as f64 / 255.0,
                        g: BG[1] as f64 / 255.0,
                        b: BG[2] as f64 / 255.0,
                        a: 1.0,
                    }),
                    store: wgpu::StoreOp::Store,
                },
                depth_slice: None,
            })],
            depth_stencil_attachment: None,
            timestamp_writes: None,
            occlusion_query_set: None,
            multiview_mask: None,
        });
        let mut pass = pass.forget_lifetime();
        render(&mut pass);
    }
    let bytes_per_row = w * 4; // a multiple of 256, see `Shot::size`
    let staging = device.create_buffer(&wgpu::BufferDescriptor {
        label: Some("overlay-test-staging"),
        size: (bytes_per_row * h) as u64,
        usage: wgpu::BufferUsages::COPY_DST | wgpu::BufferUsages::MAP_READ,
        mapped_at_creation: false,
    });
    encoder.copy_texture_to_buffer(
        wgpu::TexelCopyTextureInfo {
            texture: &texture,
            mip_level: 0,
            origin: wgpu::Origin3d::ZERO,
            aspect: wgpu::TextureAspect::All,
        },
        wgpu::TexelCopyBufferInfo {
            buffer: &staging,
            layout: wgpu::TexelCopyBufferLayout { offset: 0, bytes_per_row: Some(bytes_per_row), rows_per_image: Some(h) },
        },
        wgpu::Extent3d { width: w, height: h, depth_or_array_layers: 1 },
    );
    queue.submit(before.into_iter().chain([encoder.finish()]));
    let slice = staging.slice(..);
    slice.map_async(wgpu::MapMode::Read, |_| {});
    let _ = device.poll(wgpu::PollType::wait_indefinitely());
    let data = slice.get_mapped_range().expect("the mapped picture").to_vec();
    staging.unmap();
    data
}

pub fn write_png(path: &std::path::Path, data: &[u8], w: u32, h: u32) {
    let file = std::fs::File::create(path).expect("create snapshot png");
    let mut enc = png::Encoder::new(std::io::BufWriter::new(file), w, h);
    enc.set_color(png::ColorType::Rgba);
    enc.set_depth(png::BitDepth::Eight);
    enc.write_header().expect("png header").write_image_data(data).expect("png data");
}

/// Where the pictures go: `OVERLAY_SNAPSHOT_DIR`, or nowhere without it.
pub fn snapshot_dir() -> Option<PathBuf> {
    let dir = PathBuf::from(std::env::var_os("OVERLAY_SNAPSHOT_DIR")?);
    std::fs::create_dir_all(&dir).expect("create snapshot dir");
    Some(dir)
}

/// Draws `ui`, checks that more than the background is there, and writes
/// `<name>.png` when `OVERLAY_SNAPSHOT_DIR` is set.
pub fn snapshot(gpu: &(wgpu::Device, wgpu::Queue), name: &str, shot: &Shot, ui: &mut dyn FnMut(&egui::Context)) {
    let data = draw(&gpu.0, &gpu.1, shot, ui);
    let drawn = data.chunks_exact(4).filter(|pixel| *pixel != BG.as_slice()).count();
    assert!(drawn > 100, "{name}: nothing is drawn ({drawn} pixels)");
    if let Some(dir) = snapshot_dir() {
        write_png(&dir.join(format!("{name}.png")), &data, shot.size[0], shot.size[1]);
    }
}
