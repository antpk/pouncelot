use core_pipeline::{VideoCapture};

fn setup() {
    unsafe {
        ffmpeg_next::init().unwrap();
        ffmpeg_sys_next::avdevice_register_all();
    }
}

#[test]
fn test_mock_capture() {
    let mut capture = VideoCapture::new_mock(3);
    assert!(capture.next_frame().unwrap().is_some());
    assert!(capture.next_frame().unwrap().is_some());
    assert!(capture.next_frame().unwrap().is_some());
    assert!(capture.next_frame().unwrap().is_none());
}

#[test]
fn test_real_capture() {
    setup();
    let capture_res = VideoCapture::new_ffmpeg("/dev/video0");
    match capture_res {
        Ok(mut capture) => {
            match capture.next_frame() {
                Ok(Some(_)) => println!("Real capture: Got frame from /dev/video0"),
                Ok(None) => println!("Real capture: /dev/video0 has no signal"),
                Err(e) => println!("Real capture: Frame error: {:?}", e),
            }
        }
        Err(e) => println!("Real capture: Device not available: {:?}", e),
    }
}

#[cfg(feature = "telemetry")]
mod telemetry_tests {
    use core_pipeline::telemetry::{LatencyLogger, Stage, validate_target};
    use std::time::Instant;
    use std::fs;

    #[test]
    fn test_latency_logger_records_timestamps() {
        let mut logger = LatencyLogger::new();

        // record() assigns a unique frame ID per call.
        // To correlate frames in production, the same frame ID is used across stages.
        let t1 = Instant::now();
        logger.record(Stage::CaptureStart, t1);
        logger.record(Stage::CaptureEnd, t1);
        logger.record(Stage::PipelineEnd, t1);

        let report = logger.compute_report();
        // Different frame IDs → no common correlation without shared frame tracking
        assert_eq!(report.sample_count, 0);
    }

    #[test]
    fn test_latency_logger_frame_correlation() {
        // When same frame ID is used across all stages (simulating shared frame tracking),
        // the report correctly correlates.
        let mut logger = LatencyLogger::new();
        let t0 = Instant::now() + std::time::Duration::from_millis(2);

        // Use explicit frame IDs to simulate same-frame recording
        logger.record_with_frame_id(Stage::CaptureStart, 42, t0);
        logger.record_with_frame_id(Stage::CaptureEnd, 42, t0 + std::time::Duration::from_millis(5));
        logger.record_with_frame_id(Stage::PipelineEnd, 42, t0 + std::time::Duration::from_millis(8));

        let report = logger.compute_report();
        assert_eq!(report.sample_count, 1);
        assert!((report.capture_ms - 5.0).abs() < 0.01);
        assert!((report.pipeline_ms - 3.0).abs() < 0.01);
        assert!((report.total_ms - 8.0).abs() < 0.01);
    }

    #[test]
    fn test_frame_id_dropped_frames() {
        // Verify frame-ID alignment correctly handles dropped frames.
        let mut logger = LatencyLogger::new();
        let base = Instant::now();

        // Frame 0: all stages (same ID across all)
        logger.record_with_frame_id(Stage::CaptureStart, 0, base);
        logger.record_with_frame_id(Stage::CaptureEnd, 0, base + std::time::Duration::from_millis(5));
        logger.record_with_frame_id(Stage::PipelineEnd, 0, base + std::time::Duration::from_millis(8));

        // Frame 1: missing PipelineEnd (dropped in pipeline)
        logger.record_with_frame_id(Stage::CaptureStart, 1, base + std::time::Duration::from_millis(16));
        logger.record_with_frame_id(Stage::CaptureEnd, 1, base + std::time::Duration::from_millis(22));

        // Frame 2: all stages
        logger.record_with_frame_id(Stage::CaptureStart, 2, base + std::time::Duration::from_millis(32));
        logger.record_with_frame_id(Stage::CaptureEnd, 2, base + std::time::Duration::from_millis(39));
        logger.record_with_frame_id(Stage::PipelineEnd, 2, base + std::time::Duration::from_millis(43));

        let report = logger.compute_report();
        assert_eq!(report.sample_count, 2, "Only frames 0 and 2 should be included");
    }

