//! The text protocol between the stress program and the app, one event per line.

use std::fmt::{self, Display, Formatter};
use std::str::FromStr;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Part {
    Cpu,
    Gpu,
    Ram,
    Ssd,
}

impl Part {
    pub const ALL: [Part; 4] = [Part::Cpu, Part::Gpu, Part::Ram, Part::Ssd];

    fn name(self) -> &'static str {
        match self {
            Part::Cpu => "cpu",
            Part::Gpu => "gpu",
            Part::Ram => "ram",
            Part::Ssd => "ssd",
        }
    }
}

/// What a part works with.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Start {
    Cpu {
        threads: u32,
    },
    /// Name of the graphics card as the driver reports it.
    Gpu {
        name: String,
    },
    /// Memory under test.
    Ram {
        bytes: u64,
    },
    /// Size of the test file.
    Ssd {
        bytes: u64,
    },
}

impl Start {
    pub fn part(&self) -> Part {
        match self {
            Start::Cpu { .. } => Part::Cpu,
            Start::Gpu { .. } => Part::Gpu,
            Start::Ram { .. } => Part::Ram,
            Start::Ssd { .. } => Part::Ssd,
        }
    }
}

/// Where a wrong result was found.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Fault {
    /// Both numbers count from 0. `processor` runs through all processor groups.
    Cpu { processor: u32, core: u32 },
    /// Technical text, not for translation.
    Gpu { place: String },
    /// Byte offset in the tested memory. It says nothing about the memory module.
    Ram { offset: u64 },
    /// Technical text, not for translation.
    Ssd { place: String },
}

impl Fault {
    pub fn part(&self) -> Part {
        match self {
            Fault::Cpu { .. } => Part::Cpu,
            Fault::Gpu { .. } => Part::Gpu,
            Fault::Ram { .. } => Part::Ram,
            Fault::Ssd { .. } => Part::Ssd,
        }
    }
}

/// Why a part cannot run or cannot go on.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Reason {
    NoGraphicsCard,
    NotEnoughMemory,
    NotEnoughSpace,
    /// The graphics driver was reset or the card disappeared. Under load this often means an
    /// unstable card.
    DeviceLost,
    /// The drive is missing, not writable or failed.
    Io,
    /// Hardware, driver or Windows lack something that the part needs.
    Unsupported,
}

impl Reason {
    pub const ALL: [Reason; 6] = [
        Reason::NoGraphicsCard,
        Reason::NotEnoughMemory,
        Reason::NotEnoughSpace,
        Reason::DeviceLost,
        Reason::Io,
        Reason::Unsupported,
    ];

