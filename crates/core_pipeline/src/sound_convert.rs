//! Formats and conversion for the sound player (T9).
//!
//! `SoundFormat` describes a sound stream; `ToPlayer` turns any accepted
//! format into 48 kHz 16-bit stereo for the player. Everything here is
//! plain data — no threads, no locks, no allocation after `new` — so it
//! can run in an audio callback. The rate change comes with task C4.

use std::fmt;

/// The sample kinds this module converts.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SampleKind {
    /// Signed 16-bit, little endian.
    I16,
    /// 32-bit float in -1..1, little endian.
    F32,
}

/// The channel and rate limits every stream must fit (row F1).
pub const MIN_CHANNELS: u16 = 1;
pub const MAX_CHANNELS: u16 = 64;
pub const MIN_RATE: u32 = 8_000;
pub const MAX_RATE: u32 = 192_000;

/// The player's fixed format: 48 kHz, two channels, 16-bit.
pub const PLAYER_RATE: u32 = 48_000;
pub const PLAYER_CHANNELS: u16 = 2;

/// A format value outside the accepted limits; the message names the
/// bad value.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SoundFormatError {
    message: String,
}

impl SoundFormatError {
    fn new(message: String) -> Self {
        Self { message }
    }
}

impl fmt::Display for SoundFormatError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.message)
    }
}

impl std::error::Error for SoundFormatError {}

/// A sound stream's format: sample kind, channel count and rate.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct SoundFormat {
    sample: SampleKind,
    channels: u16,
    rate: u32,
}

impl SoundFormat {
    /// Builds a format. Channels must be 1..=64 and the rate
    /// 8000..=192000 Hz; anything else is a `SoundFormatError` naming
    /// the bad value.
    pub fn new(sample: SampleKind, channels: u16, rate: u32) -> Result<Self, SoundFormatError> {
        if !(MIN_CHANNELS..=MAX_CHANNELS).contains(&channels) {
            return Err(SoundFormatError::new(format!(
                "channels {channels} is not in {MIN_CHANNELS}..={MAX_CHANNELS}"
            )));
        }
        if !(MIN_RATE..=MAX_RATE).contains(&rate) {
            return Err(SoundFormatError::new(format!(
                "rate {rate} is not in {MIN_RATE}..={MAX_RATE}"
            )));
        }
        Ok(Self {
            sample,
            channels,
            rate,
        })
    }

    /// The sample kind of the stream.
    pub const fn sample(&self) -> SampleKind {
        self.sample
    }

    /// The channel count of the stream.
    pub const fn channels(&self) -> u16 {
        self.channels
    }

    /// The rate of the stream in Hz.
    pub const fn rate(&self) -> u32 {
        self.rate
    }
}

/// Stereo frames per output block handed to the closure.
const BLOCK_FRAMES: usize = 512;

/// Turns a sound stream of any accepted `SoundFormat` into 48 kHz
/// 16-bit stereo for the player.
///
/// The rate is only stored for now: task C4 adds the rate change, so
/// the output runs at the player's 48 kHz whatever the input rate is
/// until then.
///
/// `push_bytes` and `push_samples` take data in any lengths — also in
/// the middle of a sample or a frame; the unfinished part is kept for
/// the next call. Completed frames go to the `out` closure from a block
/// buffer made in `new`, so neither push allocates and neither blocks:
/// both run in an audio callback. Every handed-out block holds whole
/// frames, and everything finished is handed out before the push
/// returns.
pub struct ToPlayer {
    format: SoundFormat,
    /// Bytes of the next sample not yet fully pushed (`push_bytes`);
    /// at most three, so the capacity made in `new` never grows.
    pending: Vec<u8>,
    /// The frame being built, one entry per channel, in -1..1.
    frame: Vec<f32>,
    /// How many entries of `frame` are filled.
    filled: usize,
    /// Completed stereo frames as interleaved i16, waiting to be handed
    /// out; at most `BLOCK_FRAMES` frames.
    block: Vec<i16>,
}

impl ToPlayer {
    /// Builds a converter for `format`; every buffer is made here so
    /// the pushes never allocate.
    pub fn new(format: SoundFormat) -> Self {
        Self {
            format,
            pending: Vec::with_capacity(4),
            frame: vec![0.0; usize::from(format.channels())],
            filled: 0,
            block: Vec::with_capacity(BLOCK_FRAMES * usize::from(PLAYER_CHANNELS)),
        }
    }

