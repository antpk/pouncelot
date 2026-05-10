/// Window management using winit + wgpu.

use std::sync::Arc;
use std::time::Instant;

use crossbeam::channel::Receiver;
use log::{debug, error, info};
use winit::{
    application::ApplicationHandler,
    event::{StartCause, WindowEvent},
    event_loop::{ActiveEventLoop, EventLoop, EventLoopProxy},
    keyboard::{Key, ModifiersState, PhysicalKey},
    window::WindowId,
};

use crate::config::WindowConfig;
use crate::input::{InputEvent, InputManager};
use crate::renderer::Renderer;
use crate::trigger_latency::TriggerLatencyTracker;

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
pub struct IncomingFrame {
    pub width: u32,
    pub height: u32,
    pub data: Vec<u8>,
}

pub enum WindowCommand {
    Frame(IncomingFrame),
    SetDeviceStatus(DeviceStatus),
    SwitchFeed(usize),
    Hide,
    Show,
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
    active_feed: usize,
    visible: bool,
    event_loop_proxy: Option<EventLoopProxy<WindowCommand>>,
    /// Receiver for frames from the capture thread.
    frame_receiver: Option<Receiver<IncomingFrame>>,
    /// Queued frame waiting to be rendered.
    pending_frame: Option<IncomingFrame>,
}

impl WindowManager {
    pub fn new(config: WindowConfig) -> Self {
        debug!("Creating WindowManager with config: {:?}", config);
        Self {
            config,
            window: None,
            renderer: None,
            overlay: None,
            input_manager: InputManager::new(crate::input::InputConfig::default()),
            latency_tracker: TriggerLatencyTracker::default(),
            device_status: DeviceStatus::Active,
            active_feed: 0,
            visible: false,
            event_loop_proxy: None,
            frame_receiver: None,
            pending_frame: None,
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
        }
    }

    pub fn active_feed(&self) -> usize { self.active_feed }

    pub fn switch_feed(&mut self, feed: usize) {
        if feed != self.active_feed {
            let now = Instant::now();
            debug!("Switching feed: {} → {}", self.active_feed, feed);
            self.active_feed = feed;
            self.latency_tracker.record_transition(now);
        }
    }

    pub fn latency_tracker(&self) -> &TriggerLatencyTracker { &self.latency_tracker }
    pub fn input_manager(&self) -> &InputManager { &self.input_manager }
    pub fn input_manager_mut(&mut self) -> &mut InputManager { &mut self.input_manager }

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

    /// Queue an incoming frame for rendering.
    /// The frame is stored and rendered on the next render cycle.
    pub fn handle_frame(&mut self, frame: IncomingFrame) {
        debug!("Queuing frame: {}x{} ({} bytes)", frame.width, frame.height, frame.data.len());
        self.pending_frame = Some(frame);
    }

    /// Render any pending frame. Returns true if a frame was rendered.
    /// This is called from the event loop's `about_to_wait` handler.
    pub fn render_pending_frame(&mut self) -> bool {
        if let Some(frame) = self.pending_frame.take() {
            if let Some(renderer) = &mut self.renderer {
                let texture = renderer.create_texture(frame.width, frame.height, &frame.data);
                renderer.render_texture(&texture);
                debug!("Rendered queued frame: {}x{}", frame.width, frame.height);
                return true;
            }
        }
        false
    }

    /// Draw a texture directly to the surface (for direct texture rendering).
    /// This bypasses the pending frame queue.
    pub fn draw_frame(&mut self, texture: &wgpu::Texture) {
        if let Some(renderer) = &mut self.renderer {
            renderer.render_texture(texture);
        }
    }

    /// Run the winit event loop, processing frames from the capture thread.
    ///
    /// # Arguments
    ///
    /// * `frame_receiver` — A `crossbeam::channel::Receiver<IncomingFrame>` for
    ///   receiving frames from the capture thread.
    pub fn run(mut self, frame_receiver: Receiver<IncomingFrame>) {
        info!("Starting winit event loop");
        self.frame_receiver = Some(frame_receiver);
        let event_loop = EventLoop::with_user_event().build().expect("Failed to create event loop");
        self.event_loop_proxy = Some(event_loop.create_proxy());
        let mut handler = WindowAppHandler::new(self);
        event_loop.run_app(&mut handler).expect("Event loop failed");
        info!("Event loop exited");
    }
}

/// Simple overlay for visual feedback (feed flash, error state).
pub struct Overlay {
    error_state: Option<ErrorStateKind>,
    error_timestamp: Option<Instant>,
    feed_flash: Option<(usize, Instant)>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ErrorStateKind {
    Disconnected,
    Reconnecting,
}

impl Default for Overlay {
    fn default() -> Self {
        Self {
            error_state: None,
            error_timestamp: None,
            feed_flash: None,
        }
    }
}

impl Overlay {
    pub fn set_error_state(&mut self, state: Option<ErrorStateKind>) {
        self.error_state = state;
        self.error_timestamp = if state.is_some() { Some(Instant::now()) } else { None };
    }

    pub fn flash_feed_id(&mut self, feed: usize) {
        self.feed_flash = Some((feed, Instant::now()));
    }

    pub fn has_active_feedback(&self) -> bool {
        let has_flash = self.feed_flash.as_ref()
            .map(|(_, t)| t.elapsed() < std::time::Duration::from_millis(500))
            .unwrap_or(false);
        let has_error = self.error_state.is_some()
            && self.error_timestamp
                .map(|t| t.elapsed() < std::time::Duration::from_secs(5))
                .unwrap_or(false);
        has_flash || has_error
    }
}

struct WindowAppHandler {
    wm: WindowManager,
}

impl WindowAppHandler {
    fn new(wm: WindowManager) -> Self { Self { wm } }

