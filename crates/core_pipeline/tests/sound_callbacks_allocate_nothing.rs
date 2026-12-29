//! Task C7 (rows F9, F10, F11): the sound callbacks allocate nothing.
//!
//! The capture and playback callbacks run on cpal's audio threads at
//! real-time priority; one allocation there can cost a dropped frame or
//! a stutter. This test pins the steady state of the whole path with a
//! counting global allocator: after the converters and the ring are
//! made and warmed up, pushing device samples through [`ToPlayer`]
//! into a [`RingBuffer`], pushing split bytes through it, filling a
//! device block through [`FromPlayer`] out of the ring, and clearing
//! the ring must each allocate exactly zero times on the measuring
//! thread.
//!
//! The counter is thread-local, so the harness's own work on other
//! threads never enters the count, and `try_with` keeps the allocator
//! safe while a thread is being torn down and its locals are gone.
//!
//! Only with the `audio` feature: without it the module does not
//! compile at all, and the test binary is empty.

#![cfg(feature = "audio")]

use core_pipeline::audio::RingBuffer;
use core_pipeline::sound_convert::{FromPlayer, SampleKind, SoundFormat, ToPlayer};
use core_pipeline::sound_feed::SoundFeed;
use std::alloc::{GlobalAlloc, Layout, System};
use std::cell::Cell;

thread_local! {
    /// Allocations the CURRENT thread made since the last reset.
    static THREAD_ALLOCATIONS: Cell<usize> = const { Cell::new(0) };
}

/// Wraps [`System`] and counts every allocation of the thread that
/// makes it. Nothing else changes: the bytes come from and go back to
/// the system allocator.
struct CountingAllocator;

unsafe impl GlobalAlloc for CountingAllocator {
    unsafe fn alloc(&self, layout: Layout) -> *mut u8 {
        // try_with: during thread teardown the local is gone and the
        // count is missed — harmless — instead of panicking inside the
        // allocator, which would abort the process.
        let _ = THREAD_ALLOCATIONS.try_with(|counted| counted.set(counted.get() + 1));
        unsafe { System.alloc(layout) }
    }

    unsafe fn dealloc(&self, ptr: *mut u8, layout: Layout) {
        unsafe { System.dealloc(ptr, layout) }
    }
}

#[global_allocator]
static ALLOCATOR: CountingAllocator = CountingAllocator;

/// The count of the calling thread, or 0 when it has no local any more.
fn allocations() -> usize {
    THREAD_ALLOCATIONS.try_with(|counted| counted.get()).unwrap_or(0)
}

/// Forgets every count of the calling thread, so the region after it
/// is measured from a clean slate.
fn reset_allocations() {
    let _ = THREAD_ALLOCATIONS.try_with(|counted| counted.set(0));
}

/// The counter really counts: a plain `Vec` allocation shows up.
#[test]
fn the_counter_counts_allocations() {
    reset_allocations();
    let boxed: Vec<i16> = Vec::with_capacity(64);
    assert!(
        allocations() >= 1,
        "a Vec::with_capacity must show up in the count, got {}",
        allocations()
    );
    drop(boxed);
}

