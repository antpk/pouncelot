mod bridge;
use anyhow::Result;
use std::{cell::RefCell, rc::Rc, time::{Duration, Instant}};

fn save(path: &str, w: usize, h: usize, stride: usize, bgrx: &[u8]) -> Result<()> {
    let mut rgb = Vec::with_capacity(w * h * 3);
    for y in 0..h { for p in bgrx[y * stride..y * stride + w * 4].chunks_exact(4) { rgb.extend_from_slice(&[p[2], p[1], p[0]]); } }
    let mut e = png::Encoder::new(std::io::BufWriter::new(std::fs::File::create(path)?), w as u32, h as u32);
    e.set_color(png::ColorType::Rgb);
    e.write_header()?.write_image_data(&rgb)?;
    Ok(())
}
fn hash(d: &[u8]) -> u64 { use std::hash::Hasher; let mut h = std::hash::DefaultHasher::new(); h.write(d); h.finish() }

// usage: spike <glib|pure> <host:port> <remote> <vm> <seconds> <key_at_seconds|-1> <outdir> [scancode]
fn main() -> Result<()> {
    tracing_subscriber::fmt().with_env_filter(tracing_subscriber::EnvFilter::from_default_env()).with_writer(std::io::stderr).init();
    let a: Vec<String> = std::env::args().collect();
    let (mode, host, remote, vm, secs, key_at, out) = (a[1].clone(), &a[2], &a[3], &a[4], a[5].parse::<u64>()?, a[6].parse::<i64>()?, a[7].clone());
    let code = a.get(8).map_or(Ok(0x1c), |s| u32::from_str_radix(s, 16))?;
    let rt = tokio::runtime::Runtime::new()?;
    let inc = rt.block_on(async { let i = bridge::Incus::open(host, remote, vm).await?; i.hold_control().await?; anyhow::Ok(i) })?;
    println!("console opened through the Incus API");
    let t0 = Instant::now();
    if mode == "glib" {
        use glib::prelude::*;
        use spice_client_glib::{prelude::*, *};
        let dir = std::path::PathBuf::from(std::env::var("XDG_RUNTIME_DIR")?).join(format!("spice-spike-{}", std::process::id()));
        std::fs::create_dir(&dir)?;
        std::fs::set_permissions(&dir, std::os::unix::fs::PermissionsExt::from_mode(0o700))?;
        let path = dir.join("s");
        let l = { let _g = rt.enter(); tokio::net::UnixListener::bind(&path)? };
        rt.spawn(async move { while let Ok((s, _)) = l.accept().await { tokio::spawn(inc.clone().pump(s)); } });
        let s = Session::new();
        s.set_unix_path(path.to_str());
        s.set_enable_audio(false); s.set_enable_usbredir(false); s.set_enable_smartcard(false); s.set_gl_scanout(false);
        let disp: Rc<RefCell<Option<DisplayChannel>>> = Default::default();
        let inp: Rc<RefCell<Option<InputsChannel>>> = Default::default();
        let upd = Rc::new(RefCell::new(0u64));
        let (d2, i2, u2) = (disp.clone(), inp.clone(), upd.clone());
        s.connect_channel_new(move |_, c| {
            println!("[{:6.2}s] channel {}", t0.elapsed().as_secs_f32(), c.type_().name());
            c.connect_channel_event(move |c, e| println!("[{:6.2}s] {} {:?}", t0.elapsed().as_secs_f32(), c.type_().name(), e));
            if let Ok(d) = c.clone().downcast::<DisplayChannel>() {
                let u = u2.clone();
                d.connect_display_invalidate(move |_, _, _, _, _| *u.borrow_mut() += 1);
                d.connect_display_primary_create(move |d| if let Some(p) = d.primary(0) { println!("[{:6.2}s] screen {}x{} {:?}", t0.elapsed().as_secs_f32(), p.width(), p.height(), p.format()); });
                ChannelExt::connect(&d); *d2.borrow_mut() = Some(d);
            } else if let Ok(i) = c.clone().downcast::<InputsChannel>() { ChannelExt::connect(&i); *i2.borrow_mut() = Some(i); }
        });
        let ok = s.connect(); println!("session connect -> {ok}");
        let ml = glib::MainLoop::new(None, false);
        let (m2, mut last, mut n, mut sent) = (ml.clone(), 0u64, 0, false);
        glib::timeout_add_local(Duration::from_millis(500), move || {
            let t = t0.elapsed();
            if let Some(p) = disp.borrow().as_ref().and_then(|d| d.primary(0)).filter(|p| p.width() > 0 && p.stride() > 0) {
                let h = hash(p.data());
                if h != last { last = h; let f = format!("{out}/glib-{n:03}-{:05.1}s.png", t.as_secs_f32()); n += 1;
                    if let Err(e) = save(&f, p.width(), p.height(), p.stride(), p.data()) { eprintln!("{e}") } }
            }
            if !sent && key_at >= 0 && t.as_secs() as i64 >= key_at { sent = true;
                if let Some(i) = inp.borrow().as_ref() { i.key_press(code); i.key_release(code); println!("[{:6.2}s] KEY {code:#x} sent", t.as_secs_f32()); } }
            if t.as_secs() >= secs { println!("{n} distinct pictures, {} screen updates", upd.borrow()); m2.quit(); return glib::ControlFlow::Break }
            glib::ControlFlow::Continue
        });
        ml.run(); s.disconnect(); std::fs::remove_dir_all(dir)?;
    } else {
        rt.block_on(async move {
            let l = tokio::net::TcpListener::bind("127.0.0.1:0").await?;
            let port = l.local_addr()?.port();
            tokio::spawn(async move { while let Ok((s, _)) = l.accept().await { let _ = s.set_nodelay(true); tokio::spawn(inc.clone().pump(s)); } });
            let c = spice_client::SpiceClientShared::new("127.0.0.1".into(), port);
            println!("connect -> {:?}", tokio::time::timeout(Duration::from_secs(15), c.connect()).await);
            let c2 = c.clone();
            tokio::spawn(async move { println!("event loop ended -> {:?}", c2.start_event_loop().await) });
            let (mut last, mut n, mut sent) = (0u64, 0, false);
            while t0.elapsed().as_secs() < secs {
                tokio::time::sleep(Duration::from_millis(500)).await;
                let t = t0.elapsed();
                match tokio::time::timeout(Duration::from_secs(2), c.get_display_surface(0)).await {
                    Ok(Some(s)) if s.width > 0 => { let h = hash(&s.data); if h != last { last = h;
                        if n == 0 { println!("[{:6.2}s] screen {}x{} format {}", t.as_secs_f32(), s.width, s.height, s.format) }
                        let f = format!("{out}/pure-{n:03}-{:05.1}s.png", t.as_secs_f32()); n += 1;
                        if s.data.len() >= (s.width * s.height * 4) as usize { save(&f, s.width as _, s.height as _, s.width as usize * 4, &s.data)? } } }
                    Err(_) => println!("[{:6.2}s] surface read blocked for 2s", t.as_secs_f32()),
                    _ => {}
                }
                if !sent && key_at >= 0 && t.as_secs() as i64 >= key_at { sent = true;
                    println!("[{:6.2}s] KEY -> {:?} {:?}", t.as_secs_f32(), tokio::time::timeout(Duration::from_secs(2), c.send_key_down(0, code)).await, tokio::time::timeout(Duration::from_secs(2), c.send_key_up(0, code)).await); }
            }
            println!("{n} distinct pictures"); anyhow::Ok(())
        })?;
    }
    Ok(())
}
