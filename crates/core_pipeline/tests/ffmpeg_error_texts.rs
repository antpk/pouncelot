//! FFmpeg error texts must be filled in by [`core_pipeline::init_ffmpeg`]:
//! it registers FFmpeg's error-text table (not just the muxers/demuxers),
//! otherwise every logged FFmpeg error prints with an empty message.
//!
//! This test calls only `init_ffmpeg()` — never `ffmpeg::init()` — so it
//! pins down exactly what the production initialisation path provides.

use core_pipeline::{init_ffmpeg, CaptureError};
use ffmpeg_next as ffmpeg;

#[test]
fn ffmpeg_errors_have_text_after_init_ffmpeg() {
    init_ffmpeg();

    let errors = [
        ffmpeg::Error::Unknown,
        ffmpeg::Error::InvalidData,
        ffmpeg::Error::Eof,
        ffmpeg::Error::Bug,
    ];

    for error in errors {
        let text = error.to_string();
        assert!(
            !text.is_empty(),
            "{error:?} renders as an empty string — the error-text table was never registered"
        );
        // The same text must come through the public wrapper sources use.
        let capture = CaptureError::from(error);
        assert_eq!(
            capture.to_string(),
            text,
            "{error:?} text differs through CaptureError"
        );
    }
}
