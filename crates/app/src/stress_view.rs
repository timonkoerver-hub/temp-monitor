//! Content of the stress test panel.

use std::time::Duration;

use slint::SharedString;
use temp_monitor_stress::{Part, Reason};

use crate::catalog::{Area, Catalog};
use crate::settings::{DURATIONS, StressChoice};
use crate::stress::{Ending, PartReport, Report, State};
use crate::texts::{Texts, fill};
use crate::{StressFact, StressPart, StressState};

/// What the panel depends on besides the report.
pub struct Situation<'a> {
    pub choice: &'a StressChoice,
    /// Letters of all drives that can be tested.
    pub drives: &'a [char],
    /// Parts whose temperature is needed and missing.
    pub blind: &'a [Part],
    /// The advice to save all work is on screen.
    pub asks: bool,
    /// The program could not be started.
    pub error: &'a str,
}

pub struct Content {
    pub state: StressState,
    pub parts: Vec<StressPart>,
    pub drives: Vec<SharedString>,
    pub durations: Vec<SharedString>,
    pub facts: Vec<StressFact>,
}

pub fn name(catalog: &Catalog, part: Part) -> &'static str {
    match part {
        Part::Cpu => catalog.name(Area::Cpu),
        Part::Gpu => catalog.name(Area::Gpu),
        Part::Ram => "RAM",
        Part::Ssd => "SSD",
    }
}

pub fn is_chosen(choice: &StressChoice, part: Part) -> bool {
    match part {
        Part::Cpu => choice.cpu,
        Part::Gpu => choice.gpu,
        Part::Ram => choice.ram,
        Part::Ssd => choice.ssd,
    }
}

pub fn content(catalog: &Catalog, situation: &Situation, report: Option<&Report>) -> Content {
    let t = catalog.texts;
    let choice = situation.choice;
    let running = report.is_some_and(|report| !report.over);
    let parts = Part::ALL.into_iter().map(|part| {
        let state = report.map(|report| &report.parts[part as usize]);
        let state = state.filter(|state| state.state != State::Off);
        StressPart {
            name: name(catalog, part).into(),
            on: is_chosen(choice, part),
            enabled: !running && (part != Part::Ssd || !situation.drives.is_empty()),
            state: state.map(|state| part_text(t, state, running)).unwrap_or_default().into(),
            bad: state.is_some_and(is_bad),
        }
    });
    let missing = situation.blind.iter().find(|part| is_chosen(choice, **part));
    let nothing = !Part::ALL.into_iter().any(|part| is_chosen(choice, part));
    let note = if !situation.error.is_empty() {
        situation.error.to_owned()
    } else if running {
        String::new()
    } else if nothing {
        t.choose_part.into()
    } else if let Some(part) = missing {
        fill(t.needs_temperature, &[name(catalog, *part)])
    } else if situation.asks {
        t.stress_warning.into()
    } else if choice.ssd {
        t.stress_ssd_hint.into()
    } else {
        String::new()
    };
    let ending = report.and_then(|report| report.ending);
    let time = report.filter(|_| running).map(|report| clock(report.duration - report.elapsed));
    let prepares =
        |report: &Report| report.parts.iter().any(|part| matches!(part.state, State::Preparing(_)));
    let status = match (report, &time, ending) {
        (Some(report), Some(_), None) if prepares(report) => t.preparing.into(),
        (_, Some(time), None) => fill(t.remaining, &[time]),
        (.., Some(ending)) => ending_text(catalog, ending),
        _ => t.ready.into(),
    };
    let share =
        |report: &Report| report.elapsed.as_secs_f32() / report.duration.as_secs_f32().max(1.0);
    let drive = situation.drives.iter().position(|letter| Some(*letter) == choice.drive);
    let durations = DURATIONS.map(|minutes| fill(t.minutes, &[&minutes.to_string()]));
    let state = StressState {
        drive: drive.unwrap_or(0) as i32,
        duration: DURATIONS.iter().position(|m| *m == choice.minutes).unwrap_or(0) as i32,
        running,
        time: time.unwrap_or_default().into(),
        progress: report.map_or(0.0, share),
        status: status.into(),
        ended: ending.is_some(),
        bad: ending.is_some_and(|ending| !matches!(ending, Ending::Passed | Ending::Stopped)),
        note: note.into(),
        can_start: !running && !nothing && missing.is_none(),
        action: match (running, situation.asks) {
            (true, _) => t.stop,
            (false, true) => t.understood,
            (false, false) => t.begin,
        }
        .into(),
    };
    Content {
        state,
        parts: parts.collect(),
        drives: situation.drives.iter().map(|letter| format!("{letter}:").into()).collect(),
        durations: durations.map(SharedString::from).to_vec(),
        facts: report.map(|report| facts(catalog, report)).unwrap_or_default(),
    }
}

