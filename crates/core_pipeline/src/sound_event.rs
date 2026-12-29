//! The sound events a remote source sends to a sound sink, shared by the
//! SPICE and RDP source drivers (plan T11 task A1; first made for T10).
//!
//! Plain code: no GObject, no unsafe, no threads, and nothing behind the
//! `audio` feature — the types are two small enums and one closure type.
//! A source translates whatever its protocol says (a SPICE playback
//! channel's signals, an RDP server's audio PDUs) into [`SoundEvent`]s
//! and hands them to the sink; the sink (for example the app's sound
//! player) consumes them.

/// One thing a source said about its sound, for the sink.
pub enum SoundEvent<'a> {
    /// 16-bit little-endian sound starts, or changes its format.
    Start { channels: u32, rate: u32 },
    /// Bytes of the running format, always whole frames.
    Data(&'a [u8]),
    /// Sound stopped.
    Stop,
}

/// Where [`SoundEvent`]s go. `Send` so the source's thread can hold one.
pub type SoundSink = Box<dyn FnMut(SoundEvent<'_>) + Send>;
