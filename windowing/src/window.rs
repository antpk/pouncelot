/// Window management using winit + wgpu.

use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::Arc;
use std::time::Instant;

use crossbeam::channel::Receiver;
use log::{debug, error, info};
use winit::{
    application::ApplicationHandler,
    event::{StartCause, WindowEvent},
    event_loop::{ActiveEventLoop, EventLoop, EventLoopProxy},
    keyboard::{Key, PhysicalKey},
    window::WindowId,
};

use crate::config::WindowConfig;
use crate::input::{InputEvent, InputManager};
use crate::overlay::{ErrorState, Overlay};
use crate::renderer::Renderer;
use crate::trigger_latency::TriggerLatencyTracker;
use crate::DeviceStateRequest;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum DeviceStatus {
    #[default] Active,
    Recovering,
    Lost,
}

impl std::fmt::Display for DeviceStatus {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            DeviceStatus::Active => write!(f, "Active"),
            DeviceStatus::Recovering => write!(f, "Recovering"),
            DeviceStatus::Lost => write!(f, "Lost"),
        }
    }
}

/// A frame received from the capture thread via the crossbeam channel.
/// For YUYV sources, carries separate Y and UV planes for GPU-side conversion.
/// For non-YUYV sources (mock/ffmpeg), `uv_plane` is empty and `y_plane` contains RGBA data.
#[derive(Clone)]
pub struct IncomingFrame {
    pub width: u32,
    pub height: u32,
    pub y_plane: Vec<u8>,
    pub uv_plane: Vec<u8>,
}

pub enum WindowCommand {
    Frame(IncomingFrame),
    SetDeviceStatus(DeviceStatus),
    SwitchFeed(usize),
    Hide,
    Show,
    RedrawRequested,
    Shutdown,
}

pub struct WindowManager {
    config: WindowConfig,
    window: Option<Arc<winit::window::Window>>,
    renderer: Option<Renderer>,
    overlay: Option<Overlay>,
    input_manager: InputManager,
    latency_tracker: TriggerLatencyTracker,
    device_status: DeviceStatus,
    yuv_color_range: device_manager::YuvColorRange,
    active_feed: usize,
    visible: bool,
    event_loop_proxy: Option<EventLoopProxy<WindowCommand>>,
    /// Receiver for frames from the capture thread.
    frame_receiver: Option<Receiver<IncomingFrame>>,
    device_state_receiver: Option<std::sync::mpsc::Receiver<DeviceStateRequest>>,
    /// Last rendered frame data — persisted so render() can re-draw it when no new frame arrives.
    /// Tuple: (width, height, y_plane, uv_plane). Empty uv_plane signals RGBA fallback path.
    last_frame: Option<(u32, u32, Vec<u8>, Vec<u8>)>,
    /// Atomic counter for frame drops from capture thread — read by render loop to show
    /// instability indicator (yellow border) when drop rate is high.
    drop_counter: Option<Arc<std::sync::atomic::AtomicU64>>,
}

impl WindowManager {
    pub fn new(config: WindowConfig, yuv_color_range: device_manager::YuvColorRange) -> Self {
        debug!("Creating WindowManager with config: {:?}, yuv_color_range: {:?}", config, yuv_color_range);
        Self {
            config,
            window: None,
            renderer: None,
            overlay: None,
            input_manager: InputManager::new(crate::input::InputConfig::default()),
            latency_tracker: TriggerLatencyTracker::default(),
            device_status: DeviceStatus::Active,
            yuv_color_range,
            active_feed: 0,
            visible: false,
            event_loop_proxy: None,
            frame_receiver: None,
            device_state_receiver: None,
            last_frame: None,
            drop_counter: None,
        }
    }

    pub fn set_event_loop_proxy(&mut self, proxy: EventLoopProxy<WindowCommand>) {
        self.event_loop_proxy = Some(proxy);
    }
    pub fn config(&self) -> &WindowConfig { &self.config }
    pub fn device_status(&self) -> DeviceStatus { self.device_status }

    pub fn set_device_status(&mut self, status: DeviceStatus) {
        if self.device_status != status {
            debug!("Device status: {:?} → {:?}", self.device_status, status);
            self.device_status = status;
            // Update overlay error state to match device status
            if let Some(ref mut overlay) = self.overlay {
                let error_state = match status {
                    DeviceStatus::Active => ErrorState::None,
                    DeviceStatus::Recovering => ErrorState::Reconnecting,
                    DeviceStatus::Lost => ErrorState::Disconnected,
                };
                overlay.set_error_state(error_state);
            }
        }
    }

