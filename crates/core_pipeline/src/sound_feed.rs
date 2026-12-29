//! Ready sound handed over by a source (T9, row W1 to W3).
//!
//! A source — today GameStream, later SPICE, Incus and RDP — creates one
//! [`SoundFeed`] per session, calls [`SoundFeed::start`] with the format
//! of its sound as soon as the format is known, pushes the ready PCM
//! bytes with [`SoundFeed::write`] from its own thread, calls `start`
//! again whenever the format changes, and [`SoundFeed::stop`] at the end
//! of the session. The pipeline plays whatever
//! [`SoundFeed::ring_buffer`] hands out; the source never touches the
//! player.

use crate::audio::RingBuffer;
use crate::sound_convert::{PLAYER_CHANNELS, PLAYER_RATE, SoundFormat, ToPlayer};
use log::warn;
use std::sync::{Arc, Mutex, MutexGuard};

/// The ring holds 200 ms of the player's format (row W2).
const RING_MS: usize = 200;

/// Samples (interleaved stereo) of the player's format in [`RING_MS`].
const RING_SAMPLES: usize =
    PLAYER_RATE as usize * PLAYER_CHANNELS as usize * RING_MS / 1000;

/// The hand-over point between a source's thread and the player.
///
/// See the module comment for how a source uses it. All methods take
/// `&self`: the feed is shared as an `Arc<SoundFeed>`, and the source's
/// thread writes while the player only ever reads the ring.
pub struct SoundFeed {
    /// The converter of the running format; `None` while stopped. The
    /// mutex is held over a whole conversion AND its ring write, and
    /// over the ring emptying of `start` and `stop`, so a write on
    /// another thread can never put old sound into the ring after a
    /// stop or a format change. Lock order is always converter, then
    /// ring; the player only takes the ring's lock.
    converter: Mutex<Option<ToPlayer>>,
    ring: Arc<RingBuffer>,
}

impl SoundFeed {
    /// A stopped feed with an empty ring of 200 ms (row W1, W2).
    pub fn new() -> Self {
        Self {
            converter: Mutex::new(None),
            ring: Arc::new(RingBuffer::new(RING_SAMPLES)),
        }
    }

    /// Begin (or change) the format. While running this is a format
    /// change: the converter is new — no half frame and no filter
    /// history of the old format is left — and the ring is emptied.
    /// The format is checked already by [`SoundFormat::new`], so this
    /// cannot fail.
    pub fn start(&self, format: SoundFormat) {
        let mut converter = self.lock_safe();
        *converter = Some(ToPlayer::new(format));
        // While the mutex is held no write can get in, so emptying the
        // ring here means no old sound survives the change.
        self.ring.clear();
    }

    /// Push little-endian bytes of the running format, in any lengths.
    /// Converts here, in the caller's thread, and writes into the ring;
    /// ignored before `start` and after `stop`; never waits for the
    /// player and allocates nothing.
    pub fn write(&self, bytes: &[u8]) {
        // The mutex is held over the conversion AND the ring write, so
        // `start` and `stop` — which empty the ring while they hold it
        // — can never meet a half-written sound here.
        let mut guard = self.lock_safe();
        let Some(converter) = guard.as_mut() else {
            return; // stopped: before `start` or after `stop`
        };
        let ring = &self.ring;
        converter.push_bytes(bytes, |block| {
            ring.write(block);
        });
    }

    /// Stop: no converter any more and the ring is empty, so it is
    /// silent at once. It can be started again; calling this twice is
    /// fine.
    pub fn stop(&self) {
        let mut converter = self.lock_safe();
        *converter = None;
        // While the mutex is held no write can get in, so after this
        // returns the ring stays empty however long a writer goes on.
        self.ring.clear();
    }

    /// The ring the pipeline plays.
    pub fn ring_buffer(&self) -> Arc<RingBuffer> {
        Arc::clone(&self.ring)
    }

    /// Lock the converter, recovering from mutex poison (logs and goes on
    /// with the inner value, as the ring does).
    fn lock_safe(&self) -> MutexGuard<'_, Option<ToPlayer>> {
        match self.converter.lock() {
            Ok(guard) => guard,
            Err(poisoned) => {
                warn!("[sound-feed] mutex poisoned — going on with the inner value");
                poisoned.into_inner()
            }
        }
    }
}

