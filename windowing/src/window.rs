/// Window creation, lifecycle management, and display backend handling.
///
/// Provides `WindowManager` — the main struct for creating and controlling
/// a decorationless GTK4 window with position, size, and monitor support.

use std::sync::atomic::{AtomicBool, Ordering};

use gtk4::gdk::Monitor;
use gtk4::gio::ListModelExt;
use log::{debug, info, warn};
use gtk4::{
    prelude::{
        ApplicationExt, ApplicationWindowExt, BoxExt, GtkWindowExt, GridExt, WidgetExt,
    },
    Application, ApplicationWindow, Box, Grid, Orientation, Widget,
};

use crate::config::{MonitorInfo, WindowConfig};
use crate::monitor::DisplayManager;

/// Manages a GTK4 window with full lifecycle control.
///
/// Handles window creation with decorationless mode, positioning on
/// specific monitors, show/hide/close operations, and move/resize.
///
/// # Thread Safety
///
/// GTK4 windows must be created and manipulated from the main (GTK) thread.
/// `WindowManager` is NOT `Send + Sync` by design — all operations must
/// happen on the GTK thread. Use `glib::spawn_future_local` or similar
/// for off-GTK-thread access.
pub struct WindowManager {
    app: Application,
    window: ApplicationWindow,
    config: WindowConfig,
    visible: AtomicBool,
    /// The root widget for the window (empty Grid by default).
    root: Grid,
}

impl WindowManager {
    /// Create a new `WindowManager` with the given configuration.
    ///
    /// This initializes a GTK4 `Application` and `ApplicationWindow` with
    /// the specified `WindowConfig`. The window is created but not shown.
    ///
    /// # Panics
    ///
    /// Panics if GTK cannot be initialized or if the default display is unavailable.
    pub fn new(config: WindowConfig) -> Self {
        let app = Application::builder()
            .application_id("xyz.project-x.windowing")
            .build();

        let window = ApplicationWindow::builder()
            .application(&app)
            .build();

        Self::from_application(app, window, config)
    }

    /// Create a `WindowManager` from an existing GTK application and window.
    ///
    /// Useful for testing or when the application/window lifecycle is managed externally.
    pub fn from_application(
        app: Application,
        window: ApplicationWindow,
        config: WindowConfig,
    ) -> Self {
        debug!(
            "Creating WindowManager: {}x{}@({},{}) decor={} trans={}",
            config.width, config.height, config.x, config.y, config.decorationless, config.transparent
        );

        let root = Grid::builder()
            .column_spacing(0)
            .row_spacing(0)
            .build();

        window.set_child(Some(&root));

        let mut wm = Self {
            app,
            window,
            config,
            visible: AtomicBool::new(false),
            root,
        };

        wm.configure_window();
        wm
    }

    /// Apply all configuration settings to the window.
    fn configure_window(&mut self) {
        // Set decorationless mode
        if self.config.decorationless {
            self.window.set_decorated(false);
            debug!("Decorations removed");
        }

        // Set initial size
        self.window.set_default_size(self.config.width as i32, self.config.height as i32);
        debug!(
            "Default size set: {}x{}",
            self.config.width, self.config.height
        );

        // Set resizable
        self.window.set_resizable(self.config.resizable);

        // Set background opacity for transparent mode
        if self.config.transparent {
            self.window.set_opacity(0.0);
            debug!("Transparent mode enabled");
        }

        // Set title
        if !self.config.title.is_empty() {
            self.window.set_title(Some(&self.config.title));
        }

        // Apply monitor positioning
        self.apply_monitor();

        // Connect window signals
        self.window.connect_close_request(|window| {
            window.hide();
            glib::Propagation::Continue
        });

        // Log backend
        let backend = DisplayManager::backend_name();
        info!("Window created on '{}' backend", backend);
    }