    /// Pushes little-endian bytes of the format's sample kind and hands
    /// every completed frame to `out`. Bytes in the middle of a sample
    /// are kept for the next call.
    pub fn push_bytes(&mut self, bytes: &[u8], mut out: impl FnMut(&[i16])) {
        let size = match self.format.sample() {
            SampleKind::I16 => 2,
            SampleKind::F32 => 4,
        };
        let mut data = bytes;
        if !self.pending.is_empty() {
            // Finish the sample the last call left half-done.
            let need = size - self.pending.len();
            let take = need.min(data.len());
            self.pending.extend_from_slice(&data[..take]);
            data = &data[take..];
            if self.pending.len() < size {
                // Still unfinished; nothing new can be complete.
                return;
            }
            let sample = take_sample(&self.pending, self.format.sample());
            self.pending.clear();
            self.push_sample(sample, &mut out);
        }
        while data.len() >= size {
            let (chunk, rest) = data.split_at(size);
            data = rest;
            let sample = take_sample(chunk, self.format.sample());
            self.push_sample(sample, &mut out);
        }
        if !data.is_empty() {
            // Keep the bytes of the half-done sample for the next call.
            self.pending.extend_from_slice(data);
        }
        self.flush(&mut out);
    }

    /// Pushes samples of any cpal PCM type (`S: cpal::SizedSample` with
    /// `f32: cpal::FromSample<S>`) and hands every completed frame to
    /// `out`. Samples in the middle of a frame are kept for the next
    /// call.
    pub fn push_samples<S>(&mut self, samples: &[S], mut out: impl FnMut(&[i16]))
    where
        S: cpal::SizedSample,
        f32: cpal::FromSample<S>,
    {
        for &sample in samples {
            let value = <f32 as cpal::Sample>::from_sample(sample);
            self.push_sample(value, &mut out);
        }
        self.flush(&mut out);
    }

    /// Adds one sample in -1..1 to the frame being built; a full frame
    /// becomes a stereo frame in the block buffer.
    fn push_sample(&mut self, value: f32, out: &mut impl FnMut(&[i16])) {
        self.frame[self.filled] = value;
        self.filled += 1;
        if self.filled < self.frame.len() {
            return;
        }
        self.filled = 0;
        // Mono goes to both sides; more than two channels use the first
        // two and skip the rest.
        let (left, right) = if self.format.channels() == 1 {
            (self.frame[0], self.frame[0])
        } else {
            (self.frame[0], self.frame[1])
        };
        self.block.push(to_player_i16(left));
        self.block.push(to_player_i16(right));
        if self.block.len() >= BLOCK_FRAMES * usize::from(PLAYER_CHANNELS) {
            self.flush(out);
        }
    }

    /// Hands out every completed frame; a block holds at most
    /// `BLOCK_FRAMES` frames and never a half frame.
    fn flush(&mut self, mut out: impl FnMut(&[i16])) {
        let max = BLOCK_FRAMES * usize::from(PLAYER_CHANNELS);
        while !self.block.is_empty() {
            let take = self.block.len().min(max);
            out(&self.block[..take]);
            self.block.drain(..take);
        }
    }
}

/// Reads one little-endian sample of `kind` from exactly its size in
/// bytes; the caller guarantees the length.
fn take_sample(bytes: &[u8], kind: SampleKind) -> f32 {
    match kind {
        SampleKind::I16 => {
            let value = i16::from_le_bytes([bytes[0], bytes[1]]);
            value as f32 / 32768.0
        }
        SampleKind::F32 => f32::from_le_bytes([bytes[0], bytes[1], bytes[2], bytes[3]]),
    }
}

/// One supported config range of a device.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Offer {
    pub channels: u16,
    pub min_rate: u32,
    pub max_rate: u32,
    pub sample: cpal::SampleFormat,
}

/// The chosen offer and the rate to use.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Chosen {
    /// The position of the offer in the list it came from.
    pub index: usize,
    /// The rate inside the offer's range to use.
    pub rate: u32,
}

/// Picks the offer to use for `wanted_rate`.
///
/// The order (row F7): an offer that holds the wanted rate wins, else
/// the one whose nearest rate is closest (a tie prefers the higher
/// rate); then two channels, then more channels (fewer first), then
/// one; then i16, then f32, then the other PCM types (more bits
/// first); then the first in the list. DSD types, offers with zero or
/// more than 64 channels and offers with an impossible range (min above max) never
/// count, and only the rates inside what `SoundFormat` accepts
/// (8000..=192000 Hz) count: an offer without any such rate does not
/// count either. Returns `None` when nothing is usable.
pub fn choose_format(offers: &[Offer], wanted_rate: u32) -> Option<Chosen> {
    let mut best: Option<Scored> = None;
    for (index, offer) in offers.iter().enumerate() {
        let scored = match score(offer, wanted_rate) {
            Some(scored) => scored,
            None => continue,
        };
        let scored = Scored {
            index,
            ..scored
        };
        let replace = match &best {
            Some(current) => beats(&scored, current),
            None => true,
        };
        if replace {
            best = Some(scored);
        }
    }
    let best = best?;
    Some(Chosen {
        index: best.index,
        rate: best.rate,
    })
}

