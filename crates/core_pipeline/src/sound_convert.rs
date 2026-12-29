//! Formats and conversion for the sound player (T9).
//!
//! `SoundFormat` describes a sound stream; `ToPlayer` turns any accepted
//! format into 48 kHz 16-bit stereo for the player, resampling when the
//! input rate is not 48000; `Resampler` changes the rate of stereo
//! `[f32; 2]` frames. Everything here is plain data — no threads, no
//! locks, no allocation after `new` — so it can run in an audio
//! callback.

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

/// Zero crossings of the windowed sinc per side, and the Kaiser beta of
/// the window (8 to 9 keeps the stop-band near -90 dB).
const ZERO_CROSSINGS: f64 = 16.0;
const KAISER_BETA: f64 = 9.0;
/// The cutoff sits a little under the lower Nyquist frequency.
const CUTOFF_SCALE: f64 = 0.92;
/// Above this many phases the table is interpolated between 1024 rows
/// instead of holding one row per phase.
const MAX_PHASE_ROWS: usize = 1024;
/// Spare frames in the resampler's history.
const HISTORY_SPARE: usize = 256;
/// The widest the filter may get: 192000 Hz down to 8000 Hz needs 418
/// taps per side; the cap only guards a table size that could not come
/// from the checked rate range anyway.
const MAX_TAPS_PER_SIDE: usize = 1024;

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

/// Turns a sound stream of any accepted `SoundFormat` into 48 kHz
/// 16-bit stereo for the player.
///
/// A format at 48000 Hz passes through unchanged; every other rate goes
/// through the `Resampler` to 48000 Hz before the frames become i16.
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
    /// The rate change for formats that are not 48000 Hz; `None` for
    /// the player's own rate, which passes through unchanged.
    resampler: Option<Resampler>,
    /// Completed stereo frames as interleaved i16, waiting to be handed
    /// out; at most `BLOCK_FRAMES` frames.
    block: Vec<i16>,
}