    pub fn active_feed(&self) -> usize { self.active_feed }

    pub fn switch_feed(&mut self, feed: usize) {
        if feed != self.active_feed {
            let now = Instant::now();
            debug!("Switching feed: {} → {}", self.active_feed, feed);
            self.active_feed = feed;
            self.latency_tracker.record_transition(now);
            // Flash feed ID in overlay
            if let Some(ref mut overlay) = self.overlay {
                overlay.flash_feed_id(feed);
                overlay.show_pulse(crate::overlay::FeedbackColor::Green);
            }
        }
    }

    pub fn latency_tracker(&self) -> &TriggerLatencyTracker { &self.latency_tracker }
    pub fn input_manager(&self) -> &InputManager { &self.input_manager }
    pub fn input_manager_mut(&mut self) -> &mut InputManager { &mut self.input_manager }

    /// Set the drop counter shared with the capture thread.
    /// The capture thread increments this when frames are dropped due to channel overflow.
    pub fn set_drop_counter(&mut self, counter: Arc<AtomicU64>) {
        self.drop_counter = Some(counter);
    }

    /// Update overlay instability indicator based on recent frame drop rate.
    /// Shows a yellow border when drops exceed threshold within the last second.
    fn update_instability_indicator(&mut self) {
        if let (Some(counter), Some(ref mut overlay)) = (&self.drop_counter, &mut self.overlay) {
            // Read current drop count and reset for next measurement window
            let drops = counter.swap(0, Ordering::Relaxed);
            // Show yellow border when more than 5 frames dropped in the last second
            // (at 60fps, this means >8% frame loss — clearly unstable)
            if drops > 5 {
                overlay.set_instability(true);
            } else {
                overlay.set_instability(false);
            }
        }
    }

    pub fn show(&mut self) {
        if let Some(window) = &self.window { window.set_visible(true); self.visible = true; }
    }
    pub fn hide(&mut self) {
        if let Some(window) = &self.window { window.set_visible(false); self.visible = false; }
    }
    pub fn is_visible(&self) -> bool { self.visible }

    pub fn size(&self) -> (u32, u32) {
        if let Some(window) = &self.window {
            let size = window.inner_size();
            (size.width, size.height)
        } else {
            (self.config.width, self.config.height)
        }
    }

    /// Handle a window resize by updating the renderer's surface configuration.
    pub fn resize_renderer(&mut self, width: u32, height: u32) {
        if let Some(renderer) = &mut self.renderer {
            renderer.resize(width, height);
        }
        debug!("Window resized to {}x{}", width, height);
    }

    /// Store an incoming frame for rendering on the next render cycle.
    /// Replaces any previously stored frame.
    pub fn handle_frame(&mut self, frame: IncomingFrame) {
        debug!("Storing frame: {}x{} (Y={} bytes, UV={} bytes)", frame.width, frame.height, frame.y_plane.len(), frame.uv_plane.len());
        self.last_frame = Some((frame.width, frame.height, frame.y_plane, frame.uv_plane));
    }

    /// Check if there is a stored frame to render.
    pub fn has_pending_frame(&self) -> bool {
        self.last_frame.is_some()
    }

    /// Draw a texture directly to the surface (for direct texture rendering).
    /// This bypasses the pending frame queue.
    pub fn draw_frame(&mut self, texture: &wgpu::Texture) {
        if let Some(renderer) = &mut self.renderer {
            renderer.render_texture(texture);
        }
    }

