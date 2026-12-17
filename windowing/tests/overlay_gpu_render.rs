//! GPU render check for the egui overlay: paints the real `Overlay` through
//! egui-wgpu into an offscreen texture and verifies text pixels appear.
//!
//! Skips (passes) when no wgpu adapter is available. Set
//! `OVERLAY_SNAPSHOT_PNG=/path/out.png` to also write the rendered image.

use std::collections::HashSet;
use windowing::{NetworkFeedStatus, Overlay};

const W: u32 = 1280;
const H: u32 = 720;
const BG: [u8; 4] = [40, 60, 90, 255];

fn gpu() -> Option<(wgpu::Device, wgpu::Queue)> {
    let instance = wgpu::Instance::new(wgpu::InstanceDescriptor::new_without_display_handle_from_env());
    let adapter = futures::executor::block_on(instance.request_adapter(&wgpu::RequestAdapterOptions::default())).ok()?;
    futures::executor::block_on(adapter.request_device(&wgpu::DeviceDescriptor::default())).ok()
}

/// Renders `overlay` on a solid background and returns tightly packed RGBA rows.
fn render(device: &wgpu::Device, queue: &wgpu::Queue, overlay: &Overlay) -> Vec<u8> {
    let format = wgpu::TextureFormat::Rgba8Unorm;
    let texture = device.create_texture(&wgpu::TextureDescriptor {
        label: Some("overlay-test-target"),
        size: wgpu::Extent3d { width: W, height: H, depth_or_array_layers: 1 },
        mip_level_count: 1,
        sample_count: 1,
        dimension: wgpu::TextureDimension::D2,
        format,
        usage: wgpu::TextureUsages::RENDER_ATTACHMENT | wgpu::TextureUsages::COPY_SRC,
        view_formats: &[],
    });
    let view = texture.create_view(&wgpu::TextureViewDescriptor::default());

    let ctx = egui::Context::default();
    let mut raw = egui::RawInput {
        screen_rect: Some(egui::Rect::from_min_size(egui::Pos2::ZERO, egui::vec2(W as f32, H as f32))),
        time: Some(0.0),
        ..Default::default()
    };
    raw.viewports.entry(egui::ViewportId::ROOT).or_default().native_pixels_per_point = Some(1.0);
    let out = ctx.run_ui(raw, |ui| {
        overlay.render(ui.ctx());
        overlay.render_active_edges(
            ui.ctx(),
            egui::Rect::from_min_size(egui::Pos2::ZERO, egui::vec2(W as f32, H as f32)),
            &HashSet::new(),
        );
    });
    let jobs = ctx.tessellate(out.shapes, out.pixels_per_point);
    let screen = egui_wgpu::ScreenDescriptor { size_in_pixels: [W, H], pixels_per_point: 1.0 };

    let mut renderer = egui_wgpu::Renderer::new(device, format, egui_wgpu::RendererOptions::default());
    for (id, delta) in &out.textures_delta.set {
        renderer.update_texture(device, queue, *id, delta);
    }
    let mut encoder = device.create_command_encoder(&wgpu::CommandEncoderDescriptor { label: None });
    let mut cmds = renderer.update_buffers(device, queue, &mut encoder, &jobs, &screen);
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
        renderer.render(&mut pass, &jobs, &screen);
    }
    let bytes_per_row = W * 4; // 5120, already 256-aligned
    let staging = device.create_buffer(&wgpu::BufferDescriptor {
        label: Some("overlay-test-staging"),
        size: (bytes_per_row * H) as u64,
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
            layout: wgpu::TexelCopyBufferLayout { offset: 0, bytes_per_row: Some(bytes_per_row), rows_per_image: Some(H) },
        },
        wgpu::Extent3d { width: W, height: H, depth_or_array_layers: 1 },
    );
    cmds.push(encoder.finish());
    queue.submit(cmds);
    let slice = staging.slice(..);
    slice.map_async(wgpu::MapMode::Read, |_| {});
    let _ = device.poll(wgpu::PollType::wait_indefinitely());
    let data = slice.get_mapped_range().to_vec();
    staging.unmap();
    data
}

/// Count near-white pixels (glyph fill) inside a rectangle.
fn bright_pixels(data: &[u8], x0: u32, y0: u32, x1: u32, y1: u32) -> usize {
    let mut n = 0;
    for y in y0..y1.min(H) {
        for x in x0..x1.min(W) {
            let i = ((y * W + x) * 4) as usize;
            if data[i] > 180 && data[i + 1] > 180 && data[i + 2] > 180 {
                n += 1;
            }
        }
    }
    n
}

#[test]
fn overlay_text_reaches_pixels() {
    let Some((device, queue)) = gpu() else {
        eprintln!("no wgpu adapter — skipping overlay GPU render test");
        return;
    };
    let mut overlay = Overlay::default();
    overlay.update_osd_info("Elgato Cam Link 4K", 1920, 1080, false);
    overlay.set_kvm_connection_status("Connected".to_string());
    overlay.show_osd();
    overlay.show_toggle_indicator(true);
    overlay.flash_feed_id(1);

    let data = render(&device, &queue, &overlay);

    if let Ok(path) = std::env::var("OVERLAY_SNAPSHOT_PNG") {
        let file = std::fs::File::create(&path).expect("create snapshot png");
        let mut enc = png::Encoder::new(std::io::BufWriter::new(file), W, H);
        enc.set_color(png::ColorType::Rgba);
        enc.set_depth(png::BitDepth::Eight);
        enc.write_header().expect("png header").write_image_data(&data).expect("png data");
    }

    // OSD panel (top-right) must contain glyph pixels, not just a dark box.
    let osd = bright_pixels(&data, W - 420, 0, W, 140);
    // Feed flash ("Feed N") in the centre.
    let centre = bright_pixels(&data, W / 2 - 200, H / 2 - 80, W / 2 + 200, H / 2 + 80);
    // Toggle indicator pill top-centre.
    let top = bright_pixels(&data, W / 2 - 200, 0, W / 2 + 200, 80);
    assert!(osd > 50, "OSD panel has no visible text pixels ({osd})");
    assert!(centre > 50, "feed flash has no visible text pixels ({centre})");
    assert!(top > 30, "KVM toggle pill has no visible text pixels ({top})");
}

/// Story 5.1: the network status pill renders for every state. The pill text
/// is coloured (not near-white), so instead of glyph counting we verify each
/// state changes the bottom-left region relative to the `None` baseline —
/// any visible change proves the pill was painted.
#[test]
fn network_status_pill_reaches_pixels() {
    let Some((device, queue)) = gpu() else {
        eprintln!("no wgpu adapter — skipping network status GPU render test");
        return;
    };

    // Bottom-left region where the status pill is drawn.
    let bottom_left = |data: &[u8]| -> Vec<u8> {
        let y0 = (H - 80) * W * 4;
        data[y0 as usize..].to_vec()
    };

    let base_overlay = Overlay::default();
    let base = bottom_left(&render(&device, &queue, &base_overlay));

    let states = [
        NetworkFeedStatus::Connecting,
        NetworkFeedStatus::Streaming,
        NetworkFeedStatus::NotPaired { host: "10.0.0.9".to_string() },
        NetworkFeedStatus::HostUnreachable,
        NetworkFeedStatus::Reconnecting { attempt: 2, retry_in_secs: 2 },
    ];
    for status in states {
        let mut overlay = Overlay::default();
        overlay.set_network_status(Some(status.clone()));
        let data = render(&device, &queue, &overlay);
        let now = bottom_left(&data);
        assert_ne!(now, base, "network status {status:?} produced no visible change");
    }
}
