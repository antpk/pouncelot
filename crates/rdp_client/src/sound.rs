//! The RDPSND sound path (plan T11 task B1): a handler that turns the
//! library's audio PDUs into [`SoundEvent`]s for a sink, and a channel
//! wrapper around [`Rdpsnd`] that bounds message size.
//!
//! The handler runs inside the session on the driver thread; nothing here
//! touches a sound device or the network. Wired into the driver by task
//! B2; until then the module is inert.

use std::borrow::Cow;
use std::cell::Cell;
use std::fmt;

use core_pipeline::{SoundEvent, SoundSink};
use ironrdp_core::impl_as_any;
use ironrdp_pdu::{PduResult, gcc::ChannelName};
use ironrdp_rdpsnd::client::{Rdpsnd, RdpsndClientHandler};
use ironrdp_rdpsnd::pdu::{AudioFormat, PitchPdu, VolumePdu, WaveFormat};
use ironrdp_svc::{CompressionCondition, SvcClientProcessor, SvcMessage, SvcProcessor};

/// Most formats advertised to the server; the list is an index into waves,
/// so a very large offer must not grow it without end.
const MAX_FORMATS: usize = 16;

/// The usual sample rates. Any other rate is not offered: its converter needs
/// a large table, built on the session loop each time the format changes.
const RATES: [u32; 11] = [
    8_000, 11_025, 16_000, 22_050, 32_000, 44_100, 48_000, 88_200, 96_000, 176_400, 192_000,
];

/// The rate and channels the player converts best, advertised first.
const PREFERRED_RATE: u32 = 48_000;
const PREFERRED_CHANNELS: u16 = 2;

/// Whether one offered format is uncompressed 16-bit PCM the sink can
/// play: PCM, 16 bits, 1 or 2 channels, a usual rate from 8000 to 192000
/// Hz, no extra data, and a block
/// align that matches the channels (`channels * 2` bytes per frame).
fn playable(format: &AudioFormat) -> bool {
    format.format == WaveFormat::PCM
        && format.bits_per_sample == 16
        && (1..=2).contains(&format.n_channels)
        && RATES.contains(&format.n_samples_per_sec)
        && format.data.is_none()
        && format.n_block_align == format.n_channels * 2
}

/// Preference order for [`SoundHandler::choose_formats`]: the preferred
/// format first (key 0), everything else in the server's order (a stable
/// sort keeps their relative order).
fn preference(format: &AudioFormat) -> u8 {
    u8::from(
        format.n_channels != PREFERRED_CHANNELS
            || format.n_samples_per_sec != PREFERRED_RATE,
    )
}

/// Up to eight formats as `tag/rate/channels/bits`, for the log line.
fn format_list(formats: &[AudioFormat]) -> String {
    formats
        .iter()
        .take(8)
        .map(|format| {
            format!(
                "{}/{}/{}/{}",
                format.format,
                format.n_samples_per_sec,
                format.n_channels,
                format.bits_per_sample
            )
        })
        .collect::<Vec<_>>()
        .join(", ")
}

/// Turns the library's audio output PDUs into [`SoundEvent`]s for one
/// sink. The format the sink is running in is kept here, so a wave in a
/// new format starts the sink again and `close` stops it once.
pub(crate) struct SoundHandler {
    sink: SoundSink,
    /// `(channels, rate)` of the running format; `None` when not started.
    running: Option<(u32, u32)>,
    /// The format offer and the first wave are logged once per connection,
    /// however often the server negotiates; `Cell` because the library
    /// calls `choose_formats` on `&self`.
    formats_logged: Cell<bool>,
    first_sound_logged: Cell<bool>,
}

impl SoundHandler {
    pub(crate) fn new(sink: SoundSink) -> Self {
        Self {
            sink,
            running: None,
            formats_logged: Cell::new(false),
            first_sound_logged: Cell::new(false),
        }
    }
}

impl fmt::Debug for SoundHandler {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        // The sink is a closure and has no Debug; the running format says
        // enough about the state.
        f.debug_struct("SoundHandler")
            .field("running", &self.running)
            .finish_non_exhaustive()
    }
}

impl RdpsndClientHandler for SoundHandler {
    fn get_formats(&self) -> &[AudioFormat] {
        &[]
    }

