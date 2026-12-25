//! Text file for bug reports. The user saves it, reads it and attaches it by hand.
//!
//! It names models and raw values. User name, folders, serial numbers and drive letters stay
//! out of it.

use std::fmt::Write as _;
use std::io::{self, Write as _};
use std::path::Path;

use temp_sensors::platform;
use windows::Win32::System::SystemInformation::GetLocalTime;

use crate::catalog::Hardware;
use crate::present::{Samples, unit};
use crate::view::Status;

pub fn text(hardware: &Hardware, status: &Status, samples: &Samples) -> String {
    let processor = platform::processor();
    let board = platform::mainboard();
    let mut text = format!("Temp Monitor {}\n", env!("CARGO_PKG_VERSION"));
    let mut line = |name: &str, value: &str| {
        // Writing to a string cannot fail.
        let _ = writeln!(text, "{name}: {value}");
    };
    let answer = |yes: bool| if yes { "yes" } else { "no" };
    line("Windows build", platform::windows_build().as_deref().unwrap_or("unknown"));
    line("Processor", &processor.name);
    let numbers = format!("{:#x}, model {:#x}", processor.family, processor.model);
    line("Processor family", &numbers);
    line("Processor checked", answer(hardware.cpu_is_checked));
    line("Mainboard maker", board.map_or("unknown", |board| &board.manufacturer));
    line("Mainboard", board.map_or("unknown", |board| &board.product));
    line("Graphics card", &hardware.gpu);
    line("Graphics card checked", answer(hardware.gpu_is_checked));
    for (model, _) in &hardware.drives {
        line("Drive", model);
    }
    line("Administrator rights", answer(status.elevated));
    line("PawnIO", answer(status.pawnio));
    text.push_str("\nid | unit | now | min | max\n");
    for (channel, series) in samples.channels.iter().zip(samples.series) {
        let number = |value: Option<f32>| value.map_or("-".to_owned(), |value| value.to_string());
        let _ = writeln!(
            text,
            "{} | {} | {} | {} | {}",
            channel.id,
            unit(channel.unit),
            number(series.now),
            number(series.min),
            number(series.max)
        );
    }
    text
}

/// Every file gets its own name, so that nothing is overwritten.
pub fn save(folder: &Path, text: &str) -> io::Result<()> {
    std::fs::create_dir_all(folder)?;
    let now = unsafe { GetLocalTime() };
    let name = format!(
        "diagnosis_{:04}-{:02}-{:02}_{:02}-{:02}-{:02}.txt",
        now.wYear, now.wMonth, now.wDay, now.wHour, now.wMinute, now.wSecond
    );
    let mut file = std::fs::File::create_new(folder.join(name))?;
    file.write_all(text.replace('\n', "\r\n").as_bytes())
}

#[cfg(test)]
mod tests {
    use super::*;
    use temp_sensors::model::{Channel, Unit};
    use temp_sensors::sampler::Series;

    #[test]
    fn contains_models_and_values_but_nothing_personal() {
        let hardware = Hardware {
            gpu: "RTX 5060 Ti".into(),
            drives: vec![("990 PRO 1TB".into(), "X: Y:".into())],
            ..Hardware::default()
        };
        let channels = [Channel::measured("cpu.temp", "", Unit::Celsius)];
        let series = [Series { now: Some(61.5), min: None, max: Some(70.0), ..Series::default() }];
        let samples = Samples { channels: &channels, series: &series };
        let text = text(&hardware, &Status::default(), &samples);
        assert!(text.contains("Graphics card: RTX 5060 Ti\n"));
        assert!(text.contains("Drive: 990 PRO 1TB\n"));
        assert!(text.contains("cpu.temp | °C | 61.5 | - | 70\n"));
        assert!(!text.contains("X:"));
        for variable in ["USERNAME", "COMPUTERNAME", "USERPROFILE"] {
            if let Ok(private) = std::env::var(variable) {
                assert!(!text.contains(&private), "{variable}");
            }
        }
    }
}