impl ToPlayer {
    /// Builds a converter for `format`; every buffer is made here so
    /// the pushes never allocate.
    pub fn new(format: SoundFormat) -> Self {
        let resampler = if format.rate() == PLAYER_RATE {
            None
        } else {
            Some(Resampler::new(format.rate(), PLAYER_RATE))
        };
        Self {
            format,
            pending: Vec::with_capacity(4),
            frame: vec![0.0; usize::from(format.channels())],
            filled: 0,
            resampler,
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
        let Self { resampler, block, .. } = self;
        let mut finish = |[left, right]: [f32; 2]| {
            block.push(to_player_i16(left));
            block.push(to_player_i16(right));
            // One input frame can give several output frames, so this is
            // checked for each of them.
            if block.len() >= BLOCK_FRAMES * usize::from(PLAYER_CHANNELS) {
                out(block);
                block.clear();
            }
        };
        let Some(resampler) = resampler else {
            finish([left, right]);
            return;
        };
        resampler.push([left, right]);
        while let Some(frame) = resampler.next() {
            finish(frame);
        }
    }

    /// Hands out the frames that are finished; never a half frame.
    fn flush(&mut self, mut out: impl FnMut(&[i16])) {
        if !self.block.is_empty() {
            out(&self.block);
            self.block.clear();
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

/// The greatest common divisor, for the phase count of the resampler.
fn gcd(a: u64, b: u64) -> u64 {
    let (mut a, mut b) = (a, b);
    while b != 0 {
        let t = a % b;
        a = b;
        b = t;
    }
    a
}

/// Changes the rate of stereo `[f32; 2]` frames (rows F2 and F3).
///
/// A windowed-sinc polyphase resampler. The position of output frame n
/// is n*M/L input frames, kept exact in integers (g = gcd of the two
/// rates, L = out/g, M = in/g), so nothing drifts, however long it
/// runs. The windowed sinc has 16 zero crossings per side; when the
/// rate goes down the cutoff is lowered below the lower Nyquist
/// frequency (0.92 of it) and the filter is wider by in/out. The
/// coefficient table is made once in `new` — one row per phase when L
/// is at most 1024, else 1024 rows with linear interpolation between
/// two — and every row is normalised to sum 1, so a constant input
/// stays constant.
///
/// **Usage:** push one frame with `push`, then call `next` until it
/// returns `None` — after every push, call `next` until it returns
/// `None`. The history buffer relies on that. A `push` without a
/// following `next` stays safe too (no panic, no index out of range):
/// the history shifts and the frames it lets go are lost, as they are
/// for any buffer that cannot keep up.
///
/// The filter reads its window around the output position, so the
/// signal itself carries **no phase delay**: output frame n is the
/// input signal at time n/out_rate. The filter's own width (under 1 ms
/// for normal rates) shows up as a start-up and a short tail instead:
/// `next` returns `None` until the input frames the window needs have
/// been pushed, so the first outputs settle in over the filter's width,
/// and a stream of N input frames ends a few output frames short of
/// out_rate*N. When the two rates are equal the frames pass through bit
/// for bit, without delay.
pub struct Resampler {
    /// Output frames per input frame, as L/M in lowest terms.
    l: u64,
    m: u64,
    /// n*M so far; the position of output frame n is pos/L with phase
    /// pos%L. u64 cannot overflow at any plausible rate (the largest M
    /// is 192000, which would take about 5e8 years at 192 kHz).
    pos: u64,
    /// Filter taps per side; the row holds 2*taps+1 coefficients.
    taps: usize,
    /// True when the table holds one row per phase (L <= 1024); else
    /// `MAX_PHASE_ROWS` rows, interpolated.
    exact_phases: bool,
    /// The coefficient table, row-major, `2*taps+1` f32 per phase row.
    table: Vec<f32>,
    /// The history of input frames: new frames go in at `write`, and when
    /// it is full the frames still needed move to the front. Filled with silence. The equal rates use it as a one-frame
    /// queue between `read` and `write`.
    history: Vec<[f32; 2]>,
    /// The next write slot in `history`.
    write: usize,
    /// The read slot of the equal-rate queue.
    read: usize,
    /// The input frame number stored at `history[0]`.
    start: i64,
    /// How many input frames have been pushed.
    pushed: u64,
    /// The history length: one filter width and [`HISTORY_SPARE`].
    history_len: usize,
}

impl Resampler {
    /// Builds the resampler for `in_rate` to `out_rate`, both
    /// 8000..=192000 Hz (its callers pass checked rates). Everything is
    /// made here; afterwards nothing allocates.
    pub fn new(in_rate: u32, out_rate: u32) -> Self {
        let (in_rate, out_rate) = (in_rate as u64, out_rate as u64);
        let g = gcd(in_rate, out_rate);
        let (l, m) = (out_rate / g, in_rate / g);
        let taps = Self::taps_per_side(in_rate as u32, out_rate as u32);
        let exact_phases = l as usize <= MAX_PHASE_ROWS;
        // The interpolated table holds 1024 phases plus one: the last row
        // is the phase 1.0, which is the first row shifted by one, so the
        // interpolation never wraps.
        let rows = if exact_phases { l as usize } else { MAX_PHASE_ROWS + 1 };
        let width = 2 * taps + 1;
        let mut table = vec![0.0f32; rows * width];
        for row in 0..rows {
            // The phase offset of this row, in input samples: row/L for
            // the exact table, row/1024 for the interpolated one.
            let phase = if exact_phases {
                row as f64 / l as f64
            } else {
                row as f64 / MAX_PHASE_ROWS as f64
            };
            Self::fill_row(
                &mut table[row * width..(row + 1) * width],
                taps,
                phase,
                in_rate,
                out_rate,
            );
        }
        // Room beyond one filter width, so the frames move to the front only
        // now and then, not at every push.
        let history_len = 2 * (taps + 1) + HISTORY_SPARE;
        Self {
            l,
            m,
            pos: 0,
            taps,
            exact_phases,
            table,
            // The first `taps` slots hold the silence the filter starts
            // from; frame 0 lands at slot `taps`.
            history: vec![[0.0; 2]; history_len],
            write: taps,
            read: 0,
            start: -(taps as i64),
            pushed: 0,
            history_len,
        }
    }

    /// The filter taps per side: 16 zero crossings of the cutoff per
    /// side, and the cutoff is lowered by out/in when the rate goes
    /// down, so the filter is wider by in/out.
    fn taps_per_side(in_rate: u32, out_rate: u32) -> usize {
        if in_rate == out_rate {
            return 0;
        }
        // The cutoff in input-sample units: 0.46 * min/in (0.92 of the
        // lower Nyquist, over the input rate). The zero crossings of the
        // sinc sit at multiples of 1/(2*cutoff); 16 of them per side fit
        // in taps = 8/cutoff samples.
        let cutoff = CUTOFF_SCALE * 0.5 * in_rate.min(out_rate) as f64 / in_rate as f64;
        let taps = (ZERO_CROSSINGS * 0.5 / cutoff).ceil() as usize;
        taps.clamp(1, MAX_TAPS_PER_SIDE)
    }

    /// One row of the table: the windowed sinc at the phase offset, in
    /// f64, normalised to sum 1, stored as f32.
    fn fill_row(row: &mut [f32], taps: usize, phase: f64, in_rate: u64, out_rate: u64) {
        if taps == 0 {
            // Equal rates: the frame passes through unchanged.
            row[0] = 1.0;
            return;
        }
        let cutoff = CUTOFF_SCALE * 0.5 * in_rate.min(out_rate) as f64 / in_rate as f64;
        let beta = KAISER_BETA;
        let i0_beta = bessel_i0(beta);
        let mut sum = 0.0f64;
        let mut raw = vec![0.0f64; row.len()];
        for (k, value) in raw.iter_mut().enumerate() {
            // The kernel argument: the coefficient for the input frame
            // base + k - taps sits at phase - (k - taps).
            let t = phase - k as f64 + taps as f64;
            if t.abs() >= taps as f64 {
                // Outside the window: the value stays 0.
                continue;
            }
            // The ideal low-pass at the cutoff, times the Kaiser window:
            // sin(2*pi*cutoff*t) / (pi*t), and the window over the whole
            // row width.
            let sinc = if t == 0.0 {
                2.0 * cutoff
            } else {
                (2.0 * std::f64::consts::PI * cutoff * t).sin() / (std::f64::consts::PI * t)
            };
            let u = t / taps as f64;
            let window = bessel_i0(beta * (1.0 - u * u).max(0.0).sqrt()) / i0_beta;
            *value = sinc * window;
            sum += *value;
        }
        // Normalise so a constant input stays constant; guard a sum of
        // zero (it cannot happen: the window keeps the centre).
        let scale = if sum.abs() > f64::EPSILON { 1.0 / sum } else { 1.0 };
        for (slot, value) in row.iter_mut().zip(raw) {
            *slot = (value * scale) as f32;
        }
    }

    /// Adds one input frame.
    pub fn push(&mut self, frame: [f32; 2]) {
        if self.taps == 0 {
            // Equal rates: a one-frame queue; a push without a next just
            // keeps the last frame, so nothing panics.
            self.history[0] = frame;
            self.write = 1;
            self.read = 0;
            self.pushed += 1;
            return;
        }
        if self.pushed as i64 - self.start >= self.history_len as i64 {
            // Move the window so the frames the next
            // output needs stay at the front. The oldest frame any
            // future output needs is base - taps; when the lag between
            // the pushes and the output is too large to keep it (many
            // pushes without a next), the older frames are lost and the
            // output picks up at what is left.
            let need = (self.pos / self.l) as i64 - self.taps as i64;
            let fit = self.pushed as i64 + 1 - self.history_len as i64;
            let new_start = need.max(fit);
            let shift = (new_start - self.start) as usize;
            if shift > 0 {
                self.history.copy_within(shift..self.history_len, 0);
                self.start = new_start;
                self.write = self.history_len - shift;
            }
        }
        self.history[self.write] = frame;
        self.write += 1;
        self.pushed += 1;
    }

    /// The next output frame, or `None` when more input is needed first.
    // The name is fixed by the task and the player's callback pulls it;
    // this is a push/pull resampler, not an Iterator, so the lint does
    // not apply.
    #[allow(clippy::should_implement_trait)]
    pub fn next(&mut self) -> Option<[f32; 2]> {
        if self.taps == 0 {
            // Equal rates: hand back the pushed frames, bit for bit.
            return self.next_passthrough();
        }
        let mut base = self.pos / self.l;
        // The history may have let the frames this output needs go (many
        // pushes without a next); pick up at the oldest frame it still
        // holds, so the resampler never stalls for good.
        let earliest = (self.start + self.taps as i64).max(0) as u64;
        if base < earliest {
            base = earliest;
            self.pos = base * self.l;
        }
        let phase_index = self.pos % self.l;
        let phase = phase_index as f64 / self.l as f64;
        // The filter needs the input frames base-taps ..= base+taps.
        if base + self.taps as u64 >= self.pushed {
            return None;
        }
        // The row for this phase: the exact one, or two interpolated.
        let width = 2 * self.taps + 1;
        let (a, b, frac) = if self.exact_phases {
            (phase_index as usize * width, 0, 0.0f64)
        } else {
            // phase is below 1, so x is below 1024 and i + 1 is the last
            // row at most.
            let x = phase * MAX_PHASE_ROWS as f64;
            let i = x.floor() as usize;
            let frac = x - x.floor();
            (i * width, (i + 1) * width, frac)
        };
        // The oldest frame the filter needs, relative to history[0].
        let oldest = base as i64 - self.taps as i64 - self.start;
        if oldest < 0 || oldest as usize + width > self.write {
            // Should not happen with the checks above; stay safe.
            return None;
        }
        let window = &self.history[oldest as usize..oldest as usize + width];
        let mut left = 0.0f32;
        let mut right = 0.0f32;
        if frac == 0.0 {
            for (c, w) in self.table[a..a + width].iter().zip(window) {
                left += *c * w[0];
                right += *c * w[1];
            }
        } else {
            for k in 0..width {
                let ca = f64::from(self.table[a + k]);
                let cb = f64::from(self.table[b + k]);
                let c = (ca + (cb - ca) * frac) as f32;
                left += c * window[k][0];
                right += c * window[k][1];
            }
        }
        self.pos += self.m;
        Some([left, right])
    }

    /// The equal-rate path: the pushed frames, bit for bit, without
    /// delay.
    fn next_passthrough(&mut self) -> Option<[f32; 2]> {
        if self.read == self.write {
            return None;
        }
        let frame = self.history[self.read];
        self.read += 1;
        if self.read == self.history_len {
            self.read = 0;
            self.write = 0;
        }
        Some(frame)
    }

    /// How many input frames the next `output_frames` outputs need
    /// before they can be produced. The last of them sits at input
    /// position (pos + (output_frames - 1) * M) / L, and `next` needs
    /// the pushes to reach base + taps + 1 for it, so the answer is
    /// that position plus the filter's window, less what is already
    /// pushed. The equal-rate queue serves one output per push, so
    /// there the answer is the number itself. Callers pull exactly
    /// this many frames, so nothing old is left to play and no delay
    /// builds up.
    pub fn input_needed(&self, output_frames: usize) -> usize {
        if self.taps == 0 {
            // Equal rates: one frame in, one frame out.
            return output_frames;
        }
        if output_frames == 0 {
            return 0;
        }
        let base_last = (self.pos + (output_frames as u64 - 1) * self.m) / self.l;
        let reach = base_last + self.taps as u64 + 1;
        reach.saturating_sub(self.pushed) as usize
    }
}

/// The frames one pull of a [`FromPlayer`] takes at a time. The
/// callback may need more and pulls as many blocks as it needs; the
/// buffer is made in `new`, so a fill never allocates.
const PULL_BLOCK_FRAMES: usize = 512;

/// The largest f32 below 1.0. The conversions to the integer sample
/// types assume `-1.0 <= s < 1.0` and the 24-bit types wrap above it,
/// so [`FromPlayer`] limits every value to this range first.
const MAX_BELOW_ONE: f32 = 1.0 - f32::EPSILON / 2.0;

/// The way from the player's 48 kHz 16-bit stereo ring to a device's
/// format (row F6): the rate change through the [`Resampler`], the
/// channel mapping and the conversion to the device's sample type.
/// Everything is made in `new`; `fill` never allocates.
///
/// **Usage:** hand `fill` the device's buffer and a closure that
/// reads whole stereo frames (interleaved i16) out of the ring and
/// fills the slice completely — the ring does, with silence at the
/// end. The closure is called with at most `PULL_BLOCK_FRAMES` frames
/// at a time, as many times as the output needs.
pub struct FromPlayer {
    /// The device's channel count, 1..=64.
    channels: u16,
    /// 48000 Hz to the device's rate; equal rates pass through.
    resampler: Resampler,
    /// One pull block: `PULL_BLOCK_FRAMES` stereo frames, interleaved.
    pull_buf: Vec<i16>,
}

impl FromPlayer {
    /// Builds the converter for `channels` channels at `rate` Hz,
    /// both within the SoundFormat limits (row F1); anything else is
    /// a `SoundFormatError` naming the bad value.
    pub fn new(channels: u16, rate: u32) -> Result<Self, SoundFormatError> {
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
            channels,
            resampler: Resampler::new(PLAYER_RATE, rate),
            pull_buf: vec![0i16; PULL_BLOCK_FRAMES * PLAYER_CHANNELS as usize],
        })
    }

    /// Fills `output` with the next samples of the ring in the
    /// device's format. The device gets `channels` samples per frame:
    /// the average of the two sides for one channel, left and right as
    /// they are for two, and left, right, then equilibrium for more.
    /// A tail of `output` shorter than one frame stays silence.
    ///
    /// It pulls exactly the frames this output needs —
    /// [`Resampler::input_needed`] says how many — and keeps nothing
    /// beyond the resampler's own history, so nothing old plays after a
    /// source change and no delay builds up.
    pub fn fill<S>(&mut self, output: &mut [S], mut pull: impl FnMut(&mut [i16]))
    where
        S: cpal::SizedSample + cpal::FromSample<f32>,
    {
        let ch = self.channels as usize;
        let total = output.len() / ch;
        let mut missing = self.resampler.input_needed(total);
        let mut frames = output.chunks_exact_mut(ch);
        // Going up in rate, frames can be ready before any new input.
        self.write_ready(&mut frames);
        while missing > 0 {
            let block = PULL_BLOCK_FRAMES.min(missing);
            missing -= block;
            pull(&mut self.pull_buf[..block * PLAYER_CHANNELS as usize]);
            for frame in 0..block {
                // The ring is i16; 32768.0 brings it to -1.0..1.0
                // without rounding (32768 is a power of two).
                let left = self.pull_buf[frame * 2] as f32 / 32768.0;
                let right = self.pull_buf[frame * 2 + 1] as f32 / 32768.0;
                self.resampler.push([left, right]);
                self.write_ready(&mut frames);
            }
        }
        // The tail shorter than one frame: the device's silence.
        for slot in frames.into_remainder() {
            *slot = <S as cpal::Sample>::EQUILIBRIUM;
        }
    }

    /// Writes the resampler's finished frames, as many as `frames` takes.
    fn write_ready<S>(&mut self, frames: &mut std::slice::ChunksExactMut<'_, S>)
    where
        S: cpal::SizedSample + cpal::FromSample<f32>,
    {
        // The place first: a finished frame without one stays for next time.
        while frames.len() > 0 {
            let Some([left, right]) = self.resampler.next() else { return };
            if let Some(frame) = frames.next() {
                write_frame(frame, left, right);
            }
        }
    }
}

/// Writes one stereo frame to a device's frame, one entry per channel.
/// Every value is limited first, because the conversions to the integer
/// sample types assume -1.0 <= s < 1.0 and the 24-bit types wrap outside it.
fn write_frame<S>(frame: &mut [S], left: f32, right: f32)
where
    S: cpal::SizedSample + cpal::FromSample<f32>,
{
    let left = limit_device_f32(left);
    let right = limit_device_f32(right);
    match frame {
        [mono] => *mono = S::from_sample((left + right) / 2.0),
        [first, second, rest @ ..] => {
            *first = S::from_sample(left);
            *second = S::from_sample(right);
            // More than two channels: the rest is silence.
            rest.fill(<S as cpal::Sample>::EQUILIBRIUM);
        }
        [] => {}
    }
}

/// Limits one value for the conversion to the device's sample type:
/// NaN becomes 0, everything else stays within -1.0..=1.0 (below it).
fn limit_device_f32(value: f32) -> f32 {
    if value.is_nan() {
        0.0
    } else {
        value.clamp(-1.0, MAX_BELOW_ONE)
    }
}

/// The Bessel function I0 by its series; beta is at most 9, so it
/// converges quickly in f64.
fn bessel_i0(x: f64) -> f64 {
    let mut sum = 1.0;
    let mut term = 1.0;
    let half = x / 2.0;
    for k in 1..40 {
        term *= half * half / (k * k) as f64;
        sum += term;
        if term < sum * 1e-18 {
            break;
        }
    }
    sum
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

#[cfg(test)]
mod tests {
    use super::*;
    // The EQUILIBRIUM constants of I24 and U24 live on the Sample trait.
    use cpal::Sample as _;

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

    // --- F2 and F3: the Resampler ---

    /// Pushes every input frame, one at a time, draining after each push
    /// the way the player's callback does, and collects the output.
    fn resample(in_rate: u32, out_rate: u32, input: &[[f32; 2]]) -> Vec<[f32; 2]> {
        let mut r = Resampler::new(in_rate, out_rate);
        let mut out = Vec::new();
        for &frame in input {
            r.push(frame);
            while let Some(o) = r.next() {
                out.push(o);
            }
        }
        out
    }

    /// `frames` stereo frames of a sine: `freq_hz` on the left at
    /// `phase_l`, and on the right at `freq_hz * 1.5` at `phase_r`, so
    /// a mix-up of the channels shows in the tests.
    fn tones(frames: usize, in_rate: u32, freq_hz: f32, phase_l: f32, phase_r: f32) -> Vec<[f32; 2]> {
        // Phase in f64: in f32 the argument `2*pi*freq*t` reaches large
        // values whose rounding drifts the phase and spreads the tone's
        // spectrum, which would mask the resampler's own stopband.
        let freq_l = freq_hz as f64;
        let freq_r = freq_hz as f64 * 1.5;
        let in_rate = in_rate as f64;
        (0..frames)
            .map(|n| {
                let t = n as f64 / in_rate;
                [
                    (2.0 * std::f64::consts::PI * freq_l * t + phase_l as f64).sin() as f32,
                    (2.0 * std::f64::consts::PI * freq_r * t + phase_r as f64).sin() as f32,
                ]
            })
            .collect()
    }

    /// Resamples `input` and compares it with the ideal sine at the
    /// output rate. The kernel sits centred on the output position, so
    /// the signal carries no phase delay; the first frames of the output
    /// still carry the filter's start-up (the window reads silence
    /// before the stream), so those are skipped. Returns the error in dB.
    fn tone_error_db(in_rate: u32, out_rate: u32, input: &[[f32; 2]], freq_hz: f32) -> f32 {
        let got = resample(in_rate, out_rate, input);
        // The start-up lasts until the window holds no silence: taps
        // input frames, taps * out/in output frames; skip those plus a
        // few more.
        let skip =
            (Resampler::taps_per_side(in_rate, out_rate) as f64 * out_rate as f64
                / in_rate as f64
                + 8.0) as usize;
        let mut err = 0.0f64;
        let mut sig = 0.0f64;
        for (n, g) in got.iter().enumerate().skip(skip) {
            // Phase in f64: an f32 phase would drift over the run and
            // smear the reference tone's spectrum.
            let t = n as f64 / out_rate as f64;
            let freq = freq_hz as f64;
            let want = [
                (2.0 * std::f64::consts::PI * freq * t).sin() as f32,
                (2.0 * std::f64::consts::PI * freq * 1.5 * t).sin() as f32,
            ];
            for c in 0..2 {
                err += (g[c] - want[c]) as f64 * (g[c] - want[c]) as f64;
                sig += want[c] as f64 * want[c] as f64;
            }
        }
        assert!(sig > 0.0 && skip < got.len());
        (10.0 * (err / sig).log10()) as f32
    }

    #[test]
    fn the_same_input_in_any_split_gives_the_same_output() {
        // F2: one big push and the same input in random splits give the
        // same output; this also covers the block borders, which must
        // make no step.
        let in_rate = 44_100u32;
        let format = format_of(SampleKind::I16, 2, in_rate);
        let bytes = pattern_frames(20_000);

        let mut one_shot = ToPlayer::new(format);
        let expected = drain_bytes(&mut one_shot, &bytes);
        assert!(!expected.is_empty());

        let mut rng = Rng(0xA5A5_A5A5_5A5A_5A5Au64);
        for _ in 0..50 {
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

        // The same through push_samples.
        let samples: Vec<i16> = bytes
            .as_chunks::<2>()
            .0
            .iter()
            .map(|b| i16::from_le_bytes([b[0], b[1]]))
            .collect();
        let mut one_shot = ToPlayer::new(format);
        let expected = drain_samples(&mut one_shot, &samples);
        let mut to = ToPlayer::new(format);
        let mut out = Vec::with_capacity(expected.len());
        for chunk in samples.chunks(777) {
            to.push_samples(chunk, |block| out.extend_from_slice(block));
        }
        assert_eq!(out, expected);
    }

    /// The exact output count the resampler's protocol gives for
    /// `frames` input frames: output n needs the input frames up to
    /// base + T, so the outputs are the n with floor(n*M/L) + T <
    /// frames, that is n < (frames - T) * L / M; the count is the
    /// ceiling of that.
    fn expected_frames(frames: u64, in_rate: u32, out_rate: u32) -> u64 {
        let g = gcd(in_rate as u64, out_rate as u64);
        let (l, m) = (out_rate as u64 / g, in_rate as u64 / g);
        let taps = Resampler::taps_per_side(in_rate, out_rate) as u64;
        let room = frames.saturating_sub(taps);
        if room == 0 {
            return 0;
        }
        (room * l).div_ceil(m)
    }

    #[test]
    fn the_length_is_exact_to_the_filters_delay() {
        // F3: N seconds of input give out_rate*N frames, exact to the
        // filter's delay; the error stays the same for 1 s and 4 s, so
        // nothing drifts.
        for (in_rate, out_rate) in [
            (44_100, 48_000),
            (32_000, 48_000),
            (96_000, 48_000),
            (192_000, 48_000),
            (8_000, 48_000),
            (11_025, 48_000),
            (44_101, 48_000),
            (48_000, 44_100),
            (48_000, 96_000),
        ] {
            for seconds in [1, 4] {
                let frames = in_rate as u64 * seconds;
                let input = tones(frames as usize, in_rate, 1000.0, 0.0, 1.0);
                let got = resample(in_rate, out_rate, &input).len() as u64;
                let want = expected_frames(frames, in_rate, out_rate);
                assert_eq!(got, want, "{in_rate} to {out_rate}, {seconds} s");
                // Exact to the filter's delay: the shortfall against
                // out_rate*N is the filter's width in output frames
                // (taps * out/in), and the same at 1 s and 4 s, so
                // nothing drifts.
                let ideal = out_rate as u64 * seconds;
                let width = Resampler::taps_per_side(in_rate, out_rate) as u64
                    * out_rate as u64
                    / in_rate as u64
                    + 2;
                assert!(
                    ideal.saturating_sub(got) <= width,
                    "{in_rate} to {out_rate}, {seconds} s: {got} vs {ideal}"
                );
            }
        }
    }

    #[test]
    fn a_long_run_of_44100_does_not_drift() {
        // F3 over a long run: the count follows the exact integer
        // position, so the shortfall stays the filter's delay and does
        // not grow with the length. Ten minutes of frames would take too
        // long in a debug build, so this runs 30 seconds and checks the
        // exact count against the integer position formula.
        let frames = 44_100u64 * 30;
        let input = tones(44_100 * 30, 44_100, 440.0, 0.3, 1.2);
        let got = resample(44_100, 48_000, &input).len() as u64;
        assert_eq!(got, expected_frames(frames, 44_100, 48_000));
        // The shortfall against out_rate*N stays the filter's width in
        // output frames.
        let ideal = 48_000 * 30;
        let width = Resampler::taps_per_side(44_100, 48_000) as u64 * 48_000 / 44_100 + 2;
        assert!(ideal - got <= width);
        // Ten minutes would scale exactly: the formula is exact for any
        // length, checked here without running the filter.
        let ten_min = expected_frames(44_100 * 600, 44_100, 48_000);
        let ideal_10min = 48_000 * 600;
        assert!(ideal_10min - ten_min <= width);
    }

    #[test]
    fn a_tone_keeps_its_pitch_and_level() {
        // The 1000 Hz left tone and the 1500 Hz right tone come out at
        // the same pitch and level, compared with the ideal sine at the
        // output rate and the filter's delay taken into account.
        for (in_rate, out_rate, limit) in [
            (44_100, 48_000, -60.0),
            (32_000, 48_000, -60.0),
            (96_000, 48_000, -60.0),
            (48_000, 44_100, -60.0),
            (44_101, 48_000, -50.0), // the interpolated table
        ] {
            let input = tones(in_rate as usize, in_rate, 1000.0, 0.0, 0.0);
            let err = tone_error_db(in_rate, out_rate, &input, 1000.0);
            assert!(err < limit, "{in_rate} to {out_rate}: {err} dB");
        }
    }

    #[test]
    fn a_tone_above_the_output_nyquist_is_gone() {
        // No alias: a 30 kHz tone at 96000 Hz is above the 48000 Hz
        // output's Nyquist, so it must come out under -60 dB.
        let input = tones(96_000, 96_000, 30_000.0, 0.0, 0.5);
        let got = resample(96_000, 48_000, &input);
        // Skip the filter's delay at the start.
        let skip = Resampler::taps_per_side(96_000, 48_000) * 48_000 / 96_000 + 8;
        let mut peak = 0.0f32;
        for frame in &got[skip.min(got.len())..] {
            peak = peak.max(frame[0].abs()).max(frame[1].abs());
        }
        let db = 20.0 * peak.max(1e-9).log10();
        assert!(db < -60.0, "peak {peak} is {db} dB");
    }

    #[test]
    fn a_constant_input_stays_constant() {
        let input = vec![[0.5f32, -0.3]; 4000];
        let got = resample(44_100, 48_000, &input);
        // After the start (the history is silence there) every frame is
        // the constant, within 1e-4: the rows sum to 1.
        let skip = Resampler::taps_per_side(44_100, 48_000) + 4;
        for frame in &got[skip.min(got.len())..] {
            assert!((frame[0] - 0.5).abs() < 1e-4, "{}", frame[0]);
            assert!((frame[1] + 0.3).abs() < 1e-4, "{}", frame[1]);
        }
    }

    #[test]
    fn equal_rates_pass_through_bit_for_bit() {
        for rate in [8_000u32, 44_100, 48_000, 192_000] {
            let input = tones(500, rate, 1000.0, 0.0, 2.0);
            let got = resample(rate, rate, &input);
            assert_eq!(got.len(), input.len());
            for (g, w) in got.iter().zip(&input) {
                assert_eq!(g, w, "at {rate} Hz");
            }
        }
    }

    #[test]
    fn full_scale_input_does_not_wrap_in_i16() {
        // A full-scale square wave through the resampler stays inside
        // the i16 limits; to_player_i16 limits, so nothing wraps.
        let mut to = ToPlayer::new(format_of(SampleKind::I16, 2, 44_100));
        let mut bytes = Vec::new();
        for n in 0..10_000u32 {
            let v: i16 = if n % 2 == 0 { i16::MIN } else { i16::MAX };
            bytes.extend_from_slice(&v.to_le_bytes());
            bytes.extend_from_slice(&v.to_le_bytes());
        }
        let out = drain_bytes(&mut to, &bytes);
        assert!(!out.is_empty());
        for v in &out {
            assert!( (-32768..=32767).contains(v));
        }
    }

    #[test]
    fn many_pushes_without_next_do_not_panic() {
        // The history buffer shifts when it is full, so a push without a
        // next stays safe.
        let mut r = Resampler::new(44_100, 48_000);
        for n in 0..200_000u32 {
            let t = n as f32 / 44_100.0;
            r.push([(2.0 * std::f32::consts::PI * 440.0 * t).sin(), 0.25]);
        }
        // Draining still works afterwards.
        let mut count = 0;
        while r.next().is_some() {
            count += 1;
        }
        assert!(count > 0);
    }

    // --- F6: FromPlayer, the player's ring to the device ---

    /// A fake ring: stereo i16 frames handed out in order, silence past
    /// the end (the way `RingBuffer::read` fills the tail), and a count
    /// of the frames `fill` pulled from it.
    struct FakeRing {
        frames: Vec<[i16; 2]>,
        pos: usize,
        pulled: usize,
    }

    impl FakeRing {
        fn new(frames: Vec<[i16; 2]>) -> Self {
            Self { frames, pos: 0, pulled: 0 }
        }

        /// Hands out the next frames, whole stereo frames at a time;
        /// the rest of `out` stays silence. Callers hand it a whole
        /// number of frames.
        fn pull(&mut self, out: &mut [i16]) {
            let mut i = 0;
            while i + 1 < out.len() {
                let frame = self.frames.get(self.pos).copied().unwrap_or([0, 0]);
                out[i] = frame[0];
                out[i + 1] = frame[1];
                self.pos += 1;
                i += 2;
            }
            self.pulled += out.len() / 2;
        }
    }

    /// Fills `output` from the ring through `FromPlayer`.
    fn fill_with<S>(from: &mut FromPlayer, ring: &mut FakeRing, output: &mut [S])
    where
        S: cpal::SizedSample + cpal::FromSample<f32>,
    {
        from.fill(output, |buf| ring.pull(buf));
    }

    /// `frames` stereo frames of a deterministic pattern; the same
    /// frames every time, so the split tests compare exact streams.
    fn pattern_frame_vec(frames: usize) -> Vec<[i16; 2]> {
        let mut state = 0x1234_5678u32;
        let mut out = Vec::with_capacity(frames * 2);
        for _ in 0..frames {
            state ^= state << 13;
            state ^= state >> 17;
            state ^= state << 5;
            let left = ((state >> 16) as u16) as i16;
            state ^= state << 13;
            state ^= state >> 17;
            state ^= state << 5;
            let right = ((state >> 16) as u16) as i16;
            out.push([left, right]);
        }
        out
    }

    /// The output lengths of a split test: a few fixed ones and random
    /// ones, summing to exactly `total`.
    fn split_lengths(total: usize, rng: &mut Rng, spread: usize) -> Vec<usize> {
        let mut lengths: Vec<usize> = vec![1, 7, 480, 4096];
        let mut sum: usize = lengths.iter().sum();
        while sum < total {
            let room = total - sum;
            let len = (1 + rng.below(spread as u64) as usize).min(room);
            lengths.push(len);
            sum += len;
        }
        lengths
    }

    /// The input frames the next `n` outputs of a resampler at state
    /// (`pos`, `pushed`) need: the last output sits at input position
    /// (pos + (n-1)*M) / L and the filter reads up to base + taps.
    /// The split tests use it to say exactly how much `fill` must pull.
    fn expected_pulls(pos: u64, pushed: u64, l: u64, m: u64, taps: usize, n: usize) -> u64 {
        if n == 0 {
            return 0;
        }
        let base_last = (pos + (n as u64 - 1) * m) / l;
        base_last + taps as u64 + 1 - pushed
    }

    #[test]
    fn every_i16_value_passes_through_48_khz_stereo_bit_for_bit() {
        // The common case: a 48 kHz stereo i16 device plays the ring
        // unchanged (row F8 on the device side).
        let mut from = FromPlayer::new(2, 48_000).expect("valid format");
        let frames: Vec<[i16; 2]> = (i16::MIN..=i16::MAX).map(|v| [v, v]).collect();
        let mut ring = FakeRing::new(frames.clone());
        let mut output = vec![0i16; frames.len() * 2];
        fill_with(&mut from, &mut ring, &mut output);

        let expected: Vec<i16> = frames.iter().flat_map(|f| [f[0], f[1]]).collect();
        assert_eq!(output, expected);
        // Equal rates: exactly as many frames are pulled as the output
        // holds, nothing more and nothing less.
        assert_eq!(ring.pulled, frames.len());
    }

    #[test]
    fn mono_is_the_average_of_the_two_sides() {
        let mut from = FromPlayer::new(1, 48_000).expect("valid format");
        let mut ring = FakeRing::new(vec![[8000, 12000], [1000, -3000], [-32768, -32768]]);
        let mut out = [0i16; 3];
        fill_with(&mut from, &mut ring, &mut out);
        // (8000 + 12000) / 2 = 10000; (1000 - 3000) / 2 = -1000;
        // the last frame is the lower limit and stays -32768.
        assert_eq!(out, [10000, -1000, -32768]);

        // The same through an f32 device.
        let mut from = FromPlayer::new(1, 48_000).expect("valid format");
        let mut ring = FakeRing::new(vec![[8000, 12000]]);
        let mut out = [0f32; 1];
        fill_with(&mut from, &mut ring, &mut out);
        assert_eq!(out, [(8000.0 + 12000.0) / 2.0 / 32768.0]);
    }

    #[test]
    fn six_channels_are_left_right_then_silence() {
        let mut from = FromPlayer::new(6, 48_000).expect("valid format");
        let mut ring = FakeRing::new(vec![[100, 200]]);
        // Two frames: the ring only holds one, the second is silence.
        let mut out = [0i16; 12];
        fill_with(&mut from, &mut ring, &mut out);
        assert_eq!(out, [100, 200, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0]);

        // Through an f32 device, the extra channels are 0.0.
        let mut from = FromPlayer::new(6, 48_000).expect("valid format");
        let mut ring = FakeRing::new(vec![[16384, -16384]]);
        let mut out = [0f32; 6];
        fill_with(&mut from, &mut ring, &mut out);
        assert_eq!(out, [0.5, -0.5, 0.0, 0.0, 0.0, 0.0]);
    }

    #[test]
    fn a_1_khz_tone_keeps_its_pitch_and_level_from_48000_to_44100() {
        // The ring holds a 1 kHz tone at 48 kHz; the device runs at
        // 44.1 kHz. The kernel sits centred on the output position, so
        // output frame n is the input signal at time n / 44100.
        let out_rate = 44_100u32;
        // The ring holds more than the one second of output: the filter
        // reads up to taps frames past the last output position, and
        // the ring hands out silence past its end only if it runs out.
        let ring_frames = 52_000usize;
        let input: Vec<[i16; 2]> = (0..ring_frames)
            .map(|n| {
                let t = n as f64 / 48_000.0;
                let v = (2.0 * std::f64::consts::PI * 1000.0 * t).sin();
                let s = (v * 32768.0).round().clamp(-32768.0, 32767.0) as i16;
                [s, s]
            })
            .collect();
        let mut from = FromPlayer::new(2, out_rate).expect("valid format");
        let mut ring = FakeRing::new(input);
        let out_frames = 44_100usize;
        let mut output = vec![0i16; out_frames * 2];
        fill_with(&mut from, &mut ring, &mut output);

        // Skip the filter's start-up: it lasts taps input frames, which
        // is taps * out/in output frames.
        let taps = Resampler::taps_per_side(48_000, out_rate);
        let skip = taps * out_rate as usize / 48_000 + 8;
        let mut err = 0.0f64;
        let mut sig = 0.0f64;
        let mut peak = 0.0f32;
        for n in skip..out_frames {
            let t = n as f64 / out_rate as f64;
            let want = (2.0 * std::f64::consts::PI * 1000.0 * t).sin() as f32;
            let got = output[n * 2] as f32 / 32768.0;
            err += (got - want) as f64 * (got - want) as f64;
            sig += want as f64 * want as f64;
            peak = peak.max(got.abs());
        }
        let db = (10.0 * (err / sig).log10()) as f32;
        assert!(db < -55.0, "tone error {db} dB");
        // The level survives: the tone still reaches full scale.
        assert!(peak > 0.9, "peak {peak}");
    }

    #[test]
    fn many_output_lengths_give_the_same_stream_at_equal_rates() {
        // One long fill and many short ones give the same stream, and
        // every fill pulls exactly its output frames (48 kHz device).
        let total = 20_000usize;
        let ring_frames = pattern_frame_vec(total);

        let mut from = FromPlayer::new(2, 48_000).expect("valid format");
        let mut ring = FakeRing::new(ring_frames.clone());
        let mut one_shot = vec![0i16; total * 2];
        fill_with(&mut from, &mut ring, &mut one_shot);
        assert_eq!(ring.pulled, total);

        let mut rng = Rng(0xC0FF_EE00_1234_5678);
        let lengths = split_lengths(total, &mut rng, 997);
        let mut from = FromPlayer::new(2, 48_000).expect("valid format");
        let mut ring = FakeRing::new(ring_frames);
        let mut many = Vec::with_capacity(total * 2);
        for &len in &lengths {
            // Equal rates: the fill pulls exactly its output frames.
            let before = ring.pulled;
            let mut block = vec![0i16; len * 2];
            fill_with(&mut from, &mut ring, &mut block);
            assert_eq!(ring.pulled - before, len, "a {len}-frame fill pulled the wrong count");
            many.extend_from_slice(&block);
        }
        assert_eq!(many.len(), one_shot.len());
        assert_eq!(many, one_shot);
        // The splits cover the whole ring: the counts agree, so the
        // pulls are exactly what input_needed said.
        assert_eq!(ring.pulled, total);
    }

    #[test]
    fn many_output_lengths_give_the_same_stream_when_resampling() {
        // A 44.1 kHz device: the splits give the same stream as one
        // long fill, and the pulled frames are exactly what a mirror
        // resampler's input_needed said for the same lengths.
        let out_rate = 44_100u32;
        let total = 30_000usize;
        let ring_frames = pattern_frame_vec(48_000);

        let mut from = FromPlayer::new(2, out_rate).expect("valid format");
        let mut ring = FakeRing::new(ring_frames.clone());
        let mut one_shot = vec![0i16; total * 2];
        fill_with(&mut from, &mut ring, &mut one_shot);
        let one_shot_len = one_shot.len();

        // The formula, kept here on its own so the test does not ask
        // FromPlayer for the number it must then verify: 48000 to 44100
        // is L = 147 output frames per M = 160 input frames.
        let g = gcd(48_000, out_rate as u64);
        let (l, m) = (out_rate as u64 / g, 48_000u64 / g);
        assert_eq!((l, m), (147, 160));
        let taps = Resampler::taps_per_side(48_000, out_rate) as u64;

        let mut rng = Rng(0xA717_7234_0DEA_0DEB);
        let lengths = split_lengths(total, &mut rng, 1500);
        let mut from = FromPlayer::new(2, out_rate).expect("valid format");
        let mut ring = FakeRing::new(ring_frames);
        let mut many = Vec::with_capacity(one_shot_len);
        // The resampler state the formula needs: pos advances by M per
        // output frame, pushed by the pulls; FromPlayer starts fresh.
        let mut pos = 0u64;
        let mut pushed = 0u64;
        let mut out_frames = 0usize;
        for &len in &lengths {
            let want = expected_pulls(pos, pushed, l, m, taps as usize, len);
            let before = ring.pulled;
            let mut block = vec![0i16; len * 2];
            fill_with(&mut from, &mut ring, &mut block);
            assert_eq!(
                ring.pulled - before,
                want as usize,
                "a {len}-frame fill pulled the wrong count"
            );
            many.extend_from_slice(&block);
            pos += len as u64 * m;
            pushed += want;
            out_frames += len;
        }
        assert_eq!(many.len(), one_shot_len);
        assert_eq!(many, one_shot);

        // Zero drift over the run: the pulled frames stay within the
        // filter's window of the ideal n * 48000 / 44100.
        let ideal = out_frames as f64 * 48_000.0 / out_rate as f64;
        let window = taps as f64 + 2.0;
        assert!(
            (ring.pulled as f64 - ideal).abs() <= window,
            "pulled {} vs ideal {ideal}",
            ring.pulled
        );
    }

    #[test]
    fn input_needed_follows_the_integer_position() {
        // Equal rates: the number itself.
        let r = Resampler::new(48_000, 48_000);
        assert_eq!(r.input_needed(0), 0);
        assert_eq!(r.input_needed(1), 1);
        assert_eq!(r.input_needed(512), 512);

        // Resampling: output n sits at input position n*M/L, and the
        // filter reads up to base + taps, so the first fill of n
        // outputs needs floor((n-1)*M/L) + taps + 1 frames.
        for (in_rate, out_rate) in [(48_000, 44_100), (44_100, 48_000), (48_000, 8_000), (96_000, 48_000)] {
            let g = gcd(in_rate as u64, out_rate as u64);
            let (l, m) = (out_rate as u64 / g, in_rate as u64 / g);
            let taps = Resampler::taps_per_side(in_rate, out_rate) as u64;
            let mut r = Resampler::new(in_rate, out_rate);
            let mut pos = 0u64;
            let mut pushed = 0u64;
            for n in [1usize, 7, 512, 4096] {
                let want = expected_pulls(pos, pushed, l, m, taps as usize, n);
                assert_eq!(r.input_needed(n) as u64, want, "{in_rate} to {out_rate}, n={n}");
                // Push and drain the way FromPlayer does, one frame
                // at a time: pushing too far ahead in one batch loses
                // the frames the drain still needs (push's own comment
                // says so), and the resampler assumes its caller keeps
                // the two close together. (One more output may already
                // be producible when the rate goes up; it belongs to
                // the next fill, so the drain stops at n.)
                let mut drained = 0usize;
                for _ in 0..want {
                    r.push([0.0; 2]);
                    while drained < n && r.next().is_some() {
                        drained += 1;
                    }
                }
                assert_eq!(drained, n, "the outputs must be there");
                pos += n as u64 * m;
                pushed += want;
            }
        }

        // After a drain the position has moved on: the next call asks
        // for the frames from there, not from the start again, and the
        // answer follows the same formula.
        let mut r = Resampler::new(48_000, 44_100);
        let first = r.input_needed(100) as u64;
        for _ in 0..first {
            r.push([0.0; 2]);
        }
        for _ in 0..100 {
            r.next();
        }
        let second = r.input_needed(100) as u64;
        let want_second = expected_pulls(100 * 160, first, 147, 160, Resampler::taps_per_side(48_000, 44_100), 100);
        assert_eq!(second, want_second, "the second call must pick up where the first ended");
    }

    #[test]
    fn u8_silence_is_128_and_f32_silence_is_zero() {
        // An empty ring: the pull hands out silence (0), which must
        // come out as the device's equilibrium value.
        let mut from = FromPlayer::new(2, 48_000).expect("valid format");
        let mut ring = FakeRing::new(vec![]);
        let mut out = [0u8; 8];
        fill_with(&mut from, &mut ring, &mut out);
        assert_eq!(out, [128u8; 8]);

        let mut from = FromPlayer::new(2, 48_000).expect("valid format");
        let mut ring = FakeRing::new(vec![]);
        let mut out = [0f32; 8];
        fill_with(&mut from, &mut ring, &mut out);
        assert_eq!(out, [0f32; 8]);
    }

    #[test]
    fn the_24_bit_types_do_not_wrap_at_full_scale() {
        // A full-scale square wave through the resampler overshoots
        // past 1.0; the conversion limits it first, so I24 and U24
        // stay inside their range instead of wrapping.
        let mut from = FromPlayer::new(2, 44_100).expect("valid format");
        let frames: Vec<[i16; 2]> = (0..20_000u32)
            .map(|n| {
                let v: i16 = if n % 2 == 0 { i16::MIN } else { i16::MAX };
                [v, v]
            })
            .collect();
        let mut ring = FakeRing::new(frames.clone());
        let mut out = vec![cpal::I24::EQUILIBRIUM; 20_000 * 2];
        fill_with(&mut from, &mut ring, &mut out);
        for s in &out {
            assert!(
                s.inner() >= -(1 << 23) && s.inner() < (1 << 23),
                "I24 wrapped to {}",
                s.inner()
            );
        }

        let mut from = FromPlayer::new(2, 44_100).expect("valid format");
        let mut ring = FakeRing::new(frames);
        let mut out = vec![cpal::U24::EQUILIBRIUM; 20_000 * 2];
        fill_with(&mut from, &mut ring, &mut out);
        for s in &out {
            assert!(s.inner() >= 0 && s.inner() < (1 << 24), "U24 wrapped to {}", s.inner());
        }
    }

    #[test]
    fn values_are_limited_before_the_conversion_to_the_device_type() {
        // The resampler's overshoot and NaN never reach the conversion:
        // an f32 device takes them as they are (limited), and the
        // integer types do not wrap.
        let mut from = FromPlayer::new(2, 44_100).expect("valid format");
        // A square wave at the limits makes the filter overshoot.
        let frames: Vec<[i16; 2]> = (0..4000u32)
            .map(|n| {
                let v: i16 = if n % 2 == 0 { i16::MIN } else { i16::MAX };
                [v, v]
            })
            .collect();
        let mut ring = FakeRing::new(frames);
        let mut out = vec![0f32; 4000 * 2];
        fill_with(&mut from, &mut ring, &mut out);
        for v in &out {
            assert!((-1.0..=0.99999994f32).contains(v), "value {v} is not limited");
            assert!(!v.is_nan());
        }
    }

    #[test]
    fn a_short_output_leaves_its_tail_silence() {
        // The output is not a whole number of frames: the rest stays
        // the device's equilibrium value.
        let mut from = FromPlayer::new(6, 48_000).expect("valid format");
        // 5120 and 10240 are 0.15625 and 0.3125 of full scale: in u8
        // they are 148 and 168 (256 i16 counts per u8 step), far
        // from the 128 silence. The second frame comes from the empty
        // ring: silence, which is 128 here too but a different path.
        let mut ring = FakeRing::new(vec![[5120, 10240]]);
        let mut out = [0u8; 13]; // two frames of 6 plus one sample
        out[12] = 99; // a marker that must be overwritten
        fill_with(&mut from, &mut ring, &mut out);
        assert_eq!(out, [148, 168, 128, 128, 128, 128, 128, 128, 128, 128, 128, 128, 128]);
    }

    #[test]
    fn new_rejects_formats_outside_the_sound_format_limits() {
        assert!(FromPlayer::new(0, 48_000).is_err());
        assert!(FromPlayer::new(65, 48_000).is_err());
        assert!(FromPlayer::new(2, 7_999).is_err());
        assert!(FromPlayer::new(2, 192_001).is_err());
        assert!(FromPlayer::new(1, 8_000).is_ok());
        assert!(FromPlayer::new(64, 192_000).is_ok());
    }

    #[test]
    fn every_pcm_sample_type_converts() {
        // The same ring through every PCM type cpal names: the output
        // follows the input, and silence is the type's equilibrium.
        // i16 is covered bit for bit above; here the rest convert.
        let ring_frames = vec![[16384i16, -16384], [0, 32767]];

        let mut from = FromPlayer::new(2, 48_000).expect("valid format");
        let mut ring = FakeRing::new(ring_frames.clone());
        let mut out = vec![0i32; 4];
        fill_with(&mut from, &mut ring, &mut out);
        assert_eq!(out[0], 16384 * 65536); // 0.5 of 2^31
        assert_eq!(out[1], -16384 * 65536);

        let mut from = FromPlayer::new(2, 48_000).expect("valid format");
        let mut ring = FakeRing::new(ring_frames.clone());
        let mut out = vec![0u16; 4];
        fill_with(&mut from, &mut ring, &mut out);
        // f32 to u16 goes through i16 and adds the 32768 origin.
        assert_eq!(out, [
            (16384i32 + 32768) as u16,
            (-16384i32 + 32768) as u16,
            32768u16,
            (32767i32 + 32768) as u16,
        ]);

        let mut from = FromPlayer::new(2, 48_000).expect("valid format");
        let mut ring = FakeRing::new(ring_frames.clone());
        let mut out = vec![0i64; 4];
        fill_with(&mut from, &mut ring, &mut out);
        // Half of 2^63, exactly.
        assert_eq!(out[0], 4_611_686_018_427_387_904i64);
        assert_eq!(out[1], -4_611_686_018_427_387_904i64);

        let mut from = FromPlayer::new(2, 48_000).expect("valid format");
        let mut ring = FakeRing::new(ring_frames);
        let mut out = vec![0f64; 4];
        fill_with(&mut from, &mut ring, &mut out);
        assert_eq!(out[0], 0.5);
        assert_eq!(out[1], -0.5);
        assert_eq!(out[2], 0.0);
        assert_eq!(out[3], 32767.0 / 32768.0);
    }

    /// Going up in rate, one pulled frame gives several output frames, so
    /// a short output can need no new input at all. It must still be
    /// written: a marker in the output shows a place that was left out.
    #[test]
    fn a_short_output_that_needs_no_input_is_still_written() {
        const MARKER: f32 = 9.0;
        for rate in [96_000, 192_000, 88_200] {
            let frames = pattern_frame_vec(2_000);
            let mut whole = vec![MARKER; 2 * 1_500];
            let mut from = FromPlayer::new(2, rate).expect("format");
            fill_with(&mut from, &mut FakeRing::new(frames.clone()), &mut whole);
            for length in 1..=3 {
                let mut from = FromPlayer::new(2, rate).expect("format");
                let mut ring = FakeRing::new(frames.clone());
                let mut parts = vec![MARKER; whole.len()];
                for part in parts.chunks_mut(2 * length) {
                    fill_with(&mut from, &mut ring, part);
                }
                assert_eq!(parts, whole, "{rate} Hz in outputs of {length} frames");
            }
        }
    }
}
