//! The picture on Macs without Metal, through the system's old OpenGL.
//!
//! wgpu draws through Metal on a Mac and cannot open a window without it.
//! Macs from before 2012 have none, but do have OpenGL 3.3. wgpu can use an
//! OpenGL context that we make, as long as we put the picture in the window
//! ourselves: [`GlWindow`] gives wgpu a texture to draw the whole window on,
//! and [`GlWindow::present`] copies it to the screen.
//!
//! Everything here runs on the main thread, where the context stays current.

// Apple calls all of OpenGL deprecated; these Macs have nothing else.
#![allow(deprecated)]

use std::ffi::{c_char, c_int, c_void, CString};
use std::mem::ManuallyDrop;
use std::ptr::NonNull;

use glow::HasContext as _;
use objc2::rc::Retained;
use objc2::runtime::AnyObject;
use objc2::{AnyThread as _, MainThreadMarker};
use objc2_app_kit::{
    NSOpenGLContext, NSOpenGLPFAAccelerated, NSOpenGLPFAColorSize, NSOpenGLPFADoubleBuffer,
    NSOpenGLPFAOpenGLProfile, NSOpenGLPixelFormat, NSOpenGLProfileVersion3_2Core, NSView,
};
use winit::raw_window_handle::{HasWindowHandle as _, RawWindowHandle};

/// The colour format of the texture wgpu draws on.
pub(crate) const FORMAT: wgpu::TextureFormat = wgpu::TextureFormat::Rgba8Unorm;

#[link(name = "Metal", kind = "framework")]
extern "C" {
    /// Returns an owned object, or null when this Mac has no Metal.
    fn MTLCreateSystemDefaultDevice() -> *mut AnyObject;
}

extern "C" {
    fn dlopen(path: *const c_char, mode: c_int) -> *mut c_void;
    fn dlsym(handle: *mut c_void, name: *const c_char) -> *mut c_void;
}

/// Whether this Mac has no Metal, so [`GlWindow`] is needed.
pub(crate) fn metal_is_missing() -> bool {
    // SAFETY: the function takes nothing; `from_raw` takes over the object it
    // returns and accepts null.
    unsafe { Retained::from_raw(MTLCreateSystemDefaultDevice()) }.is_none()
}

/// The limits to ask wgpu for: the usual ones are more than OpenGL 3.3 has.
pub(crate) fn limits(adapter: &wgpu::Adapter) -> wgpu::Limits {
    wgpu::Limits::downlevel_webgl2_defaults().using_resolution(adapter.limits())
}

/// One window drawn through OpenGL. Its context is never released: wgpu uses
/// it until its last object is gone, and OpenGL without one crashes.
pub(crate) struct GlWindow {
    /// What wgpu draws on; the size of the window.
    target: Option<wgpu::Texture>,
    gl: glow::Context,
    /// Reads `target` while it is copied to the window.
    source: glow::Framebuffer,
    context: ManuallyDrop<Retained<NSOpenGLContext>>,
    main_thread: MainThreadMarker,
}