    /// Run the winit event loop, processing frames from the capture thread
    /// and device state changes from the device monitor.
    ///
    /// Registers SIGINT/SIGTERM handlers that send `WindowCommand::Shutdown`
    /// via the event loop proxy, enabling graceful shutdown.
    ///
    /// # Arguments
    ///
    /// * `frame_receiver` — A `crossbeam::channel::Receiver<IncomingFrame>` for
    ///   receiving frames from the capture thread.
    /// * `device_state_receiver` — A `std::sync::mpsc::Receiver<DeviceStateRequest>`
    ///   for receiving device state changes from the device monitor.
    /// * `redraw_proxy_holder` — Shared holder for the EventLoopProxy, set before
    ///   the event loop starts so the capture thread can use it to wake the loop.
    pub fn run(
        mut self,
        frame_receiver: Receiver<IncomingFrame>,
        device_state_receiver: std::sync::mpsc::Receiver<DeviceStateRequest>,
        redraw_proxy_holder: std::sync::Arc<std::sync::Mutex<Option<winit::event_loop::EventLoopProxy<WindowCommand>>>>,
    ) {
        info!("Starting winit event loop (WaitUntil mode — timeout-based idle)");
        self.frame_receiver = Some(frame_receiver);
        self.device_state_receiver = Some(device_state_receiver);
        let event_loop = EventLoop::with_user_event().build().expect("Failed to create event loop");
        // Use WaitUntil with a ~16ms timeout (one frame interval at 60fps).
        // This ensures the event loop sleeps when idle but wakes periodically
        // to check for pending frames. Combined with request_redraw() from
        // the capture thread, this gives responsive rendering without spinning.
        // See: https://github.com/rust-windowing/winit/issues/1610
        let proxy = event_loop.create_proxy();
        self.event_loop_proxy = Some(proxy.clone());
        // Make the proxy available to the capture thread via the shared holder.
        *redraw_proxy_holder.lock().unwrap() = Some(proxy.clone());

        let mut handler = WindowAppHandler::new(self);
        event_loop.run_app(&mut handler).expect("Event loop failed");
        info!("Event loop exited");
    }
}

struct WindowAppHandler {
    wm: WindowManager,
    /// egui context for overlay rendering.
    egui_ctx: egui::Context,
    /// egui-wgpu renderer for converting egui paint jobs to wgpu commands.
    egui_renderer: Option<egui_wgpu::Renderer>,
    /// wgpu surface format (for egui renderer).
    surface_format: wgpu::TextureFormat,
    /// Track whether we have a new frame to render — skip render pass if nothing changed.
    /// This avoids submitting GPU commands when the video frame hasn't changed.
    frame_dirty: bool,
}

impl WindowAppHandler {
    fn new(wm: WindowManager) -> Self {
        Self {
            wm,
            egui_ctx: egui::Context::default(),
            frame_dirty: false,
            egui_renderer: None,
            surface_format: wgpu::TextureFormat::Bgra8UnormSrgb,
        }
    }

    fn init_renderer(
        &mut self,
        event_loop: &ActiveEventLoop,
        width: u32,
        height: u32,
    ) -> Result<(), String> {
        info!("Initializing renderer for {}x{} window", width, height);
        let window_attrs = self.wm.build_window_attrs();
        let window = event_loop
            .create_window(window_attrs)
            .map_err(|e| format!("Failed to create window: {}", e))?;
        info!("Window created successfully");

        // Create instance - use env-based config (display handle tricky with Arc)
        let desc = wgpu::InstanceDescriptor::new_without_display_handle_from_env();
        let instance = wgpu::Instance::new(desc);
        let window = Arc::new(window);

        let surface = instance.create_surface(window.clone())
        .map_err(|e| format!("Failed to create wgpu surface: {}", e))?;

        let adapter = futures::executor::block_on(async {
            instance.request_adapter(&wgpu::RequestAdapterOptions {
                power_preference: wgpu::PowerPreference::HighPerformance,
                compatible_surface: Some(&surface),
                ..Default::default()
            }).await
        }).map_err(|_| "Failed to request wgpu adapter")?;

        let (device, queue) = futures::executor::block_on(async {
            adapter
                .request_device(&wgpu::DeviceDescriptor {
                    label: Some("project-x-window"),
                    required_features: wgpu::Features::empty(),
                    required_limits: wgpu::Limits::default(),
                    experimental_features: Default::default(),
                    memory_hints: Default::default(),
                    trace: wgpu::Trace::Off,
                })
                .await
        }).map_err(|e| format!("Failed to request wgpu device: {}", e))?;

        let caps = surface.get_capabilities(&adapter);
        let format = caps.formats.iter().find(|f| f.is_srgb()).copied().unwrap_or(caps.formats[0]);

        let config = wgpu::SurfaceConfiguration {
            usage: wgpu::TextureUsages::RENDER_ATTACHMENT,
            format,
            width,
            height,
            present_mode: wgpu::PresentMode::Fifo,
            alpha_mode: wgpu::CompositeAlphaMode::Auto,
            view_formats: vec![],
            desired_maximum_frame_latency: 2,
        };
        surface.configure(&device, &config);

        let renderer = Renderer::new_with_device_queue_and_yuv_range(
            instance, surface, device, queue, adapter, width, height, format,
            self.wm.yuv_color_range,
        );

        // Create egui renderer before moving renderer into WindowManager
        // egui-wgpu 0.28 takes &Device, format, depth_stencil_format, msaa_samples
        self.surface_format = format;
        self.egui_renderer = Some(egui_wgpu::Renderer::new(
            &renderer.device,
            format,
            egui_wgpu::RendererOptions {
                msaa_samples: 1,
                depth_stencil_format: None,
                ..Default::default()
            },
        ));

        self.wm.window = Some(window);
        self.wm.renderer = Some(renderer);
        self.wm.overlay = Some(Overlay::default());
        self.wm.visible = true;

        info!("Renderer initialized successfully — window visible, surface configured");
        Ok(())
    }