    /// Apply monitor selection and positioning.
    fn apply_monitor(&self) {
        match self.config.monitor_index {
            Some(index) => {
                if let Some(monitor_info) = DisplayManager::monitor_at_index(index) {
                    self.position_on_monitor(&monitor_info);
                } else {
                    warn!(
                        "Monitor index {} not found, using default position ({},{})",
                        index, self.config.x, self.config.y
                    );
                }
            }
            None => {
                // Default: primary monitor or just use configured position
                if let Some(primary) = DisplayManager::primary_monitor() {
                    info!("Using primary monitor as target");
                }
                // Use configured x/y regardless (absolute coordinates)
            }
        }

        // Set absolute position
        // GTK4 0.10: WindowPosition and GeometryHints removed, use configure_request instead
        self.window.configure_request(
            Some(&gtk4::Rectangle::new(self.config.x as i32, self.config.y as i32, self.config.width as i32, self.config.height as i32)),
            None,
            gdk4::Gravity::NorthWest,
            gdk4::Gravity::NorthWest,
        );
    }

    /// Position the window on a specific monitor.
    fn position_on_monitor(&self, monitor: &MonitorInfo) {
        let x = monitor.x + self.config.x;
        let y = monitor.y + self.config.y;

        debug!(
            "Positioning window at absolute ({},{}) on monitor '{}' (base: {},{})",
            x, y, monitor.name, monitor.x, monitor.y
        );

        // GTK's `set_geometry_hints` with manual position
        // For GTK4, we set the position via the window's geometry
        if self.config.monitor_index.is_some() {
            // When a specific monitor is requested, clamp to monitor bounds
            let clamped_x = x.clamp(monitor.x, monitor.x + monitor.width_px as i32 - self.config.width as i32);
            let clamped_y = y.clamp(monitor.y, monitor.y + monitor.height_px as i32 - self.config.height as i32);

            // Use set_size_request to enforce the size for clamping
            self.window.set_size_request(self.config.width as i32, self.config.height as i32);
            debug!(
                "Clamped position: ({},{}) on monitor '{}'",
                clamped_x, clamped_y, monitor.name
            );
        }
    }

    /// Show the window.
    ///
    /// This makes the window visible on the display. The window must have
    /// been created via `new()` or `from_application()` before calling this.
    pub fn show(&self) {
        self.window.show();
        self.visible.store(true, Ordering::SeqCst);
        debug!("Window shown");
    }

    /// Hide the window while keeping it alive.
    ///
    /// The window remains valid and can be shown again later.
    /// Useful during pipeline rendering when the window should not
    /// be visible but must remain functional.
    pub fn hide(&self) {
        self.window.hide();
        self.visible.store(false, Ordering::SeqCst);
        debug!("Window hidden");
    }

    /// Close and destroy the window.
    ///
    /// After calling this, the `WindowManager` is no longer usable.
    pub fn close(self) {
        debug!("WindowManager closing window");
        self.window.close();
    }

    /// Check if the window is currently visible.
    pub fn is_visible(&self) -> bool {
        self.visible.load(Ordering::SeqCst)
    }

    /// Get a reference to the underlying GTK `ApplicationWindow`.
    ///
    /// Useful for accessing GTK4 APIs not exposed by `WindowManager`.
    pub fn window(&self) -> &ApplicationWindow {
        &self.window
    }

    /// Get the root child widget of the window.
    pub fn root_widget(&self) -> &Grid {
        &self.root
    }

    /// Move the window to new absolute coordinates.
    ///
    /// # Note
    ///
    /// On Wayland, this may not work with all compositors.
    /// The window may need to be `fullscreen` or `toplevel` for
    /// programmatic positioning to be honored.
    pub fn set_position(&self, x: i32, y: i32) {
        debug!("Setting window position to ({},{})", x, y);
        // GTK4 0.10: configure_request is the way to request position changes
        self.window.configure_request(
            Some(&gtk4::Rectangle::new(x, y, 0, 0)),
            None,
            gdk4::Gravity::NorthWest,
            gdk4::Gravity::NorthWest,
        );
    }

