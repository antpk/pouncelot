//! What the window's pictures are drawn on: a wgpu surface, or our own OpenGL
//! on Macs that have no Metal (`mac_gl`).

/// The drawing area of one window.
pub enum WindowSurface {
    Wgpu(wgpu::Surface<'static>),
    #[cfg(target_os = "macos")]
    OpenGl(crate::mac_gl::GlWindow),
}

/// [`wgpu::CurrentSurfaceTexture`], with a picture of either kind.
pub enum Acquired {
    Success(WindowPicture),
    Suboptimal(WindowPicture),
    Timeout,
    Occluded,
    Outdated,
    Lost,
    Validation,
}

/// The texture for one picture; [`WindowPicture::present`] shows it.
pub enum WindowPicture {
    Wgpu(wgpu::SurfaceTexture),
    #[cfg(target_os = "macos")]
    OpenGl(wgpu::Texture),
}

impl WindowSurface {
    pub fn configure(&mut self, device: &wgpu::Device, config: &wgpu::SurfaceConfiguration) {
        match self {
            Self::Wgpu(surface) => surface.configure(device, config),
            #[cfg(target_os = "macos")]
            Self::OpenGl(window) => window.configure(device, config.width, config.height),
        }
    }

    /// The texture for the next picture.
    pub fn acquire(&self) -> Acquired {
        match self {
            Self::Wgpu(surface) => match surface.get_current_texture() {
                wgpu::CurrentSurfaceTexture::Success(t) => Acquired::Success(WindowPicture::Wgpu(t)),
                wgpu::CurrentSurfaceTexture::Suboptimal(t) => {
                    Acquired::Suboptimal(WindowPicture::Wgpu(t))
                }
                wgpu::CurrentSurfaceTexture::Timeout => Acquired::Timeout,
                wgpu::CurrentSurfaceTexture::Occluded => Acquired::Occluded,
                wgpu::CurrentSurfaceTexture::Outdated => Acquired::Outdated,
                wgpu::CurrentSurfaceTexture::Lost => Acquired::Lost,
                wgpu::CurrentSurfaceTexture::Validation => Acquired::Validation,
            },
            #[cfg(target_os = "macos")]
            Self::OpenGl(window) => match window.target() {
                Some(texture) => Acquired::Success(WindowPicture::OpenGl(texture.clone())),
                None => Acquired::Outdated,
            },
        }
    }

    /// Show a picture from [`WindowSurface::acquire`], after its submit to `queue`.
    pub fn present(&self, queue: &wgpu::Queue, picture: WindowPicture) {
        match picture {
            WindowPicture::Wgpu(texture) => queue.present(texture),
            #[cfg(target_os = "macos")]
            WindowPicture::OpenGl(_) => {
                if let Self::OpenGl(window) = self {
                    window.present();
                }
            }
        }
    }
}

impl WindowPicture {
    pub fn texture(&self) -> &wgpu::Texture {
        match self {
            Self::Wgpu(picture) => &picture.texture,
            #[cfg(target_os = "macos")]
            Self::OpenGl(texture) => texture,
        }
    }
}
