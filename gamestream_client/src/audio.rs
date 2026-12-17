//! Opus audio decode worker for network feeds (story 4.1).
//!
//! [`OpusDecoderWorker`] drains the packet receiver from
//! [`Session::audio_receiver`](crate::session::Session::audio_receiver),
//! decodes Opus multistream packets with the negotiated
//! `OPUS_MULTISTREAM_CONFIGURATION` ([`Session::opus_config`](crate::session::Session::opus_config)),
//! and writes interleaved i16 into a [`RingBuffer`] that an
//! `AudioPipeline` can consume via its external-source registration.
//!
//! Design rules (story 4.1 intent contract):
//! - Stereo only: `channelCount != 2` is rejected in [`OpusDecoderWorker::start`].
//! - Never blocks: the ring buffer uses overwrite-oldest semantics, and the
//!   worker polls with `recv_timeout` so both `stop()` and sender disconnect
//!   are noticed without a wake channel.
//! - Never panics: decode errors are logged and the loop continues.
//!
//! Stream-lifecycle wiring (start on stream start, register the ring under
//! the feed name, stop on switch-away) is story 2.3 and is deliberately not
//! part of this module.

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::thread::JoinHandle;
use std::time::Duration;

use crossbeam::channel::Receiver;

use core_pipeline::audio::RingBuffer;

/// Ring capacity in samples: 100 ms at stereo 48 kHz — 5x the 20 ms frame.
/// Overwrite-oldest semantics absorb jitter without the worker ever blocking.
const RING_CAPACITY_SAMPLES: usize = 9600;

/// Poll interval for the stop flag / disconnect detection.
const RECV_TIMEOUT: Duration = Duration::from_millis(50);

/// Errors from starting the Opus decode worker.
#[derive(Debug, thiserror::Error)]
pub enum AudioWorkerError {
    /// The negotiated `OPUS_MULTISTREAM_CONFIGURATION` has a channel count
    /// other than 2; only stereo is supported (story 4.1 scope).
    #[error("unsupported Opus channel count {channel_count}: only stereo (2 channels) is supported")]
    UnsupportedChannelCount {
        /// The `channelCount` from the negotiated configuration.
        channel_count: i32,
    },

