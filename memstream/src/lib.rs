//! Seekable frame-by-frame memory recording.
//!
//! - [`rawcap`]: simple capture format (each frame zstd'd independently) used as the
//!   source-of-truth when optimizing the delta format.
//! - [`Recorder`] / [`Reader`]: the paged XOR-delta stream (see [`format`]).
//! - [`synth`]: deterministic fake gameplay, for tests and benchmarks without a capture.

pub mod deferred;
pub mod format;
mod par;
pub mod rawcap;
pub mod reader;
pub mod recorder;
pub mod synth;
mod varint;

pub use deferred::DeferredRecorder;
pub use format::Config;
pub use reader::Reader;
pub use recorder::Recorder;

/// Frame was read while the emulator was running and may contain torn pages.
pub const FLAG_TORN: u8 = 1;
