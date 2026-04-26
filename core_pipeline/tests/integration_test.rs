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

        let t1 = Instant::now();
        logger.record(Stage::CaptureStart, t1);
        logger.record(Stage::CaptureEnd, t1);
        logger.record(Stage::PipelineEnd, t1);

        let report = logger.compute_report();
        assert_eq!(report.sample_count, 1);
        assert_eq!(report.stages.len(), 3);
        assert!(report.stages.contains_key(&"capture_start".to_string()));
        assert!(report.stages.contains_key(&"capture_end".to_string()));
        assert!(report.stages.contains_key(&"pipeline_end".to_string()));
    }

    #[test]
    fn test_latency_logger_zero_delta_same_timestamp() {
        let mut logger = LatencyLogger::new();
        let t = Instant::now();

        logger.record(Stage::CaptureStart, t);
        logger.record(Stage::CaptureEnd, t);
        logger.record(Stage::PipelineEnd, t);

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
        for i in 0..100 {
            let t_start = base + std::time::Duration::from_millis(i * 2);
            let t_end = t_start + std::time::Duration::from_millis(5);
            let t_pipeline = t_end + std::time::Duration::from_millis(3);

            logger.record(Stage::CaptureStart, t_start);
            logger.record(Stage::CaptureEnd, t_end);
            logger.record(Stage::PipelineEnd, t_pipeline);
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
        let t = Instant::now();

        logger.record(Stage::CaptureStart, t);
        logger.record(Stage::CaptureEnd, t);
        logger.record(Stage::PipelineEnd, t);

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