/// Pushing device samples of three very different shapes into the ring
/// allocates nothing: the equal-rate pass-through, the up-sample mono
/// path, and the down-sample multi-channel path.
#[test]
fn push_samples_into_the_ring_allocates_nothing() {
    // i16 stereo at the player's own rate: the pass-through.
    let pass_through = ToPlayer::new(
        SoundFormat::new(SampleKind::I16, 2, 48_000).expect("the format is valid"),
    );
    // f32 mono at 44.1 kHz: up-sample and duplicate to both sides.
    let up_sample = ToPlayer::new(
        SoundFormat::new(SampleKind::F32, 1, 44_100).expect("the format is valid"),
    );
    // i32 with six channels at 96 kHz: down-sample, keep the first two.
    // The kind only describes the byte layout of push_bytes; push_samples
    // converts each sample on its own, so i32 samples go through any
    // format here.
    let down_sample = ToPlayer::new(
        SoundFormat::new(SampleKind::I16, 6, 96_000).expect("the format is valid"),
    );
    let ring = RingBuffer::new(200_000);

    // Warm-up: every buffer the converters own is made in `new`, but
    // the first calls also walk the resampler's history paths. None of
    // this is measured; the count is reset after it.
    let warm_i16 = vec![7i16; 512];
    let warm_f32 = vec![0.25f32; 300];
    let warm_i32 = vec![-3i32; 600];
    let mut converters = [pass_through, up_sample, down_sample];
    converters[0].push_samples(&warm_i16, |block| {
        ring.write(block);
    });
    converters[1].push_samples(&warm_f32, |block| {
        ring.write(block);
    });
    converters[2].push_samples(&warm_i32, |block| {
        ring.write(block);
    });
    ring.clear();

    // Blocks of many lengths, including ones that end in the middle of
    // a frame: the half frame must wait in the converter's own buffer.
    let lengths = [1usize, 2, 3, 7, 16, 63, 256, 511, 512, 513, 1_024, 4_096];
    let samples_i16: Vec<i16> = (0..4_096).map(|i| (i % 97) as i16 - 48).collect();
    let samples_f32: Vec<f32> = (0..4_096).map(|i| (i % 89) as f32 / 100.0 - 0.44).collect();
    let samples_i32: Vec<i32> = (0..4_096).map(|i| (i % 83) - 41).collect();

    reset_allocations();
    for &len in &lengths {
        converters[0].push_samples(&samples_i16[..len], |block| {
            ring.write(block);
        });
        converters[1].push_samples(&samples_f32[..len], |block| {
            ring.write(block);
        });
        converters[2].push_samples(&samples_i32[..len], |block| {
            ring.write(block);
        });
    }
    // An empty push still hands out the finished frames, exactly as
    // the real capture does when a callback carries no new samples.
    converters[0].push_samples::<i16>(&[], |block| {
        ring.write(block);
    });
    assert_eq!(
        allocations(),
        0,
        "push_samples into the ring must allocate nothing"
    );
}

/// Pushing bytes that end in the middle of a sample allocates nothing:
/// the unfinished bytes wait in the converter's own pending buffer.
#[test]
fn push_bytes_with_split_samples_allocates_nothing() {
    let mut converter = ToPlayer::new(
        SoundFormat::new(SampleKind::F32, 2, 48_000).expect("the format is valid"),
    );
    let ring = RingBuffer::new(200_000);

    // Warm-up with splits of its own.
    let warm: Vec<u8> = [0.5f32; 64]
        .iter()
        .flat_map(|v| v.to_bits().to_le_bytes())
        .collect();
    converter.push_bytes(&warm[..5], |block| {
        ring.write(block);
    });
    converter.push_bytes(&warm[5..], |block| {
        ring.write(block);
    });
    ring.clear();

    // The same byte stream, cut at every offset that splits a sample:
    // 4-byte f32 samples, so cuts at 1, 2 and 3 bytes into a sample.
    let stream: Vec<u8> = (0..512u32)
        .flat_map(|i| ((i as f32) / 512.0 - 0.5).to_bits().to_le_bytes())
        .collect();
    let cuts = [1usize, 2, 3, 5, 6, 7, 9, 13, 17, 31, 62, 127];

    reset_allocations();
    let mut offset = 0;
    for &cut in &cuts {
        // Push a piece that ends mid-sample, then the rest of it.
        let piece = &stream[offset..(offset + cut).min(stream.len())];
        converter.push_bytes(piece, |block| {
            ring.write(block);
        });
        offset += cut;
        if offset >= stream.len() {
            break;
        }
        // Finish the sample the split left unfinished.
        let rest = &stream[offset..(offset + 3).min(stream.len())];
        converter.push_bytes(rest, |block| {
            ring.write(block);
        });
        offset += 3;
    }
    assert_eq!(
        allocations(),
        0,
        "push_bytes with split samples must allocate nothing"
    );
}