fn is_bad(part: &PartReport) -> bool {
    part.errors > 0 || matches!(part.state, State::Failed(_))
}

fn part_text(t: &Texts, part: &PartReport, running: bool) -> String {
    match (part.state, part.errors, part.core) {
        (State::Failed(reason), ..) => match reason {
            Reason::NoGraphicsCard => t.no_graphics_card,
            Reason::NotEnoughMemory => t.not_enough_memory,
            Reason::NotEnoughSpace => t.not_enough_space,
            Reason::DeviceLost => t.driver_reset,
            Reason::Io | Reason::Unsupported => t.cannot_run,
        }
        .into(),
        // People count cores from 1, as the CPU panel does.
        (_, 1.., Some(core)) => fill(t.error_on_core, &[&(core + 1).to_string()]),
        (_, 1, None) => t.one_error.into(),
        (_, 2.., None) => fill(t.errors, &[&part.errors.to_string()]),
        (State::Preparing(Some(percent)), ..) => format!("{} {percent} %", t.preparing),
        (State::Preparing(None), ..) if running => t.preparing.into(),
        (State::Preparing(None) | State::Off, ..) => String::new(),
        (State::Running, ..) => t.no_errors.into(),
    }
}

fn ending_text(catalog: &Catalog, ending: Ending) -> String {
    let t = catalog.texts;
    match ending {
        Ending::Passed => t.passed.into(),
        Ending::Stopped => t.stopped_by_user.into(),
        Ending::TooHot(part, temperature) => {
            let temperature = format!("{} °C", t.number(temperature, 0));
            fill(t.stopped_too_hot, &[name(catalog, part), &temperature])
        }
        Ending::NoTemperature(part) => fill(t.stopped_no_temperature, &[name(catalog, part)]),
        Ending::Errors => t.stopped_errors.into(),
        Ending::Incomplete => t.incomplete.into(),
        Ending::Unexpected => t.stopped_unexpectedly.into(),
    }
}

/// Table with one column per part that has sensors. The first line holds the names.
fn facts(catalog: &Catalog, report: &Report) -> Vec<StressFact> {
    let t = catalog.texts;
    let measured: Vec<(Part, &PartReport)> = Part::ALL
        .into_iter()
        .zip(&report.parts)
        .filter(|(_, part)| part.highest_temperature.is_some() || part.highest_power.is_some())
        .collect();
    if measured.is_empty() {
        return Vec::new();
    }
    let line = |label: &str, text: &dyn Fn(Part, &PartReport) -> String| {
        // Three columns at the right edge, the first ones stay empty.
        let value = |column: usize| {
            let index = (column + measured.len()).checked_sub(3)?;
            measured.get(index).map(|(part, report)| SharedString::from(text(*part, report)))
        };
        StressFact {
            label: label.into(),
            first: value(0).unwrap_or_default(),
            second: value(1).unwrap_or_default(),
            third: value(2).unwrap_or_default(),
        }
    };
    let number = |value: Option<f32>, decimals, unit: &str| match value {
        Some(value) => format!("{} {unit}", t.number(value, decimals)),
        None => "–".into(),
    };
    vec![
        line("", &|part, _| name(catalog, part).into()),
        line(t.highest_temperature, &|_, part| number(part.highest_temperature, 0, "°C")),
        line(t.highest_power, &|_, part| number(part.highest_power, 0, "W")),
        line(t.lowest_clock, &|_, part| number(part.lowest_clock, 0, "MHz")),
    ]
}

/// `9:41`, rounded up so that it starts with the full duration.
fn clock(rest: Duration) -> String {
    let seconds = rest.as_millis().div_ceil(1000);
    format!("{}:{:02}", seconds / 60, seconds % 60)
}