/// How well one offer matches, precomputed for comparison.
struct Scored {
    /// The position of the offer in the list; the last tie-break.
    index: usize,
    /// The rate to use if this offer is chosen.
    rate: u32,
    /// True when the offer holds the wanted rate.
    exact: bool,
    /// Distance from the wanted rate to the nearest allowed rate.
    distance: u32,
    channels: u16,
    sample: cpal::SampleFormat,
}

/// Scores one offer against `wanted_rate`, or `None` when the offer
/// never counts: DSD, zero channels, an impossible range, or no rate
/// inside what `SoundFormat` accepts.
fn score(offer: &Offer, wanted_rate: u32) -> Option<Scored> {
    if offer.sample.is_dsd() || offer.min_rate > offer.max_rate {
        return None;
    }
    // SoundFormat refuses other channel counts, so they cannot be used.
    if !(MIN_CHANNELS..=MAX_CHANNELS).contains(&offer.channels) {
        return None;
    }
    // Only the rates inside the SoundFormat limits count; the nearest
    // rate is searched inside those limits.
    let low = offer.min_rate.max(MIN_RATE);
    let high = offer.max_rate.min(MAX_RATE);
    if low > high {
        return None;
    }
    let (exact, distance, rate) = if wanted_rate < low {
        (false, low - wanted_rate, low)
    } else if wanted_rate > high {
        (false, wanted_rate - high, high)
    } else {
        (true, 0, wanted_rate)
    };
    Some(Scored {
        index: 0,
        rate,
        exact,
        distance,
        channels: offer.channels,
        sample: offer.sample,
    })
}

/// True when `a` is a better choice than `b`; the first position in
/// the list breaks a full tie.
fn beats(a: &Scored, b: &Scored) -> bool {
    // Rate: an offer that holds the wanted rate wins; else the nearer
    // one; a tie prefers the higher rate.
    if a.exact != b.exact {
        return a.exact;
    }
    if !a.exact {
        if a.distance != b.distance {
            return a.distance < b.distance;
        }
        if a.rate != b.rate {
            return a.rate > b.rate;
        }
    }
    // Channels: two first, then more (fewer first), then one.
    let (ca, cb) = (channel_rank(a.channels), channel_rank(b.channels));
    if ca != cb {
        return ca < cb;
    }
    if ca == 1 && a.channels != b.channels {
        return a.channels < b.channels;
    }
    // Sample type: i16, then f32, then the other PCM types, more bits
    // first.
    let (sa, sb) = (sample_rank(a.sample), sample_rank(b.sample));
    if sa != sb {
        return sa < sb;
    }
    if sa == 2 {
        let (ba, bb) = (sample_bits(a.sample), sample_bits(b.sample));
        if ba != bb {
            return ba > bb;
        }
    }
    // Everything equal: the first in the list.
    a.index < b.index
}

/// The channel order: two first, then more (fewer first), then one.
fn channel_rank(channels: u16) -> u8 {
    match channels {
        2 => 0,
        1 => 2,
        // 3 and above, fewer first within this rank.
        _ => 1,
    }
}

/// The sample type order: i16, then f32, then the other PCM types.
fn sample_rank(sample: cpal::SampleFormat) -> u8 {
    match sample {
        cpal::SampleFormat::I16 => 0,
        cpal::SampleFormat::F32 => 1,
        // DSD never reaches here; it never counts.
        _ => 2,
    }
}

/// The significant bits of a PCM sample type; 0 for DSD.
fn sample_bits(sample: cpal::SampleFormat) -> u32 {
    match sample {
        cpal::SampleFormat::I8 | cpal::SampleFormat::U8 => 8,
        cpal::SampleFormat::I16 | cpal::SampleFormat::U16 => 16,
        // I24 and U24 are stored in four bytes but carry 24 bits.
        cpal::SampleFormat::I24 | cpal::SampleFormat::U24 => 24,
        cpal::SampleFormat::I32 | cpal::SampleFormat::U32 | cpal::SampleFormat::F32 => 32,
        cpal::SampleFormat::I64 | cpal::SampleFormat::U64 | cpal::SampleFormat::F64 => 64,
        // DSD and anything cpal adds later: no PCM bits, never ranked.
        _ => 0,
    }
}