    fn render(&mut self) {
        // Module-level frame counter — incremented for metrics; actual logging done in callers.
        static FRAME_COUNTER: AtomicU64 = AtomicU64::new(0);
        let _ = FRAME_COUNTER.fetch_add(1, Ordering::Relaxed) + 1;

        if let (Some(window), Some(renderer)) = (&self.wm.window, &mut self.wm.renderer) {
            let size = window.inner_size();
            if size.width == 0 || size.height == 0 { return; }

            // Update persistent frame texture(s) if new frame available.
            // YUV path: uv_plane non-empty → two-plane upload + GPU-side conversion.
            // RGBA fallback: uv_plane empty → existing single-texture upload.
            let use_yuv_path = if let Some((_, _, _, ref uv)) = self.wm.last_frame {
                !uv.is_empty()
            } else {
                false
            };

            // Phase 1: Texture upload timing
            let t_upload = std::time::Instant::now();
            if let Some((width, height, ref y_data, ref uv_data)) = self.wm.last_frame {
                if use_yuv_path {
                    renderer.update_frame_yuv(width, height, y_data, uv_data);
                } else {
                    renderer.update_frame_texture(width, height, y_data);
                }
            }
            let upload_elapsed = t_upload.elapsed();

            // Acquire surface texture ONCE per frame — must present before next acquire.
            let surface_texture = match renderer.surface.get_current_texture() {
                wgpu::CurrentSurfaceTexture::Success(t) => t,
                _ => return,
            };
            let output_view = surface_texture.texture.create_view(&wgpu::TextureViewDescriptor::default());

            // Only do full render work if we have a new frame or the overlay changed.
            // Otherwise just present the existing surface to maintain vsync.
            if self.frame_dirty {
                // Phase 2: Egui overlay timing
                let t_egui = std::time::Instant::now();
                let full_output = self.egui_ctx.run(egui::RawInput::default(), |ctx| {
                    if let Some(ref overlay) = self.wm.overlay {
                        overlay.render(ctx);
                    }
                });

                // Tessellate egui shapes into primitives
                let primitives = self.egui_ctx.tessellate(full_output.shapes, self.egui_ctx.pixels_per_point());
                let egui_elapsed = t_egui.elapsed();

                // Create screen descriptor for egui
                let screen_descriptor = egui_wgpu::ScreenDescriptor {
                    size_in_pixels: [size.width, size.height],
                    pixels_per_point: self.egui_ctx.pixels_per_point(),
                };

                // Phase 3: Render encoding timing
                let t_encode = std::time::Instant::now();

                // Encode ALL work into a single command buffer:
                //   pass 1: video frame (YUV or RGBA)
                //   pass 2: egui overlay (if enabled)
                let mut encoders: Vec<wgpu::CommandBuffer> = Vec::new();

                {
                    let mut encoder = renderer.device.create_command_encoder(
                        &wgpu::CommandEncoderDescriptor { label: Some("frame-encoder") },
                    );

                    // Render video frame if available
                    if use_yuv_path {
                        if let Some(bg) = &renderer.yuv_bind_group {
                            let mut render_pass = encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
                                label: Some("yuv-pass"),
                                color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                                    view: &output_view,
                                    resolve_target: None,
                                    ops: wgpu::Operations {
                                        load: wgpu::LoadOp::Clear(wgpu::Color::BLACK),
                                        store: wgpu::StoreOp::Store,
                                    },
                                    depth_slice: None,
                                })],
                                depth_stencil_attachment: None,
                                timestamp_writes: None,
                                occlusion_query_set: None,
                                multiview_mask: None,
                            });
                            render_pass.set_pipeline(&renderer.pipeline_yuv);
                            render_pass.set_bind_group(0, bg, &[]);
                            render_pass.set_vertex_buffer(0, renderer.vertex_buffer.slice(..));
                            render_pass.set_index_buffer(renderer.index_buffer.slice(..), wgpu::IndexFormat::Uint16);
                            render_pass.draw_indexed(0..renderer.index_count as u32, 0, 0..1);
                        }
                    } else if let Some(bg) = &renderer.video_bind_group {
                        let mut render_pass = encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
                            label: Some("rgba-pass"),
                            color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                                view: &output_view,
                                resolve_target: None,
                                ops: wgpu::Operations {
                                    load: wgpu::LoadOp::Clear(wgpu::Color::BLACK),
                                    store: wgpu::StoreOp::Store,
                                },
                                depth_slice: None,
                            })],
                            depth_stencil_attachment: None,
                            timestamp_writes: None,
                            occlusion_query_set: None,
                            multiview_mask: None,
                        });
                        render_pass.set_pipeline(&renderer.pipeline);
                        render_pass.set_bind_group(0, bg, &[]);
                        render_pass.set_vertex_buffer(0, renderer.vertex_buffer.slice(..));
                        render_pass.set_index_buffer(renderer.index_buffer.slice(..), wgpu::IndexFormat::Uint16);
                        render_pass.draw_indexed(0..renderer.index_count as u32, 0, 0..1);
                    }

                    encoders.push(encoder.finish());
                }

                // Render egui overlay into the SAME surface texture (LoadOp::Load to preserve video)
                if let Some(ref mut egui_renderer) = self.egui_renderer {
                    let mut encoder2 = renderer.device.create_command_encoder(
                        &wgpu::CommandEncoderDescriptor { label: Some("egui-encoder") },
                    );
                    {
                        let mut render_pass = encoder2.begin_render_pass(&wgpu::RenderPassDescriptor {
                            label: Some("egui-pass"),
                            color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                                view: &output_view,
                                resolve_target: None,
                                ops: wgpu::Operations {
                                    load: wgpu::LoadOp::Load,
                                    store: wgpu::StoreOp::Store,
                                },
                                depth_slice: None,
                            })],
                            depth_stencil_attachment: None,
                            timestamp_writes: None,
                            occlusion_query_set: None,
                            multiview_mask: None,
                        });

                        let static_pass: &mut wgpu::RenderPass<'static> =
                            unsafe { std::mem::transmute(&mut render_pass) };
                        egui_renderer.render(
                            static_pass,
                            &primitives,
                            &screen_descriptor,
                        );
                    }
                    encoders.push(encoder2.finish());
                }

                // Phase 4: Submit + present timing
                let encode_elapsed = t_encode.elapsed();
                let t_submit = std::time::Instant::now();
                renderer.queue.submit(encoders.into_iter());
                surface_texture.present();
                let submit_elapsed = t_submit.elapsed();

                // Periodic detailed timing log (every 30 frames)
                if FRAME_COUNTER.load(Ordering::Relaxed) % 30 == 0 {
                    debug!("RenderFrame: {:.2}ms total (upload={:.2}ms egui={:.2}ms encode={:.2}ms submit+present={:.2}ms) {}x{} YUV={}",
                        (encode_elapsed + submit_elapsed).as_secs_f64() * 1000.0,
                        upload_elapsed.as_secs_f64() * 1000.0,
                        egui_elapsed.as_secs_f64() * 1000.0,
                        encode_elapsed.as_secs_f64() * 1000.0,
                        submit_elapsed.as_secs_f64() * 1000.0,
                        size.width, size.height,
                        if use_yuv_path { "YUV" } else { "RGBA" });
                }
            } else {
                // No new frame — just present the existing surface (vsync only, minimal GPU work)
                surface_texture.present();
            }
            // Single present call — matches the single get_current_texture() above.
            // (handled above inside if/else)
        }
    }

    fn handle_window_command(&mut self, cmd: WindowCommand) {
        match cmd {
            WindowCommand::Frame(frame) => { self.wm.handle_frame(frame); }
            WindowCommand::SetDeviceStatus(status) => { self.wm.set_device_status(status); }
            WindowCommand::SwitchFeed(feed) => { self.wm.switch_feed(feed); }
            WindowCommand::Hide => { self.wm.hide(); }
            WindowCommand::Show => { self.wm.show(); }
            // RedrawRequested: capture thread woke us up — process frames and render
            WindowCommand::RedrawRequested => {
                let redraw_start = std::time::Instant::now();

                // Collect frames first to avoid borrow conflict between try_recv() and handle_frame()
                let mut collected: Vec<IncomingFrame> = Vec::new();
                if let Some(ref receiver) = self.wm.frame_receiver {
                    while let Ok(frame) = receiver.try_recv() {
                        collected.push(frame);
                    }
                }

                // Instrument: time handle_frame phase
                let t_handle_start = std::time::Instant::now();
                for frame in &collected {
                    self.wm.handle_frame(frame.clone());
                }
                let handle_elapsed = t_handle_start.elapsed();

                // Mark dirty only if we actually received frames
                self.frame_dirty = !collected.is_empty();

                // Render immediately — don't wait for next about_to_wait
                self.render();

                let redraw_elapsed = redraw_start.elapsed();
                if redraw_elapsed.as_secs_f64() * 1000.0 > 14.0 {
                    debug!(
                        "RedrawCycle: {:.2}ms (handle={:.2}ms, dirty={}), {} frames collected",
                        redraw_elapsed.as_secs_f64() * 1000.0,
                        handle_elapsed.as_secs_f64() * 1000.0,
                        self.frame_dirty,
                        collected.len()
                    );
                }
            }
            // Shutdown handled in user_event() — no-op here to avoid double-exit
            WindowCommand::Shutdown => {}
        }
    }

    fn handle_keyboard_input(&mut self, event: &winit::event::KeyEvent) {
        if let winit::keyboard::Key::Character(ch) = &event.logical_key {
            // 'q' to shutdown
            if ch.as_str() == "q" {
                if let Some(proxy) = &self.wm.event_loop_proxy {
                    let _ = proxy.send_event(WindowCommand::Shutdown);
                }
                return;
            }
            // Ctrl+C to shutdown (when window has focus)
            if ch.as_str() == "c" && self.wm.input_manager.modifiers().control_key() {
                if let Some(proxy) = &self.wm.event_loop_proxy {
                    let _ = proxy.send_event(WindowCommand::Shutdown);
                }
                return;
            }
        }

        let physical_key = match event.physical_key {
            PhysicalKey::Code(code) => Some(code),
            PhysicalKey::Unidentified(_) => None,
        };

        if let Some(code) = physical_key {
            let modifiers = self.wm.input_manager.modifiers();
            let text = match &event.logical_key {
                Key::Character(ch) => Some(ch.as_str()),
                _ => None,
            };
            if let Some(input_event) = self.wm.input_manager_mut().process_key(code, modifiers, text) {
                if let Some(proxy) = &self.wm.event_loop_proxy {
                    match input_event {
                        InputEvent::FeedSwitch(index) => {
                            let _ = proxy.send_event(WindowCommand::SwitchFeed(index));
                        }
                        InputEvent::CycleNext => {
                            let next = (self.wm.active_feed + 1) % 10;
                            let _ = proxy.send_event(WindowCommand::SwitchFeed(next));
                        }
                        InputEvent::CyclePrev => {
                            let prev = if self.wm.active_feed == 0 { 9 } else { self.wm.active_feed - 1 };
                            let _ = proxy.send_event(WindowCommand::SwitchFeed(prev));
                        }
                        _ => {}
                    }
                }
            }
        }
    }
}