/// Filling device blocks out of the ring allocates nothing, for the
/// pass-through, the up-sample and the down-sample shapes alike.
#[test]
fn fill_from_the_ring_allocates_nothing() {
    let pass_through = FromPlayer::new(2, 48_000).expect("the format is valid");
    let up_sample = FromPlayer::new(2, 44_100).expect("the format is valid");
    let down_sample = FromPlayer::new(1, 96_000).expect("the format is valid");
    let ring = RingBuffer::new(200_000);
    let warm: Vec<i16> = (0..4_096).map(|i| if i % 2 == 0 { 1_000 } else { -2_000 }).collect();
    ring.write(&warm);

    let mut players = [pass_through, up_sample, down_sample];
    let mut out_i16 = vec![0i16; 4_096];
    let mut out_f32 = vec![0f32; 4_096];

    // Warm-up, unmeasured.
    players[0].fill(&mut out_i16[..256], |block| {
        ring.read(block);
    });
    players[1].fill(&mut out_f32[..300], |block| {
        ring.read(block);
    });
    players[2].fill(&mut out_i16[..600], |block| {
        ring.read(block);
    });

    let lengths = [1usize, 2, 3, 7, 16, 63, 256, 511, 512, 513, 1_024, 4_096];
    reset_allocations();
    for &len in &lengths {
        // Stereo i16 at 48 kHz: the pass-through fills from the ring.
        players[0].fill(&mut out_i16[..len], |block| {
            ring.read(block);
        });
        // Stereo f32 at 44.1 kHz: up-sample from the ring's i16.
        players[1].fill(&mut out_f32[..len], |block| {
            ring.read(block);
        });
        // Mono i16 at 96 kHz: down-sample to one channel.
        players[2].fill(&mut out_i16[..len], |block| {
            ring.read(block);
        });
    }
    assert_eq!(
        allocations(),
        0,
        "FromPlayer::fill out of the ring must allocate nothing"
    );
}

/// Task D1 (row W3): the feed's `write` allocates nothing — the source's
/// thread converts there, and after the converter is made in `start`
/// neither a whole push nor one that ends in the middle of a sample
/// allocates.
#[test]
fn sound_feed_write_allocates_nothing() {
    let feed = SoundFeed::new();
    feed.start(
        SoundFormat::new(SampleKind::I16, 2, 48_000).expect("the format is valid"),
    );

    // Warm-up, unmeasured: the first pushes walk the converter's paths.
    let warm = vec![0u8; 512];
    feed.write(&warm);
    feed.write(&warm[..3]); // ends in the middle of a sample
    feed.write(&warm[3..]);
    feed.ring_buffer().clear();

    // Blocks of many lengths, including ones that end mid-frame.
    let stream: Vec<u8> = (0..4_096i32)
        .flat_map(|i| ((i * 37 + 11) as i16).to_le_bytes())
        .collect();
    let lengths = [1usize, 2, 3, 7, 16, 63, 256, 511, 512, 513, 1_024, 4_096];

    reset_allocations();
    let mut offset = 0;
    for &len in &lengths {
        feed.write(&stream[offset..(offset + len).min(stream.len())]);
        offset += len;
        if offset >= stream.len() {
            break;
        }
    }
    assert_eq!(
        allocations(),
        0,
        "SoundFeed::write must allocate nothing, got {}",
        allocations()
    );
}

/// Clearing the ring — the source switch — allocates nothing.
#[test]
fn clearing_the_ring_allocates_nothing() {
    let ring = RingBuffer::new(1_024);
    ring.write(&[3i16; 512]);
    ring.clear();

    reset_allocations();
    for _ in 0..64 {
        ring.clear();
    }
    assert_eq!(
        allocations(),
        0,
        "RingBuffer::clear must allocate nothing, got {}",
        allocations()
    );
}