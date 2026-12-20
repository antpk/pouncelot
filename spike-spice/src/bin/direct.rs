use glib::prelude::*;
use spice_client_glib::{prelude::*, *};
use std::{cell::RefCell, rc::Rc, time::{Duration, Instant}};
// usage: direct <uri> <password> <ca-file|-> <seconds> <out.png>
fn main() -> anyhow::Result<()> {
    let a: Vec<String> = std::env::args().collect();
    let s = Session::new();
    s.set_uri(Some(&a[1])); s.set_password(Some(&a[2]));
    if a[3] != "-" { s.set_ca_file(Some(&a[3])); }
    s.set_enable_audio(false); s.set_enable_usbredir(false); s.set_enable_smartcard(false);
    let disp: Rc<RefCell<Option<DisplayChannel>>> = Default::default();
    let d2 = disp.clone();
    s.connect_channel_new(move |_, c| {
        c.connect_channel_event(|c, e| println!("  {} {:?}", c.type_().name(), e));
        if let Ok(d) = c.clone().downcast::<DisplayChannel>() { ChannelExt::connect(&d); *d2.borrow_mut() = Some(d); }
    });
    s.connect();
    let (ml, t0, end, out) = (glib::MainLoop::new(None, false), Instant::now(), a[4].parse::<u64>()?, a[5].clone());
    let m = ml.clone();
    glib::timeout_add_local(Duration::from_millis(250), move || {
        if t0.elapsed().as_secs() < end { return glib::ControlFlow::Continue }
        match disp.borrow().as_ref().and_then(|d| d.primary(0)).filter(|p| p.width() > 0 && p.stride() > 0) {
            Some(p) => { let mut rgb = vec![]; for y in 0..p.height() { for q in p.data()[y*p.stride()..][..p.width()*4].chunks_exact(4) { rgb.extend_from_slice(&[q[2],q[1],q[0]]) } }
                let mut e = png::Encoder::new(std::fs::File::create(&out).unwrap(), p.width() as u32, p.height() as u32); e.set_color(png::ColorType::Rgb);
                e.write_header().unwrap().write_image_data(&rgb).unwrap(); println!("  PICTURE {}x{}", p.width(), p.height()); }
            None => println!("  NO PICTURE"),
        }
        m.quit(); glib::ControlFlow::Break
    });
    ml.run(); s.disconnect(); Ok(())
}