impl ApplicationHandler<WindowCommand> for WindowAppHandler {
    fn resumed(&mut self, event_loop: &ActiveEventLoop) {
        // Guard against double-initialization on window resume (minimize/restore).
        if self.wm.renderer.is_some() {
            debug!("Renderer already initialized, skipping resumed init");
            return;
        }
        let (width, height) = (self.wm.config.width, self.wm.config.height);
        if self.init_renderer(event_loop, width, height).is_err() {
            error!("Failed to initialize renderer");
            return;
        }
        // Request an initial redraw so the window isn't blank on startup.
        if let Some(window) = &self.wm.window {
            window.request_redraw();
        }
    }

    fn window_event(
        &mut self,
        event_loop: &ActiveEventLoop,
        _window_id: WindowId,
        event: WindowEvent,
    ) {
        match &event {
            WindowEvent::CloseRequested => {
                // User clicked the close button — exit cleanly.
                debug!("CloseRequested — shutting down");
                if let Some(proxy) = &self.wm.event_loop_proxy {
                    let _ = proxy.send_event(WindowCommand::Shutdown);
                }
            }
            WindowEvent::RedrawRequested => {
                let redraw_start = std::time::Instant::now();

                // Frame arrived — collect frames first to avoid borrow conflict
                let mut collected: Vec<IncomingFrame> = Vec::new();
                if let Some(ref receiver) = self.wm.frame_receiver {
                    while let Ok(frame) = receiver.try_recv() {
                        collected.push(frame);
                    }
                }

                // Instrument: time handle_frame phase
                let t_handle_start = std::time::Instant::now();
                for frame in &collected {
                    self.wm.handle_frame(frame.clone());
                }
                let handle_elapsed = t_handle_start.elapsed();

                // Mark dirty only if we actually received frames
                self.frame_dirty = !collected.is_empty();
                self.render();

                let redraw_elapsed = redraw_start.elapsed();
                if redraw_elapsed.as_secs_f64() * 1000.0 > 14.0 {
                    debug!(
                        "RedrawCycle: {:.2}ms (handle={:.2}ms, dirty={}), {} frames collected",
                        redraw_elapsed.as_secs_f64() * 1000.0,
                        handle_elapsed.as_secs_f64() * 1000.0,
                        self.frame_dirty,
                        collected.len()
                    );
                }
            }
            WindowEvent::KeyboardInput { event, is_synthetic: false, .. } => {
                self.handle_keyboard_input(&event);
            }
            WindowEvent::ModifiersChanged(_) => {
                // Modifiers state not directly accessible in this winit build
            }
            WindowEvent::Resized(size) => {
                if let Some(renderer) = &mut self.wm.renderer {
                    renderer.resize(size.width, size.height);
                }
            }
            WindowEvent::Destroyed => { event_loop.exit(); }
            _ => {}
        }
    }

