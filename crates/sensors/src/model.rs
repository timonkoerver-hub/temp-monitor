//! Shared vocabulary between monitors, sampler and UI.

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Unit {
    Celsius,
    Watt,
    Volt,
    Ampere,
    Megahertz,
    Percent,
    Rpm,
    Megabyte,
    Gigabyte,
    Terabyte,
    MegabytePerSecond,
    Hours,
    FramesPerSecond,
    Milliseconds,
    Count,
    /// 0 = off, 1 = on, for example "power limit active".
    Flag,
}

/// Describes one value. Fixed for the lifetime of a monitor.
///
/// Ids are stable, lowercase and dot separated (`cpu.core.1.clock`). Settings and CSV files
/// refer to them. If a value has an upper limit that the hardware reports, the limit is its
/// own channel with the suffix `.limit` (`cpu.ppt` and `cpu.ppt.limit`).
#[derive(Debug, Clone, PartialEq)]
pub struct Channel {
    pub id: String,
    pub label: String,
    pub unit: Unit,
    /// Calculated from other values instead of measured. The UI must label it.
    pub estimated: bool,
}

impl Channel {
    pub fn measured(id: impl Into<String>, label: impl Into<String>, unit: Unit) -> Self {
        Self { id: id.into(), label: label.into(), unit, estimated: false }
    }

    pub fn estimated(id: impl Into<String>, label: impl Into<String>, unit: Unit) -> Self {
        Self { estimated: true, ..Self::measured(id, label, unit) }
    }
}

/// Values of the monitors that were read before in the same second.
#[derive(Debug, Clone, Copy)]
pub struct Earlier<'a> {
    pub(crate) channels: &'a [Channel],
    pub(crate) values: &'a [Option<f32>],
}

impl Earlier<'_> {
    pub fn get(&self, id: &str) -> Option<f32> {
        let index = self.channels.iter().position(|channel| channel.id == id)?;
        self.values[index]
    }
}

/// One hardware area. Construction never fails: a source that cannot be opened leaves its
/// channels at `None`, so the app also runs without administrator rights.
pub trait Monitor: Send {
    fn channels(&self) -> &[Channel];

    /// Fills `out`, which has one slot per channel in the same order and arrives as all `None`.
    /// `None` means "not available". Never substitute 0 or an old value.
    fn read(&mut self, earlier: Earlier<'_>, out: &mut [Option<f32>]);
}
