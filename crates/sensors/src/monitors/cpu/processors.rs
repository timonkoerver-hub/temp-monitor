//! Which cores Windows knows, and how to run code on each of them.

use windows::Win32::System::SystemInformation::{
    GROUP_AFFINITY, GetLogicalProcessorInformationEx, PROCESSOR_RELATIONSHIP, RelationProcessorCore,
};
use windows::Win32::System::Threading::{
    GetCurrentThread, GetThreadGroupAffinity, GetThreadPriority, SetThreadGroupAffinity,
    SetThreadPriority, THREAD_PRIORITY, THREAD_PRIORITY_TIME_CRITICAL,
};

/// One physical core. All of its logical processors are in the same processor group.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Core {
    pub group: u16,
    /// Logical processors within the group.
    pub mask: usize,
}

impl Core {
    /// Numbers of the logical processors within the group.
    pub fn processors(self) -> impl Iterator<Item = u32> {
        (0..usize::BITS).filter(move |index| self.mask >> index & 1 == 1)
    }
}

/// All active cores in the order of Windows. This is also the order of the PM table: the power
/// values per core from Afterburner, which reads them per logical processor, confirm it.
pub fn cores() -> Vec<Core> {
    let mut bytes = 0u32;
    let mut buffer = Vec::<u64>::new();
    unsafe {
        // The first call fails on purpose and returns the required size.
        let _ = GetLogicalProcessorInformationEx(RelationProcessorCore, None, &mut bytes);
        buffer.resize((bytes as usize).div_ceil(8), 0);
        let target = buffer.as_mut_ptr().cast();
        if GetLogicalProcessorInformationEx(RelationProcessorCore, Some(target), &mut bytes)
            .is_err()
        {
            return Vec::new();
        }
    }
    parse(&buffer, bytes as usize)
}

/// Entries have a variable size: relationship (u32), size (u32), `PROCESSOR_RELATIONSHIP`.
fn parse(buffer: &[u64], bytes: usize) -> Vec<Core> {
    const HEADER: usize = 8;
    let end = bytes.min(size_of_val(buffer));
    let start = buffer.as_ptr().cast::<u8>();
    let mut cores = Vec::new();
    let mut offset = 0;
    while offset + HEADER + size_of::<PROCESSOR_RELATIONSHIP>() <= end {
        let (size, core) = unsafe {
            (
                start.add(offset + 4).cast::<u32>().read_unaligned() as usize,
                start.add(offset + HEADER).cast::<PROCESSOR_RELATIONSHIP>().read_unaligned(),
            )
        };
        if size == 0 {
            break;
        }
        cores.push(Core { group: core.GroupMask[0].Group, mask: core.GroupMask[0].Mask });
        offset += size;
    }
    cores
}

/// The logical processor that [`visit`] currently runs on.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Stop {
    /// Index into the list of cores.
    pub core: usize,
    pub first_of_core: bool,
    /// Counts the logical processors of all cores.
    pub processor: usize,
}

/// Runs `action` on every logical processor of `cores`, one after the other. Needed for model
/// specific registers: an instruction can only read those of the processor that executes it.
///
/// Leaves out processors that Windows does not let this thread use.
pub fn visit(cores: &[Core], mut action: impl FnMut(Stop)) {
    let Some(_restore) = Traveller::start() else { return };
    let mut processor = 0;
    for (index, core) in cores.iter().enumerate() {
        for (position, number) in core.processors().enumerate() {
            let target = GROUP_AFFINITY { Mask: 1 << number, Group: core.group, Reserved: [0; 3] };
            // Windows moves the thread before the call returns.
            if unsafe { SetThreadGroupAffinity(GetCurrentThread(), &target, None) }.as_bool() {
                action(Stop { core: index, first_of_core: position == 0, processor });
            }
            processor += 1;
        }
    }
}

/// Puts the thread back to its former processors and priority when dropped.
struct Traveller {
    affinity: GROUP_AFFINITY,
    priority: i32,
}