    fn name(self) -> &'static str {
        match self {
            Reason::NoGraphicsCard => "no-graphics-card",
            Reason::NotEnoughMemory => "not-enough-memory",
            Reason::NotEnoughSpace => "not-enough-space",
            Reason::DeviceLost => "device-lost",
            Reason::Io => "io",
            Reason::Unsupported => "unsupported",
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Event {
    Started(Start),
    /// Once per second while the SSD part writes its file.
    Writing {
        percent: u8,
    },
    /// Once per second and part. `amount` and `errors` count from the start. The amount is
    /// completed checks for the CPU, completed dispatches for the graphics card, tested bytes
    /// for the RAM and read bytes for the SSD.
    Progress {
        part: Part,
        amount: u64,
        errors: u64,
    },
    /// Only the first errors of a second are sent. The exact number is in `Progress`.
    Error(Fault),
    /// The part has ended, the others go on.
    Failed {
        part: Part,
        reason: Reason,
    },
    /// Always the last line. Number of errors of every part that had started.
    Finished {
        errors: Vec<(Part, u64)>,
    },
}

impl Display for Part {
    fn fmt(&self, f: &mut Formatter<'_>) -> fmt::Result {
        f.write_str(self.name())
    }
}

impl Display for Reason {
    fn fmt(&self, f: &mut Formatter<'_>) -> fmt::Result {
        f.write_str(self.name())
    }
}

impl Display for Event {
    fn fmt(&self, f: &mut Formatter<'_>) -> fmt::Result {
        match self {
            Event::Started(start) => {
                write!(f, "started {} ", start.part())?;
                match start {
                    Start::Cpu { threads } => write!(f, "{threads}"),
                    Start::Gpu { name } => f.write_str(&one_line(name)),
                    Start::Ram { bytes } | Start::Ssd { bytes } => write!(f, "{bytes}"),
                }
            }
            Event::Writing { percent } => write!(f, "writing ssd {percent}"),
            Event::Progress { part, amount, errors } => {
                write!(f, "progress {part} {amount} errors {errors}")
            }
            Event::Error(fault) => {
                write!(f, "error {} ", fault.part())?;
                match fault {
                    Fault::Cpu { processor, core } => {
                        write!(f, "processor {processor} core {core}")
                    }
                    Fault::Ram { offset } => write!(f, "offset {offset}"),
                    Fault::Gpu { place } | Fault::Ssd { place } => f.write_str(&one_line(place)),
                }
            }
            Event::Failed { part, reason } => write!(f, "failed {part} {reason}"),
            Event::Finished { errors } => {
                f.write_str("finished")?;
                errors.iter().try_for_each(|(part, count)| write!(f, " {part} {count}"))
            }
        }
    }
}

/// A line break in a foreign text, such as the name of a graphics card, would start a new event.
fn one_line(text: &str) -> String {
    text.split(|c: char| c.is_whitespace() || c.is_control())
        .filter(|word| !word.is_empty())
        .collect::<Vec<_>>()
        .join(" ")
}

/// The line is not an event of this version.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ParseError;

impl Display for ParseError {
    fn fmt(&self, f: &mut Formatter<'_>) -> fmt::Result {
        f.write_str("unknown event")
    }
}

impl std::error::Error for ParseError {}

impl FromStr for Part {
    type Err = ParseError;

    fn from_str(text: &str) -> Result<Self, ParseError> {
        Part::ALL.into_iter().find(|part| part.name() == text).ok_or(ParseError)
    }
}

impl FromStr for Reason {
    type Err = ParseError;

    fn from_str(text: &str) -> Result<Self, ParseError> {
        Reason::ALL.into_iter().find(|reason| reason.name() == text).ok_or(ParseError)
    }
}

impl FromStr for Event {
    type Err = ParseError;

    fn from_str(line: &str) -> Result<Self, ParseError> {
        let line = line.trim_end();
        let (kind, rest) = line.split_once(' ').unwrap_or((line, ""));
        match kind {
            "started" => {
                let (part, detail) = rest.split_once(' ').ok_or(ParseError)?;
                Ok(Event::Started(match part.parse()? {
                    Part::Cpu => Start::Cpu { threads: number(detail)? },
                    Part::Gpu => Start::Gpu { name: detail.to_owned() },
                    Part::Ram => Start::Ram { bytes: number(detail)? },
                    Part::Ssd => Start::Ssd { bytes: number(detail)? },
                }))
            }
            "writing" => {
                let percent = number(rest.strip_prefix("ssd ").ok_or(ParseError)?)?;
                Ok(Event::Writing { percent })
            }
            "progress" => match words(rest)[..] {
                [part, amount, "errors", errors] => Ok(Event::Progress {
                    part: part.parse()?,
                    amount: number(amount)?,
                    errors: number(errors)?,
                }),
                _ => Err(ParseError),
            },
            "error" => {
                let (part, place) = rest.split_once(' ').ok_or(ParseError)?;
                parse_fault(part.parse()?, place).map(Event::Error)
            }
            "failed" => match words(rest)[..] {
                [part, reason] => {
                    Ok(Event::Failed { part: part.parse()?, reason: reason.parse()? })
                }
                _ => Err(ParseError),
            },
            "finished" => {
                let words = words(rest);
                let (pairs, []) = words.as_chunks::<2>() else { return Err(ParseError) };
                let errors = pairs
                    .iter()
                    .map(|[part, count]| Ok((part.parse()?, number(count)?)))
                    .collect::<Result<_, ParseError>>()?;
                Ok(Event::Finished { errors })
            }
            _ => Err(ParseError),
        }
    }
}

fn parse_fault(part: Part, place: &str) -> Result<Fault, ParseError> {
    match (part, &words(place)[..]) {
        (Part::Cpu, ["processor", processor, "core", core]) => {
            Ok(Fault::Cpu { processor: number(processor)?, core: number(core)? })
        }
        (Part::Ram, ["offset", offset]) => Ok(Fault::Ram { offset: number(offset)? }),
        (Part::Gpu, _) => Ok(Fault::Gpu { place: place.to_owned() }),
        (Part::Ssd, _) => Ok(Fault::Ssd { place: place.to_owned() }),
        _ => Err(ParseError),
    }
}

fn words(text: &str) -> Vec<&str> {
    text.split_whitespace().collect()
}

fn number<T: FromStr>(text: &str) -> Result<T, ParseError> {
    text.parse().map_err(|_| ParseError)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The app relies on exactly these lines.
    #[test]
    fn every_event_survives_the_round_trip() {
        let name = "NVIDIA GeForce RTX 5060 Ti".to_owned();
        let place = "offset 1048576".to_owned();
        for (event, line) in [
            (Event::Started(Start::Cpu { threads: 16 }), "started cpu 16"),
            (Event::Started(Start::Gpu { name }), "started gpu NVIDIA GeForce RTX 5060 Ti"),
            (Event::Started(Start::Ram { bytes: 1 << 34 }), "started ram 17179869184"),
            (Event::Started(Start::Ssd { bytes: 1 << 32 }), "started ssd 4294967296"),
            (Event::Writing { percent: 37 }, "writing ssd 37"),
            (
                Event::Progress { part: Part::Cpu, amount: 1234, errors: 2 },
                "progress cpu 1234 errors 2",
            ),
            (Event::Error(Fault::Cpu { processor: 5, core: 2 }), "error cpu processor 5 core 2"),
            (Event::Error(Fault::Gpu { place: "block 17".to_owned() }), "error gpu block 17"),
            (Event::Error(Fault::Ram { offset: 4096 }), "error ram offset 4096"),
            (Event::Error(Fault::Ssd { place }), "error ssd offset 1048576"),
            (
                Event::Finished { errors: vec![(Part::Cpu, 0), (Part::Ram, 3)] },
                "finished cpu 0 ram 3",
            ),
            (Event::Finished { errors: vec![] }, "finished"),
        ] {
            assert_eq!(event.to_string(), line);
            assert_eq!(line.parse(), Ok(event));
        }
    }

    #[test]
    fn every_reason_survives_the_round_trip() {
        for part in Part::ALL {
            for reason in Reason::ALL {
                let event = Event::Failed { part, reason };
                assert_eq!(event.to_string().parse(), Ok(event));
            }
        }
    }

    #[test]
    fn rejects_lines_that_are_no_events() {
        for line in [
            "",
            "hello",
            "started",
            "started cpu",
            "started cpu many",
            "started fan 3",
            "writing cpu 3",
            "writing ssd 300",
            "progress cpu 5",
            "progress cpu 5 errors -1",
            "error cpu offset 5",
            "error ram offset",
            "failed gpu",
            "failed gpu tired",
            "finished cpu",
        ] {
            assert_eq!(line.parse::<Event>(), Err(ParseError), "{line}");
        }
    }

    #[test]
    fn foreign_text_stays_on_one_line() {
        let start = Start::Gpu { name: " Card\r\nfinished \0".to_owned() };
        assert_eq!(Event::Started(start).to_string(), "started gpu Card finished");
    }
}