impl Default for SoundFeed {
    fn default() -> Self {
        Self::new()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::audio::RingBuffer;
    use crate::sound_convert::{SampleKind, SoundFormat};
    use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
    use std::sync::Arc;

    /// 16-bit 48 kHz stereo, the player's own format: the pass-through.
    fn player_format() -> SoundFormat {
        SoundFormat::new(SampleKind::I16, 2, PLAYER_RATE).expect("the format is valid")
    }

    /// 16-bit mono at 44.1 kHz: one channel, a different rate.
    fn mono_44k() -> SoundFormat {
        SoundFormat::new(SampleKind::I16, 1, 44_100).expect("the format is valid")
    }

    /// `frames` stereo i16 frames at the player's rate as little-endian
    /// bytes, every sample distinct.
    fn stereo_bytes(frames: usize) -> Vec<u8> {
        let mut bytes = Vec::new();
        for s in 0..(frames * 2) as i32 {
            bytes.extend_from_slice(&((s * 37 + 11) as i16).to_le_bytes());
        }
        bytes
    }

    /// `frames` mono i16 frames at 44.1 kHz as little-endian bytes.
    fn mono_bytes(frames: usize) -> Vec<u8> {
        let mut bytes = Vec::new();
        for s in 0..frames as i32 {
            bytes.extend_from_slice(&((s * 53 + 7) as i16).to_le_bytes());
        }
        bytes
    }

    /// Read the whole ring into `out` (zeros beyond what it holds).
    fn read_all(ring: &RingBuffer, out: &mut [i16]) {
        ring.read(out);
    }

    /// Little-endian i16 bytes as interleaved samples.
    fn bytes_to_i16(bytes: &[u8]) -> Vec<i16> {
        bytes
            .as_chunks::<2>()
            .0
            .iter()
            .map(|pair| i16::from_le_bytes(*pair))
            .collect()
    }

    /// Row W1: before `start` nothing arrives — the write is ignored and
    /// the ring stays empty.
    #[test]
    fn writes_before_start_are_ignored() {
        let feed = SoundFeed::new();
        feed.write(&stereo_bytes(4));
        assert_eq!(
            feed.ring_buffer().available(),
            0,
            "a write before start must be ignored"
        );
        let mut out = vec![-1i16; 8];
        read_all(&feed.ring_buffer(), &mut out);
        assert!(out.iter().all(|&s| s == 0), "the ring must give silence");
    }

    /// Row W1: 16-bit 48 kHz stereo arrives bit for bit, also when the
    /// stream is split in the middle of a frame — the unfinished part
    /// waits in the converter.
    #[test]
    fn stereo_48k_arrives_bit_for_bit_also_when_split() {
        let bytes = stereo_bytes(64);
        let split_at = 30; // in the middle of a frame: 15 frames = 60 bytes

        let whole = SoundFeed::new();
        whole.start(player_format());
        whole.write(&bytes);

        let split = SoundFeed::new();
        split.start(player_format());
        split.write(&bytes[..split_at]);
        split.write(&bytes[split_at..]);

        let mut want = vec![0i16; 64 * 2];
        let mut got = vec![0i16; 64 * 2];
        read_all(&whole.ring_buffer(), &mut want);
        read_all(&split.ring_buffer(), &mut got);
        assert_eq!(
            want,
            bytes_to_i16(&bytes),
            "16-bit 48 kHz stereo must arrive bit for bit"
        );
        assert_eq!(want, got, "a split stream must arrive the same as a whole one");
    }

    /// Row W1: a format change in the middle of a frame starts clean —
    /// the same result as a new feed that gets only the second format —
    /// and the old sound is dropped.
    #[test]
    fn a_format_change_starts_clean_and_drops_the_old_sound() {
        let old = stereo_bytes(8);
        let fresh = mono_bytes(441);

        // The feed that changes: first format, part of its sound, then a
        // format change in the middle of the stream.
        let changed = SoundFeed::new();
        changed.start(player_format());
        changed.write(&old);
        changed.write(&old[..3]); // half a sample of the old format
        changed.start(mono_44k());

        // The ring is empty at the change: nothing old is left to play.
        let mut out = vec![-1i16; 16];
        read_all(&changed.ring_buffer(), &mut out);
        assert!(
            out.iter().all(|&s| s == 0),
            "a format change must empty the ring"
        );
        changed.write(&fresh);

        // The control: a new feed that gets only the second format.
        let control = SoundFeed::new();
        control.start(mono_44k());
        control.write(&fresh);

        let mut want = vec![0i16; 20_000];
        let mut got = vec![0i16; 20_000];
        read_all(&control.ring_buffer(), &mut want);
        read_all(&changed.ring_buffer(), &mut got);
        assert_eq!(
            want, got,
            "after a format change the ring must hold exactly what a new feed with the second format gives"
        );
    }

    /// Row W1: 44.1 kHz mono gives about the right number of frames, and
    /// left equals right (the mono duplication of `ToPlayer`).
    #[test]
    fn mono_44k_gives_about_the_right_frames_with_both_sides_equal() {
        let frames = 4_410; // 100 ms at 44.1 kHz
        let feed = SoundFeed::new();
        feed.start(mono_44k());
        feed.write(&mono_bytes(frames));

        let held = feed.ring_buffer().available();
        assert_eq!(held % 2, 0, "the ring holds whole stereo frames");
        let out_frames = held / 2;
        // 4410 input frames at 48/44.1 want 4800 output frames; the
        // resampler needs its filter width of input before the first
        // output, so it ends a few dozen short — never more.
        assert!(
            (4_600..=4_800).contains(&out_frames),
            "expected about 4800 output frames, got {out_frames}"
        );

        let mut out = vec![0i16; held];
        read_all(&feed.ring_buffer(), &mut out);
        for pair in out.chunks(2) {
            assert_eq!(
                pair[0], pair[1],
                "mono must go to both sides equally"
            );
        }
    }

    /// Row W1: after `stop` the write is ignored and a read gives
    /// silence; the feed can be started again.
    #[test]
    fn stop_gives_silence_and_start_again_works() {
        let feed = SoundFeed::new();
        feed.start(player_format());
        feed.write(&stereo_bytes(8));
        feed.stop();

        let mut out = vec![-1i16; 16];
        read_all(&feed.ring_buffer(), &mut out);
        assert!(
            out.iter().all(|&s| s == 0),
            "after stop the ring must give silence"
        );
        assert_eq!(feed.ring_buffer().available(), 0);

        // A write after stop is ignored, too.
        feed.write(&stereo_bytes(8));
        assert_eq!(feed.ring_buffer().available(), 0);

        // Starting again works: the same sound arrives as the first run.
        feed.start(player_format());
        feed.write(&stereo_bytes(8));
        let mut again = vec![0i16; 16];
        read_all(&feed.ring_buffer(), &mut again);
        assert_eq!(again, bytes_to_i16(&stereo_bytes(8)));
    }

    /// Row W2: the ring holds exactly 200 ms of the player's format and
    /// keeps the newest sound when it overflows.
    #[test]
    fn the_ring_holds_200ms_and_keeps_the_newest_sound() {
        let samples = RING_SAMPLES; // 200 ms at 48 kHz stereo
        assert_eq!(samples, 48_000 * 2 * 200 / 1_000);

        let feed = SoundFeed::new();
        feed.start(player_format());
        // 300 ms of sound: more than the ring holds.
        let bytes = stereo_bytes(300 * 48);
        feed.write(&bytes);
        assert_eq!(
            feed.ring_buffer().available(),
            samples,
            "the ring must hold exactly 200 ms"
        );

        // What comes out is the NEWEST 200 ms, not the oldest.
        let all = bytes_to_i16(&bytes);
        let newest = &all[all.len() - samples..];
        let mut out = vec![0i16; samples];
        read_all(&feed.ring_buffer(), &mut out);
        assert_eq!(out, newest, "the ring must keep the newest sound");
    }

    /// Row W3: a source's thread writes while another thread stops the
    /// feed. After `stop` has returned the ring stays empty however long
    /// the writer goes on: the writer keeps writing a fixed number of
    /// further writes (counted by the writer), and no thread sleeps.
    #[test]
    fn after_stop_the_ring_stays_empty_while_a_writer_goes_on() {
        const WRITES_BEFORE_STOP: usize = 1_000;
        const WRITES_AFTER_STOP: usize = 64;

        let feed = Arc::new(SoundFeed::new());
        feed.start(player_format());

        let writes = Arc::new(AtomicUsize::new(0));
        let writes_after_stop = Arc::new(AtomicUsize::new(0));
        let stopped = Arc::new(AtomicBool::new(false));

        let writer = {
            let feed = Arc::clone(&feed);
            let writes = Arc::clone(&writes);
            let writes_after_stop = Arc::clone(&writes_after_stop);
            let stopped = Arc::clone(&stopped);
            std::thread::spawn(move || {
                let bytes = stereo_bytes(4);
                // No limit on the writes before the stop: on a busy computer
                // the stop may have to wait for its turn.
                loop {
                    feed.write(&bytes);
                    writes.fetch_add(1, Ordering::SeqCst);
                    if stopped.load(Ordering::SeqCst) {
                        let count = writes_after_stop.fetch_add(1, Ordering::SeqCst) + 1;
                        if count >= WRITES_AFTER_STOP {
                            break;
                        }
                    }
                    std::thread::yield_now();
                }
            })
        };

        // Wait for the writer to get going, then stop — no sleeping.
        while writes.load(Ordering::SeqCst) < WRITES_BEFORE_STOP {
            std::thread::yield_now();
        }
        feed.stop();
        stopped.store(true, Ordering::SeqCst);
        writer.join().expect("the writer thread must not panic");

        assert!(
            writes_after_stop.load(Ordering::SeqCst) >= WRITES_AFTER_STOP,
            "the writer must have gone on writing after the stop"
        );
        assert_eq!(
            feed.ring_buffer().available(),
            0,
            "after stop has returned the ring must stay empty"
        );
    }

    /// Row W1: stopping twice is fine, and a feed that stopped before it
    /// ever started behaves the same.
    #[test]
    fn stopping_twice_is_fine() {
        let feed = SoundFeed::new();
        feed.stop();
        feed.stop();
        feed.start(player_format());
        feed.write(&stereo_bytes(4));
        feed.stop();
        feed.stop();
        assert_eq!(feed.ring_buffer().available(), 0);
    }

    /// Plan T10 rows L1 and L2 (item 5.10, SPICE part): a source and a
    /// player whose clocks differ, in made-up time. Every 10 ms the source
    /// hands over its share and the player takes exactly 10 ms. The drift
    /// here is 0.1 %, ten times what real clocks do, so that ten made-up
    /// minutes show what an hour or more would.
    struct Drift {
        /// Frames the source handed over.
        written: u64,
        /// Frames of real sound the player got.
        played: u64,
        /// Frames of silence the player got because the ring was short.
        gaps: u64,
        /// Frames waiting in the ring after the last step.
        waiting: u64,
        /// The most that ever waited after a step.
        most_waiting: u64,
    }

    /// `source_rate` frames per second of the source's clock, measured by
    /// the player's clock, for `seconds` made-up seconds.
    fn drift(source_rate: u64, seconds: u64) -> Drift {
        const STEPS_PER_SECOND: u64 = 100;
        const PLAYER_FRAMES: u64 = PLAYER_RATE as u64 / STEPS_PER_SECOND;

        let feed = SoundFeed::new();
        feed.start(player_format());
        let ring = feed.ring_buffer();
        let bytes = stereo_bytes(PLAYER_FRAMES as usize * 2);
        let mut out = vec![0i16; PLAYER_FRAMES as usize * 2];
        let mut run = Drift { written: 0, played: 0, gaps: 0, waiting: 0, most_waiting: 0 };
        for step in 1..=seconds * STEPS_PER_SECOND {
            // Whole frames so far, so that no fraction is ever lost.
            let due = step * source_rate / STEPS_PER_SECOND;
            let now = (due - run.written) as usize;
            feed.write(&bytes[..now * 4]);
            run.written = due;
            let got = (ring.available() as u64 / 2).min(PLAYER_FRAMES);
            ring.read(&mut out);
            run.played += got;
            run.gaps += PLAYER_FRAMES - got;
            run.waiting = ring.available() as u64 / 2;
            run.most_waiting = run.most_waiting.max(run.waiting);
        }
        run
    }

    /// Frames in `ms` milliseconds of the player's rate.
    fn frames_of_ms(ms: u64) -> u64 {
        PLAYER_RATE as u64 * ms / 1_000
    }

    /// Row L1: a fast source. The delay grows with the drift until the ring
    /// is full (200 ms) and stays there; what does not fit is lost, oldest
    /// first, and there is never a gap.
    #[test]
    fn a_fast_source_grows_the_delay_to_the_ring_size_and_then_loses() {
        // After one minute the delay is the drift of one minute: 60 ms.
        let early = drift(48_048, 60);
        assert_eq!(early.waiting, frames_of_ms(60));
        assert_eq!(early.written, early.played + early.waiting, "nothing is lost yet");

        // Ten minutes drift 600 ms: more than the ring holds.
        let run = drift(48_048, 600);
        assert_eq!(run.most_waiting, frames_of_ms(190), "full ring less the last read");
        assert_eq!(run.gaps, 0);
        let lost = run.written - run.played - run.waiting;
        assert_eq!(lost, frames_of_ms(600 - 190));
    }

    /// Row L2: a slow source. Nothing piles up; the player runs short and
    /// gets silence for the missing part, and nothing is lost.
    #[test]
    fn a_slow_source_keeps_no_delay_and_leaves_gaps() {
        let run = drift(47_952, 600);
        assert_eq!(run.most_waiting, 0);
        assert_eq!(run.written, run.played, "nothing is lost");
        assert_eq!(run.gaps, frames_of_ms(600), "as much silence as the clock is behind");
    }
}
