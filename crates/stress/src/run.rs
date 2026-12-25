//! Starts the parts, reports their progress once per second and ends them in time.

use std::io::{BufRead, BufReader, Read, Write};
use std::sync::atomic::{AtomicBool, AtomicU8, AtomicU32, AtomicU64, Ordering::Relaxed};
use std::sync::mpsc::{Receiver, RecvTimeoutError, Sender, channel};
use std::sync::{Arc, Mutex, PoisonError};
use std::thread;
use std::time::{Duration, Instant};

use windows::Win32::System::Threading::{
    BELOW_NORMAL_PRIORITY_CLASS, GetCurrentProcess, GetCurrentThread, SetPriorityClass,
    SetThreadPriority, THREAD_PRIORITY_HIGHEST,
};

use crate::event::{Event, Fault, Part, Reason, Start};
use crate::plan::Plan;
use crate::{cpu, gpu, ram, ssd};

/// Line on standard input that ends the program early. The end of the input does the same, so
/// that no load remains when the app is gone.
pub const STOP: &str = "stop";

/// The promise is one second. The rest is for the end of the process itself.
const TIME_TO_END: Duration = Duration::from_millis(700);
/// Error lines per second and part. Faulty memory finds millions, all of them are counted.
const ERROR_LINES: u32 = 10;

/// Sizes that tests make smaller.
#[derive(Debug, Clone)]
pub struct Limits {
    /// Size of the test file in bytes.
    pub ssd_file: u64,
}

