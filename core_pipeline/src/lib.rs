use ffmpeg_next as ffmpeg;
use ffmpeg::format::input;
use ffmpeg::media::Type;
use std::path::Path;

pub struct VideoCapture {
    decoder: ffmpeg::decoder::Video,
    format_context: ffmpeg::format::context::Input,
    stream_index: usize,
}

impl VideoCapture {
    pub fn new<P: AsRef<Path>>(path: P) -> Result<Self, ffmpeg::Error> {
        let format_context = input(&path)?;
        let stream = format_context
            .streams()
            .best(Type::Video)
            .ok_or(ffmpeg::Error::StreamNotFound)?;
        let stream_index = stream.index();
        let context_decoder =
            ffmpeg::codec::context::Context::from_parameters(stream.parameters())?;
        let decoder = context_decoder.decoder().video()?;

        Ok(Self {
            decoder,
            format_context,
            stream_index,
        })
    }

    pub fn next_frame(&mut self) -> Result<Option<ffmpeg::frame::Video>, ffmpeg::Error> {
        for (stream, packet) in self.format_context.packets() {
            if stream.index() == self.stream_index {
                self.decoder.send_packet(&packet)?;
                let mut frame = ffmpeg::frame::Video::empty();
                match self.decoder.receive_frame(&mut frame) {
                    Ok(_) => return Ok(Some(frame)),
                    Err(ffmpeg::Error::Eof) => continue,
                    Err(e) => return Err(e),
                }
            }
        }
        Ok(None)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_video_capture_init_failure_on_missing_file() {
        let result = VideoCapture::new("non_existent_video.mp4");
        assert!(result.is_err());
    }
}