impl Traveller {
    fn start() -> Option<Self> {
        let mut affinity = GROUP_AFFINITY::default();
        unsafe {
            GetThreadGroupAffinity(GetCurrentThread(), &mut affinity).ok().ok()?;
            let priority = GetThreadPriority(GetCurrentThread());
            // Otherwise the thread would wait on every busy core until the program there has
            // used up its time slice. It needs only microseconds per core itself.
            let _ = SetThreadPriority(GetCurrentThread(), THREAD_PRIORITY_TIME_CRITICAL);
            Some(Self { affinity, priority })
        }
    }
}

impl Drop for Traveller {
    fn drop(&mut self) {
        unsafe {
            let _ = SetThreadGroupAffinity(GetCurrentThread(), &self.affinity, None);
            let _ = SetThreadPriority(GetCurrentThread(), THREAD_PRIORITY(self.priority));
        }
    }
}

#[cfg(test)]
mod tests {
    use std::time::{Duration, Instant};

    use windows::Win32::System::Threading::GetCurrentProcessorNumber;

    use super::*;

    #[test]
    fn parses_cores_of_several_groups() {
        const SIZE: usize = 8 + size_of::<PROCESSOR_RELATIONSHIP>();
        let expected = [
            Core { group: 0, mask: 0b11 },
            Core { group: 0, mask: 0b100 },
            Core { group: 1, mask: 1 << 63 },
        ];
        let mut buffer = vec![0u64; SIZE * expected.len() / 8];
        for (index, core) in expected.iter().enumerate() {
            let affinity = GROUP_AFFINITY { Mask: core.mask, Group: core.group, Reserved: [0; 3] };
            let entry = PROCESSOR_RELATIONSHIP {
                GroupCount: 1,
                GroupMask: [affinity],
                ..Default::default()
            };
            unsafe {
                let start = buffer.as_mut_ptr().cast::<u8>().add(index * SIZE);
                start.add(4).cast::<u32>().write_unaligned(SIZE as u32);
                start.add(8).cast::<PROCESSOR_RELATIONSHIP>().write_unaligned(entry);
            }
        }
        assert_eq!(parse(&buffer, buffer.len() * 8), expected);
        // An entry that is cut off does not count.
        assert_eq!(parse(&buffer, buffer.len() * 8 - 1), expected[..2]);
        assert_eq!(parse(&[], 0), []);
        assert_eq!(expected[0].processors().collect::<Vec<_>>(), [0, 1]);
        assert_eq!(expected[2].processors().collect::<Vec<_>>(), [63]);
    }

    #[test]
    fn visit_runs_on_each_processor_and_returns() {
        let state = || unsafe {
            let mut affinity = GROUP_AFFINITY::default();
            assert!(GetThreadGroupAffinity(GetCurrentThread(), &mut affinity).as_bool());
            (affinity, GetThreadPriority(GetCurrentThread()))
        };
        let before = state();
        let cores = cores();
        let mut stops = Vec::new();
        visit(&cores, |stop| stops.push((stop, unsafe { GetCurrentProcessorNumber() })));
        assert_eq!(state(), before);

        let expected: Vec<(Stop, u32)> = cores
            .iter()
            .enumerate()
            .flat_map(|(core, c)| c.processors().enumerate().map(move |(i, n)| (core, i == 0, n)))
            .enumerate()
            .map(|(processor, (core, first_of_core, number))| {
                (Stop { core, first_of_core, processor }, number)
            })
            .collect();
        assert!(!expected.is_empty());
        assert_eq!(stops, expected);
    }

    /// Cost of the way through all processors alone, without any register.
    #[test]
    #[ignore = "needs hardware"]
    fn duration_of_visit() {
        let cores = cores();
        let mut durations = Vec::new();
        for _ in 0..20 {
            std::thread::sleep(Duration::from_millis(500));
            let started = Instant::now();
            visit(&cores, |_| ());
            durations.push(started.elapsed());
        }
        durations.sort_unstable();
        println!("{} cores, visit sorted {durations:?}", cores.len());
    }
}
