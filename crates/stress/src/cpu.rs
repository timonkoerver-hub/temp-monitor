//! Arithmetic load on every logical processor.
//!
//! Every thread repeats the same round from the same start values, so every round on every
//! core must give the same checksum. The kernel keeps both multiply-add units, the vector
//! adders and the L1 cache busy at the same time.

use std::arch::x86_64::*;
use std::thread;

use windows::Win32::Foundation::ERROR_INSUFFICIENT_BUFFER;
use windows::Win32::System::SystemInformation::{
    GROUP_AFFINITY, GetLogicalProcessorInformationEx, RelationProcessorCore,
    SYSTEM_LOGICAL_PROCESSOR_INFORMATION_EX,
};
use windows::Win32::System::Threading::{GetCurrentThread, SetThreadGroupAffinity};

use crate::event::{Fault, Reason, Start};
use crate::mix;
use crate::run::Report;

pub(crate) fn run(report: &Report) -> Result<(), Reason> {
    // The process may be limited to some processors.
    let processors: Vec<Processor> = thread::scope(|scope| {
        scope.spawn(|| processors().into_iter().filter(pin).collect()).join()
    })
    .map_err(|_| Reason::Unsupported)?;
    if processors.is_empty() {
        return Err(Reason::Unsupported);
    }
    report.started(Start::Cpu { threads: processors.len() as u32 });

    let kernel = Kernel::detect();
    let first = on_each(&processors, |_| kernel.round(&mut State::new()));
    // A faulty core must not define what is right.
    let Some(reference) = most_frequent(&first) else { return Err(Reason::Unsupported) };
    for (processor, _) in processors.iter().zip(&first).filter(|(_, sum)| **sum != reference) {
        report.error(processor.fault());
    }
    on_each(&processors, |processor| {
        let mut state = State::new();
        check_rounds(report, processor, reference, || kernel.round(&mut state));
    });
    Ok(())
}

fn check_rounds(
    report: &Report,
    processor: &Processor,
    reference: u64,
    mut round: impl FnMut() -> u64,
) {
    while !report.stopped() {
        if round() != reference {
            report.error(processor.fault());
        }
        report.add(1);
    }
}

fn most_frequent(sums: &[u64]) -> Option<u64> {
    let count = |sum: u64| sums.iter().filter(|other| **other == sum).count();
    sums.iter().copied().max_by_key(|sum| count(*sum))
}

