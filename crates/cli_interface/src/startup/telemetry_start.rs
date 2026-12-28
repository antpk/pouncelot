//! Start-up step: latency telemetry, only in builds with the telemetry feature.
use core_pipeline::telemetry::{LatencyLogger, Stage as TelemetryStage};
use device_manager::app_paths;
use std::sync::{Arc, Mutex};
use windowing::WindowManager;

/// Connect the latency logger to the window and start the thread that writes
/// its reports.
pub(crate) fn start(wm: &mut WindowManager) -> Arc<Mutex<LatencyLogger>> {
    // Telemetry: create shared logger (FR14)
    let telemetry_logger: Arc<Mutex<LatencyLogger>> = Arc::new(Mutex::new(LatencyLogger::new()));

    {
        // Set up PipelineEnd recorder callback for WindowManager (runs before present).
        // Uses frame_id-aware recording for cross-thread correlation.
        let logger_clone = telemetry_logger.clone();
        wm.set_telemetry_recorder(Some(Box::new(
            move |stage: windowing::telemetry::Stage,
                  _frame_id: u64,
                  timestamp: std::time::Instant| {
                match stage {
                    windowing::telemetry::Stage::PipelineEnd => {
                        // Graceful degradation on poisoned lock — don't crash the pipeline
                        let mut logger = logger_clone.lock().unwrap_or_else(|e| e.into_inner());
                        logger.record_with_frame_id(TelemetryStage::PipelineEnd, _frame_id, timestamp);
                    }
                    _ => {}
                }
            },
        )));
    }

    // Periodic telemetry flush thread (FR14) — handles both stdout and file output.
    // Runs every 10 seconds on a single reporter thread; next_flush paces the
    // loop, so each iteration flushes exactly once. Also calls compact() after
    // each flush to prevent unbounded HashMap growth.
    {
        let logger_clone = telemetry_logger.clone();

        std::thread::Builder::new()
            .name("telemetry-reporter".into())
            .spawn(move || {
                use std::time::Duration;

                let mut next_flush = std::time::Instant::now() + Duration::from_secs(10);

                loop {
                    // Sleep until next scheduled flush time
                    let sleep_duration = next_flush.saturating_duration_since(std::time::Instant::now());
                    if !sleep_duration.is_zero() {
                        std::thread::sleep(sleep_duration);
                    }

                    // next_flush paces this loop, so every iteration flushes
                    // exactly once — no elapsed-time dedup needed. (The old
                    // wall-clock check compared against a 10_000 ms threshold
                    // that Instant/wall-clock drift could keep just out of
                    // reach, silently skipping flushes.)
                    // Acquire the logger and flush to both stdout and file
                    if let Ok(mut logger) = logger_clone.lock() {
                        // Stdout flush (parseable format for benchmarking)
                        logger.report_to_stdout();

                        // File flush (JSONL for post-hoc analysis)
                        let path = match app_paths::telemetry_path() {
                            Some(p) => p.into_os_string().into_string().unwrap_or_else(
                                |_| String::from("~/.config/pouncelot/telemetry.jsonl"),
                            ),
                            None => String::from("~/.config/pouncelot/telemetry.jsonl"),
                        };
                        if let Err(e) = logger.flush_to_file(&path) {
                            eprintln!("telemetry: file flush failed: {}", e);
                        }

                        // Compact to prevent unbounded HashMap growth
                        logger.compact();
                    }

                    // Schedule next flush (drift-corrected)
                    next_flush += Duration::from_secs(10);
                }
            })
            .expect("Failed to spawn telemetry reporter thread");
    }

    telemetry_logger
}