    fn init_renderer(
        &mut self,
        event_loop: &ActiveEventLoop,
        width: u32,
        height: u32,
    ) -> Result<(), String> {
        let window_attrs = self.wm.build_window_attrs();
        let window = event_loop
            .create_window(window_attrs)
            .map_err(|e| format!("Failed to create window: {}", e))?;
        let window = Arc::new(window);

        let instance = wgpu::Instance::new(wgpu::InstanceDescriptor {
            backends: wgpu::Backends::PRIMARY,
            ..Default::default()
        });

        let surface = instance.create_surface(window.clone())
        .map_err(|e| format!("Failed to create wgpu surface: {}", e))?;

        let adapter = futures::executor::block_on(async {
            instance.request_adapter(&wgpu::RequestAdapterOptions {
                power_preference: wgpu::PowerPreference::HighPerformance,
                compatible_surface: Some(&surface),
                ..Default::default()
            }).await
        }).ok_or("Failed to request wgpu adapter")?;

        let (device, queue) = futures::executor::block_on(async {
            adapter.request_device(
                &wgpu::DeviceDescriptor {
                    label: Some("project-x-window"),
                    required_features: wgpu::Features::empty(),
                    required_limits: wgpu::Limits::default(),
                },
                None,
            ).await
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

        let renderer = Renderer::new_with_device_queue(
            instance, surface, device, queue, adapter, width, height, format,
        );

        self.wm.window = Some(window);
        self.wm.renderer = Some(renderer);
        self.wm.overlay = Some(Overlay::default());
        self.wm.visible = true;

        Ok(())
    }

    fn render(&mut self) {
        if let (Some(window), Some(renderer)) = (&self.wm.window, &mut self.wm.renderer) {
            let size = window.inner_size();
            if size.width == 0 || size.height == 0 { return; }

            // Get current surface texture
            let surface_texture = match renderer.surface.get_current_texture() {
                Ok(t) => t,
                Err(_) => return,
            };

            let output_view = surface_texture.texture.create_view(&wgpu::TextureViewDescriptor::default());

            // Encode render commands
            let mut encoder = renderer.device.create_command_encoder(
                &wgpu::CommandEncoderDescriptor { label: Some("frame-encoder") },
            );

            {
                let mut render_pass = encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
                    label: Some("composite-pass"),
                    color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                        view: &output_view,
                        resolve_target: None,
                        ops: wgpu::Operations {
                            load: wgpu::LoadOp::Clear(wgpu::Color::BLACK),
                            store: wgpu::StoreOp::Store,
                        },
                    })],
                    depth_stencil_attachment: None,
                    timestamp_writes: None,
                    occlusion_query_set: None,
                });
                // Video frames rendered by Renderer::render_texture()
            }

            renderer.queue.submit(std::iter::once(encoder.finish()));
            surface_texture.present();
        }
    }

    fn handle_window_command(&mut self, cmd: WindowCommand) {
        match cmd {
            WindowCommand::Frame(frame) => { self.wm.handle_frame(frame); }
            WindowCommand::SetDeviceStatus(status) => { self.wm.set_device_status(status); }
            WindowCommand::SwitchFeed(feed) => { self.wm.switch_feed(feed); }
            WindowCommand::Hide => { self.wm.hide(); }
            WindowCommand::Show => { self.wm.show(); }
            WindowCommand::Shutdown => {}
        }
    }

    fn handle_keyboard_input(&mut self, event: &winit::event::KeyEvent) {
        if let winit::keyboard::Key::Character(ch) = &event.logical_key {
            if ch.as_str() == "q" {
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
        // The renderer is already created during the first `resumed` event.
        if self.wm.renderer.is_some() {
            debug!("Renderer already initialized, skipping resumed init");
            return;
        }
        let (width, height) = (self.wm.config.width, self.wm.config.height);
        if self.init_renderer(event_loop, width, height).is_err() {
            error!("Failed to initialize renderer");
        }
    }

    fn window_event(
        &mut self,
        _event_loop: &ActiveEventLoop,
        _window_id: WindowId,
        event: WindowEvent,
    ) {
        match &event {
            WindowEvent::CloseRequested => {
                if let Some(window) = &self.wm.window {
                    window.set_visible(false);
                    self.wm.visible = false;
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
            WindowEvent::Destroyed => { _event_loop.exit(); }
            _ => {}
        }
    }

    fn user_event(&mut self, _event_loop: &ActiveEventLoop, cmd: WindowCommand) {
        match cmd {
            WindowCommand::Shutdown => { _event_loop.exit(); }
            _ => { self.handle_window_command(cmd); }
        }
    }

    fn about_to_wait(&mut self, _event_loop: &ActiveEventLoop) {
        // Process any pending frames from the capture thread
        let mut has_frame = false;
        if let Some(ref receiver) = self.wm.frame_receiver {
            while let Ok(frame) = receiver.try_recv() {
                self.wm.handle_frame(frame);
                has_frame = true;
            }
        }

        // Render pending frame if one arrived, otherwise do a minimal render
        if has_frame {
            // handle_frame queued the frame; render_pending_frame will render it
            self.wm.render_pending_frame();
        } else {
            // No new frame — do a minimal render to keep the window alive
            self.render();
        }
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