impl Default for Limits {
    fn default() -> Self {
        Self { ssd_file: 4 << 30 }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Outcome {
    NoErrors,
    /// At least one wrong result.
    Errors,
    /// No wrong result, but at least one part could not run or could not go on.
    Failed,
}

impl Outcome {
    /// Any other code of the process means that it crashed, which also is a sign of unstable
    /// hardware.
    pub fn exit_code(self) -> i32 {
        match self {
            Outcome::NoErrors => 0,
            Outcome::Errors => 1,
            Outcome::Failed => 2,
        }
    }
}

struct Shared {
    stop: AtomicBool,
    /// Checked by the parts themselves. The load then ends in time even if nobody reads the
    /// output and the main thread waits in a write.
    end: Instant,
    output: Mutex<Box<dyn Write + Send>>,
}

impl Shared {
    fn send(&self, event: &Event) {
        let mut output = self.output.lock().unwrap_or_else(PoisonError::into_inner);
        // One write per event, the reader never sees half a line.
        let line = format!("{event}\n");
        if output.write_all(line.as_bytes()).and_then(|()| output.flush()).is_err() {
            // Nobody listens any more.
            self.stop.store(true, Relaxed);
        }
    }
}

/// Connects one part with the output.
pub(crate) struct Report {
    part: Part,
    shared: Arc<Shared>,
    started: AtomicBool,
    failed: AtomicBool,
    /// Percent of the test file, 100 when the part reads or has no file.
    written: AtomicU8,
    amount: AtomicU64,
    errors: AtomicU64,
    /// Error lines in the current second.
    lines: AtomicU32,
}

impl Report {
    fn new(part: Part, shared: Arc<Shared>) -> Self {
        Self {
            part,
            shared,
            started: AtomicBool::new(false),
            failed: AtomicBool::new(false),
            written: AtomicU8::new(100),
            amount: AtomicU64::new(0),
            errors: AtomicU64::new(0),
            lines: AtomicU32::new(0),
        }
    }

    pub fn stopped(&self) -> bool {
        self.shared.stop.load(Relaxed) || Instant::now() >= self.shared.end
    }

    pub fn started(&self, start: Start) {
        self.shared.send(&Event::Started(start));
        self.started.store(true, Relaxed);
    }

    pub fn written(&self, percent: u8) {
        self.written.store(percent, Relaxed);
    }

    /// Adds to the amount in [`Event::Progress`].
    pub fn add(&self, amount: u64) {
        self.amount.fetch_add(amount, Relaxed);
    }

    pub fn error(&self, fault: Fault) {
        self.errors.fetch_add(1, Relaxed);
        if self.lines.load(Relaxed) < ERROR_LINES && self.lines.fetch_add(1, Relaxed) < ERROR_LINES
        {
            self.shared.send(&Event::Error(fault));
        }
    }

    fn failed(&self, reason: Reason) {
        self.failed.store(true, Relaxed);
        self.shared.send(&Event::Failed { part: self.part, reason });
    }

    fn progress(&self) {
        self.lines.store(0, Relaxed);
        if !self.started.load(Relaxed) || self.failed.load(Relaxed) {
            return;
        }
        let percent = self.written.load(Relaxed);
        self.shared.send(&if percent < 100 {
            Event::Writing { percent }
        } else {
            Event::Progress {
                part: self.part,
                amount: self.amount.load(Relaxed),
                errors: self.errors.load(Relaxed),
            }
        });
    }
}

enum Message {
    Stop,
    PartEnded,
}

/// Runs all parts of the plan at the same time and returns when the time is over, when `input`
/// says so or when no part is left. Lowers the priority of the calling process.
pub fn run(
    plan: &Plan,
    limits: &Limits,
    input: impl Read + Send + 'static,
    output: impl Write + Send + 'static,
) -> Outcome {
    unsafe {
        let _ = SetPriorityClass(GetCurrentProcess(), BELOW_NORMAL_PRIORITY_CLASS);
    }
    prefer_this_thread();
    let shared = Arc::new(Shared {
        stop: AtomicBool::new(false),
        end: Instant::now() + plan.duration,
        output: Mutex::new(Box::new(output)),
    });
    let (sender, receiver) = channel();
    watch(input, Arc::clone(&shared), sender.clone());
    let reports: Vec<Arc<Report>> = plan
        .parts()
        .into_iter()
        .map(|part| {
            let report = Arc::new(Report::new(part, Arc::clone(&shared)));
            start(Arc::clone(&report), plan.ssd, limits.clone(), sender.clone());
            report
        })
        .collect();

    let mut running = reports.len();
    report_until_end(&reports, &receiver, &mut running, shared.end);
    shared.stop.store(true, Relaxed);
    wait_for_parts(&receiver, running);
    finish(&reports, &shared)
}

fn finish(reports: &[Arc<Report>], shared: &Shared) -> Outcome {
    // The amounts since the last full second.
    reports.iter().for_each(|report| report.progress());
    let errors: Vec<(Part, u64)> = reports
        .iter()
        .filter(|report| report.started.load(Relaxed))
        .map(|report| (report.part, report.errors.load(Relaxed)))
        .collect();
    let outcome = if errors.iter().any(|(_, count)| *count > 0) {
        Outcome::Errors
    } else if reports.iter().any(|report| report.failed.load(Relaxed)) {
        Outcome::Failed
    } else {
        Outcome::NoErrors
    };
    shared.send(&Event::Finished { errors });
    outcome
}

fn start(report: Arc<Report>, drive: Option<char>, limits: Limits, sender: Sender<Message>) {
    thread::spawn(move || {
        let result = match report.part {
            Part::Cpu => cpu::run(&report),
            Part::Gpu => gpu::run(&report),
            Part::Ram => ram::run(&report),
            Part::Ssd => match drive {
                Some(letter) => ssd::run(&report, letter, limits.ssd_file),
                None => Err(Reason::Io),
            },
        };
        if let Err(reason) = result {
            report.failed(reason);
        }
        let _ = sender.send(Message::PartEnded);
    });
}

/// The thread may wait for input until the process ends, nobody joins it.
fn watch(input: impl Read + Send + 'static, shared: Arc<Shared>, sender: Sender<Message>) {
    thread::spawn(move || {
        prefer_this_thread();
        let lines = BufReader::new(input).lines().map_while(Result::ok);
        for line in lines {
            if line.trim() == STOP {
                break;
            }
        }
        shared.stop.store(true, Relaxed);
        let _ = sender.send(Message::Stop);
    });
}

fn report_until_end(
    reports: &[Arc<Report>],
    receiver: &Receiver<Message>,
    running: &mut usize,
    end: Instant,
) {
    const SECOND: Duration = Duration::from_secs(1);
    let mut tick = Instant::now() + SECOND;
    while *running > 0 {
        match receiver.recv_timeout(tick.min(end).saturating_duration_since(Instant::now())) {
            Ok(Message::PartEnded) => *running -= 1,
            Ok(Message::Stop) | Err(RecvTimeoutError::Disconnected) => return,
            Err(RecvTimeoutError::Timeout) => {
                let now = Instant::now();
                if now >= end {
                    return;
                }
                reports.iter().for_each(|report| report.progress());
                // Without a burst of lines after standby.
                tick = (tick + SECOND).max(now);
            }
        }
    }
}

/// A driver that does not answer must not delay the end. Windows then takes back memory, files
/// and graphics card together with the process.
fn wait_for_parts(receiver: &Receiver<Message>, mut running: usize) {
    let end = Instant::now() + TIME_TO_END;
    while running > 0 {
        match receiver.recv_timeout(end.saturating_duration_since(Instant::now())) {
            Ok(Message::PartEnded) => running -= 1,
            Ok(Message::Stop) => {}
            Err(_) => return,
        }
    }
}

/// Threads that only wait and give orders go before the threads that make the load. Together
/// with the priority of the process this is still no more than an ordinary program has.
pub(crate) fn prefer_this_thread() {
    unsafe {
        let _ = SetThreadPriority(GetCurrentThread(), THREAD_PRIORITY_HIGHEST);
    }
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;

    /// Collects the output of a part under test.
    #[derive(Clone, Default)]
    pub struct Output(Arc<Mutex<Vec<u8>>>);

    impl Write for Output {
        fn write(&mut self, bytes: &[u8]) -> std::io::Result<usize> {
            self.0.lock().unwrap().write(bytes)
        }

        fn flush(&mut self) -> std::io::Result<()> {
            Ok(())
        }
    }

    impl Output {
        pub fn events(&self) -> Vec<Event> {
            let bytes = self.0.lock().unwrap().clone();
            let text = String::from_utf8(bytes).unwrap();
            text.lines().map(|line| line.parse().unwrap()).collect()
        }
    }

    impl Report {
        /// A report that belongs to no run and stops after `duration`.
        pub fn for_test(part: Part, duration: Duration) -> (Self, Output) {
            let output = Output::default();
            let shared = Shared {
                stop: AtomicBool::new(false),
                end: Instant::now() + duration,
                output: Mutex::new(Box::new(output.clone())),
            };
            (Self::new(part, Arc::new(shared)), output)
        }

        pub fn stop(&self) {
            self.shared.stop.store(true, Relaxed);
        }

        pub fn counts(&self) -> (u64, u64) {
            (self.amount.load(Relaxed), self.errors.load(Relaxed))
        }
    }

    /// Errors and a failure decide the exit code, errors first.
    #[test]
    fn outcome_follows_errors_and_failures() {
        let outcome = |errors: u32, fail: bool| {
            let (report, output) = Report::for_test(Part::Ram, Duration::ZERO);
            report.started(Start::Ram { bytes: 8 });
            (0..errors).for_each(|_| report.error(Fault::Ram { offset: 0 }));
            if fail {
                report.failed(Reason::NotEnoughMemory);
            }
            let report = Arc::new(report);
            let outcome = finish(std::slice::from_ref(&report), &report.shared);
            let finished = Event::Finished { errors: vec![(Part::Ram, errors.into())] };
            assert_eq!(output.events().last(), Some(&finished));
            outcome.exit_code()
        };
        assert_eq!(outcome(0, false), 0);
        assert_eq!(outcome(3, false), 1);
        assert_eq!(outcome(0, true), 2);
        assert_eq!(outcome(1, true), 1);
    }

    #[test]
    fn counts_all_errors_but_limits_the_lines() {
        let (report, output) = Report::for_test(Part::Ram, Duration::ZERO);
        (0..1000).for_each(|offset| report.error(Fault::Ram { offset }));
        assert_eq!(report.counts().1, 1000);
        assert_eq!(output.events().len(), ERROR_LINES as usize);
        report.progress();
        report.error(Fault::Ram { offset: 7 });
        assert_eq!(output.events().len(), ERROR_LINES as usize + 1);
    }
}