/// Runs `work` on all processors at the same time and collects the results.
fn on_each<T: Send>(processors: &[Processor], work: impl Fn(&Processor) -> T + Sync) -> Vec<T> {
    thread::scope(|scope| {
        let work = &work;
        let threads: Vec<_> = processors
            .iter()
            .map(|processor| {
                scope.spawn(move || {
                    pin(processor);
                    work(processor)
                })
            })
            .collect();
        threads.into_iter().map(|thread| thread.join().expect("does not panic")).collect()
    })
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct Processor {
    /// Counts from 0 through all groups, like the Task Manager.
    number: u32,
    core: u32,
    group: u16,
    bit: u32,
}

impl Processor {
    fn fault(&self) -> Fault {
        Fault::Cpu { processor: self.number, core: self.core }
    }
}

/// Windows splits more than 64 logical processors into groups. A thread belongs to one group,
/// so the group has to be part of the affinity.
fn pin(processor: &Processor) -> bool {
    let affinity = GROUP_AFFINITY {
        Mask: 1 << processor.bit,
        Group: processor.group,
        ..GROUP_AFFINITY::default()
    };
    unsafe { SetThreadGroupAffinity(GetCurrentThread(), &affinity, None) }.as_bool()
}

fn processors() -> Vec<Processor> {
    let mut size = 0;
    let query = |buffer, size: &mut u32| unsafe {
        GetLogicalProcessorInformationEx(RelationProcessorCore, buffer, size)
    };
    match query(None, &mut size) {
        Err(error) if error.code() == ERROR_INSUFFICIENT_BUFFER.to_hresult() => {}
        _ => return Vec::new(),
    }
    // Whole `u64`, so that the entries are aligned.
    let mut buffer = vec![0u64; (size as usize).div_ceil(8)];
    let start = buffer.as_mut_ptr().cast::<SYSTEM_LOGICAL_PROCESSOR_INFORMATION_EX>();
    if query(Some(start), &mut size).is_err() {
        return Vec::new();
    }
    let mut cores = Vec::new();
    let mut offset = 0;
    while offset < size as usize {
        // The entries have different lengths. A core has one group mask.
        let entry = unsafe { &*start.byte_add(offset) };
        cores.push(unsafe { entry.Anonymous.Processor.GroupMask[0] });
        offset += entry.Size as usize;
    }
    number(&cores)
}

fn number(cores: &[GROUP_AFFINITY]) -> Vec<Processor> {
    let mut processors: Vec<Processor> =
        cores
            .iter()
            .enumerate()
            .flat_map(|(core, affinity)| {
                (0..usize::BITS).filter(|bit| affinity.Mask >> bit & 1 != 0).map(move |bit| {
                    Processor { number: 0, core: core as u32, group: affinity.Group, bit }
                })
            })
            .collect();
    processors.sort_by_key(|processor| (processor.group, processor.bit));
    for (number, processor) in processors.iter_mut().enumerate() {
        processor.number = number as u32;
    }
    processors
}

/// 12 KiB: two threads of one core fit into 32 KiB of L1 cache together.
const CHUNK: usize = 1536;
/// 96 KiB: the chunks take turns in L1 and stay in L2.
const CHUNKS: usize = 8;
/// About 5 ms per round on a current processor.
const PASSES: usize = if cfg!(debug_assertions) { 40 } else { 4000 };

#[repr(C, align(64))]
struct Chunk([f64; CHUNK]);

struct State(Vec<Chunk>);

impl State {
    fn new() -> Self {
        Self((0..CHUNKS).map(|_| Chunk([0.0; CHUNK])).collect())
    }

    /// Different values from 1 to 2 with all mantissa bits in use.
    fn seed(&mut self) {
        const ONE: u64 = 0x3FF0_0000_0000_0000;
        let values = self.0.iter_mut().flat_map(|chunk| &mut chunk.0);
        for (index, value) in values.enumerate() {
            *value = f64::from_bits(ONE | mix(index as u64) >> 12);
        }
    }
}

type Advance = unsafe fn(&mut Chunk, usize, &mut [u64; 4]);

struct Kernel {
    advance: Advance,
}

impl Kernel {
    fn detect() -> Self {
        let fast = is_x86_feature_detected!("avx2") && is_x86_feature_detected!("fma");
        Self { advance: if fast { advance_avx2 } else { advance_sse2 } }
    }

    fn round(&self, state: &mut State) -> u64 {
        state.seed();
        self.advance(state, PASSES)
    }

    /// Checksum over every value that was calculated on the way and over the final state.
    fn advance(&self, state: &mut State, passes: usize) -> u64 {
        state.0.iter_mut().fold(0, |sum, chunk| {
            let mut sums = [0; 4];
            // Safe because `detect` has checked the instruction set.
            unsafe { (self.advance)(chunk, passes, &mut sums) };
            let stored = chunk.0.iter().map(|value| value.to_bits());
            sums.into_iter().chain(stored).fold(sum, |sum, value| mix(sum ^ value))
        })
    }
}

const FORTH: f64 = 1.082_392_200_292_394;
const BACK: f64 = 0.765_366_864_730_179_6;

/// The step `x += FORTH * y; y -= BACK * x` moves each pair on a closed curve. The values
/// neither grow nor shrink, so an error is not damped away. Rounding can still hide the lowest
/// bits. Every value therefore also goes into an integer sum before it is used, which loads the
/// vector adders. Results that were stored are added after the next load, so the way through
/// the cache is part of the test.
///
/// Twelve registers of state, two constants and two sums use all 16 registers. Two steps per
/// load and store make 24 multiply-adds, 24 additions, 12 loads and 12 stores, which is what
/// a Zen core can start in 12 cycles.
macro_rules! kernel {
    (
        $name:ident, $features:literal, $lanes:literal,
        $load:ident, $store:ident, $set:ident, $zero:ident, $add:ident, $bits:ident, $store_sum:expr,
        $forth:expr, $back:expr
    ) => {
        #[target_feature(enable = $features)]
        fn $name(chunk: &mut Chunk, passes: usize, sums: &mut [u64; 4]) {
            const PAIRS: usize = 6;
            const STEPS: usize = 2;
            let forth = $set(FORTH);
            let back = $set(BACK);
            let mut sum = [$zero(); 2];
            for _ in 0..passes {
                let (groups, _) = chunk.0.as_chunks_mut::<{ 2 * PAIRS * $lanes }>();
                for group in groups {
                    let start = group.as_mut_ptr();
                    // `Chunk` is aligned to 64 bytes and a group has 12 full registers.
                    let mut x: [_; PAIRS] =
                        std::array::from_fn(|i| unsafe { $load(start.add(i * $lanes)) });
                    let mut y: [_; PAIRS] =
                        std::array::from_fn(|i| unsafe { $load(start.add((PAIRS + i) * $lanes)) });
                    for _ in 0..STEPS {
                        for i in 0..PAIRS {
                            sum[0] = $add(sum[0], $bits(x[i]));
                            x[i] = $forth(x[i], y[i], forth);
                        }
                        for i in 0..PAIRS {
                            sum[1] = $add(sum[1], $bits(y[i]));
                            y[i] = $back(y[i], x[i], back);
                        }
                    }
                    for i in 0..PAIRS {
                        unsafe {
                            $store(start.add(i * $lanes), x[i]);
                            $store(start.add((PAIRS + i) * $lanes), y[i]);
                        }
                    }
                }
            }
            // Rotated, so that both sums stay apart.
            for (index, part) in sum.into_iter().enumerate() {
                let mut lanes = [0u64; $lanes];
                unsafe { $store_sum(lanes.as_mut_ptr().cast(), part) };
                for (sum, lane) in sums.iter_mut().zip(lanes) {
                    *sum = sum.wrapping_add(lane.rotate_left(index as u32 * 32));
                }
            }
        }
    };
}

kernel!(
    advance_avx2,
    "avx2,fma",
    4,
    _mm256_load_pd,
    _mm256_store_pd,
    _mm256_set1_pd,
    _mm256_setzero_si256,
    _mm256_add_epi64,
    _mm256_castpd_si256,
    _mm256_storeu_si256,
    |x, y, factor| _mm256_fmadd_pd(y, factor, x),
    |y, x, factor| _mm256_fnmadd_pd(x, factor, y)
);

kernel!(
    advance_sse2,
    "sse2",
    2,
    _mm_load_pd,
    _mm_store_pd,
    _mm_set1_pd,
    _mm_setzero_si128,
    _mm_add_epi64,
    _mm_castpd_si128,
    _mm_storeu_si128,
    |x, y, factor| _mm_add_pd(x, _mm_mul_pd(y, factor)),
    |y, x, factor| _mm_sub_pd(y, _mm_mul_pd(x, factor))
);

#[cfg(test)]
mod tests {
    use super::*;
    use crate::event::{Event, Part};
    use std::time::{Duration, Instant};

    const PROCESSOR: Processor = Processor { number: 5, core: 2, group: 0, bit: 5 };

    fn kernels() -> Vec<Kernel> {
        vec![Kernel::detect(), Kernel { advance: advance_sse2 }]
    }

    #[test]
    fn rounds_repeat_exactly() {
        for kernel in kernels() {
            let mut state = State::new();
            let first = kernel.round(&mut state);
            assert_eq!(kernel.round(&mut state), first);
            assert_eq!(kernel.round(&mut State::new()), first);
        }
    }

    /// The lowest bit of a single value changes in the middle of a round.
    #[test]
    fn one_wrong_bit_changes_the_checksum() {
        const HALF: usize = 20;
        for kernel in kernels() {
            let run = |corrupt: &dyn Fn(&mut State)| {
                let mut state = State::new();
                state.seed();
                let sum = kernel.advance(&mut state, HALF);
                corrupt(&mut state);
                (sum, kernel.advance(&mut state, HALF))
            };
            let flip = |value: &mut f64| *value = f64::from_bits(value.to_bits() ^ 1);
            let right = run(&|_| {});
            assert_eq!(run(&|_| {}), right);
            for (chunk, index) in [(0, 0), (3, 700), (CHUNKS - 1, CHUNK - 1)] {
                assert_ne!(run(&|state| flip(&mut state.0[chunk].0[index])), right);
            }
        }
    }

    /// Without bounds the values would end as infinity, where every result looks the same.
    #[test]
    fn values_stay_in_range() {
        for kernel in kernels() {
            let mut state = State::new();
            state.seed();
            kernel.advance(&mut state, 5000);
            let values = || state.0.iter().flat_map(|chunk| chunk.0);
            assert!(values().all(|value| value.abs() < 10.0));
            let large = values().filter(|value| value.abs() > 0.1).count();
            assert!(large > CHUNK * CHUNKS / 2, "{large}");
        }
    }

    #[test]
    fn a_wrong_round_is_reported_with_the_core() {
        let (report, output) = Report::for_test(Part::Cpu, Duration::from_secs(60));
        let mut sums = [7, 8, 7].into_iter();
        check_rounds(&report, &PROCESSOR, 7, || {
            let sum = sums.next().unwrap();
            if sums.len() == 0 {
                report.stop();
            }
            sum
        });
        assert_eq!(output.events(), [Event::Error(Fault::Cpu { processor: 5, core: 2 })]);
        assert_eq!(report.counts(), (3, 1));
    }

    #[test]
    fn the_majority_is_the_reference() {
        assert_eq!(most_frequent(&[9, 4, 4, 5]), Some(4));
        assert_eq!(most_frequent(&[]), None);
    }

    #[test]
    fn numbers_run_through_all_groups() {
        let core =
            |group, mask| GROUP_AFFINITY { Mask: mask, Group: group, ..GROUP_AFFINITY::default() };
        // Two cores with two threads, one without, one in the second group.
        let processors = number(&[core(0, 0b11), core(1, 0b1), core(0, 0b1100), core(0, 0b10000)]);
        let found: Vec<_> = processors.iter().map(|p| (p.number, p.core, p.group, p.bit)).collect();
        let expected =
            [(0, 0, 0, 0), (1, 0, 0, 1), (2, 2, 0, 2), (3, 2, 0, 3), (4, 3, 0, 4), (5, 1, 1, 0)];
        assert_eq!(found, expected);
    }

    #[test]
    fn finds_every_processor_of_this_pc() {
        let count = thread::available_parallelism().unwrap().get();
        assert!(processors().len() >= count);
    }

    /// Prints the speed of one core. Four values per clock and unit are the limit with AVX2.
    #[test]
    #[ignore = "measures, needs a release build"]
    fn measures_the_kernels() {
        for kernel in kernels() {
            let mut state = State::new();
            kernel.round(&mut state);
            let start = Instant::now();
            let mut rounds = 0;
            while start.elapsed() < Duration::from_millis(500) {
                kernel.round(&mut state);
                rounds += 1;
            }
            let time = start.elapsed().as_secs_f64();
            // Two steps update every value once each, a multiply-add is two operations.
            let operations = rounds as f64 * (CHUNK * CHUNKS * PASSES * 2 * 2) as f64;
            let round = time * 1e3 / f64::from(rounds);
            println!("{round:.2} ms per round, {:.1} GFLOP/s", operations / time / 1e9);
        }
    }
}