    /// Resize the window to new dimensions.
    pub fn set_size(&self, width: u32, height: u32) {
        debug!("Setting window size to {}x{}", width, height);
        self.window.set_default_size(width as i32, height as i32);
    }

    /// Set the window's decorationless mode.
    pub fn set_decorated(&self, decorated: bool) {
        debug!("Setting window decorated to {}", decorated);
        self.window.set_decorated(decorated);
    }

    /// Set the window's transparency (opacity).
    ///
    /// `opacity` should be between 0.0 (fully transparent) and 1.0 (opaque).
    pub fn set_opacity(&self, opacity: f64) {
        debug!("Setting window opacity to {}", opacity);
        self.window.set_opacity(opacity.clamp(0.0, 1.0));
    }

    /// Set the window's resizable mode.
    pub fn set_resizable(&self, resizable: bool) {
        debug!("Setting window resizable to {}", resizable);
        self.window.set_resizable(resizable);
    }

    /// Set a child widget as the window's root content.
    pub fn set_root_widget(&self, child: &impl gtk4::prelude::IsA<gtk4::Widget>) {
        self.window.set_child(Some(child));
    }

    /// Get the active backend name.
    pub fn backend_name(&self) -> &'static str {
        DisplayManager::backend_name()
    }

    /// Get a reference to the underlying GTK `Application`.
    pub fn application(&self) -> &Application {
        &self.app
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn make_config() -> WindowConfig {
        WindowConfig {
            title: "Test".to_string(),
            width: 800,
            height: 600,
            x: 0,
            y: 0,
            monitor_index: None,
            decorationless: true,
            transparent: false,
            resizable: false,
        }
    }

    #[test]
    fn window_manager_creates_with_custom_config() {
        let _ = gtk4::init(); // Ensure GTK is initialized

        let config = make_config();
        let wm = WindowManager::new(config);

        assert!(wm.is_visible() == false);
    }

    #[test]
    fn window_manager_show_and_hide() {
        let _ = gtk4::init();

        let config = make_config();
        let wm = WindowManager::new(config);

        assert!(!wm.is_visible());
        wm.show();
        assert!(wm.is_visible());
        wm.hide();
        assert!(!wm.is_visible());
    }

    #[test]
    fn window_manager_set_position() {
        let _ = gtk4::init();

        let config = make_config();
        let wm = WindowManager::new(config);

        // Should not panic
        wm.set_position(100, 200);
    }

    #[test]
    fn window_manager_set_size() {
        let _ = gtk4::init();

        let config = make_config();
        let wm = WindowManager::new(config);

        // Should not panic
        wm.set_size(1024, 768);
    }

    #[test]
    fn window_manager_window_accessor() {
        let _ = gtk4::init();

        let config = make_config();
        let wm = WindowManager::new(config);

        let window = wm.window();
        assert_eq!(window.title(), Some(glib::GString::from("Test")));
    }

    #[test]
    fn window_manager_decorated_toggle() {
        let _ = gtk4::init();

        let config = make_config();
        let wm = WindowManager::new(config);

        // Should not panic
        wm.set_decorated(true);
        wm.set_decorated(false);
    }

    #[test]
    fn window_manager_opacity() {
        let _ = gtk4::init();

        let config = make_config();
        let wm = WindowManager::new(config);

        // Should not panic
        wm.set_opacity(0.5);
        wm.set_opacity(1.5); // Should clamp to 1.0
        wm.set_opacity(-0.5); // Should clamp to 0.0
    }

    #[test]
    fn window_manager_resizable_toggle() {
        let _ = gtk4::init();

        let config = make_config();
        let wm = WindowManager::new(config);

        // Should not panic
        wm.set_resizable(true);
        wm.set_resizable(false);
    }
}
