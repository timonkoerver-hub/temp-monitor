//! Runs `temp-monitor-stress.exe` and watches over it: ends the load at the temperature limit
//! of the hardware, without fresh temperatures and at the first wrong result.
//!
//! The watch has its own thread. It neither waits for the UI nor for the sensors, because both
//! can hang while the PC is under full load.

use std::io::{self, BufRead, BufReader, Write};
use std::os::windows::io::AsRawHandle;
use std::os::windows::process::CommandExt;
use std::path::Path;
use std::process::{Child, Command, Stdio};
use std::sync::mpsc::{Receiver, RecvTimeoutError, Sender, channel};
use std::sync::{Arc, Mutex, PoisonError};
use std::thread;
use std::time::{Duration, Instant};

use temp_monitor_stress::{Event, Fault, Part, Plan, Reason, STOP, Start};
use temp_sensors::platform::{Processor, Vendor};
use windows::Win32::Foundation::{CloseHandle, HANDLE};
use windows::Win32::System::JobObjects::{
    AssignProcessToJobObject, CreateJobObjectW, JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE,
    JOBOBJECT_EXTENDED_LIMIT_INFORMATION, JobObjectExtendedLimitInformation,
    SetInformationJobObject,
};
use windows::Win32::System::Threading::{BELOW_NORMAL_PRIORITY_CLASS, CREATE_NO_WINDOW};

use crate::present::Samples;
use crate::short_name;

pub const PROGRAM: &str = "temp-monitor-stress.exe";
/// Without a new temperature for this long nobody knows whether the hardware overheats.
const BLIND: Duration = Duration::from_secs(5);
/// Clocks need a moment to reach their value under load.
const SETTLING: Duration = Duration::from_secs(5);
/// Time for a proper end after the request to stop.
const PATIENCE: Duration = Duration::from_secs(5);
/// The program ends by itself after its time. Longer than this means that it hangs.
const DELAY: Duration = Duration::from_secs(15);
/// Processors slow down at their limit and then hold it, which many of them do under full load
/// even with a good cooler. Only a temperature above it shows that this protection fails.
const ABOVE_CPU_LIMIT: f32 = 3.0;

/// What the sensors say about one part. RAM has no sensor.
#[derive(Debug, Clone, Copy, Default, PartialEq)]
pub struct Measured {
    pub temperature: Option<f32>,
    pub power: Option<f32>,
    pub clock: Option<f32>,
}

/// One entry per [`Part`].
pub type Sample = [Measured; 4];

/// `drive` is the number in the channel ids of the drive under test.
pub fn sample(samples: &Samples, drive: Option<usize>) -> Sample {
    let core = |number: usize| samples.now(&format!("cpu.core.{number}.clock"));
    let slowest = (1..).map_while(core).reduce(f32::min);
    [
        Measured {
            temperature: samples.now("cpu.temp"),
            power: samples.now("cpu.ppt"),
            clock: slowest.or(samples.now("cpu.clock")),
        },
        Measured {
            temperature: samples.now("gpu.temp"),
            power: samples.now("gpu.power"),
            clock: samples.now("gpu.clock"),
        },
        Measured::default(),
        Measured {
            temperature: drive.and_then(|number| samples.now(&format!("ssd.{number}.temp"))),
            ..Measured::default()
        },
    ]
}

/// Temperatures at which the load ends, one per [`Part`].
pub type Limits = [f32; 4];

pub fn limits(samples: &Samples, drive: Option<usize>, processor: &Processor) -> Limits {
    let drive = drive.and_then(|number| samples.now(&format!("ssd.{number}.temp.limit")));
    [
        cpu_limit(samples, processor) + ABOVE_CPU_LIMIT,
        samples.now("gpu.temp.limit").unwrap_or(90.0),
        f32::INFINITY,
        drive.unwrap_or(80.0),
    ]
}

