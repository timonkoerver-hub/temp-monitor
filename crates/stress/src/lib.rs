//! Load with verified results for CPU, graphics card, RAM and SSD.
//!
//! The app does not load the PC itself. It starts `temp-monitor-stress.exe`, reads one
//! [`Event`] per line from its standard output and ends it with the line [`STOP`]. A crash
//! caused by unstable hardware then ends only the child, never the monitor.

mod cpu;
mod event;
mod gpu;
mod plan;
mod ram;
mod run;
mod ssd;

pub use event::{Event, Fault, ParseError, Part, Reason, Start};
pub use plan::{ArgumentError, Plan};
pub use run::{Limits, Outcome, STOP, run};

/// Finalizer of SplitMix64: a bijection that spreads every input bit over the whole word, so
/// that content can be recomputed from its position alone.
fn mix(value: u64) -> u64 {
    let value = value.wrapping_add(0x9E37_79B9_7F4A_7C15);
    let value = (value ^ (value >> 30)).wrapping_mul(0xBF58_476D_1CE4_E5B9);
    let value = (value ^ (value >> 27)).wrapping_mul(0x94D0_49BB_1331_11EB);
    value ^ (value >> 31)
}