    fn choose_formats(&self, server_formats: &[AudioFormat]) -> Vec<AudioFormat> {
        let mut kept: Vec<AudioFormat> = server_formats
            .iter()
            .filter(|format| playable(format))
            .cloned()
            .collect();
        kept.sort_by_key(preference);
        let mut seen = Vec::new();
        kept.retain(|format| {
            let key = (format.n_channels, format.n_samples_per_sec);
            let new = !seen.contains(&key);
            seen.push(key);
            new
        });
        kept.truncate(MAX_FORMATS);
        if !self.formats_logged.replace(true) {
            log::info!(
                "RDP sound: the server offers {} formats ({}), we accept {} ({})",
                server_formats.len(),
                format_list(server_formats),
                kept.len(),
                format_list(&kept)
            );
            if kept.is_empty() {
                log::warn!(
                    "RDP sound: the machine offers no sound format Pouncelot can play ({} offered)",
                    server_formats.len()
                );
            }
        }
        kept
    }

    fn wave(&mut self, format: &AudioFormat, _ts: u32, data: Cow<'_, [u8]>) {
        let channels = u32::from(format.n_channels);
        let rate = format.n_samples_per_sec;
        // Bytes of one 16-bit sample pair per channel. A format with 0
        // channels would divide by zero; there is nothing to play anyway.
        let frame = usize::from(format.n_channels).saturating_mul(2);
        if frame == 0 {
            return;
        }
        // A wave cut to a stray byte would shift every later sample; only
        // whole frames go to the sink.
        let whole = data.len() / frame * frame;
        if whole == 0 {
            return;
        }
        if !self.first_sound_logged.replace(true) {
            log::info!("RDP sound: the first sound arrived ({rate} Hz, {channels} channels)");
        }
        if self.running != Some((channels, rate)) {
            (self.sink)(SoundEvent::Start { channels, rate });
            self.running = Some((channels, rate));
        }
        (self.sink)(SoundEvent::Data(&data[..whole]));
    }

    fn set_volume(&mut self, _volume: VolumePdu) {
        // The capability flags never offer volume, so the machine's own
        // mixer decides; nothing to apply here.
        log::debug!("ignoring an RDP volume message");
    }

    fn set_pitch(&mut self, _pitch: PitchPdu) {
        log::debug!("ignoring an RDP pitch message");
    }

    fn close(&mut self) {
        if self.running.take().is_some() {
            (self.sink)(SoundEvent::Stop);
        }
    }
}

/// The static `rdpsnd` channel: [`Rdpsnd`] with a message size bound, so
/// a server cannot make the chunk layer keep a message of its own choosing.
pub(crate) struct SoundChannel {
    rdpsnd: Rdpsnd,
}

impl SoundChannel {
    pub(crate) fn new(sink: SoundSink) -> Self {
        Self {
            rdpsnd: Rdpsnd::new(Box::new(SoundHandler::new(sink))),
        }
    }
}

impl_as_any!(SoundChannel);

impl fmt::Debug for SoundChannel {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("SoundChannel")
            .field("rdpsnd", &self.rdpsnd)
            .finish()
    }
}

impl SvcProcessor for SoundChannel {
    fn channel_name(&self) -> ChannelName {
        Rdpsnd::NAME
    }

    fn compression_condition(&self) -> CompressionCondition {
        CompressionCondition::Never
    }

    /// One RDPSND message is at most its 4-byte header and a 16-bit body
    /// size; anything larger is refused by the chunk layer instead of being kept.
    fn max_message_size(&self) -> Option<usize> {
        Some(4 + usize::from(u16::MAX))
    }

    fn process(&mut self, payload: &[u8]) -> PduResult<Vec<SvcMessage>> {
        self.rdpsnd.process(payload)
    }
}

impl SvcClientProcessor for SoundChannel {}

#[cfg(test)]
mod tests {
    use super::*;
    use ironrdp_core::{Encode, WriteCursor};
    use ironrdp_rdpsnd::pdu::{
        ServerAudioFormatPdu, ServerAudioOutputPdu, TrainingPdu, Version, Wave2Pdu,
    };
    use std::sync::{Arc, Mutex};

    /// What one recording sink saw, in order.
    #[derive(Debug, Clone, PartialEq, Eq)]
    enum Seen {
        Start { channels: u32, rate: u32 },
        Data(Vec<u8>),
        Stop,
    }

    /// A recording sink handle; the sink itself is a closure sharing the
    /// same log (the shape of the `spice_client` sound tests).
    struct Recorder {
        log: Arc<Mutex<Vec<Seen>>>,
    }

    impl Recorder {
        fn new() -> Self {
            Self {
                log: Arc::new(Mutex::new(Vec::new())),
            }
        }

