//! One line per second with all measured values. Separators follow the settings of Windows,
//! because Excel reads the file with these. The names are the same in all languages.

use std::fmt::Write as _;
use std::fs::{self, File};
use std::io::{self, Write};
use std::path::Path;

use temp_sensors::model::Channel;
use temp_sensors::sampler::Series;
use windows::Win32::Foundation::SYSTEMTIME;
use windows::Win32::Globalization::{LOCALE_SDECIMAL, LOCALE_SLIST};

use crate::present::unit;
use crate::system::locale_text;

pub struct CsvLog {
    file: File,
    day: u16,
    format: Format,
}

/// Characters between the columns and before the decimals.
struct Format {
    column: String,
    decimal: String,
}

impl Format {
    fn of_windows() -> Self {
        let decimal = locale_text(LOCALE_SDECIMAL).unwrap_or_else(|| ".".into());
        let column = locale_text(LOCALE_SLIST).unwrap_or_else(|| ",".into());
        // Both can be changed by hand. The same character for both would destroy the file.
        let column = if column == decimal { ";".into() } else { column };
        Self { column, decimal }
    }
}

impl CsvLog {
    /// A new file per recording and per day.
    pub fn create(folder: &Path, channels: &[Channel], now: &SYSTEMTIME) -> io::Result<Self> {
        fs::create_dir_all(folder)?;
        let name = format!(
            "{:04}-{:02}-{:02}_{:02}-{:02}-{:02}.csv",
            now.wYear, now.wMonth, now.wDay, now.wHour, now.wMinute, now.wSecond
        );
        let mut file = File::create_new(folder.join(name))?;
        let format = Format::of_windows();
        file.write_all(header(channels, &format).as_bytes())?;
        Ok(Self { file, day: now.wDay, format })
    }

    pub fn is_from_today(&self, now: &SYSTEMTIME) -> bool {
        self.day == now.wDay
    }

    pub fn append(&mut self, series: &[Series], now: &SYSTEMTIME) -> io::Result<()> {
        self.file.write_all(line(series, now, &self.format).as_bytes())
    }
}

/// The byte order mark tells Excel that the file is UTF-8.
fn header(channels: &[Channel], format: &Format) -> String {
    let mut text = String::from("\u{feff}time");
    for channel in channels {
        let name = match unit(channel.unit) {
            "" => channel.id.clone(),
            unit => format!("{} [{unit}]", channel.id),
        };
        let note = if channel.estimated { " estimated" } else { "" };
        let _ = write!(text, "{}{name}{note}", format.column);
    }
    text.push_str("\r\n");
    text
}

/// A missing value stays an empty field.
fn line(series: &[Series], now: &SYSTEMTIME, format: &Format) -> String {
    let mut text = format!(
        "{:04}-{:02}-{:02} {:02}:{:02}:{:02}{}{:03}",
        now.wYear,
        now.wMonth,
        now.wDay,
        now.wHour,
        now.wMinute,
        now.wSecond,
        format.decimal,
        now.wMilliseconds
    );
    for series in series {
        text.push_str(&format.column);
        if let Some(value) = series.now {
            // Three decimals are enough for volts, the coarsest rounding error is irrelevant.
            let value = (f64::from(value) * 1000.0).round() / 1000.0;
            text.push_str(&value.to_string().replace('.', &format.decimal));
        }
    }
    text.push_str("\r\n");
    text
}

#[cfg(test)]
mod tests {
    use super::*;
    use temp_sensors::model::Unit;

    #[test]
    fn writes_separators_of_windows_and_empty_fields() {
        let format = Format { column: ";".into(), decimal: ",".into() };
        let channels = [
            Channel::measured("cpu.temp", "", Unit::Celsius),
            Channel::measured("gpu.fps", "", Unit::FramesPerSecond),
            Channel::estimated("psu.load", "", Unit::Watt),
        ];
        assert_eq!(
            header(&channels, &format),
            "\u{feff}time;cpu.temp [°C];gpu.fps;psu.load [W] estimated\r\n"
        );
        let values = [Some(82.9), None, Some(298.0)].map(|now| Series { now, ..Series::default() });
        let now = SYSTEMTIME {
            wYear: 2026,
            wMonth: 12,
            wDay: 24,
            wHour: 9,
            wMinute: 5,
            wSecond: 7,
            wMilliseconds: 30,
            ..SYSTEMTIME::default()
        };
        assert_eq!(line(&values, &now, &format), "2026-12-24 09:05:07,030;82,9;;298\r\n");
        let format = Format { column: ",".into(), decimal: ".".into() };
        assert_eq!(line(&values, &now, &format), "2026-12-24 09:05:07.030,82.9,,298\r\n");
    }
}
