//! Packaging probe for ticket 1 (SPICE inside the AppImage).
//!
//! usage: spice-probe <spice://host:port> <out.png> [timeout-seconds]
//!
//! Connects, waits for the first display picture, lets it settle for a moment,
//! writes it as an RGB PNG and exits 0. Any failure exits non-zero.
use glib::prelude::*;
use spice_client_glib::{prelude::*, *};
use std::{
    cell::RefCell,
    collections::HashSet,
    rc::Rc,
    time::{Duration, Instant},
};

const SETTLE: Duration = Duration::from_millis(1500);

fn main() -> anyhow::Result<()> {
    let args: Vec<String> = std::env::args().collect();
    if args.len() < 3 {
        anyhow::bail!("usage: {} <spice://host:port> <out.png> [timeout-seconds]", args[0]);
    }
    let (uri, out) = (args[1].clone(), args[2].clone());
    let timeout = Duration::from_secs(args.get(3).map(|s| s.parse()).transpose()?.unwrap_or(20));

    let session = Session::new();
    session.set_uri(Some(&uri));
    session.set_enable_audio(false);
    session.set_enable_usbredir(false);
    session.set_enable_smartcard(false);

    let display: Rc<RefCell<Option<DisplayChannel>>> = Default::default();
    let d2 = display.clone();
    session.connect_channel_new(move |_, ch| {
        ch.connect_channel_event(|ch, ev| eprintln!("channel {} {:?}", ch.type_().name(), ev));
        if let Ok(d) = ch.clone().downcast::<DisplayChannel>() {
            ChannelExt::connect(&d);
            *d2.borrow_mut() = Some(d);
        }
    });
    if !session.connect() {
        anyhow::bail!("session.connect() failed for {uri}");
    }

    let main_loop = glib::MainLoop::new(None, false);
    let result: Rc<RefCell<Option<anyhow::Result<()>>>> = Default::default();
    let (started, mut first_seen) = (Instant::now(), None::<Instant>);
    let (ml, res) = (main_loop.clone(), result.clone());
    glib::timeout_add_local(Duration::from_millis(100), move || {
        let primary = display
            .borrow()
            .as_ref()
            .and_then(|d| d.primary(0))
            .filter(|p| p.width() > 0 && p.height() > 0 && p.stride() > 0);
        match primary {
            Some(p) => {
                let seen = *first_seen.get_or_insert_with(Instant::now);
                if seen.elapsed() < SETTLE {
                    return glib::ControlFlow::Continue;
                }
                *res.borrow_mut() = Some(save_png(&p, &out));
            }
            None if started.elapsed() > timeout => {
                *res.borrow_mut() = Some(Err(anyhow::anyhow!("no picture within {timeout:?}")));
            }
            None => return glib::ControlFlow::Continue,
        }
        ml.quit();
        glib::ControlFlow::Break
    });
    main_loop.run();
    session.disconnect();
    let outcome = result.borrow_mut().take();
    outcome.unwrap_or_else(|| Err(anyhow::anyhow!("loop ended without result")))
}

fn save_png(p: &DisplayPrimary, out: &str) -> anyhow::Result<()> {
    let (w, h, stride) = (p.width(), p.height(), p.stride());
    let data = p.data();
    anyhow::ensure!(data.len() >= h * stride, "picture buffer too short");
    // 32-bit xRGB little-endian: bytes are B, G, R, unused.
    let mut rgb = Vec::with_capacity(w * h * 3);
    let mut colours = HashSet::new();
    for y in 0..h {
        for q in data[y * stride..][..w * 4].chunks_exact(4) {
            rgb.extend_from_slice(&[q[2], q[1], q[0]]);
            if colours.len() < 64 {
                colours.insert([q[2], q[1], q[0]]);
            }
        }
    }
    let mut enc = png::Encoder::new(std::fs::File::create(out)?, w as u32, h as u32);
    enc.set_color(png::ColorType::Rgb);
    enc.set_depth(png::BitDepth::Eight);
    enc.write_header()?.write_image_data(&rgb)?;
    println!("PICTURE {w}x{h} distinct_colours>={} -> {out}", colours.len());
    Ok(())
}
