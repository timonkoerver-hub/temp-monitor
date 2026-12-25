//! Runs the program the way the app does: a child process with pipes.

use std::io::{BufRead, BufReader, Read, Write, pipe};
use std::process::{Child, Command, Stdio};
use std::sync::{Mutex, MutexGuard, PoisonError};
use std::thread::sleep;
use std::time::{Duration, Instant};

use temp_monitor_stress::{Event, Limits, Outcome, Part, Plan, STOP, Start, run};

/// Only one load at a time, otherwise the tests measure each other.
fn alone() -> MutexGuard<'static, ()> {
    static LOCK: Mutex<()> = Mutex::new(());
    LOCK.lock().unwrap_or_else(PoisonError::into_inner)
}

fn start(arguments: &str) -> Child {
    Command::new(env!("CARGO_BIN_EXE_temp-monitor-stress"))
        .args(arguments.split_whitespace())
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap()
}

/// Waits for the end and returns the exit code with all events.
fn end(mut child: Child) -> (Option<i32>, Vec<Event>) {
    let mut text = String::new();
    child.stdout.take().unwrap().read_to_string(&mut text).unwrap();
    let code = child.wait().unwrap().code();
    (code, text.lines().map(|line| line.parse().unwrap()).collect())
}

/// Time from the signal to the end of the process.
fn time_to_end(signal: impl FnOnce(&mut Child)) -> Duration {
    let _alone = alone();
    let mut child = start("--seconds 30 --cpu");
    // The first line proves that the load has begun.
    let mut output = BufReader::new(child.stdout.take().unwrap());
    let mut line = String::new();
    output.read_line(&mut line).unwrap();
    assert!(line.starts_with("started cpu"), "{line}");
    sleep(Duration::from_millis(500));
    assert!(child.try_wait().unwrap().is_none());

    let start = Instant::now();
    signal(&mut child);
    let mut rest = String::new();
    output.read_to_string(&mut rest).unwrap();
    assert_eq!(child.wait().unwrap().code(), Some(0));
    let time = start.elapsed();
    let last = Event::Finished { errors: vec![(Part::Cpu, 0)] };
    assert_eq!(rest.lines().last().unwrap().parse(), Ok(last));
    time
}

#[test]
fn end_of_input_stops_within_a_second() {
    let time = time_to_end(|child| drop(child.stdin.take()));
    assert!(time < Duration::from_secs(1), "{time:?}");
}

#[test]
fn only_the_stop_line_stops() {
    let time = time_to_end(|child| {
        let input = child.stdin.as_mut().unwrap();
        input.write_all(b"go on\n").unwrap();
        sleep(Duration::from_millis(200));
        assert!(child.try_wait().unwrap().is_none());
        let input = child.stdin.as_mut().unwrap();
        input.write_all(format!("{STOP}\r\n").as_bytes()).unwrap();
    });
    // Includes the pause above.
    assert!(time < Duration::from_millis(1200), "{time:?}");
}

#[test]
fn a_run_ends_in_time_with_all_events() {
    let _alone = alone();
    let start_time = Instant::now();
    let child = start("--seconds 2 --cpu");
    let (code, events) = end(child);
    let time = start_time.elapsed();
    assert!((2000..3000).contains(&time.as_millis()), "{time:?}");
    assert_eq!(code, Some(0));
    assert!(matches!(events[0], Event::Started(Start::Cpu { threads: 1.. })), "{events:?}");
    let checks: Vec<u64> = events[1..events.len() - 1]
        .iter()
        .map(|event| match event {
            Event::Progress { part: Part::Cpu, amount, errors: 0 } => *amount,
            other => panic!("{other:?}"),
        })
        .collect();
    assert!(checks.len() >= 2 && checks.is_sorted(), "{checks:?}");
    assert!(checks.last() > Some(&0));
    assert_eq!(events.last(), Some(&Event::Finished { errors: vec![(Part::Cpu, 0)] }));
}

#[test]
fn does_nothing_without_valid_arguments() {
    for arguments in ["", "--cpu", "--seconds 5", "--seconds 5 --cpu --help"] {
        assert_eq!(end(start(arguments)), (Some(2), vec![]), "{arguments}");
    }
}

/// The whole way through the library, only with a small file.
#[test]
#[ignore = "writes 64 MiB to a drive with 20 GiB of free space"]
fn tests_a_real_drive() {
    let _alone = alone();
    let letter = std::env::temp_dir().to_str().unwrap().chars().next().unwrap();
    let arguments = ["--seconds", "3", "--ssd", &letter.to_string()].map(str::to_owned);
    let plan = Plan::parse(arguments).unwrap();
    let limits = Limits { ssd_file: 64 << 20 };
    let (input, keep_open) = pipe().unwrap();
    let (mut output, writer) = pipe().unwrap();
    assert_eq!(run(&plan, &limits, input, writer), Outcome::NoErrors);

    // The thread that waits for input holds the output open.
    drop(keep_open);
    let mut text = String::new();
    output.read_to_string(&mut text).unwrap();
    println!("{text}");
    let events: Vec<Event> = text.lines().map(|line| line.parse().unwrap()).collect();
    assert_eq!(events[0], Event::Started(Start::Ssd { bytes: 64 << 20 }));
    assert_eq!(events.last(), Some(&Event::Finished { errors: vec![(Part::Ssd, 0)] }));
    assert!(
        matches!(events[events.len() - 2], Event::Progress { amount, .. } if amount > 64 << 20)
    );
    assert!(!std::path::Path::new(&format!(r"{letter}:\TempMonitor-Stresstest")).exists());
}