/// Not every Ryzen reports its limit. Then the lowest one that is usual counts: 95 degrees since
/// the Ryzen 7000, 90 before.
pub fn cpu_limit(samples: &Samples, processor: &Processor) -> f32 {
    let since_ryzen_7000 = processor.vendor != Vendor::Amd
        || processor.family >= 0x1A
        || (processor.family == 0x19 && processor.model >= 0x60);
    let usual = if since_ryzen_7000 { 95.0 } else { 90.0 };
    samples.now("cpu.temp.limit").unwrap_or(usual)
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Ending {
    Passed,
    /// By the user.
    Stopped,
    TooHot(Part, f32),
    NoTemperature(Part),
    Errors,
    /// A part could not run or ended early.
    Incomplete,
    /// The program ended without a result.
    Unexpected,
}

#[derive(Debug, Clone, Copy, Default, PartialEq)]
pub enum State {
    /// The part does not take part.
    #[default]
    Off,
    /// The SSD part tells how much of its file is written.
    Preparing(Option<u8>),
    Running,
    Failed(Reason),
}

#[derive(Debug, Clone, Default, PartialEq)]
pub struct PartReport {
    pub state: State,
    pub errors: u64,
    /// Where the first wrong result was found.
    pub core: Option<u32>,
    pub highest_temperature: Option<f32>,
    pub highest_power: Option<f32>,
    pub lowest_clock: Option<f32>,
    pub since: Option<Instant>,
}

/// State of a run, for the panel. Stays after the end as the result.
#[derive(Debug, Clone, PartialEq)]
pub struct Report {
    pub duration: Duration,
    pub elapsed: Duration,
    pub parts: [PartReport; 4],
    pub ending: Option<Ending>,
    /// The program has ended and a new run is possible.
    pub over: bool,
}

/// Decides when a run has to end. Knows no process and no clock, for easy testing.
struct Watch {
    report: Report,
    limits: Limits,
    begin: Instant,
    /// Name of the graphics card that the sensors belong to.
    card: String,
    last_temperature: [Option<Instant>; 4],
}

impl Watch {
    fn new(plan: &Plan, limits: Limits, card: &str, first: &Sample, now: Instant) -> Self {
        let mut parts: [PartReport; 4] = Default::default();
        let mut last_temperature = [None; 4];
        for part in plan.parts() {
            let index = part as usize;
            parts[index].state = State::Preparing(None);
            // Parts without a temperature at the start are not watched. The panel does not
            // start CPU and graphics card then.
            last_temperature[index] = first[index].temperature.map(|_| now);
        }
        let report = Report {
            duration: plan.duration,
            elapsed: Duration::ZERO,
            parts,
            ending: None,
            over: false,
        };
        Self { report, limits, begin: now, card: card.into(), last_temperature }
    }

    fn end(&mut self, ending: Ending) {
        self.report.ending.get_or_insert(ending);
    }

    fn event(&mut self, event: Event, now: Instant) {
        match event {
            Event::Started(start) => {
                // With two cards the program may load the one that nobody watches.
                if let Start::Gpu { name } = &start
                    && short_name(name) != self.card
                {
                    self.end(Ending::NoTemperature(Part::Gpu));
                }
                let part = &mut self.report.parts[start.part() as usize];
                // The file of the SSD part does not exist yet.
                if !matches!(start, Start::Ssd { .. }) {
                    part.state = State::Running;
                }
                part.since = Some(now);
            }
            Event::Writing { percent } => {
                self.report.parts[Part::Ssd as usize].state = State::Preparing(Some(percent));
            }
            Event::Progress { part, errors, .. } => {
                let report = &mut self.report.parts[part as usize];
                report.state = State::Running;
                report.errors = report.errors.max(errors);
                if errors > 0 {
                    self.end(Ending::Errors);
                }
            }
            Event::Error(fault) => {
                let part = &mut self.report.parts[fault.part() as usize];
                part.errors = part.errors.max(1);
                if let Fault::Cpu { core, .. } = fault {
                    part.core.get_or_insert(core);
                }
                self.end(Ending::Errors);
            }
            Event::Failed { part, reason } => {
                self.report.parts[part as usize].state = State::Failed(reason);
            }
            Event::Finished { errors } => {
                for (part, count) in errors {
                    let part = &mut self.report.parts[part as usize];
                    part.errors = part.errors.max(count);
                }
                let any = |test: fn(&PartReport) -> bool| self.report.parts.iter().any(test);
                let ending = if any(|part| part.errors > 0) {
                    Ending::Errors
                } else if any(|part| matches!(part.state, State::Failed(_) | State::Preparing(_))) {
                    Ending::Incomplete
                } else {
                    Ending::Passed
                };
                self.end(ending);
            }
        }
    }

    fn sample(&mut self, sample: &Sample, now: Instant) {
        // The PC cools down after the end, so later values say nothing about the load.
        if self.report.ending.is_some() {
            return;
        }
        for part in Part::ALL {
            let index = part as usize;
            let report = &mut self.report.parts[index];
            if report.state == State::Off {
                continue;
            }
            let values = sample[index];
            if values.temperature.is_some() {
                self.last_temperature[index] = Some(now);
            }
            let Some(since) = report.since else { continue };
            let highest = |old: Option<f32>, new: Option<f32>| old.max_by(new, f32::max);
            report.highest_temperature = highest(report.highest_temperature, values.temperature);
            report.highest_power = highest(report.highest_power, values.power);
            if now - since >= SETTLING {
                report.lowest_clock = report.lowest_clock.max_by(values.clock, f32::min);
            }
            if let Some(temperature) = values.temperature
                && temperature >= self.limits[index]
            {
                self.report.ending.get_or_insert(Ending::TooHot(part, temperature));
            }
        }
    }

    fn tick(&mut self, now: Instant) {
        if self.report.ending.is_some() {
            return;
        }
        for part in Part::ALL {
            let index = part as usize;
            let failed = matches!(self.report.parts[index].state, State::Failed(_));
            if !failed && self.last_temperature[index].is_some_and(|last| now - last > BLIND) {
                self.end(Ending::NoTemperature(part));
            }
        }
        let elapsed = now - self.begin;
        self.report.elapsed = elapsed.min(self.report.duration);
        if elapsed > self.report.duration + DELAY {
            self.end(Ending::Unexpected);
        }
    }
}

/// Merges two optional numbers.
trait Merge {
    fn max_by(self, other: Self, choose: fn(f32, f32) -> f32) -> Self;
}

impl Merge for Option<f32> {
    fn max_by(self, other: Self, choose: fn(f32, f32) -> f32) -> Self {
        match (self, other) {
            (Some(a), Some(b)) => Some(choose(a, b)),
            _ => self.or(other),
        }
    }
}

enum Message {
    Event(Event),
    /// The program closed its output, so it has ended.
    Closed,
    Sample(Sample),
    Stop,
}

/// A running or finished test.
pub struct Run {
    messages: Sender<Message>,
    report: Arc<Mutex<Report>>,
}

/// Hands the values of the sensor thread to the watch.
#[derive(Clone)]
pub struct Feed {
    messages: Sender<Message>,
    drive: Option<usize>,
}

impl Feed {
    /// `false` once the test is over.
    pub fn send(&self, samples: &Samples) -> bool {
        self.messages.send(Message::Sample(sample(samples, self.drive))).is_ok()
    }
}

impl Run {
    pub fn start(
        program: &Path,
        plan: &Plan,
        limits: Limits,
        card: &str,
        first: &Sample,
    ) -> io::Result<Self> {
        let mut child = Command::new(program)
            .args(plan.arguments())
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            // Window and sensors keep their turn while every core is busy.
            .creation_flags((CREATE_NO_WINDOW | BELOW_NORMAL_PRIORITY_CLASS).0)
            .spawn()?;
        let job = match Job::around(&child) {
            Ok(job) => job,
            Err(error) => {
                let _ = child.kill();
                return Err(error);
            }
        };
        let (messages, inbox) = channel();
        let output = child.stdout.take().ok_or(io::ErrorKind::BrokenPipe)?;
        let events = messages.clone();
        thread::spawn(move || {
            // A line of a later version is no reason to end the test.
            for line in BufReader::new(output).lines().map_while(Result::ok) {
                if let Ok(event) = line.parse() {
                    let _ = events.send(Message::Event(event));
                }
            }
            let _ = events.send(Message::Closed);
        });
        let watch = Watch::new(plan, limits, card, first, Instant::now());
        let report = Arc::new(Mutex::new(watch.report.clone()));
        let shared = report.clone();
        thread::spawn(move || supervise(child, job, watch, &inbox, &shared));
        Ok(Self { messages, report })
    }

    /// A result without a process, for pictures of the panel.
    #[cfg(test)]
    pub fn finished(report: Report) -> Self {
        Self { messages: channel().0, report: Arc::new(Mutex::new(report)) }
    }

    pub fn feed(&self, drive: Option<usize>) -> Feed {
        Feed { messages: self.messages.clone(), drive }
    }

    pub fn stop(&self) {
        // Fails only if the test has just ended by itself.
        let _ = self.messages.send(Message::Stop);
    }

    pub fn report(&self) -> Report {
        self.report.lock().unwrap_or_else(PoisonError::into_inner).clone()
    }
}

fn supervise(
    mut child: Child,
    _job: Job,
    mut watch: Watch,
    inbox: &Receiver<Message>,
    shared: &Mutex<Report>,
) {
    let mut deadline: Option<Instant> = None;
    loop {
        let message = inbox.recv_timeout(Duration::from_millis(200));
        let now = Instant::now();
        let closed = matches!(message, Ok(Message::Closed) | Err(RecvTimeoutError::Disconnected));
        match message {
            Ok(Message::Event(event)) => watch.event(event, now),
            Ok(Message::Sample(sample)) => watch.sample(&sample, now),
            Ok(Message::Stop) => watch.end(Ending::Stopped),
            _ => {}
        }
        watch.tick(now);
        if closed {
            // Without a result the program crashed, for example in the graphics driver.
            watch.end(Ending::Unexpected);
        }
        if watch.report.ending.is_some() && !closed {
            match deadline {
                None => {
                    deadline = Some(now + PATIENCE);
                    if let Some(mut input) = child.stdin.take() {
                        // An error means that the program is already gone.
                        let _ = writeln!(input, "{STOP}");
                    }
                }
                Some(deadline) if now > deadline => {
                    let _ = child.kill();
                }
                Some(_) => {}
            }
        }
        if closed {
            let _ = child.kill();
            let _ = child.wait();
            watch.report.over = true;
        }
        shared.lock().unwrap_or_else(PoisonError::into_inner).clone_from(&watch.report);
        if closed {
            return;
        }
    }
}

/// Windows ends the program together with this handle, also if the app crashes.
struct Job(HANDLE);

// An ordinary kernel handle without ties to a thread.
unsafe impl Send for Job {}

impl Job {
    fn around(child: &Child) -> io::Result<Self> {
        unsafe {
            let job = Self(CreateJobObjectW(None, None)?);
            let mut limits = JOBOBJECT_EXTENDED_LIMIT_INFORMATION::default();
            limits.BasicLimitInformation.LimitFlags = JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE;
            SetInformationJobObject(
                job.0,
                JobObjectExtendedLimitInformation,
                (&raw const limits).cast(),
                size_of_val(&limits) as u32,
            )?;
            AssignProcessToJobObject(job.0, HANDLE(child.as_raw_handle()))?;
            Ok(job)
        }
    }
}

impl Drop for Job {
    fn drop(&mut self) {
        unsafe {
            let _ = CloseHandle(self.0);
        }
    }
}

#[cfg(test)]
mod tests {
    use temp_sensors::model::{Channel, Monitor, Unit};
    use temp_sensors::monitors::cpu::CpuMonitor;
    use temp_sensors::monitors::gpu::GpuMonitor;
    use temp_sensors::monitors::ssd::SsdMonitor;
    use temp_sensors::sampler::{Sampler, Series};

    use super::*;

    const LIMITS: Limits = [90.0, 88.0, f32::INFINITY, 82.0];

    fn plan() -> Plan {
        Plan { duration: Duration::from_secs(60), cpu: true, gpu: true, ram: true, ssd: None }
    }

    fn hot(cpu: f32, gpu: f32) -> Sample {
        let at = |temperature| Measured {
            temperature: Some(temperature),
            power: Some(100.0),
            clock: Some(4000.0 - temperature),
        };
        [at(cpu), at(gpu), Measured::default(), Measured::default()]
    }

    fn seconds(count: u64) -> Duration {
        Duration::from_secs(count)
    }

    /// All parts run since `begin`.
    fn running(begin: Instant) -> Watch {
        let mut watch = Watch::new(&plan(), LIMITS, "RTX 5060 Ti", &hot(50.0, 50.0), begin);
        for start in [
            Start::Cpu { threads: 16 },
            Start::Gpu { name: "NVIDIA GeForce RTX 5060 Ti".into() },
            Start::Ram { bytes: 1 },
        ] {
            watch.event(Event::Started(start), begin);
        }
        watch.tick(begin);
        watch
    }

    #[test]
    fn a_run_without_errors_passes_and_keeps_the_extremes() {
        let begin = Instant::now();
        let mut watch = running(begin);
        for (second, cpu) in [(1, 60.0), (6, 84.0), (7, 82.0)] {
            watch.sample(&hot(cpu, 70.0), begin + seconds(second));
        }
        watch.tick(begin + seconds(8));
        assert_eq!(watch.report.elapsed, seconds(8));
        watch.event(Event::Finished { errors: vec![(Part::Cpu, 0)] }, begin + seconds(60));
        assert_eq!(watch.report.ending, Some(Ending::Passed));
        let cpu = &watch.report.parts[0];
        assert_eq!((cpu.highest_temperature, cpu.lowest_clock), (Some(84.0), Some(3916.0)));
        // Values after the end belong to the idle PC.
        watch.sample(&hot(89.0, 40.0), begin + seconds(61));
        assert_eq!(watch.report.parts[0].highest_temperature, Some(84.0));
    }

    #[test]
    fn ends_at_the_limit_of_each_part() {
        for (sample, ending) in [
            (hot(90.0, 70.0), Ending::TooHot(Part::Cpu, 90.0)),
            (hot(89.9, 88.5), Ending::TooHot(Part::Gpu, 88.5)),
        ] {
            let begin = Instant::now();
            let mut watch = running(begin);
            watch.sample(&hot(89.0, 87.0), begin);
            assert_eq!(watch.report.ending, None);
            watch.sample(&sample, begin + seconds(1));
            assert_eq!(watch.report.ending, Some(ending));
        }
    }

    #[test]
    fn ends_without_fresh_temperatures() {
        let begin = Instant::now();
        let mut watch = running(begin);
        let mut blind = hot(60.0, 60.0);
        blind[1].temperature = None;
        for second in 1..=5 {
            watch.sample(&blind, begin + seconds(second));
            watch.tick(begin + seconds(second));
        }
        assert_eq!(watch.report.ending, None);
        watch.sample(&blind, begin + seconds(6));
        watch.tick(begin + seconds(6));
        assert_eq!(watch.report.ending, Some(Ending::NoTemperature(Part::Gpu)));

        // The sensor thread hangs: no samples at all.
        let mut watch = running(begin);
        watch.tick(begin + seconds(6));
        assert_eq!(watch.report.ending, Some(Ending::NoTemperature(Part::Cpu)));
    }

    #[test]
    fn ends_at_the_first_wrong_result() {
        let begin = Instant::now();
        let mut watch = running(begin);
        watch.event(Event::Error(Fault::Cpu { processor: 5, core: 2 }), begin);
        assert_eq!(watch.report.ending, Some(Ending::Errors));
        watch.event(Event::Finished { errors: vec![(Part::Cpu, 3)] }, begin);
        let cpu = &watch.report.parts[0];
        assert_eq!((cpu.errors, cpu.core), (3, Some(2)));
        assert_eq!(watch.report.ending, Some(Ending::Errors));
    }

    #[test]
    fn a_failed_part_is_no_success() {
        let begin = Instant::now();
        let mut watch = running(begin);
        watch.event(Event::Failed { part: Part::Gpu, reason: Reason::DeviceLost }, begin);
        // A lost card has no temperature either. The other parts go on.
        let mut blind = hot(60.0, 60.0);
        blind[1].temperature = None;
        watch.sample(&blind, begin + seconds(9));
        watch.tick(begin + seconds(9));
        assert_eq!(watch.report.ending, None);
        watch.event(Event::Finished { errors: vec![] }, begin + seconds(60));
        assert_eq!(watch.report.ending, Some(Ending::Incomplete));
    }

    #[test]
    fn a_card_without_sensors_gets_no_load() {
        let begin = Instant::now();
        let mut watch = running(begin);
        assert_eq!(watch.report.ending, None);
        let other = Start::Gpu { name: "AMD Radeon RX 7800 XT".into() };
        watch.event(Event::Started(other), begin);
        assert_eq!(watch.report.ending, Some(Ending::NoTemperature(Part::Gpu)));
    }

    #[test]
    fn a_file_that_was_never_complete_is_no_success() {
        let begin = Instant::now();
        let plan = Plan { cpu: false, gpu: false, ram: false, ssd: Some('C'), ..plan() };
        let mut watch = Watch::new(&plan, LIMITS, "", &Sample::default(), begin);
        watch.event(Event::Started(Start::Ssd { bytes: 1 }), begin);
        watch.event(Event::Writing { percent: 40 }, begin);
        watch.tick(begin + seconds(10));
        assert_eq!(watch.report.parts[3].state, State::Preparing(Some(40)));
        assert_eq!(watch.report.elapsed, seconds(10));
        // A drive without a temperature at the start is not watched.
        assert_eq!(watch.report.ending, None);
        watch.event(Event::Finished { errors: vec![(Part::Ssd, 0)] }, begin + seconds(60));
        assert_eq!(watch.report.ending, Some(Ending::Incomplete));
    }

    /// One run with real sensors and the real program from `target/release`.
    fn real_run(
        monitor: Box<dyn Monitor>,
        card: &str,
        plan: &Plan,
        drive: Option<usize>,
        limits: impl Fn(&Sample) -> Limits,
    ) -> Report {
        let program = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../target/release");
        let mut sampler = Sampler::new(vec![monitor]);
        sampler.sample();
        // Loads and speeds need two readings.
        thread::sleep(seconds(1));
        sampler.sample();
        let samples = Samples { channels: sampler.channels(), series: sampler.series() };
        let first = sample(&samples, drive);
        let run = Run::start(&program.join(PROGRAM), plan, limits(&first), card, &first).unwrap();
        let feed = run.feed(drive);
        while !run.report().over {
            thread::sleep(Duration::from_millis(500));
            sampler.sample();
            feed.send(&Samples { channels: sampler.channels(), series: sampler.series() });
        }
        let report = run.report();
        println!("{report:#?}");
        report
    }

    #[test]
    #[ignore = "writes up to 4 GiB to the first drive"]
    fn a_real_drive_ends_at_a_low_limit() {
        let monitor = SsdMonitor::new();
        let letters = monitor.drives().iter().map(|drive| drive.letters.first().copied());
        let Some((index, letter)) =
            letters.enumerate().find_map(|(index, letter)| Some((index, letter?)))
        else {
            println!("skipped: no drive");
            return;
        };
        let plan =
            Plan { duration: seconds(30), cpu: false, gpu: false, ram: false, ssd: Some(letter) };
        let below = |first: &Sample| [0.0, 0.0, 0.0, first[3].temperature.unwrap() - 1.0];
        let report = real_run(Box::new(monitor), "", &plan, Some(index + 1), below);
        assert!(matches!(report.ending, Some(Ending::TooHot(Part::Ssd, _))));
        assert!(report.elapsed < seconds(5));
        assert!(!Path::new(&format!(r"{letter}:\TempMonitor-Stresstest")).exists());
    }

    #[test]
    #[ignore = "loads the graphics card"]
    fn a_real_card_passes_and_ends_at_a_low_limit() {
        let monitor = GpuMonitor::new();
        let Some(card) = monitor.name().map(short_name) else {
            println!("skipped: no graphics card");
            return;
        };
        let plan = Plan { duration: seconds(20), cpu: false, ram: false, ..plan() };
        let usual = |first: &Sample| {
            assert!(first[1].temperature.is_some(), "the sensors of the card are silent");
            [0.0, 88.0, f32::INFINITY, 0.0]
        };
        let report = real_run(Box::new(monitor), &card, &plan, None, usual);
        assert_eq!(report.ending, Some(Ending::Passed));
        assert!(report.parts[1].highest_power > Some(60.0));

        let above = |first: &Sample| [0.0, first[1].temperature.unwrap() + 3.0, f32::INFINITY, 0.0];
        let report = real_run(Box::new(GpuMonitor::new()), &card, &plan, None, above);
        assert!(matches!(report.ending, Some(Ending::TooHot(Part::Gpu, _))));
        assert!(report.elapsed < seconds(19));
        // The other card is not watched.
        let other = real_run(Box::new(GpuMonitor::new()), "RX 7800 XT", &plan, None, usual);
        assert_eq!(other.ending, Some(Ending::NoTemperature(Part::Gpu)));
        assert!(other.elapsed < seconds(5));
    }

    #[test]
    #[ignore = "loads every core, needs administrator rights"]
    fn a_real_processor_passes_and_ends_at_a_low_limit() {
        if !crate::system::is_elevated() {
            println!("skipped: no administrator rights");
            return;
        }
        let plan = Plan { duration: seconds(10), gpu: false, ..plan() };
        let usual = |first: &Sample| {
            assert!(first[0].temperature.is_some(), "the sensors of the CPU are silent");
            [93.0, 0.0, f32::INFINITY, 0.0]
        };
        let report = real_run(Box::new(CpuMonitor::new()), "", &plan, None, usual);
        assert_eq!(report.ending, Some(Ending::Passed));
        assert!(report.parts[0].highest_power > Some(60.0));

        let above = |first: &Sample| [first[0].temperature.unwrap() + 3.0, 0.0, f32::INFINITY, 0.0];
        let report = real_run(Box::new(CpuMonitor::new()), "", &plan, None, above);
        assert!(matches!(report.ending, Some(Ending::TooHot(Part::Cpu, _))));
        assert!(report.elapsed < seconds(9));
    }

    #[test]
    fn processors_may_reach_their_limit_but_not_leave_it() {
        let limit = |family, model, now: Option<f32>| {
            let processor = Processor { vendor: Vendor::Amd, family, model, name: "".into() };
            let channels = [Channel::measured("cpu.temp.limit", "", Unit::Celsius)];
            let series = [Series { now, ..Series::default() }];
            limits(&Samples { channels: &channels, series: &series }, None, &processor)[0]
        };
        assert_eq!(limit(0x19, 0x21, Some(90.0)), 93.0);
        assert_eq!(limit(0x19, 0x21, None), 93.0);
        assert_eq!(limit(0x19, 0x61, None), 98.0);
        assert_eq!(limit(0x1A, 0x44, None), 98.0);
        assert_eq!(limit(0x17, 0x71, None), 93.0);
    }
}
