//! Writes patterns to the free memory and reads them back.
//!
//! The memory is never locked. If Windows or another program needs it, this part gives it back
//! instead of forcing the PC to swap.

use std::arch::x86_64::{_mm_sfence, _mm_stream_si64};
use std::hint::black_box;
use std::ptr::NonNull;
use std::sync::atomic::{AtomicUsize, Ordering::Relaxed};
use std::thread;
use std::time::Duration;

use windows::Win32::System::Memory::{
    MEM_COMMIT, MEM_RELEASE, MEM_RESERVE, PAGE_READWRITE, VirtualAlloc, VirtualFree,
};
use windows::Win32::System::SystemInformation::{GlobalMemoryStatusEx, MEMORYSTATUSEX};

use crate::event::{Fault, Reason, Start};
use crate::mix;
use crate::run::{Report, prefer_this_thread};

const GIB: u64 = 1 << 30;
/// Small enough that a thread notices the end of the run or a shortage in a few milliseconds.
const BLOCK_BYTES: usize = 32 << 20;
const BLOCK_WORDS: usize = BLOCK_BYTES / 8;
/// Less than this would only test the processor caches.
const MIN_BLOCKS: usize = 16;
/// More threads do not make the memory of a PC any busier.
const MAX_THREADS: usize = 8;

pub(crate) fn run(report: &Report) -> Result<(), Reason> {
    let spare = Memory::now().map_or(0, |memory| memory.spare());
    let count = (spare / BLOCK_BYTES as u64) as usize;
    let blocks: Vec<Block> = (0..count).map_while(Block::new).collect();
    if blocks.len() < MIN_BLOCKS {
        return Err(Reason::NotEnoughMemory);
    }
    report.started(Start::Ram { bytes: (blocks.len() * BLOCK_BYTES) as u64 });
    let threads = thread::available_parallelism().map_or(1, |count| count.get() / 2);
    test(report, blocks, threads.clamp(1, MAX_THREADS), Memory::now)
}

/// Tests until the end of the run. Fails if other programs need all of the memory.
fn test(
    report: &Report,
    mut blocks: Vec<Block>,
    threads: usize,
    memory: impl Fn() -> Option<Memory>,
) -> Result<(), Reason> {
    prefer_this_thread();
    // Blocks that the threads still have to give back.
    let wanted = AtomicUsize::new(0);
    let share = blocks.len().div_ceil(threads);
    thread::scope(|scope| {
        let mut workers = Vec::new();
        while !blocks.is_empty() {
            let own = blocks.split_off(blocks.len().saturating_sub(share));
            workers.push(scope.spawn(|| test_blocks(report, own, &wanted)));
        }
        while !workers.iter().all(|worker| worker.is_finished()) {
            if wanted.load(Relaxed) == 0
                && let Some(memory) = memory()
            {
                let missing = memory.missing().div_ceil(BLOCK_BYTES as u64);
                wanted.store(missing as usize, Relaxed);
            }
            thread::sleep(Duration::from_millis(100));
        }
    });
    if report.stopped() { Ok(()) } else { Err(Reason::NotEnoughMemory) }
}

/// Writes all blocks before it reads the first one again. The data then has to stay in the
/// memory for a while and cannot come from the cache.
fn test_blocks(report: &Report, mut blocks: Vec<Block>, wanted: &AtomicUsize) {
    for pass in 0.. {
        for pattern in Pattern::ALL {
            let expected = |block: &Block| {
                let first = block.first_word();
                move |word| pattern.word(first + word, pass)
            };
            let written = for_each(&mut blocks, report, wanted, |block| {
                let expected = expected(block);
                fill(block.words(), expected);
            });
            let verified = written
                && for_each(&mut blocks, report, wanted, |block| {
                    let expected = expected(block);
                    let first = block.first_word();
                    verify(block.words(), expected, |word| {
                        report.error(Fault::Ram { offset: (first + word) * 8 });
                    });
                    report.add(BLOCK_BYTES as u64);
                });
            if !verified {
                return;
            }
        }
    }
}

