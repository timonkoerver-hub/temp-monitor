//! Processor load from the idle time that Windows keeps per logical processor.

use std::arch::x86_64::_rdtsc;

use windows::core::BOOL;

use super::processors::Core;

/// Idle cycles of every logical processor since the start of Windows, by processor group.
#[derive(Default)]
pub struct IdleCycles(Vec<Group>);

#[derive(Default)]
struct Group {
    /// Time stamp counter that the idle cycles are measured with.
    now: u64,
    idle: Vec<u64>,
}

// Declared here because the `windows` crate puts it behind a further feature.
#[link(name = "kernel32", kind = "raw-dylib")]
unsafe extern "system" {
    fn QueryIdleProcessorCycleTimeEx(group: u16, length: *mut u32, cycles: *mut u64) -> BOOL;
}

impl IdleCycles {
    /// Reads all groups that `cores` belong to.
    pub fn read(cores: &[Core]) -> Self {
        let groups = cores.iter().map(|core| core.group + 1).max().unwrap_or(0);
        Self((0..groups).map(Group::read).collect())
    }

    /// Busy share in percent of all logical processors of `cores` since `before`.
    pub fn load_since(&self, before: &Self, cores: &[Core]) -> Option<f32> {
        let (mut idle, mut count) = (0.0, 0.0);
        for core in cores {
            let after = self.0.get(usize::from(core.group))?;
            let before = before.0.get(usize::from(core.group))?;
            for processor in core.processors() {
                idle += after.idle_share_since(before, processor)?;
                count += 1.0;
            }
        }
        (count > 0.0).then(|| (100.0 * (1.0 - idle / count)).clamp(0.0, 100.0) as f32)
    }
}

impl Group {
    /// Empty on failure. The time counters of `NtQuerySystemInformation` and `GetSystemTimes`
    /// are no alternative: with all processors busy these calls took up to 125 ms here.
    fn read(group: u16) -> Self {
        // A processor group has at most 64 logical processors.
        let mut idle = vec![0u64; 64];
        let mut length = size_of_val(idle.as_slice()) as u32;
        let ok = unsafe { QueryIdleProcessorCycleTimeEx(group, &mut length, idle.as_mut_ptr()) };
        let now = unsafe { _rdtsc() };
        idle.truncate(if ok.as_bool() { length as usize / size_of::<u64>() } else { 0 });
        Self { now, idle }
    }

    fn idle_share_since(&self, before: &Self, processor: u32) -> Option<f64> {
        let elapsed = self.now.checked_sub(before.now).filter(|cycles| *cycles > 0)?;
        let index = processor as usize;
        let idle = self.idle.get(index)?.checked_sub(*before.idle.get(index)?)?;
        Some(idle as f64 / elapsed as f64)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn cycles(groups: &[(u64, &[u64])]) -> IdleCycles {
        IdleCycles(
            groups.iter().map(|(now, idle)| Group { now: *now, idle: idle.to_vec() }).collect(),
        )
    }

    #[test]
    fn load_uses_only_the_processors_of_the_cores() {
        let core = |mask| [Core { group: 0, mask }];
        let before = cycles(&[(1000, &[50, 50, 50])]);
        // 25 %, 75 % and 100 % busy.
        let after = cycles(&[(1100, &[125, 75, 50])]);
        assert_eq!(after.load_since(&before, &core(0b011)), Some(50.0));
        assert_eq!(after.load_since(&before, &core(0b100)), Some(100.0));
        assert_eq!(after.load_since(&before, &core(0b1000)), None);
        assert_eq!(after.load_since(&before, &[]), None);
        assert_eq!(before.load_since(&before, &core(0b111)), None);
        assert_eq!(after.load_since(&cycles(&[(1000, &[50, 50])]), &core(0b111)), None);
        assert_eq!(after.load_since(&IdleCycles::default(), &core(0b1)), None);
    }

    /// Two groups are read one after the other, each with its own time stamp.
    #[test]
    fn load_covers_several_processor_groups() {
        let cores = [Core { group: 0, mask: 0b11 }, Core { group: 1, mask: 0b1 }];
        let before = cycles(&[(1000, &[0, 0]), (2000, &[0])]);
        let after = cycles(&[(1100, &[100, 50]), (2200, &[50])]);
        assert_eq!(after.load_since(&before, &cores[..1]), Some(25.0));
        assert_eq!(after.load_since(&before, &cores[1..]), Some(75.0));
        let all = after.load_since(&before, &cores).unwrap();
        assert!((all - 125.0 / 3.0).abs() < 0.001, "{all}");
    }
}