/// Turns one -1..1 sample into the player's i16: times 32768, rounded,
/// limited to the i16 range; NaN becomes 0.
fn to_player_i16(value: f32) -> i16 {
    if value.is_nan() {
        return 0;
    }
    let rounded = (value * 32768.0).round();
    if rounded <= -32768.0 {
        -32768
    } else if rounded >= 32767.0 {
        32767
    } else {
        rounded as i16
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A valid format or the test fails at once.
    fn format_of(sample: SampleKind, channels: u16, rate: u32) -> SoundFormat {
        SoundFormat::new(sample, channels, rate).expect("valid format")
    }

    /// Pushes bytes and collects everything the closure is handed.
    fn drain_bytes(to: &mut ToPlayer, bytes: &[u8]) -> Vec<i16> {
        let mut out = Vec::new();
        to.push_bytes(bytes, |block| out.extend_from_slice(block));
        out
    }

    /// Pushes samples and collects everything the closure is handed.
    fn drain_samples<S>(to: &mut ToPlayer, samples: &[S]) -> Vec<i16>
    where
        S: cpal::SizedSample,
        f32: cpal::FromSample<S>,
    {
        let mut out = Vec::new();
        to.push_samples(samples, |block| out.extend_from_slice(block));
        out
    }

    // --- F1: the limits of SoundFormat ---

    #[test]
    fn sound_format_accepts_its_limits() {
        let f = format_of(SampleKind::I16, 1, 8000);
        assert_eq!(f.sample(), SampleKind::I16);
        assert_eq!(f.channels(), 1);
        assert_eq!(f.rate(), 8000);

        let f = format_of(SampleKind::F32, 64, 192000);
        assert_eq!(f.sample(), SampleKind::F32);
        assert_eq!(f.channels(), 64);
        assert_eq!(f.rate(), 192000);
    }

    #[test]
    fn sound_format_rejects_out_of_range_values() {
        let err = SoundFormat::new(SampleKind::I16, 0, 48000).unwrap_err();
        assert!(err.to_string().contains("channels 0"), "{err}");

        let err = SoundFormat::new(SampleKind::I16, 65, 48000).unwrap_err();
        assert!(err.to_string().contains("channels 65"), "{err}");

        let err = SoundFormat::new(SampleKind::I16, 2, 7999).unwrap_err();
        assert!(err.to_string().contains("rate 7999"), "{err}");

        let err = SoundFormat::new(SampleKind::I16, 2, 192001).unwrap_err();
        assert!(err.to_string().contains("rate 192001"), "{err}");
    }

    #[test]
    fn sound_format_error_is_an_error() {
        let err = SoundFormat::new(SampleKind::I16, 65, 48000).unwrap_err();
        let as_error: &dyn std::error::Error = &err;
        assert!(as_error.to_string().contains("channels 65"));
    }

    #[test]
    fn the_player_format_is_accepted() {
        assert_eq!(PLAYER_RATE, 48000);
        assert_eq!(PLAYER_CHANNELS, 2);
        let f = format_of(SampleKind::I16, PLAYER_CHANNELS, PLAYER_RATE);
        assert_eq!(f.channels(), 2);
        assert_eq!(f.rate(), 48000);
    }

    // --- F5: bytes and samples, any lengths ---

    #[test]
    fn every_i16_value_survives_the_round_trip_as_bytes() {
        let mut to = ToPlayer::new(format_of(SampleKind::I16, 2, 48000));
        let mut bytes = Vec::with_capacity(65536 * 4);
        let mut expected = Vec::with_capacity(65536 * 2);
        for v in i16::MIN..=i16::MAX {
            // Each value once as a stereo frame: both sides the same.
            bytes.extend_from_slice(&v.to_le_bytes());
            bytes.extend_from_slice(&v.to_le_bytes());
            expected.push(v);
            expected.push(v);
        }
        assert_eq!(drain_bytes(&mut to, &bytes), expected);
    }

    #[test]
    fn every_i16_value_survives_the_round_trip_as_samples() {
        let mut to = ToPlayer::new(format_of(SampleKind::I16, 2, 48000));
        let mut samples = Vec::with_capacity(65536 * 2);
        let mut expected = Vec::with_capacity(65536 * 2);
        for v in i16::MIN..=i16::MAX {
            samples.push(v);
            samples.push(v);
            expected.push(v);
            expected.push(v);
        }
        assert_eq!(drain_samples(&mut to, &samples), expected);
    }

    #[test]
    fn f32_bytes_are_limited_and_nan_becomes_zero() {
        let mut to = ToPlayer::new(format_of(SampleKind::F32, 2, 48000));
        let input = [
            2.0f32,
            -2.0,
            f32::NAN,
            f32::INFINITY,
            f32::NEG_INFINITY,
            0.5,
            -0.5,
            1.0,
        ];
        let bytes: Vec<u8> = input.iter().flat_map(|v| v.to_le_bytes()).collect();
        let out = drain_bytes(&mut to, &bytes);
        // Over 1 and under -1 are limited; NaN becomes 0; 0.5 is 16384;
        // 1.0 times 32768 is 32768, limited to 32767.
        assert_eq!(
            out,
            [32767, -32768, 0, 32767, -32768, 16384, -16384, 32767]
        );
    }

    /// A deterministic pattern of stereo i16 bytes, `frames` frames long.
    fn pattern_frames(frames: usize) -> Vec<u8> {
        let mut bytes = Vec::with_capacity(frames * 4);
        let mut state = 0x1234_5678u32;
        for _ in 0..frames {
            for _ in 0..2 {
                // xorshift32; the high bits become the sample.
                state ^= state << 13;
                state ^= state >> 17;
                state ^= state << 5;
                let v = ((state >> 16) as u16) as i16;
                bytes.extend_from_slice(&v.to_le_bytes());
            }
        }
        bytes
    }

    #[test]
    fn every_split_gives_the_same_output() {
        let bytes = pattern_frames(300);
        let format = format_of(SampleKind::I16, 2, 48000);

        let mut one_shot = ToPlayer::new(format);
        let expected = drain_bytes(&mut one_shot, &bytes);
        assert!(!expected.is_empty());

        for cut in 1..bytes.len() {
            let mut to = ToPlayer::new(format);
            let mut out = Vec::with_capacity(expected.len());
            // Every handed-out block must hold whole frames.
            to.push_bytes(&bytes[..cut], |block| {
                assert_eq!(block.len() % 2, 0);
                out.extend_from_slice(block);
            });
            to.push_bytes(&bytes[cut..], |block| {
                assert_eq!(block.len() % 2, 0);
                out.extend_from_slice(block);
            });
            assert_eq!(out, expected, "split at byte {cut}");
        }
    }

    /// A small fixed-seed generator (xorshift64*), so the test never
    /// depends on luck.
    struct Rng(u64);

    impl Rng {
        fn next_u64(&mut self) -> u64 {
            let mut x = self.0;
            x ^= x >> 12;
            x ^= x << 25;
            x ^= x >> 27;
            self.0 = x;
            x.wrapping_mul(0x2545_F491_4F6C_DD1D)
        }

        fn below(&mut self, n: u64) -> u64 {
            self.next_u64() % n
        }
    }

    #[test]
    fn many_random_splits_give_the_same_output() {
        let bytes = pattern_frames(5000);
        let format = format_of(SampleKind::I16, 2, 48000);

        let mut one_shot = ToPlayer::new(format);
        let expected = drain_bytes(&mut one_shot, &bytes);
        assert!(!expected.is_empty());

        let mut rng = Rng(0x9E37_79B9_7F4A_7C15);
        for _ in 0..200 {
            // One to three cut positions inside the input.
            let mut cuts: Vec<usize> = (0..1 + rng.below(3))
                .map(|_| rng.below(bytes.len() as u64 - 1) as usize + 1)
                .collect();
            cuts.sort();
            cuts.dedup();

            let mut to = ToPlayer::new(format);
            let mut out = Vec::with_capacity(expected.len());
            let mut start = 0;
            for &cut in &cuts {
                to.push_bytes(&bytes[start..cut], |block| out.extend_from_slice(block));
                start = cut;
            }
            to.push_bytes(&bytes[start..], |block| out.extend_from_slice(block));
            assert_eq!(out, expected, "splits {cuts:?}");
        }
    }

    #[test]
    fn an_unfinished_frame_gives_no_output() {
        // i16: one byte is half a sample, two bytes one sample of a frame.
        let mut to = ToPlayer::new(format_of(SampleKind::I16, 2, 48000));
        let frame = [1000i16, 2000];
        let bytes: Vec<u8> = frame.iter().flat_map(|v| v.to_le_bytes()).collect();

        // Half a sample: nothing is handed out.
        assert!(drain_bytes(&mut to, &bytes[..1]).is_empty());
        // The rest of the first sample: the frame is still unfinished.
        assert!(drain_bytes(&mut to, &bytes[1..2]).is_empty());
        // The second sample completes the frame.
        assert_eq!(drain_bytes(&mut to, &bytes[2..]), [1000, 2000]);

        // f32: five bytes are one sample plus one byte of the next.
        let mut to = ToPlayer::new(format_of(SampleKind::F32, 2, 48000));
        let frame = [0.25f32, 0.5];
        let bytes: Vec<u8> = frame.iter().flat_map(|v| v.to_le_bytes()).collect();
        assert!(drain_bytes(&mut to, &bytes[..5]).is_empty());
        assert_eq!(drain_bytes(&mut to, &bytes[5..]), [8192, 16384]);
    }

    #[test]
    fn empty_input_gives_no_output() {
        let mut to = ToPlayer::new(format_of(SampleKind::I16, 2, 48000));
        assert!(drain_bytes(&mut to, &[]).is_empty());
        let empty_i16: [i16; 0] = [];
        assert!(drain_samples(&mut to, &empty_i16).is_empty());
    }

    // --- F4: channels ---

    #[test]
    fn mono_goes_to_both_sides() {
        let mut to = ToPlayer::new(format_of(SampleKind::I16, 1, 48000));
        let out = drain_samples(&mut to, &[8192i16, -32768, 16384, 0]);
        assert_eq!(out, [8192, 8192, -32768, -32768, 16384, 16384, 0, 0]);
    }

    #[test]
    fn more_than_two_channels_use_the_first_two() {
        let mut to = ToPlayer::new(format_of(SampleKind::I16, 6, 48000));
        let out = drain_samples(&mut to, &[1i16, 2, 3, 4, 5, 6, 7, 8, 9, 10, 11, 12]);
        assert_eq!(out, [1, 2, 7, 8]);
    }

    // --- push_samples with the other cpal PCM types ---

    #[test]
    fn u8_samples_have_silence_at_128() {
        let mut to = ToPlayer::new(format_of(SampleKind::I16, 2, 48000));
        let out = drain_samples(&mut to, &[128u8, 128, 0, 255, 64, 192]);
        // (128, 128) is silence; 0 is -1.0; 255 is (255 - 128) / 128.
        assert_eq!(out, [0, 0, -32768, 32512, -16384, 16384]);
    }

    #[test]
    fn i32_samples_convert() {
        let mut to = ToPlayer::new(format_of(SampleKind::I16, 2, 48000));
        let out = drain_samples(
            &mut to,
            &[
                0i32,
                16_777_216,
                -2_147_483_648,
                i32::MAX,
                16_777_216,
                -16_777_216,
            ],
        );
        // 2^24 of 2^31 is 0.0078125, which is 256 in i16; the extremes
        // are -1.0 and just under 1.0.
        assert_eq!(out, [0, 256, -32768, 32767, 256, -256]);
    }

    #[test]
    fn f64_samples_convert() {
        let mut to = ToPlayer::new(format_of(SampleKind::F32, 2, 48000));
        let out = drain_samples(
            &mut to,
            &[0.5f64, -1.0, 2.0, f64::NAN, 0.25, -0.25],
        );
        assert_eq!(out, [16384, -32768, 32767, 0, 8192, -8192]);
    }

    // --- F7 and F8: choose_format ---

    /// One supported config range of a device.
    fn offer(channels: u16, min_rate: u32, max_rate: u32, sample: cpal::SampleFormat) -> Offer {
        Offer {
            channels,
            min_rate,
            max_rate,
            sample,
        }
    }

    /// All orderings of `items`; small lists only.
    fn permutations<T: Clone>(items: &[T]) -> Vec<Vec<T>> {
        if items.is_empty() {
            return vec![Vec::new()];
        }
        let mut result = Vec::new();
        for i in 0..items.len() {
            let mut rest = items.to_vec();
            let head = rest.remove(i);
            for tail in permutations(&rest) {
                let mut order = vec![head.clone()];
                order.extend(tail);
                result.push(order);
            }
        }
        result
    }

    #[test]
    fn an_offer_that_holds_the_wanted_rate_wins() {
        let offers = [
            offer(2, 8000, 32000, cpal::SampleFormat::I16),
            offer(2, 44100, 48000, cpal::SampleFormat::I16),
            offer(2, 48001, 96000, cpal::SampleFormat::I16),
        ];
        let chosen = choose_format(&offers, 44100).unwrap();
        assert_eq!(chosen.index, 1);
        assert_eq!(chosen.rate, 44100);
    }

    #[test]
    fn without_the_wanted_rate_the_nearest_one_wins() {
        let offers = [
            offer(2, 8000, 32000, cpal::SampleFormat::I16),
            offer(2, 48000, 96000, cpal::SampleFormat::I16),
        ];
        // 44100 is 3900 away from 48000 but 12100 away from 32000.
        let chosen = choose_format(&offers, 44100).unwrap();
        assert_eq!(chosen.index, 1);
        assert_eq!(chosen.rate, 48000);
    }

    #[test]
    fn an_equal_distance_prefers_the_higher_rate() {
        let offers = [
            offer(2, 8000, 44099, cpal::SampleFormat::I16),
            offer(2, 44101, 96000, cpal::SampleFormat::I16),
        ];
        // Both are one away from 44100; the higher rate wins.
        let chosen = choose_format(&offers, 44100).unwrap();
        assert_eq!(chosen.index, 1);
        assert_eq!(chosen.rate, 44101);
    }

    #[test]
    fn two_channels_come_before_more_and_fewer() {
        let offers = [
            offer(1, 48000, 48000, cpal::SampleFormat::I16),
            offer(4, 48000, 48000, cpal::SampleFormat::I16),
            offer(2, 48000, 48000, cpal::SampleFormat::I16),
        ];
        let chosen = choose_format(&offers, 48000).unwrap();
        assert_eq!(chosen.index, 2);
    }

    #[test]
    fn more_channels_come_fewer_first() {
        let offers = [
            offer(8, 48000, 48000, cpal::SampleFormat::I16),
            offer(64, 48000, 48000, cpal::SampleFormat::I16),
            offer(3, 48000, 48000, cpal::SampleFormat::I16),
        ];
        let chosen = choose_format(&offers, 48000).unwrap();
        assert_eq!(chosen.index, 2);
    }

    #[test]
    fn sixteen_bit_comes_before_float_before_the_rest() {
        let offers = [
            offer(2, 48000, 48000, cpal::SampleFormat::F64),
            offer(2, 48000, 48000, cpal::SampleFormat::F32),
            offer(2, 48000, 48000, cpal::SampleFormat::I16),
        ];
        let chosen = choose_format(&offers, 48000).unwrap();
        assert_eq!(chosen.index, 2);
    }

    #[test]
    fn other_pcm_types_come_more_bits_first() {
        let offers = [
            offer(2, 48000, 48000, cpal::SampleFormat::U8),
            offer(2, 48000, 48000, cpal::SampleFormat::I24),
            offer(2, 48000, 48000, cpal::SampleFormat::U32),
            offer(2, 48000, 48000, cpal::SampleFormat::U64),
        ];
        let chosen = choose_format(&offers, 48000).unwrap();
        assert_eq!(chosen.index, 3);

        // I24 has 24 significant bits even though it is stored in four
        // bytes, so it comes before 8-bit U8.
        let offers = [
            offer(2, 48000, 48000, cpal::SampleFormat::U8),
            offer(2, 48000, 48000, cpal::SampleFormat::I24),
        ];
        let chosen = choose_format(&offers, 48000).unwrap();
        assert_eq!(chosen.index, 1);

        // Equal bits: the first in the list wins.
        let offers = [
            offer(2, 48000, 48000, cpal::SampleFormat::U24),
            offer(2, 48000, 48000, cpal::SampleFormat::I24),
        ];
        let chosen = choose_format(&offers, 48000).unwrap();
        assert_eq!(chosen.index, 0);
    }

    #[test]
    fn equal_rank_falls_back_to_the_first_in_the_list() {
        // Two i16 offers that both hold 48000 and differ only in the
        // rate range: the first in the list wins.
        let offers = [
            offer(2, 8000, 192000, cpal::SampleFormat::I16),
            offer(2, 48000, 48000, cpal::SampleFormat::I16),
        ];
        let chosen = choose_format(&offers, 48000).unwrap();
        assert_eq!(chosen.index, 0);
    }

    #[test]
    fn dsd_never_counts() {
        let offers = [
            offer(2, 48000, 48000, cpal::SampleFormat::DsdU8),
            offer(2, 44100, 44100, cpal::SampleFormat::I16),
        ];
        let chosen = choose_format(&offers, 44100).unwrap();
        assert_eq!(chosen.index, 1);

        let offers = [offer(2, 48000, 48000, cpal::SampleFormat::DsdU16)];
        assert!(choose_format(&offers, 48000).is_none());
    }

    #[test]
    fn zero_channels_never_count() {
        let offers = [offer(0, 48000, 48000, cpal::SampleFormat::I16)];
        assert!(choose_format(&offers, 48000).is_none());
    }

    #[test]
    fn an_impossible_range_never_counts() {
        let offers = [offer(2, 96000, 48000, cpal::SampleFormat::I16)];
        assert!(choose_format(&offers, 48000).is_none());
    }

    #[test]
    fn rates_outside_the_sound_format_limits_never_count() {
        // Entirely below 8000 Hz and entirely above 192000 Hz.
        let offers = [offer(2, 1000, 4000, cpal::SampleFormat::I16)];
        assert!(choose_format(&offers, 44100).is_none());
        let offers = [offer(2, 200000, 300000, cpal::SampleFormat::I16)];
        assert!(choose_format(&offers, 44100).is_none());
    }

    #[test]
    fn rates_are_taken_inside_the_sound_format_limits() {
        // The wanted rate is inside the limits, so an offer that holds
        // it wins even when its range reaches far above them.
        let offers = [offer(2, 44100, 384000, cpal::SampleFormat::I16)];
        let chosen = choose_format(&offers, 44100).unwrap();
        assert_eq!(chosen.index, 0);
        assert_eq!(chosen.rate, 44100);

        // The nearest rate is searched inside the limits: the first
        // offer allows 150000..=384000, so inside the limits its rates
        // are 150000..=192000 and its nearest is 150000 (105900 away
        // from 44100), not anything above 192000. The second offer is
        // closer with 100000 (55900 away).
        let offers = [
            offer(2, 150000, 384000, cpal::SampleFormat::I16),
            offer(2, 100000, 120000, cpal::SampleFormat::I16),
        ];
        let chosen = choose_format(&offers, 44100).unwrap();
        assert_eq!(chosen.index, 1);
        assert_eq!(chosen.rate, 100000);
    }

    #[test]
    fn nothing_usable_gives_none() {
        let offers = [
            offer(0, 48000, 48000, cpal::SampleFormat::I16),
            offer(2, 96000, 48000, cpal::SampleFormat::I16),
            offer(2, 48000, 48000, cpal::SampleFormat::DsdU32),
        ];
        assert!(choose_format(&offers, 48000).is_none());
        assert!(choose_format(&[], 48000).is_none());
    }

    #[test]
    fn the_list_order_only_matters_for_full_ties() {
        // The 2-channel i16 offer that holds 44100 must win in every
        // order of the list; the index is its position in that order.
        let winner = offer(2, 8000, 192000, cpal::SampleFormat::I16);
        let items = [
            offer(1, 48000, 48000, cpal::SampleFormat::I16),
            offer(2, 44100, 48000, cpal::SampleFormat::F32),
            winner,
            offer(6, 48000, 48000, cpal::SampleFormat::U8),
        ];
        for order in permutations(&items) {
            let chosen = choose_format(&order, 44100).unwrap();
            assert_eq!(order[chosen.index], winner, "order {order:?}");
            assert_eq!(chosen.rate, 44100);
        }
    }

    #[test]
    fn full_ties_are_first_in_the_list_in_every_order() {
        // Two identical offers: a full tie, so the first position wins.
        let items = [
            offer(2, 48000, 48000, cpal::SampleFormat::I16),
            offer(2, 48000, 48000, cpal::SampleFormat::I16),
        ];
        for order in permutations(&items) {
            let chosen = choose_format(&order, 48000).unwrap();
            assert_eq!(chosen.index, 0, "order {order:?}");
        }
    }

    #[test]
    fn a_48_khz_stereo_i16_offer_is_chosen() {
        // Offers a real device might give, with the 48 kHz stereo i16
        // one buried among them; row F8 says that one is the choice.
        let offers = [
            offer(1, 8000, 48000, cpal::SampleFormat::F32),
            offer(2, 44100, 44100, cpal::SampleFormat::I16),
            offer(2, 48000, 48000, cpal::SampleFormat::I16),
            offer(6, 48000, 48000, cpal::SampleFormat::I16),
            offer(2, 48000, 96000, cpal::SampleFormat::F32),
        ];
        let chosen = choose_format(&offers, 48000).unwrap();
        assert_eq!(chosen.index, 2);
        assert_eq!(chosen.rate, 48000);

        // Also when several offers hold 48000: the i16 stereo one still
        // wins on the sample type rule.
        let offers = [
            offer(2, 48000, 48000, cpal::SampleFormat::F32),
            offer(2, 48000, 48000, cpal::SampleFormat::I16),
        ];
        let chosen = choose_format(&offers, 48000).unwrap();
        assert_eq!(chosen.index, 1);
    }

    /// SoundFormat takes at most 64 channels, so an offer with more never
    /// counts, however well its rate fits.
    #[test]
    fn more_than_64_channels_never_count() {
        let offer = |channels, rate| Offer {
            channels,
            min_rate: rate,
            max_rate: rate,
            sample: cpal::SampleFormat::I16,
        };
        assert_eq!(choose_format(&[offer(65, 48_000)], 48_000), None);
        let chosen = choose_format(&[offer(65, 48_000), offer(64, 44_100)], 48_000);
        assert_eq!(chosen, Some(Chosen { index: 1, rate: 44_100 }));
    }
}