    fn user_event(&mut self, _event_loop: &ActiveEventLoop, cmd: WindowCommand) {
        match cmd {
            WindowCommand::Shutdown => { _event_loop.exit(); }
            _ => { self.handle_window_command(cmd); }
        }
    }

    fn about_to_wait(&mut self, event_loop: &ActiveEventLoop) {
        // With WaitUntil mode, this fires when the event loop wakes up.
        // Frame draining is handled in RedrawRequested handlers.

        // Process device state changes from the monitor channel
        let mut device_requests: Vec<DeviceStateRequest> = Vec::new();
        if let Some(ref receiver) = self.wm.device_state_receiver {
            while let Ok(request) = receiver.try_recv() {
                debug!("Device state change: {} -> {:?}", request.device_name, request.new_status);
                device_requests.push(request);
            }
        }
        for request in device_requests {
            self.wm.set_device_status(request.new_status);
        }

        // Update instability indicator based on recent frame drop rate
        self.wm.update_instability_indicator();

        // Set the next wake-up time to ~16ms from now (one frame at 60fps).
        // This ensures the event loop sleeps when idle but wakes periodically
        // to check for pending frames. If a redraw is requested via the proxy,
        // it will wake immediately.
        let next_wake = std::time::Instant::now() + std::time::Duration::from_millis(16);
        event_loop.set_control_flow(winit::event_loop::ControlFlow::WaitUntil(next_wake));
    }

    fn new_events(&mut self, _event_loop: &ActiveEventLoop, _cause: StartCause) {}
}

impl WindowManager {
    fn build_window_attrs(&self) -> winit::window::WindowAttributes {
        let mut attrs = winit::window::WindowAttributes::default()
            .with_title(&self.config.title)
            .with_decorations(!self.config.decorationless)
            .with_transparent(self.config.transparent)
            .with_resizable(self.config.resizable);

        if self.config.width > 0 && self.config.height > 0 {
            attrs = attrs.with_inner_size(winit::dpi::PhysicalSize::new(
                self.config.width, self.config.height,
            ));
        }

        if let Some(_monitor_idx) = self.config.monitor_index {
            if self.config.x >= 0 && self.config.y >= 0 {
                attrs = attrs.with_position(winit::dpi::Position::Physical(
                    winit::dpi::PhysicalPosition::new(self.config.x, self.config.y),
                ));
            }
        }

        attrs
    }
}


