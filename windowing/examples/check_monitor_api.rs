// Test fixture to verify GDK4 0.11 Monitor API — not meant to run, just compile-checks types
use gtk4::prelude::*;

fn _check_downcast() {
    let display = gdk4::Display::default().expect("No default display");
    let monitors_list: gtk4::gio::ListModel = display.monitors();

    for i in 0..monitors_list.n_items() {
        if let Some(obj) = monitors_list.item(i) {
            // Test: can we downcast glib::Object to gdk4::Monitor?
            use glib::object::Cast;
            let mon_result: Result<gdk4::Monitor, _> = obj.downcast();
            // If this compiles without "not implemented for Monitor", we're good.
            let _ = mon_result;

            // Also verify Monitor methods exist
            if let Ok(mon) = mon_result {
                let _geom: gdk4::Rectangle = mon.geometry();
                let _sf: i32 = mon.scale_factor();
                let _name: Option<String> = mon.name();
            }
        }
    }
}
