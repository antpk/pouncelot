//! Turns what a SPICE playback channel says into events for a sound sink
//! (task A1 of `_bmad-output/plan-t10-spice-sound.md`, rows P1–P5).
//!
//! Plain code: no GObject, no unsafe, no threads. [`PlaybackSound`] is fed
//! the channel's `playback-start`, `playback-data`, volume and mute state
//! and answers with [`SoundEvent`]s a sink consumes. Packets cut anywhere
//! are reassembled into whole 16-bit frames; volume is applied with
//! spice-gtk's own cubic curve `(v / 65535)^3`, clamped to i16. Task A3
//! wires it into the session ([`crate::playback_signals::connect_playback`]).

/// One thing the playback channel said, for the sink.
pub enum SoundEvent<'a> {
    /// 16-bit little-endian sound starts, or changes its format.
    Start { channels: u32, rate: u32 },
    /// Bytes of the running format, always whole frames.
    Data(&'a [u8]),
    /// Sound stopped.
    Stop,
}

/// Where [`SoundEvent`]s go. `Send` so the GLib thread can hold one.
pub type SoundSink = Box<dyn FnMut(SoundEvent<'_>) + Send>;

/// The most channels the player converts. A frame is kept until it is
/// whole, so a number from the server must have a limit.
const MAX_CHANNELS: i32 = 64;

/// Translates one playback channel's state into [`SoundEvent`]s.
pub(crate) struct PlaybackSound {
    sink: SoundSink,
    /// A good `start` arrived and no `stop`/`close` since.
    started: bool,
    /// `close` ran: every method does nothing after it.
    closed: bool,
    /// Channels of the running format; 0 when not started.
    channels: u32,
    /// Bytes of one frame: `channels * 2` (16-bit samples).
    frame: usize,
    /// The unfinished frame carried over from the last packet, with the
    /// new bytes appended to it; whole frames are drained off the front.
    partial: Vec<u8>,
    /// Last volume set; empty means unknown.
    volume: Vec<u16>,
    mute: bool,
}

impl PlaybackSound {
    /// A sound for `sink`, not started yet.
    pub(crate) fn new(sink: SoundSink) -> Self {
        Self {
            sink,
            started: false,
            closed: false,
            channels: 0,
            frame: 0,
            partial: Vec::new(),
            volume: Vec::new(),
            mute: false,
        }
    }

    /// `playback-start(format, channels, rate)`. Good only when
    /// `format == 1` (SPICE_AUDIO_FMT_S16), 1 to 64 channels and
    /// `rate >= 1`; anything else logs one line, sends
    /// [`SoundEvent::Stop`] and ignores data until a good start.
    pub(crate) fn start(&mut self, format: i32, channels: i32, rate: i32) {
        if self.closed {
            return;
        }
        if format != 1 || !(1..=MAX_CHANNELS).contains(&channels) || rate < 1 {
            log::warn!(
                "spice playback start refused: format {format}, channels {channels}, rate {rate}"
            );
            self.started = false;
            self.partial.clear();
            (self.sink)(SoundEvent::Stop);
            return;
        }
        // A new format discards any partial frame of the old one.
        self.partial.clear();
        self.channels = channels as u32;
        self.frame = self.channels as usize * 2;
        self.started = true;
        (self.sink)(SoundEvent::Start {
            channels: self.channels,
            rate: rate as u32,
        });
    }

    /// `playback-data(pointer, length)`: bytes of the running format.
    /// Packets can be cut anywhere, so the unfinished frame is kept for
    /// the next call and only whole frames are sent. The carry buffer is
    /// reused, so the steady case does not allocate.
    pub(crate) fn data(&mut self, bytes: &[u8]) {
        if self.closed || !self.started || bytes.is_empty() {
            return;
        }
        self.partial.extend_from_slice(bytes);
        let whole = self.partial.len() / self.frame * self.frame;
        if whole == 0 {
            // Nothing completes a frame yet; keep everything.
            return;
        }
        // Mute or volume, applied to the whole-frame region in place.
        if self.mute {
            self.partial[..whole].iter_mut().for_each(|b| *b = 0);
        } else if !self.volume.is_empty() {
            let last = self.volume.len() - 1;
            for (i, pair) in self.partial[..whole].chunks_mut(2).enumerate() {
                let sample = i16::from_le_bytes([pair[0], pair[1]]);
                let channel = (i as u32) % self.channels;
                let vol = self.volume[usize::min(channel as usize, last)];
                let gain = (vol as f32 / 65535.0).powi(3);
                let scaled = (sample as f32 * gain).clamp(-32768.0, 32767.0) as i16;
                pair.copy_from_slice(&scaled.to_le_bytes());
            }
        }
        // Unknown volume and not muted: the bytes are unchanged.
        (self.sink)(SoundEvent::Data(&self.partial[..whole]));
        self.partial.drain(..whole);
    }

    /// `playback-stop`: not started any more, forget the partial frame.
    pub(crate) fn stop(&mut self) {
        if self.closed {
            return;
        }
        self.started = false;
        self.partial.clear();
        (self.sink)(SoundEvent::Stop);
    }

    /// The channel's volume, one entry per channel; may come before
    /// `start`. An empty slice is ignored (the volume stays as it was).
    pub(crate) fn set_volume(&mut self, volume: &[u16]) {
        if self.closed || volume.is_empty() {
            return;
        }
        self.volume.clear();
        self.volume.extend_from_slice(volume);
    }

    /// The channel's mute state.
    pub(crate) fn set_mute(&mut self, mute: bool) {
        if self.closed {
            return;
        }
        self.mute = mute;
    }

    /// Session end or fault: send [`SoundEvent::Stop`] once; after it,
    /// every method does nothing.
    pub(crate) fn close(&mut self) {
        if self.closed {
            return;
        }
        self.closed = true;
        self.started = false;
        self.partial.clear();
        (self.sink)(SoundEvent::Stop);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::{Arc, Mutex};

    /// What one recording sink saw, in order.
    #[derive(Debug, Clone, PartialEq, Eq)]
    enum Seen {
        Start { channels: u32, rate: u32 },
        Data(Vec<u8>),
        Stop,
    }

    /// A recording sink handle; the sink itself is a closure sharing
    /// the same log.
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

    /// One 16-bit LE sample.
    fn sample(value: i16) -> [u8; 2] {
        value.to_le_bytes()
    }

    /// P1: start S16, data, stop — Start, the bytes unchanged at full
    /// volume, Stop.
    #[test]
    fn p1_start_data_stop_at_full_volume() {
        let recorder = Recorder::new();
        let mut sound = PlaybackSound::new(sink_from(&recorder));

        sound.start(1, 2, 48_000);
        let bytes: [u8; 8] = [0x00, 0x40, 0xFF, 0x3F, 0x01, 0x00, 0xFE, 0xBF];
        sound.data(&bytes);
        sound.stop();

        assert_eq!(
            recorder.events(),
            vec![
                Seen::Start { channels: 2, rate: 48_000 },
                Seen::Data(bytes.to_vec()),
                Seen::Stop,
            ]
        );

        // Full volume (every entry 65535): the bytes are unchanged too.
        let recorder_full = Recorder::new();
        let mut sound_full = PlaybackSound::new(sink_from(&recorder_full));
        sound_full.set_volume(&[65535, 65535]);
        sound_full.start(1, 2, 48_000);
        sound_full.data(&bytes);
        sound_full.stop();

        assert_eq!(
            recorder_full.events(),
            vec![
                Seen::Start { channels: 2, rate: 48_000 },
                Seen::Data(bytes.to_vec()),
                Seen::Stop,
            ]
        );
    }

    /// P1 (any cut): a packet cut anywhere still yields the same bytes,
    /// reassembled across calls.
    #[test]
    fn p1_packet_cut_anywhere_reassembles() {
        let recorder = Recorder::new();
        let mut sound = PlaybackSound::new(sink_from(&recorder));

        sound.start(1, 2, 48_000);
        // One 4-byte frame split across three packets.
        let frame: [u8; 4] = [0x11, 0x22, 0x33, 0x44];
        sound.data(&frame[..1]);
        sound.data(&frame[1..3]);
        sound.data(&frame[3..]);
        sound.stop();

        assert_eq!(
            recorder.events(),
            vec![
                Seen::Start { channels: 2, rate: 48_000 },
                Seen::Data(frame.to_vec()),
                Seen::Stop,
            ]
        );
    }

    /// P2: start with another format, 0 channels, rate 0 — one log line,
    /// Stop, later data ignored until a good Start.
    #[test]
    fn p2_bad_start_sends_stop_and_ignores_data() {
        let recorder = Recorder::new();
        let mut sound = PlaybackSound::new(sink_from(&recorder));

        sound.start(2, 2, 48_000); // format not S16
        sound.start(1, 0, 48_000); // 0 channels
        sound.start(1, 2, 0); // rate 0
        sound.data(&[0x01, 0x02, 0x03, 0x04]); // ignored

        assert_eq!(
            recorder.events(),
            vec![Seen::Stop, Seen::Stop, Seen::Stop],
            "each bad start sends exactly one Stop; data is ignored"
        );

        // A good start works again.
        sound.start(1, 2, 48_000);
        sound.data(&[0x00, 0x40, 0xFF, 0x3F]);
        sound.stop();

        assert_eq!(
            recorder.events(),
            vec![
                Seen::Stop,
                Seen::Stop,
                Seen::Stop,
                Seen::Start { channels: 2, rate: 48_000 },
                Seen::Data(vec![0x00, 0x40, 0xFF, 0x3F]),
                Seen::Stop,
            ]
        );
    }

    /// P2: more channels than the player takes are refused here too, so
    /// that a server cannot make the unfinished frame grow without end.
    #[test]
    fn p2_too_many_channels_are_refused() {
        let recorder = Recorder::new();
        let mut sound = PlaybackSound::new(sink_from(&recorder));

        sound.start(1, 65, 48_000);
        sound.start(1, i32::MAX, 48_000);
        sound.data(&[0; 1024]);

        assert_eq!(recorder.events(), vec![Seen::Stop, Seen::Stop]);
        assert!(sound.partial.is_empty(), "nothing is kept");

        sound.start(1, 64, 48_000);
        assert_eq!(recorder.events().last(), Some(&Seen::Start { channels: 64, rate: 48_000 }));
    }

    /// P3: format change while running — a second Start reaches the sink,
    /// and a half frame of the old format is not used.
    #[test]
    fn p3_format_change_while_running() {
        let recorder = Recorder::new();
        let mut sound = PlaybackSound::new(sink_from(&recorder));

        sound.start(1, 2, 48_000);
        // A half frame of the old format arrives, then the format changes.
        sound.data(&[0x01, 0x02]);
        sound.start(1, 1, 44_100);
        // The leftover half frame of the old format must not be sent.
        sound.data(&[0x03, 0x04]);
        sound.stop();

        assert_eq!(
            recorder.events(),
            vec![
                Seen::Start { channels: 2, rate: 48_000 },
                Seen::Start { channels: 1, rate: 44_100 },
                Seen::Data(vec![0x03, 0x04]),
                Seen::Stop,
            ]
        );
    }

    /// P4: volume left/right, mute, mono, a cut inside a sample, volume
    /// before start, empty volume.
    #[test]
    fn p4_volume_mute_mono_and_cuts() {
        let gain_right = (32768.0f32 / 65535.0).powi(3);
        let right_out = (16384.0f32 * gain_right) as i16;

        // Left 65535 (gain 1), right 32768: left unchanged, right scaled.
        let recorder = Recorder::new();
        let mut sound = PlaybackSound::new(sink_from(&recorder));
        sound.set_volume(&[65535, 32768]);
        sound.start(1, 2, 48_000);
        let mut input = Vec::new();
        input.extend_from_slice(&sample(16384));
        input.extend_from_slice(&sample(16384));
        let mut expected = Vec::new();
        expected.extend_from_slice(&sample(16384));
        expected.extend_from_slice(&sample(right_out));
        sound.data(&input);
        sound.stop();

        assert_eq!(
            recorder.events(),
            vec![
                Seen::Start { channels: 2, rate: 48_000 },
                Seen::Data(expected.clone()),
                Seen::Stop,
            ]
        );

        // Mute gives zeros of the same length.
        let recorder2 = Recorder::new();
        let mut sound2 = PlaybackSound::new(sink_from(&recorder2));
        sound2.set_volume(&[65535, 65535]);
        sound2.start(1, 2, 48_000);
        sound2.set_mute(true);
        sound2.data(&[0x01, 0x02, 0x03, 0x04]);
        sound2.stop();

        assert_eq!(
            recorder2.events(),
            vec![
                Seen::Start { channels: 2, rate: 48_000 },
                Seen::Data(vec![0, 0, 0, 0]),
                Seen::Stop,
            ]
        );

        // Mono uses entry 0.
        let recorder3 = Recorder::new();
        let mut sound3 = PlaybackSound::new(sink_from(&recorder3));
        sound3.set_volume(&[32768]);
        sound3.start(1, 1, 48_000);
        let mono_out = (16384.0f32 * gain_right) as i16;
        sound3.data(&sample(16384));
        sound3.stop();

        assert_eq!(
            recorder3.events(),
            vec![
                Seen::Start { channels: 1, rate: 48_000 },
                Seen::Data(sample(mono_out).to_vec()),
                Seen::Stop,
            ]
        );

        // A sample cut between two packets is scaled correctly.
        let recorder4 = Recorder::new();
        let mut sound4 = PlaybackSound::new(sink_from(&recorder4));
        sound4.set_volume(&[65535, 32768]);
        sound4.start(1, 2, 48_000);
        let mut input = Vec::new();
        input.extend_from_slice(&sample(16384));
        input.extend_from_slice(&sample(16384));
        // Cut inside the right sample.
        sound4.data(&input[..3]);
        sound4.data(&input[3..]);
        sound4.stop();

        assert_eq!(
            recorder4.events(),
            vec![
                Seen::Start { channels: 2, rate: 48_000 },
                Seen::Data(expected.clone()),
                Seen::Stop,
            ]
        );

        // Volume before start is respected.
        let recorder5 = Recorder::new();
        let mut sound5 = PlaybackSound::new(sink_from(&recorder5));
        sound5.set_volume(&[65535, 32768]);
        sound5.start(1, 2, 48_000);
        let mut input = Vec::new();
        input.extend_from_slice(&sample(16384));
        input.extend_from_slice(&sample(16384));
        sound5.data(&input);
        sound5.stop();

        assert_eq!(
            recorder5.events(),
            vec![
                Seen::Start { channels: 2, rate: 48_000 },
                Seen::Data(expected.clone()),
                Seen::Stop,
            ]
        );

        // Empty volume is ignored (unknown volume = unchanged).
        let recorder6 = Recorder::new();
        let mut sound6 = PlaybackSound::new(sink_from(&recorder6));
        sound6.set_volume(&[]);
        sound6.start(1, 2, 48_000);
        sound6.data(&[0x01, 0x02, 0x03, 0x04]);
        sound6.stop();

        assert_eq!(
            recorder6.events(),
            vec![
                Seen::Start { channels: 2, rate: 48_000 },
                Seen::Data(vec![0x01, 0x02, 0x03, 0x04]),
                Seen::Stop,
            ]
        );
    }

    /// P5: closed (session end or fault), then more events — one Stop;
    /// nothing more reaches the sink.
    #[test]
    fn p5_closed_sends_one_stop_and_then_nothing() {
        let recorder = Recorder::new();
        let mut sound = PlaybackSound::new(sink_from(&recorder));

        sound.start(1, 2, 48_000);
        sound.data(&[0x01, 0x02, 0x03, 0x04]);
        sound.close();
        // Every method after close does nothing.
        sound.start(1, 2, 48_000);
        sound.data(&[0x01, 0x02, 0x03, 0x04]);
        sound.stop();
        sound.set_volume(&[65535]);
        sound.set_mute(true);
        sound.close();

        assert_eq!(
            recorder.events(),
            vec![
                Seen::Start { channels: 2, rate: 48_000 },
                Seen::Data(vec![0x01, 0x02, 0x03, 0x04]),
                Seen::Stop,
            ],
            "close sends Stop once; nothing after it reaches the sink"
        );
    }
}