        fn events(&self) -> Vec<Seen> {
            self.log.lock().unwrap().clone()
        }
    }

    fn sink_from(recorder: &Recorder) -> SoundSink {
        let log = Arc::clone(&recorder.log);
        Box::new(move |event: SoundEvent<'_>| {
            let seen = match event {
                SoundEvent::Start { channels, rate } => Seen::Start { channels, rate },
                SoundEvent::Data(bytes) => Seen::Data(bytes.to_vec()),
                SoundEvent::Stop => Seen::Stop,
            };
            log.lock().unwrap().push(seen);
        })
    }

    /// One offered format. `tag` lets a test offer a non-PCM format.
    fn format(tag: WaveFormat, channels: u16, rate: u32, bits: u16) -> AudioFormat {
        AudioFormat {
            format: tag,
            n_channels: channels,
            n_samples_per_sec: rate,
            n_avg_bytes_per_sec: rate * u32::from(channels) * 2,
            n_block_align: channels.saturating_mul(2),
            bits_per_sample: bits,
            data: None,
        }
    }

    /// One PCM format as a Windows server would offer it.
    fn pcm(channels: u16, rate: u32) -> AudioFormat {
        format(WaveFormat::PCM, channels, rate, 16)
    }

    /// One encoded server PDU, as the channel receives it.
    fn encode(pdu: &ServerAudioOutputPdu<'_>) -> Vec<u8> {
        let mut buf = vec![0u8; pdu.size()];
        {
            let mut cursor = WriteCursor::new(&mut buf);
            pdu.encode(&mut cursor).unwrap();
        }
        buf
    }

    fn formats_pdu(formats: Vec<AudioFormat>) -> Vec<u8> {
        encode(&ServerAudioOutputPdu::AudioFormat(ServerAudioFormatPdu {
            version: Version::V8,
            formats,
        }))
    }

    fn training_pdu() -> Vec<u8> {
        encode(&ServerAudioOutputPdu::Training(TrainingPdu {
            timestamp: 7,
            data: Vec::new(),
        }))
    }

    fn wave2_pdu(format_no: u16, data: &[u8]) -> Vec<u8> {
        encode(&ServerAudioOutputPdu::Wave2(Wave2Pdu {
            timestamp: 1,
            format_no,
            block_no: 1,
            audio_timestamp: 100,
            data: Cow::Borrowed(data),
        }))
    }

    fn close_pdu() -> Vec<u8> {
        encode(&ServerAudioOutputPdu::Close)
    }

    fn volume_pdu() -> Vec<u8> {
        encode(&ServerAudioOutputPdu::Volume(VolumePdu {
            volume_left: 0x8000,
            volume_right: 0x8000,
        }))
    }

    fn pitch_pdu() -> Vec<u8> {
        encode(&ServerAudioOutputPdu::Pitch(PitchPdu {
            pitch: 0x0001_0000,
        }))
    }

    /// A channel through a full negotiation to the Ready state with one
    /// 48 kHz stereo format, plus the recorder that watches the sink.
    fn ready_channel(recorder: &Recorder) -> SoundChannel {
        let mut channel = SoundChannel::new(sink_from(recorder));
        channel
            .process(&formats_pdu(vec![pcm(2, 48_000)]))
            .unwrap();
        channel.process(&training_pdu()).unwrap();
        channel
    }

    /// H1: only playable formats are kept; 48 kHz stereo first, the rest
    /// in the server's order; at most 16 of them.
    #[test]
    fn h1_choose_formats_keeps_playable_and_prefers_48k_stereo() {
        let recorder = Recorder::new();
        let handler = SoundHandler::new(sink_from(&recorder));

        let offered = vec![
            pcm(1, 44_100),          // kept, after the preferred one
            pcm(2, 48_000),          // kept, first
            format(WaveFormat::PCM, 2, 48_000, 8),  // 8 bit: refused
            format(WaveFormat::PCM, 3, 48_000, 16), // 3 channels: refused
            format(WaveFormat::PCM, 2, 4_000, 16),  // 4 kHz: refused
            format(WaveFormat::ADPCM, 2, 48_000, 16), // not PCM: refused
            pcm(2, 48_000),          // kept (a duplicate the server may send)
        ];
        let chosen = handler.choose_formats(&offered);
        assert_eq!(
            chosen,
            vec![pcm(2, 48_000), pcm(1, 44_100)],
            "only PCM 16-bit 1-2 channels at 8-192 kHz, preferred format first,\n\
             the rest in the server's order, each one once"
        );

        // Duplicates must not crowd other formats out.
        let mut repeated = vec![pcm(1, 8_000); 20];
        repeated.push(pcm(1, 44_100));
        assert_eq!(
            handler.choose_formats(&repeated),
            vec![pcm(1, 8_000), pcm(1, 44_100)]
        );

        // More than 16 playable formats: only the first 16 are kept.
        let many: Vec<AudioFormat> = RATES
            .iter()
            .flat_map(|&rate| [pcm(1, rate), pcm(2, rate)])
            .collect();
        assert_eq!(handler.choose_formats(&many).len(), MAX_FORMATS);

        // An unusual rate is refused: converting from it needs a large
        // table, which a server could make us rebuild with every wave.
        assert!(handler.choose_formats(&[pcm(2, 191_999)]).is_empty());
        // PCM has no extra data; echoing it back could make our reply too
        // long to send.
        let extra = AudioFormat {
            data: Some(vec![0; 4]),
            ..pcm(2, 48_000)
        };
        assert!(handler.choose_formats(&[extra]).is_empty());

        // A block align that does not match the channels is refused too.
        let broken = AudioFormat {
            n_block_align: 7,
            ..pcm(2, 48_000)
        };
        assert!(handler.choose_formats(&[broken]).is_empty());
    }

    /// H2: a machine that offers only formats the player refuses gets an
    /// empty list, and no panic; later waves can never play.
    #[test]
    fn h2_no_playable_format_gives_an_empty_list() {
        let recorder = Recorder::new();
        let handler = SoundHandler::new(sink_from(&recorder));

        let offered = vec![
            format(WaveFormat::PCM, 2, 48_000, 8),
            format(WaveFormat::PCM, 3, 48_000, 16),
            format(WaveFormat::PCM, 2, 4_000, 16),
            format(WaveFormat::OPUS, 2, 48_000, 16),
        ];
        assert!(handler.choose_formats(&offered).is_empty());

        // And a wave in such a format never reaches the sink: the library
        // only waves formats it advertised, and it advertised none.
        let mut channel = SoundChannel::new(sink_from(&recorder));
        channel.process(&formats_pdu(offered)).unwrap();
        channel.process(&training_pdu()).unwrap();
        channel.process(&wave2_pdu(0, &[0; 8])).unwrap();
        assert!(recorder.events().is_empty());
    }

    /// H3: a full negotiation, waves, a format change, a close — Start
    /// per format, writes between, Stop on the change and on the close.
    #[test]
    fn h3_negotiation_waves_change_and_close() {
        let recorder = Recorder::new();
        let mut channel = ready_channel(&recorder);

        let first: Vec<u8> = (0..8u8).collect();
        let second: Vec<u8> = (8..12u8).collect();
        channel.process(&wave2_pdu(0, &first)).unwrap();
        channel.process(&wave2_pdu(0, &second)).unwrap();

        // A format change while running: the sink stops, the new format
        // starts it again.
        channel
            .process(&formats_pdu(vec![pcm(1, 44_100)]))
            .unwrap();
        channel.process(&training_pdu()).unwrap();
        let mono: Vec<u8> = vec![1, 2];
        channel.process(&wave2_pdu(0, &mono)).unwrap();

        // Close: Stop once, and a later wave starts the sink again.
        channel.process(&close_pdu()).unwrap();
        channel.process(&wave2_pdu(0, &mono)).unwrap();

        assert_eq!(
            recorder.events(),
            vec![
                Seen::Start {
                    channels: 2,
                    rate: 48_000
                },
                Seen::Data(first),
                Seen::Data(second),
                Seen::Stop,
                Seen::Start {
                    channels: 1,
                    rate: 44_100
                },
                Seen::Data(mono.clone()),
                Seen::Stop,
                Seen::Start {
                    channels: 1,
                    rate: 44_100
                },
                Seen::Data(mono),
            ]
        );
    }

    /// H4: volume and pitch messages do nothing; a wave before any format
    /// does nothing; no format value panics, including 0 channels.
    #[test]
    fn h4_volume_pitch_and_wave_before_formats_do_nothing() {
        let recorder = Recorder::new();
        let mut channel = ready_channel(&recorder);
        channel.process(&volume_pdu()).unwrap();
        channel.process(&pitch_pdu()).unwrap();
        assert!(recorder.events().is_empty(), "volume and pitch are ignored");

        // A wave before any format: no panic, no Err, nothing at the sink.
        let recorder2 = Recorder::new();
        let mut fresh = SoundChannel::new(sink_from(&recorder2));
        fresh.process(&wave2_pdu(0, &[0; 8])).unwrap();
        assert!(recorder2.events().is_empty());

        // A format with 0 channels must not panic the handler directly.
        let recorder3 = Recorder::new();
        let mut handler = SoundHandler::new(sink_from(&recorder3));
        handler.wave(&pcm(0, 48_000), 0, Cow::Borrowed(&[1, 2, 3]));
        assert!(recorder3.events().is_empty());
    }

    /// H5: malformed input never panics and never returns Err; nothing
    /// reaches the sink for unknown types, cut bytes, out-of-range format
    /// numbers or waves before formats.
    #[test]
    fn h5_malformed_input_never_panics_or_errors() {
        let recorder = Recorder::new();
        let mut channel = ready_channel(&recorder);

        // An unknown message type.
        let unknown = vec![0x77u8, 0x00, 0x00, 0x00];
        channel.process(&unknown).unwrap();

        // Truncated bytes: a header that promises more than is there.
        let truncated = vec![0x02u8, 0x00, 0x40, 0x00, 1, 2, 3];
        channel.process(&truncated).unwrap();

        // A wave whose format number is out of range.
        channel.process(&wave2_pdu(99, &[0; 8])).unwrap();

        // Empty and one-byte payloads.
        channel.process(&[]).unwrap();
        channel.process(&[0x01]).unwrap();

        assert!(
            recorder.events().is_empty(),
            "nothing malformed reaches the sink"
        );
    }

    /// H6: a wave with a stray byte at the end sends only the whole
    /// frames; the next wave still starts on a frame boundary.
    #[test]
    fn h6_stray_bytes_are_dropped() {
        let recorder = Recorder::new();
        let mut channel = ready_channel(&recorder);

        // Five bytes of a 4-byte frame: one frame plus a stray byte.
        channel.process(&wave2_pdu(0, &[1, 2, 3, 4, 5])).unwrap();
        // The next wave is not shifted by the stray byte.
        channel.process(&wave2_pdu(0, &[6, 7, 8, 9])).unwrap();
        // Two bytes: nothing whole, nothing sent.
        channel.process(&wave2_pdu(0, &[10, 11])).unwrap();

        assert_eq!(
            recorder.events(),
            vec![
                Seen::Start {
                    channels: 2,
                    rate: 48_000
                },
                Seen::Data(vec![1, 2, 3, 4]),
                Seen::Data(vec![6, 7, 8, 9]),
            ]
        );
    }

    /// L1: the sound log lines come at most once per connection, however
    /// often the server negotiates or waves arrive, and carry nothing
    /// private.
    #[test]
    fn l1_the_sound_log_lines_come_once_per_connection() {
        crate::log_capture_tests::install();
        // Lines earlier tests left on this thread must not count.
        crate::log_capture_tests::take_lines();

        let recorder = Recorder::new();
        let mut channel = SoundChannel::new(sink_from(&recorder));

        // One negotiation and one wave ...
        channel
            .process(&formats_pdu(vec![pcm(2, 48_000)]))
            .unwrap();
        channel.process(&training_pdu()).unwrap();
        channel.process(&wave2_pdu(0, &[0; 64])).unwrap();

        // ... then the same again on the same channel object: the server
        // may repeat the formats (a reactivation does), and waves keep
        // coming.
        channel
            .process(&formats_pdu(vec![pcm(2, 48_000)]))
            .unwrap();
        channel.process(&training_pdu()).unwrap();
        channel.process(&wave2_pdu(0, &[0; 64])).unwrap();

        let lines = crate::log_capture_tests::take_lines();
        let count = |needle: &str| lines.iter().filter(|line| line.contains(needle)).count();
        assert_eq!(
            count("RDP sound: the server offers"),
            1,
            "the offer line exactly once: {lines:?}"
        );
        assert_eq!(
            count("RDP sound: the first sound arrived"),
            1,
            "the first-sound line exactly once: {lines:?}"
        );
        let offer = lines
            .iter()
            .find(|line| line.contains("the server offers"))
            .expect("the offer line");
        assert!(
            offer.contains("offers 1 formats") && offer.contains("we accept 1"),
            "the counts of the offer: {offer}"
        );
        assert!(
            offer.contains("48000/2/16"),
            "the entry is tag/rate/channels/bits: {offer}"
        );
        assert!(
            lines.iter().all(|line| !line.contains("pouncelot")),
            "no line may carry the client name: {lines:?}"
        );
    }
}