/// Gives back `wanted` blocks in between. Returns false if the thread has to end.
fn for_each(
    blocks: &mut Vec<Block>,
    report: &Report,
    wanted: &AtomicUsize,
    work: impl Fn(&mut Block),
) -> bool {
    for index in 0.. {
        while !blocks.is_empty()
            && wanted.try_update(Relaxed, Relaxed, |count| count.checked_sub(1)).is_ok()
        {
            blocks.pop();
        }
        if blocks.is_empty() || report.stopped() {
            return false;
        }
        let Some(block) = blocks.get_mut(index) else { break };
        work(block);
    }
    true
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Pattern {
    /// One set bit that moves on with every word and every pass. Finds connected data lines.
    WalkingOne,
    WalkingZero,
    /// Every word holds its own position. Finds address lines that lead to a wrong place.
    Address,
    AddressInverted,
    /// No regularity that a neighbouring cell could hide behind.
    Random,
    RandomInverted,
}

impl Pattern {
    const ALL: [Pattern; 6] = [
        Pattern::WalkingOne,
        Pattern::WalkingZero,
        Pattern::Address,
        Pattern::AddressInverted,
        Pattern::Random,
        Pattern::RandomInverted,
    ];

    #[inline(always)]
    fn word(self, position: u64, pass: u64) -> u64 {
        match self {
            Pattern::WalkingOne => 1 << (position.wrapping_add(pass) % 64),
            Pattern::WalkingZero => !(1 << (position.wrapping_add(pass) % 64)),
            Pattern::Address => position * 8,
            Pattern::AddressInverted => !(position * 8),
            Pattern::Random => mix(position ^ pass << 40),
            Pattern::RandomInverted => !mix(position ^ pass << 40),
        }
    }
}

/// Writes past the caches directly to the memory.
#[inline(always)]
fn fill(words: &mut [u64], expected: impl Fn(u64) -> u64) {
    for (index, word) in words.iter_mut().enumerate() {
        // Part of SSE2, which every 64 bit processor has.
        unsafe { _mm_stream_si64((word as *mut u64).cast(), expected(index as u64) as i64) };
    }
    unsafe { _mm_sfence() };
}

/// Calls `wrong` with the position of every word that differs.
#[inline(always)]
fn verify(words: &[u64], expected: impl Fn(u64) -> u64, wrong: impl Fn(u64)) {
    // The compiler must not conclude from `fill` what the memory contains.
    for (index, word) in black_box(words).iter().enumerate() {
        if *word != expected(index as u64) {
            wrong(index as u64);
        }
    }
}

/// Memory straight from Windows, which gets it back at once when the block is dropped.
struct Block {
    start: NonNull<u64>,
    number: usize,
}

// The block is the only owner of its memory.
unsafe impl Send for Block {}

impl Block {
    fn new(number: usize) -> Option<Self> {
        let start =
            unsafe { VirtualAlloc(None, BLOCK_BYTES, MEM_RESERVE | MEM_COMMIT, PAGE_READWRITE) };
        NonNull::new(start.cast()).map(|start| Self { start, number })
    }

    /// Position of the first word in the whole tested memory.
    fn first_word(&self) -> u64 {
        (self.number * BLOCK_WORDS) as u64
    }

    fn words(&mut self) -> &mut [u64] {
        // New pages contain zeros.
        unsafe { std::slice::from_raw_parts_mut(self.start.as_ptr(), BLOCK_WORDS) }
    }
}

impl Drop for Block {
    fn drop(&mut self) {
        unsafe {
            let _ = VirtualFree(self.start.as_ptr().cast(), 0, MEM_RELEASE);
        }
    }
}

#[derive(Debug, Clone, Copy)]
struct Memory {
    total: u64,
    /// What a program can still get without swapping: free physical memory, or less if the
    /// promises to all programs together have nearly reached the limit of Windows.
    available: u64,
}

impl Memory {
    fn now() -> Option<Self> {
        let mut status = MEMORYSTATUSEX {
            dwLength: size_of::<MEMORYSTATUSEX>() as u32,
            ..MEMORYSTATUSEX::default()
        };
        unsafe { GlobalMemoryStatusEx(&mut status) }.ok()?;
        Some(Self {
            total: status.ullTotalPhys,
            available: status.ullAvailPhys.min(status.ullAvailPageFile),
        })
    }

    /// Stays free for Windows and all other programs.
    fn reserve(&self) -> u64 {
        (self.total * 15 / 100).max(2 * GIB)
    }

    fn spare(&self) -> u64 {
        self.available.saturating_sub(self.reserve())
    }

    fn missing(&self) -> u64 {
        self.reserve().saturating_sub(self.available)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::event::{Event, Part};
    use std::sync::Mutex;

    const PLENTY: Memory = Memory { total: 32 * GIB, available: 16 * GIB };

    fn blocks(count: usize) -> Vec<Block> {
        (0..count).map_while(Block::new).collect()
    }

    #[test]
    fn every_pattern_finds_exactly_the_changed_words() {
        let mut words = vec![0u64; 4096];
        for pattern in Pattern::ALL {
            let expected = |word: u64| pattern.word(word + 77, 3);
            let wrong = |words: &[u64]| {
                let found = Mutex::new(Vec::new());
                verify(words, expected, |word| found.lock().unwrap().push(word));
                found.into_inner().unwrap()
            };
            fill(&mut words, expected);
            assert_eq!(wrong(&words), [], "{pattern:?}");
            words[0] ^= 1;
            words[1234] ^= 1 << 63;
            words[4095] = 0x5A;
            assert_eq!(wrong(&words), [0, 1234, 4095], "{pattern:?}");
        }
    }

    /// A cell that always keeps the same value is right in one pattern and wrong in the other.
    #[test]
    fn patterns_change_every_bit() {
        for [pattern, inverted] in [
            [Pattern::WalkingOne, Pattern::WalkingZero],
            [Pattern::Address, Pattern::AddressInverted],
            [Pattern::Random, Pattern::RandomInverted],
        ] {
            for position in [0, 1, 63, 64, 1 << 32] {
                assert_eq!(pattern.word(position, 5) ^ inverted.word(position, 5), u64::MAX);
            }
        }
        let ones = (0..64).fold(0, |all, word| all | Pattern::WalkingOne.word(word, 9));
        assert_eq!(ones, u64::MAX);
        assert_ne!(Pattern::Random.word(5, 0), Pattern::Random.word(5, 1));
    }

    #[test]
    fn keeps_a_reserve() {
        let memory = |total, available| Memory { total: total * GIB, available: available * GIB };
        assert_eq!(memory(8, 5).spare(), 3 * GIB);
        assert_eq!(memory(8, 1).spare(), 0);
        assert_eq!(memory(8, 1).missing(), GIB);
        assert_eq!(memory(100, 20).spare(), 5 * GIB);
        assert_eq!(memory(100, 20).missing(), 0);
        assert!(Memory::now().is_some_and(|now| now.available < now.total * 2));
    }

    #[test]
    fn tests_real_memory_without_errors() {
        let (report, output) = Report::for_test(Part::Ram, Duration::from_millis(1500));
        assert_eq!(test(&report, blocks(4), 2, || Some(PLENTY)), Ok(()));
        assert_eq!(output.events(), []);
        let (bytes, errors) = report.counts();
        assert!(bytes >= BLOCK_BYTES as u64, "{bytes}");
        assert_eq!(errors, 0);
    }

    #[test]
    fn gives_memory_back_to_other_programs() {
        let (report, _) = Report::for_test(Part::Ram, Duration::from_secs(60));
        let reserve = PLENTY.reserve();
        let short = Memory { available: reserve - GIB, ..PLENTY };
        // Ends long before the time is over, since nothing is left to test.
        assert_eq!(test(&report, blocks(4), 2, || Some(short)), Err(Reason::NotEnoughMemory));
        assert!(!report.stopped());
    }

    #[test]
    fn a_shortage_takes_only_the_missing_blocks() {
        let (report, _) = Report::for_test(Part::Ram, Duration::from_secs(60));
        let wanted = AtomicUsize::new(3);
        thread::scope(|scope| {
            let worker = scope.spawn(|| test_blocks(&report, blocks(4), &wanted));
            while report.counts().0 == 0 {
                thread::sleep(Duration::from_millis(5));
            }
            assert_eq!(wanted.load(Relaxed), 0);
            assert!(!worker.is_finished());
            report.stop();
        });
        assert_eq!(report.counts().1, 0);
    }

    #[test]
    fn a_wrong_word_is_reported_with_its_offset() {
        let (report, output) = Report::for_test(Part::Ram, Duration::ZERO);
        let mut block = Block::new(2).unwrap();
        let first = block.first_word();
        let expected = |word| Pattern::Address.word(first + word, 0);
        fill(block.words(), expected);
        block.words()[10] ^= 4;
        verify(block.words(), expected, |word| {
            report.error(Fault::Ram { offset: (first + word) * 8 });
        });
        let offset = 2 * BLOCK_BYTES as u64 + 80;
        assert_eq!(output.events(), [Event::Error(Fault::Ram { offset })]);
    }
}