impl GlWindow {
    /// Make an OpenGL context for `window` and a wgpu adapter on it.
    pub(crate) fn open(
        window: &winit::window::Window,
    ) -> Result<(Self, wgpu::Instance, wgpu::Adapter), String> {
        let main_thread = MainThreadMarker::new().ok_or("not on the main thread")?;
        let handle = window.window_handle().map_err(|error| error.to_string())?;
        let RawWindowHandle::AppKit(handle) = handle.as_raw() else {
            return Err("the window is not a Mac window".to_string());
        };
        // SAFETY: winit gives the window's NSView, which lives as long as the
        // borrowed window, and we are on the main thread.
        let view: &NSView = unsafe { handle.ns_view.cast::<NSView>().as_ref() };

        let mut attributes = [
            NSOpenGLPFAOpenGLProfile,
            NSOpenGLProfileVersion3_2Core,
            NSOpenGLPFAAccelerated,
            NSOpenGLPFADoubleBuffer,
            NSOpenGLPFAColorSize,
            24,
            0,
        ];
        // SAFETY: the list ends with 0, as the call wants.
        let format = unsafe {
            NSOpenGLPixelFormat::initWithAttributes(
                NSOpenGLPixelFormat::alloc(),
                NonNull::from(&mut attributes).cast(),
            )
        }
        .ok_or("this Mac has no OpenGL 3.2")?;
        let context = NSOpenGLContext::initWithFormat_shareContext(
            NSOpenGLContext::alloc(),
            &format,
            None,
        )
        .ok_or("no OpenGL context")?;
        view.setWantsBestResolutionOpenGLSurface(true);
        context.setView(Some(view), main_thread);
        context.makeCurrentContext();

        // SAFETY: a constant, NUL-terminated path; the library is part of
        // macOS and stays loaded.
        let library = unsafe {
            dlopen(c"/System/Library/Frameworks/OpenGL.framework/OpenGL".as_ptr(), 1)
        };
        if library.is_null() {
            return Err("the OpenGL library is missing".to_string());
        }
        let mut find = |name: &str| match CString::new(name) {
            // SAFETY: `library` is a loaded library, `name` ends with NUL.
            Ok(name) => unsafe { dlsym(library, name.as_ptr()) as *const c_void },
            Err(_) => std::ptr::null(),
        };
        // SAFETY: the context was made current above and stays so.
        let (gl, source, exposed) = unsafe {
            let gl = glow::Context::from_loader_function(&mut find);
            let source = gl.create_framebuffer()?;
            let exposed = wgpu::hal::gles::Adapter::new_external(&mut find, Default::default())
                .ok_or("wgpu cannot use this OpenGL")?;
            (gl, source, exposed)
        };
        let instance = wgpu::Instance::new(wgpu::InstanceDescriptor::new_without_display_handle());
        // SAFETY: the adapter was just made and is used nowhere else.
        let adapter = unsafe { instance.create_adapter_from_hal(exposed) };
        let window = Self { target: None, gl, source, context: ManuallyDrop::new(context), main_thread };
        Ok((window, instance, adapter))
    }

    /// Follow the window to a new size. Neither side may be 0.
    pub(crate) fn configure(&mut self, device: &wgpu::Device, width: u32, height: u32) {
        self.context.update(self.main_thread);
        self.target = Some(device.create_texture(&wgpu::TextureDescriptor {
            label: Some("mac-gl-window"),
            size: wgpu::Extent3d { width, height, depth_or_array_layers: 1 },
            mip_level_count: 1,
            sample_count: 1,
            dimension: wgpu::TextureDimension::D2,
            format: FORMAT,
            usage: wgpu::TextureUsages::RENDER_ATTACHMENT | wgpu::TextureUsages::COPY_SRC,
            view_formats: &[],
        }));
    }

    /// The texture to draw the next picture on.
    pub(crate) fn target(&self) -> Option<&wgpu::Texture> {
        self.target.as_ref()
    }

    /// Show what was drawn on [`GlWindow::target`]; call after the submit.
    pub(crate) fn present(&self) {
        let Some(target) = &self.target else { return };
        let (width, height) = (target.width() as i32, target.height() as i32);
        let gl = &self.gl;
        // SAFETY: the context is current on this thread, and the texture is
        // alive for the whole copy. wgpu sets this state again before it
        // draws; its own present changes the same.
        unsafe {
            let Some(texture) = target.as_hal::<wgpu::hal::api::Gles>() else { return };
            let wgpu::hal::gles::TextureInner::Texture { raw, .. } = texture.inner else { return };
            gl.disable(glow::SCISSOR_TEST);
            // The colours are already right; the copy must not convert them.
            let srgb = gl.is_enabled(glow::FRAMEBUFFER_SRGB);
            gl.disable(glow::FRAMEBUFFER_SRGB);
            gl.color_mask(true, true, true, true);
            gl.bind_framebuffer(glow::DRAW_FRAMEBUFFER, None);
            gl.bind_framebuffer(glow::READ_FRAMEBUFFER, Some(self.source));
            gl.framebuffer_texture_2d(
                glow::READ_FRAMEBUFFER,
                glow::COLOR_ATTACHMENT0,
                glow::TEXTURE_2D,
                Some(raw),
                0,
            );
            // wgpu keeps the top row first, OpenGL's window the bottom row.
            gl.blit_framebuffer(
                0, height, width, 0, 0, 0, width, height,
                glow::COLOR_BUFFER_BIT,
                glow::NEAREST,
            );
            gl.bind_framebuffer(glow::READ_FRAMEBUFFER, None);
            if srgb {
                gl.enable(glow::FRAMEBUFFER_SRGB);
            }
        }
        self.context.flushBuffer();
    }
}
