//! Command line of the stress program. The app builds it with [`Plan::arguments`].

use std::fmt::{self, Display, Formatter};
use std::time::Duration;

use crate::event::Part;

/// Longest run. Protects against a typing error that keeps a PC under load for years.
const MAX_SECONDS: u32 = 7 * 24 * 60 * 60;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Plan {
    pub duration: Duration,
    pub cpu: bool,
    pub gpu: bool,
    pub ram: bool,
    /// Letter of the drive to test.
    pub ssd: Option<char>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ArgumentError {
    Unknown(String),
    Repeated(String),
    /// `--seconds` is missing or not a whole number in the allowed range.
    Seconds,
    /// `--ssd` needs one letter.
    Drive,
    NoPart,
}

impl Display for ArgumentError {
    fn fmt(&self, f: &mut Formatter<'_>) -> fmt::Result {
        match self {
            ArgumentError::Unknown(text) => write!(f, "unknown argument: {text}"),
            ArgumentError::Repeated(text) => write!(f, "argument given twice: {text}"),
            ArgumentError::Seconds => write!(f, "--seconds needs a number from 1 to {MAX_SECONDS}"),
            ArgumentError::Drive => write!(f, "--ssd needs a drive letter"),
            ArgumentError::NoPart => write!(f, "nothing to test"),
        }
    }
}

impl std::error::Error for ArgumentError {}

impl Plan {
    pub const USAGE: &'static str =
        "temp-monitor-stress.exe --seconds 600 [--cpu] [--gpu] [--ram] [--ssd C]";

    /// Takes the arguments without the program name.
    pub fn parse(arguments: impl IntoIterator<Item = String>) -> Result<Self, ArgumentError> {
        let mut seconds = None;
        let mut plan =
            Plan { duration: Duration::ZERO, cpu: false, gpu: false, ram: false, ssd: None };
        let mut arguments = arguments.into_iter();
        while let Some(argument) = arguments.next() {
            let repeated = match argument.as_str() {
                "--seconds" => {
                    let value = arguments.next().and_then(|text| text.parse().ok());
                    let value = value.filter(|value| (1..=MAX_SECONDS).contains(value));
                    seconds.replace(value.ok_or(ArgumentError::Seconds)?).is_some()
                }
                "--cpu" => std::mem::replace(&mut plan.cpu, true),
                "--gpu" => std::mem::replace(&mut plan.gpu, true),
                "--ram" => std::mem::replace(&mut plan.ram, true),
                "--ssd" => {
                    let letter = arguments.next().and_then(|text| drive_letter(&text));
                    plan.ssd.replace(letter.ok_or(ArgumentError::Drive)?).is_some()
                }
                _ => return Err(ArgumentError::Unknown(argument)),
            };
            if repeated {
                return Err(ArgumentError::Repeated(argument));
            }
        }
        plan.duration = Duration::from_secs(seconds.ok_or(ArgumentError::Seconds)?.into());
        if plan.parts().is_empty() {
            return Err(ArgumentError::NoPart);
        }
        Ok(plan)
    }

    /// The reverse of [`Plan::parse`], in whole seconds.
    pub fn arguments(&self) -> Vec<String> {
        let mut arguments = vec!["--seconds".to_owned(), self.duration.as_secs().to_string()];
        for part in self.parts() {
            arguments.push(format!("--{part}"));
            if part == Part::Ssd {
                arguments.extend(self.ssd.map(String::from));
            }
        }
        arguments
    }

    pub fn parts(&self) -> Vec<Part> {
        let wanted = |part: &Part| match part {
            Part::Cpu => self.cpu,
            Part::Gpu => self.gpu,
            Part::Ram => self.ram,
            Part::Ssd => self.ssd.is_some(),
        };
        Part::ALL.into_iter().filter(wanted).collect()
    }
}

fn drive_letter(text: &str) -> Option<char> {
    let mut letters = text.chars();
    let letter = letters.next().filter(char::is_ascii_alphabetic)?;
    letters.next().is_none().then(|| letter.to_ascii_uppercase())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn parse(line: &str) -> Result<Plan, ArgumentError> {
        Plan::parse(line.split_whitespace().map(str::to_owned))
    }

    #[test]
    fn arguments_and_plan_match() {
        let plan = parse("--ssd d --seconds 600 --cpu").unwrap();
        let expected = Plan {
            duration: Duration::from_secs(600),
            cpu: true,
            gpu: false,
            ram: false,
            ssd: Some('D'),
        };
        assert_eq!(plan, expected);
        assert_eq!(plan.arguments().join(" "), "--seconds 600 --cpu --ssd D");

        let all = parse("--seconds 1 --cpu --gpu --ram --ssd C").unwrap();
        assert_eq!(all.parts(), Part::ALL);
        assert_eq!(Plan::parse(all.arguments()), Ok(all));
    }

    #[test]
    fn invalid_arguments_start_nothing() {
        use ArgumentError::*;
        for (line, error) in [
            ("", Seconds),
            ("--cpu", Seconds),
            ("--cpu --seconds", Seconds),
            ("--cpu --seconds 0", Seconds),
            ("--cpu --seconds -5", Seconds),
            ("--cpu --seconds 604801", Seconds),
            ("--seconds 5", NoPart),
            ("--seconds 5 --ssd", Drive),
            ("--seconds 5 --ssd C:", Drive),
            ("--seconds 5 --ssd 1", Drive),
            ("--seconds 5 --cpu --cpu", Repeated("--cpu".to_owned())),
            ("--seconds 5 --cpu --seconds 6", Repeated("--seconds".to_owned())),
            ("--seconds 5 --cpu fast", Unknown("fast".to_owned())),
        ] {
            assert_eq!(parse(line), Err(error), "{line}");
        }
    }
}
