use core_pipeline::VideoCapture; #[test] fn test_init_fail() { assert!(VideoCapture::new("non_existent.mp4").is_err()); }