    /// The Opus multistream decoder could not be created for the negotiated
    /// configuration (bad sample rate, stream layout, or mapping).
    #[error("failed to create Opus multistream decoder: {0}")]
    DecoderInit(#[source] opus::Error),

    /// The worker thread could not be spawned.
    #[error("failed to spawn Opus decode worker thread: {0}")]
    ThreadSpawn(#[from] std::io::Error),
}

/// Decodes Opus multistream audio packets into a shared [`RingBuffer`].
///
/// Start one per audio-enabled stream with
/// [`OpusDecoderWorker::start`](OpusDecoderWorker::start); the returned
/// [`ring_buffer`](OpusDecoderWorker::ring_buffer) can be registered with an
/// `AudioPipeline` via its external-source API. Stopping is idempotent;
/// dropping the worker stops and joins the thread.
pub struct OpusDecoderWorker {
    ring: Arc<RingBuffer>,
    stop_flag: Arc<AtomicBool>,
    /// `None` once [`stop`](Self::stop) has taken it (tests inspect/join it
    /// directly to verify the thread exits).
    handle: Option<JoinHandle<()>>,
}

impl OpusDecoderWorker {
    /// Spawn the decode worker.
    ///
    /// `rx` is the packet receiver from
    /// [`Session::audio_receiver`](crate::session::Session::audio_receiver)
    /// and `config` the negotiated configuration from
    /// [`Session::opus_config`](crate::session::Session::opus_config).
    ///
    /// # Errors
    ///
    /// - [`AudioWorkerError::UnsupportedChannelCount`] if `config.channelCount`
    ///   is not 2 (no thread is spawned).
    /// - [`AudioWorkerError::DecoderInit`] if the Opus multistream decoder
    ///   cannot be created for the negotiated parameters.
    /// - [`AudioWorkerError::ThreadSpawn`] if the worker thread cannot spawn.
    pub fn start(
        rx: Receiver<Vec<u8>>,
        config: moonlight_sys::OPUS_MULTISTREAM_CONFIGURATION,
    ) -> Result<Self, AudioWorkerError> {
        if config.channelCount != 2 {
            log::error!(
                "[opus-worker] unsupported Opus channel count {}: only stereo is supported",
                config.channelCount
            );
            return Err(AudioWorkerError::UnsupportedChannelCount {
                channel_count: config.channelCount,
            });
        }

        // Safe: channelCount == 2 checked above, and the mapping array is
        // AUDIO_CONFIGURATION_MAX_CHANNEL_COUNT (8) entries long.
        let mapping = &config.mapping[..config.channelCount as usize];
        let decoder = opus::MSDecoder::new(
            config.sampleRate as u32,
            config.streams as u8,
            config.coupledStreams as u8,
            mapping,
        )
        .map_err(AudioWorkerError::DecoderInit)?;

        // Max Opus frame is 120 ms; size the scratch buffer for that at the
        // negotiated sample rate (decoder creation above guarantees a valid
        // rate). Stereo interleaved: * 2 channels.
        let out_capacity = (config.sampleRate as usize) / 1000 * 120 * 2;

        let ring = Arc::new(RingBuffer::new(RING_CAPACITY_SAMPLES));
        let stop_flag = Arc::new(AtomicBool::new(false));

        let handle = {
            let stop_flag = Arc::clone(&stop_flag);
            let ring = Arc::clone(&ring);
            std::thread::Builder::new()
                .name("opus-decode".to_string())
                .spawn(move || decode_loop(rx, decoder, ring, stop_flag, out_capacity))?
        };

        log::debug!(
            "[opus-worker] started ({} Hz, {} streams, {} coupled)",
            config.sampleRate,
            config.streams,
            config.coupledStreams
        );

        Ok(Self {
            ring,
            stop_flag,
            handle: Some(handle),
        })
    }

    /// The ring buffer the worker writes decoded samples into. Register it
    /// with an `AudioPipeline` external source so feed switching can activate
    /// it; the worker and the pipeline share this exact `Arc`.
    #[must_use]
    pub fn ring_buffer(&self) -> Arc<RingBuffer> {
        Arc::clone(&self.ring)
    }

    /// Signal the worker to stop and join its thread. Idempotent: calling it
    /// again (or after [`Drop`](Drop::drop)) is a no-op. Returns within
    /// ~[`RECV_TIMEOUT`] even if the worker is mid-frame.
    pub fn stop(&mut self) {
        self.stop_flag.store(true, Ordering::Relaxed);
        if let Some(handle) = self.handle.take() {
            if let Err(e) = handle.join() {
                log::error!("[opus-worker] decode thread panicked: {:?}", e);
            }
        }
    }
}

impl Drop for OpusDecoderWorker {
    fn drop(&mut self) {
        self.stop();
    }
}

/// Worker loop: decode packets until the stop flag is set or every sender is
/// dropped. Never blocks on the ring (overwrite-oldest) and never propagates
/// decode errors (log + continue).
fn decode_loop(
    rx: Receiver<Vec<u8>>,
    mut decoder: opus::MSDecoder,
    ring: Arc<RingBuffer>,
    stop_flag: Arc<AtomicBool>,
    out_capacity: usize,
) {
    let mut out = vec![0i16; out_capacity];

    loop {
        if stop_flag.load(Ordering::Relaxed) {
            log::debug!("[opus-worker] stop flag set — exiting");
            return;
        }

        match rx.recv_timeout(RECV_TIMEOUT) {
            Ok(packet) => {
                // Empty packets would trigger PLC. The upstream channel is
                // lossy on purpose (bounded, try_send), so lost packets are
                // already gone — never ask Opus to conceal anything here.
                if packet.is_empty() {
                    continue;
                }
                // decode() returns samples PER CHANNEL; the ring takes
                // interleaved stereo, hence * 2.
                match decoder.decode(&packet, &mut out, false) {
                    Ok(n) => {
                        ring.write(&out[..2 * n]);
                    }
                    Err(e) => {
                        log::error!("[opus-worker] packet decode failed: {e}");
                    }
                }
            }
            Err(crossbeam::channel::RecvTimeoutError::Disconnected) => {
                log::debug!("[opus-worker] packet receiver disconnected — exiting");
                return;
            }
            Err(crossbeam::channel::RecvTimeoutError::Timeout) => continue,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Stereo 48 kHz config matching what Sunshine negotiates (and what
    /// `Session` hardcodes before the callback delivers the real one).
    ///
    /// Mapping convention (libopus multistream API docs, bundled libopus
    /// 1.6): a value `i < 2*coupled_streams` selects the left channel (even
    /// `i`) or right channel (odd `i`) of stream `i/2`; values
    /// `>= 2*coupled_streams` select mono stream `i - coupled_streams`;
    /// 255 omits the channel. For stereo with one coupled stream that is
    /// FL -> 0 (left of stream 0), FR -> 1 (right of stream 0). A `[0, 0]`
    /// mapping is rejected by the encoder (`validate_encoder_layout`:
    /// stream 0 has no right channel) and would decode FR as a copy of FL.
    fn stereo_config() -> moonlight_sys::OPUS_MULTISTREAM_CONFIGURATION {
        // SAFETY: zeroed then fully overwritten below; OPUS_MULTISTREAM_CONFIGURATION
        // is a plain-C struct with no padding-sensitive invariants.
        let mut config: moonlight_sys::OPUS_MULTISTREAM_CONFIGURATION =
            unsafe { std::mem::zeroed() };
        config.sampleRate = 48000;
        config.channelCount = 2;
        config.streams = 1;
        config.coupledStreams = 1;
        config.samplesPerFrame = 960; // 20 ms
        config.mapping = [0, 1, 0, 0, 0, 0, 0, 0];
        config
    }

    /// 20 ms frame at 48 kHz stereo: 960 samples per channel.
    const FRAME_SAMPLES: usize = 960;

    /// Encode `frames` 20 ms frames of a stereo 48 kHz test signal:
    /// L = 440 Hz, R = 880 Hz sine. The distinct tones make the channel
    /// mapping observable after decoding. The encoder mapping matches
    /// `stereo_config` (one coupled stereo stream: 0 = left, 1 = right).
    fn encode_sine_packets(frames: usize) -> Vec<Vec<u8>> {
        let mut encoder = opus::MSEncoder::new(48_000, 1, 1, &[0, 1], opus::Application::Audio)
            .expect("multistream encoder");
        let mut packets = Vec::with_capacity(frames);
        // Running sample index keeps the sine phase continuous across frames.
        let mut n: u64 = 0;
        for _ in 0..frames {
            let mut pcm = vec![0i16; FRAME_SAMPLES * 2];
            for f in 0..FRAME_SAMPLES {
                let vl =
                    (n as f64 * 2.0 * std::f64::consts::PI * 440.0 / 48_000.0).sin() * 12000.0;
                let vr =
                    (n as f64 * 2.0 * std::f64::consts::PI * 880.0 / 48_000.0).sin() * 12000.0;
                pcm[2 * f] = vl as i16;
                pcm[2 * f + 1] = vr as i16;
                n += 1;
            }
            packets.push(encoder.encode_vec(&pcm, 4000).expect("encode frame"));
        }
        packets
    }

    /// Wait until `ring` holds at least `expected` samples (or 5 s elapse).
    fn wait_for_samples(ring: &RingBuffer, expected: usize) -> usize {
        for _ in 0..500 {
            let available = ring.available();
            if available >= expected {
                return available;
            }
            std::thread::sleep(Duration::from_millis(10));
        }
        ring.available()
    }

    /// REQ-01: stereo sine packets decode into the ring with the expected
    /// sample count and are non-silent.
    #[test]
    fn worker_decodes_stereo_sine_into_ring() {
        const FRAMES: usize = 5; // 5 * 960 * 2 = 9600 samples would fill the ring exactly.
        let packets = encode_sine_packets(FRAMES);

        let (tx, rx) = crossbeam::channel::bounded(16);
        for packet in &packets {
            tx.send(packet.clone()).expect("send packet");
        }
        drop(tx);

        let mut worker =
            OpusDecoderWorker::start(rx, stereo_config()).expect("worker start");
        let ring = worker.ring_buffer();

        let expected = FRAMES * FRAME_SAMPLES * 2;
        let available = wait_for_samples(&ring, expected);
        assert_eq!(available, expected, "decoded sample count mismatch");

        let mut samples = vec![0i16; expected];
        assert_eq!(ring.read(&mut samples), expected);
        assert!(
            samples.iter().any(|&s| s.abs() > 1000),
            "decoded audio is silent"
        );
        // L and R carry different tones (440 Hz vs 880 Hz): a broken mapping
        // round-trip (e.g. both output channels fed from stream 0's left
        // channel) would make them identical.
        assert!(
            samples
                .chunks_exact(2)
                .any(|pair| (pair[0] - pair[1]).unsigned_abs() > 500),
            "decoded L and R channels are identical — mapping round-trip broken"
        );

        worker.stop();
    }

    /// REQ-02: dropping the sender makes the worker thread exit on its own;
    /// `stop()` then joins an already-finished thread without hanging.
    #[test]
    fn worker_exits_when_sender_dropped() {
        let (tx, rx) = crossbeam::channel::bounded::<Vec<u8>>(2);
        let mut worker = OpusDecoderWorker::start(rx, stereo_config()).expect("worker start");

        drop(tx);
        // The loop notices Disconnected within one RECV_TIMEOUT window.
        std::thread::sleep(RECV_TIMEOUT * 4);

        // Take the private handle (same-module test) and join: completes
        // immediately because the thread already exited.
        let handle = worker.handle.take().expect("thread handle");
        handle.join().expect("worker thread must not panic");

        // stop() after the handle was taken is a no-op and must not hang.
        worker.stop();
        worker.stop(); // idempotent
    }

    /// REQ-02: `stop()` on a live worker joins it promptly.
    #[test]
    fn worker_stop_is_idempotent() {
        let (_tx, rx) = crossbeam::channel::bounded::<Vec<u8>>(2);
        let mut worker = OpusDecoderWorker::start(rx, stereo_config()).expect("worker start");

        let started = std::time::Instant::now();
        worker.stop();
        worker.stop();
        assert!(
            started.elapsed() < Duration::from_secs(2),
            "stop() took {:?} — worker did not exit",
            started.elapsed()
        );
    }

    /// REQ-03: a corrupt packet is logged and skipped; later valid packets
    /// still decode into the ring.
    #[test]
    fn worker_survives_corrupt_packet() {
        const FRAMES: usize = 3;
        let packets = encode_sine_packets(FRAMES);

        let (tx, rx) = crossbeam::channel::bounded(16);
        // Garbage first: must not kill the worker. Length > OPUS_MAX_PACKET_SIZE
        // (1275) plus a bad TOC makes rejection near-certain; even if libopus
        // accepted it as noise, the contract below still has to hold.
        tx.send(vec![0xAB; 2000]).expect("send corrupt packet");
        for packet in &packets {
            tx.send(packet.clone()).expect("send packet");
        }
        drop(tx);

        let mut worker =
            OpusDecoderWorker::start(rx, stereo_config()).expect("worker start");
        let ring = worker.ring_buffer();

        let expected = FRAMES * FRAME_SAMPLES * 2;
        let available = wait_for_samples(&ring, expected);
        assert!(
            available >= expected,
            "valid packets after corruption decoded only {available}/{expected} samples"
        );

        // Worker is still healthy: join completes without panic.
        worker.stop();
    }

    /// REQ-04: `start` rejects a non-stereo configuration before spawning
    /// anything.
    #[test]
    fn worker_rejects_non_stereo_config() {
        let mut config = stereo_config();
        config.channelCount = 1;
        let (_tx, rx) = crossbeam::channel::bounded::<Vec<u8>>(2);

        // OpusDecoderWorker has no Debug impl (RingBuffer isn't Debug), so
        // match on the Result directly instead of expect_err.
        let result = OpusDecoderWorker::start(rx, config);
        assert!(
            matches!(result, Err(AudioWorkerError::UnsupportedChannelCount { channel_count: 1 })),
            "mono config must be rejected with UnsupportedChannelCount"
        );

        // Also reject an out-of-range count (> AUDIO_CONFIGURATION_MAX_CHANNEL_COUNT
        // would panic on the mapping slice if unchecked).
        let mut config = stereo_config();
        config.channelCount = 64;
        let (_tx, rx) = crossbeam::channel::bounded::<Vec<u8>>(2);
        let result = OpusDecoderWorker::start(rx, config);
        assert!(
            matches!(result, Err(AudioWorkerError::UnsupportedChannelCount { .. })),
            "64-channel config must be rejected"
        );
    }
}