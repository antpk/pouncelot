#[cfg(feature = "telemetry")]
mod telemetry_tests {
    use core_pipeline::telemetry::{LatencyLogger, Stage};
    use std::time::Instant;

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
}
