/// CLI Interface for the Pouncelot video pipeline.
///
/// Provides command-line flags for telemetry and benchmarking.

#[cfg(feature = "telemetry")]
use core_pipeline::benchmark;
use serde::Deserialize;

/// Run the telemetry subcommand - reads and displays a telemetry JSON file.
pub fn run_telemetry(input_path: &str) -> std::io::Result<()> {
    let content = std::fs::read_to_string(input_path)?;
    
    #[derive(Debug, Deserialize)]
    struct TelemetryFile {
        total_ms: f64,
        capture_ms: f64,
        pipeline_ms: f64,
        sample_count: usize,
        timestamp_iso8601: String,
    }
    
    let report: TelemetryFile = serde_json::from_str(&content)
        .map_err(|e| std::io::Error::new(std::io::ErrorKind::InvalidData, e))?;

    println!("=== Latency Report ===");
    println!("Sample Count: {}", report.sample_count);
    println!("Capture MS: {:.3}", report.capture_ms);
    println!("Pipeline MS: {:.3}", report.pipeline_ms);
    println!("Total MS: {:.3}", report.total_ms);
    println!("Timestamp: {}", report.timestamp_iso8601);
    println!("======================");

    Ok(())
}

/// Run the benchmark subcommand.
#[cfg(feature = "telemetry")]
pub fn run_benchmark(duration_secs: u64, fps: u32) {
    let stats = benchmark::run_benchmark(duration_secs, fps);
    benchmark::report_stats(&stats);
}

/// Parse CLI arguments and dispatch.
pub fn main() {
    let args: Vec<String> = std::env::args().collect();

    if args.len() < 2 {
        println!("Pouncelot — Video Pipeline Telemetry");
        println!("Usage: pouncelot telemetry --input <path>");
        println!("       pouncelot benchmark --duration <secs> --fps <fps>");
        return;
    }

    match args[1].as_str() {
        "telemetry" => {
            let fallback = device_manager::app_paths::fallback_dir()
                .join("telemetry.json")
                .display()
                .to_string();
            let input_path = args.iter()
                .position(|a| a == "--input")
                .and_then(|i| args.get(i + 1))
                .map(|s| s.as_str())
                .unwrap_or(&fallback);
            
            if let Err(e) = run_telemetry(input_path) {
                eprintln!("Error reading telemetry: {}", e);
                std::process::exit(1);
            }
        }
        "benchmark" => {
            #[cfg(feature = "telemetry")]
            {
                let duration = args.iter()
                    .position(|a| a == "--duration")
                    .and_then(|i| args.get(i + 1))
                    .and_then(|s| s.parse::<u64>().ok())
                    .unwrap_or(10);

                let fps = args.iter()
                    .position(|a| a == "--fps")
                    .and_then(|i| args.get(i + 1))
                    .and_then(|s| s.parse::<u32>().ok())
                    .unwrap_or(30);

                run_benchmark(duration, fps);
            }
            #[cfg(not(feature = "telemetry"))]
            {
                println!("Benchmark requires telemetry feature (cargo run --features cli_interface/telemetry -- benchmark ...)");
            }
        }
        _ => {
            println!("Unknown command: {}", args[1]);
            println!("Usage: pouncelot telemetry --input <path>");
            println!("       pouncelot benchmark --duration <secs> --fps <fps>");
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    #[cfg(feature = "telemetry")]
    fn test_benchmark_run() {
        run_benchmark(1, 10);
    }
}
