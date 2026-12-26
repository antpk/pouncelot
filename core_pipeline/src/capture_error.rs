use ffmpeg_next as ffmpeg;

/// Why a video source could not deliver a picture.
///
/// The FFmpeg error is kept inside, private, so that sources need no
/// FFmpeg dependency just to name the error type of
/// [`VideoCaptureProvider::next_frame`](crate::VideoCaptureProvider::next_frame).
/// "No picture yet" is `Ok(None)` and the end of the stream is
/// [`VideoCaptureProvider::is_end_of_stream`](crate::VideoCaptureProvider::is_end_of_stream);
/// neither is an error.
#[derive(Clone, Copy, PartialEq, Eq)]
pub struct CaptureError(ffmpeg::Error);

// FFmpeg's text is read when printing, never copied when the error is made.
impl std::fmt::Display for CaptureError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        std::fmt::Display::fmt(&self.0, f)
    }
}

impl std::fmt::Debug for CaptureError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        std::fmt::Debug::fmt(&self.0, f)
    }
}

impl std::error::Error for CaptureError {}

impl From<ffmpeg::Error> for CaptureError {
    fn from(error: ffmpeg::Error) -> Self {
        CaptureError(error)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn capture_error_formats_like_the_inner_ffmpeg_error() {
        let errors = [
            ffmpeg::Error::Unknown,
            ffmpeg::Error::InvalidData,
            ffmpeg::Error::Eof,
            ffmpeg::Error::Other { errno: ffmpeg::error::EAGAIN },
        ];
        // Fills FFmpeg's table of texts; without it most of them are empty.
        ffmpeg::init().unwrap();
        for error in errors {
            assert!(!error.to_string().is_empty());
            let capture = CaptureError::from(error);
            assert_eq!(format!("{}", capture), format!("{}", error));
            assert_eq!(format!("{:?}", capture), format!("{:?}", error));
        }

        fn fallible() -> Result<(), CaptureError> {
            let ffmpeg_error = ffmpeg::Error::Unknown;
            Err(ffmpeg_error)?;
            Ok(())
        }
        assert_eq!(
            fallible().unwrap_err(),
            CaptureError::from(ffmpeg::Error::Unknown)
        );
    }
}