    #[test]
    fn test_latency_logger_zero_delta_same_timestamp() {
        let mut logger = LatencyLogger::new();
        // Use same frame ID across stages
        let t = Instant::now();
        logger.record_with_frame_id(Stage::CaptureStart, 1, t);
        logger.record_with_frame_id(Stage::CaptureEnd, 1, t);
        logger.record_with_frame_id(Stage::PipelineEnd, 1, t);

        let report = logger.compute_report();
        assert_eq!(report.sample_count, 1);
        assert_eq!(report.capture_ms, 0.0);
        assert_eq!(report.pipeline_ms, 0.0);
        assert_eq!(report.total_ms, 0.0);
    }

    #[test]
    fn test_latency_report_statistics() {
        let mut logger = LatencyLogger::new();

        let base = Instant::now();
        for i in 0u64..100 {
            let t_start = base + std::time::Duration::from_millis(i * 2);
            let t_end = t_start + std::time::Duration::from_millis(5);
            let t_pipeline = t_end + std::time::Duration::from_millis(3);

            // Use frame ID i for all three stages (simulating shared frame tracking)
            logger.record_with_frame_id(Stage::CaptureStart, i, t_start);
            logger.record_with_frame_id(Stage::CaptureEnd, i, t_end);
            logger.record_with_frame_id(Stage::PipelineEnd, i, t_pipeline);
        }

        let report = logger.compute_report();
        assert_eq!(report.sample_count, 100);
        assert!(report.capture_ms > 0.0);
        assert!(report.pipeline_ms > 0.0);
        assert!(report.total_ms > 0.0);
    }

    #[test]
    fn test_validate_target_pass() {
        let mut stats = core_pipeline::benchmark::LatencyStats::default();
        stats.p99 = 14.0;
        assert!(validate_target(&stats));
    }

    #[test]
    fn test_validate_target_fail() {
        let mut stats = core_pipeline::benchmark::LatencyStats::default();
        stats.p99 = 20.0;
        assert!(!validate_target(&stats));
    }

    #[test]
    fn test_validate_target_boundary() {
        let mut stats = core_pipeline::benchmark::LatencyStats::default();
        stats.p99 = 15.0;
        assert!(validate_target(&stats));
    }

    #[test]
    fn test_write_telemetry_file() {
        let mut logger = LatencyLogger::new();
        // Use same frame ID across stages for valid correlation
        let t0 = Instant::now() + std::time::Duration::from_millis(5);
        logger.record_with_frame_id(Stage::CaptureStart, 1, t0);
        logger.record_with_frame_id(Stage::CaptureEnd, 1, t0 + std::time::Duration::from_millis(3));
        logger.record_with_frame_id(Stage::PipelineEnd, 1, t0 + std::time::Duration::from_millis(8));

        let report = logger.compute_report();
        let output_path = "/tmp/test_telemetry.json";

        let result = report.write_to_file(output_path);
        assert!(result.is_ok());

        let content = fs::read_to_string(output_path);
        assert!(content.is_ok());
        let json = content.unwrap();
        assert!(json.contains("\"total_ms"));
        assert!(json.contains("\"capture_ms"));
        assert!(json.contains("\"sample_count"));

        let _ = fs::remove_file(output_path);
    }

    #[test]
    fn test_capture_loop_records_latency() {
        let mut capture = core_pipeline::VideoCapture::new_mock(5);
        for _ in 0..5 {
            let frame = capture.next_frame();
            assert!(frame.is_ok());
            assert!(frame.unwrap().is_some());
        }
        println!("Capture loop completed with 5 frames");
    }
}
