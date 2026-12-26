//! Start-up step: the thread that reads commands typed in the terminal.
use device_manager::app_paths;
use log::info;
use std::io::BufRead;

use crate::capture_loop::WindowProxy;

/// Start the command thread. It ends with the program: nothing waits for it.
pub(crate) fn start(redraw_proxy_holder: &WindowProxy) {
    // Spawn stdin command handler thread
    let proxy_clone = redraw_proxy_holder.clone();
    std::thread::Builder::new()
        .name("stdin-cmd".into())
        .spawn(move || {
            let stdin = std::io::stdin();
            for line in stdin.lock().lines() {
                let line = match line {
                    Ok(l) => l,
                    Err(_) => break,
                };
                let parts: Vec<&str> = line.trim().split_whitespace().collect();
                if parts.is_empty() {
                    continue;
                }
                match parts[0] {
                    "screenshot" | "ss" => {
                        let path = if parts.len() > 1 {
                            parts[1].to_string()
                        } else {
                            let ts = std::time::SystemTime::now()
                                .duration_since(std::time::UNIX_EPOCH)
                                .map(|d| d.as_millis())
                                .unwrap_or(0);
                            app_paths::fallback_dir()
                                .join(format!("pouncelot-screenshot-{ts}.png"))
                                .display()
                                .to_string()
                        };
                        info!("stdin: screenshot → {}", path);
                        if let Some(ref proxy) = *proxy_clone.lock().unwrap() {
                            let _ = proxy.send_event(windowing::WindowCommand::Screenshot(path));
                        }
                    }
                    "feed" | "f" => {
                        if parts.len() > 1 {
                            if let Ok(feed_num) = parts[1].parse::<usize>() {
                                info!("stdin: switch to feed {}", feed_num);
                                // Directly send via WM's event_loop_proxy
                                // The WindowCommand::SwitchFeed will be processed by the window app handler
                                if let Some(ref proxy) = *proxy_clone.lock().unwrap() {
                                    let _ = proxy.send_event(windowing::WindowCommand::SwitchFeed(feed_num));
                                }
                            } else {
                                eprintln!("Invalid feed number: {}", parts[1]);
                            }
                        } else {
                            eprintln!("Usage: feed <number>");
                        }
                    }
                    "quit" | "exit" | "q" => {
                        info!("stdin: quit requested");
                        if let Some(ref proxy) = *proxy_clone.lock().unwrap() {
                            let _ = proxy.send_event(windowing::WindowCommand::Shutdown);
                        }
                        break;
                    }
                    "help" | "h" => {
                        println!("Commands:");
                        println!("  screenshot [path] — capture current frame as PNG");
                        println!("  feed <number>     — switch to a different feed");
                        println!("  quit              — exit the application");
                    }
                    other => {
                        eprintln!("Unknown command: {}. Type 'help' for usage.", other);
                    }
                }
            }
        })
        .expect("Failed to spawn stdin handler thread");

    info!("Stdin command handler started. Type 'help' for commands.");
}
