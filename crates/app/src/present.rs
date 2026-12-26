//! Turns measured series into texts, positions and curves for the UI.

use std::fmt::Write;

use temp_sensors::model::{Channel, Unit};
use temp_sensors::sampler::{HISTORY, Series};

use crate::catalog::{Area, Catalog, CurveSpec, Kind, Scale, Value};
use crate::digits;
use crate::settings::{Design, Settings};
use crate::texts::{Texts, fill};
use crate::{Reading, Trace};

/// Series of the last second together with the channel names.
pub struct Samples<'a> {
    pub channels: &'a [Channel],
    pub series: &'a [Series],
}

impl Samples<'_> {
    pub fn series(&self, id: &str) -> Option<&Series> {
        let index = self.channels.iter().position(|channel| channel.id == id)?;
        self.series.get(index)
    }

    pub fn now(&self, id: &str) -> Option<f32> {
        self.series(id)?.now
    }

    fn unit(&self, id: &str, texts: &Texts) -> &'static str {
        match self.channels.iter().find(|channel| channel.id == id) {
            Some(Channel { unit: Unit::Rpm, .. }) => texts.rpm,
            Some(channel) => unit(channel.unit),
            None => "",
        }
    }
}

/// Symbols that are the same in all languages, and `rpm`.
pub fn unit(unit: Unit) -> &'static str {
    match unit {
        Unit::Celsius => "°C",
        Unit::Watt => "W",
        Unit::Volt => "V",
        Unit::Ampere => "A",
        Unit::Megahertz => "MHz",
        Unit::Percent => "%",
        Unit::Rpm => "rpm",
        Unit::Megabyte => "MB",
        Unit::Gigabyte => "GB",
        Unit::Terabyte => "TB",
        Unit::MegabytePerSecond => "MB/s",
        Unit::Hours => "h",
        Unit::Milliseconds => "ms",
        Unit::FramesPerSecond | Unit::Count | Unit::Flag => "",
    }
}

/// Start and end of the scale, and up to two limits on it.
fn scale(
    value: &Value,
    samples: &Samples,
    threshold: Option<f32>,
) -> Option<(f32, f32, [Option<f32>; 2])> {
    match value.scale {
        Scale::None => None,
        Scale::Range(min, max) => Some((min, max, [threshold, None])),
        Scale::Limit => {
            let limit = samples.now(&format!("{}.limit", value.id)).filter(|limit| *limit > 0.0)?;
            Some((0.0, limit, [None, None]))
        }
        Scale::Rail(rail) => {
            let at = |share: f32| rail.nominal * (1.0 + share);
            let edges = [Some(at(-rail.tolerance)), Some(at(rail.tolerance))];
            Some((at(-1.4 * rail.tolerance), at(1.4 * rail.tolerance), edges))
        }
    }
}

fn is_alarm(value: &Value, now: f32, threshold: Option<f32>) -> bool {
    match value.scale {
        Scale::Rail(rail) => (now / rail.nominal - 1.0).abs() > rail.tolerance,
        _ => threshold.is_some_and(|threshold| now >= threshold),
    }
}

pub fn reading(value: &Value, samples: &Samples, settings: &Settings, texts: &Texts) -> Reading {
    if let Kind::Flags(flags) = &value.kind {
        return flags_reading(value, flags, samples, texts);
    }
    let empty = Series::default();
    let series = samples.series(&value.id).unwrap_or(&empty);
    let threshold = settings.threshold(value);
    let scale = scale(value, samples, threshold);
    let unit = samples.unit(&value.id, texts);

    let mut reading = Reading {
        label: match (value.scale, scale) {
            (Scale::Limit, Some((_, limit, _))) => {
                format!("{} / {} {unit}", value.label, texts.number(limit, 0)).into()
            }
            _ => value.label.as_str().into(),
        },
        limit_a: -1.0,
        limit_b: -1.0,
        ..Reading::default()
    };
    let position = |v: f32, (min, max, _): (f32, f32, _)| ((v - min) / (max - min)).clamp(0.0, 1.0);
    if let Some(scale) = scale {
        reading.has_scale = true;
        reading.limit_a = scale.2[0].map_or(-1.0, |limit| position(limit, scale));
        reading.limit_b = scale.2[1].map_or(-1.0, |limit| position(limit, scale));
    }

    let Some(now) = series.now else {
        reading.missing = true;
        reading.words = true;
        reading.number = if value.kind == Kind::Game { "–" } else { texts.not_available }.into();
        reading.remark = texts.sensor_silent.into();
        return reading;
    };
    let (min, max) = (series.min.unwrap_or(now), series.max.unwrap_or(now));
    let stopped = matches!(value.kind, Kind::Fan | Kind::Header) && now == 0.0;
    if stopped {
        // A header without a fan reads 0 as well. Only a fan that has turned before stands still.
        let never_turned = value.kind == Kind::Header && max == 0.0;
        reading.number = if never_turned { texts.no_signal } else { texts.stopped }.into();
        reading.words = true;
    } else {
        reading.number = texts.number(now, value.decimals).into();
        reading.unit = unit.into();
    }
    if value.kind != Kind::Slow && !(stopped && max == 0.0) {
        reading.low = texts.number(min, value.decimals).into();
        reading.high = texts.number(max, value.decimals).into();
    }
    reading.alarm = is_alarm(value, now, threshold);
    if let Some(scale) = scale {
        reading.start = position(min, scale);
        reading.end = position(max, scale);
        reading.position = position(now, scale);
    }
    if let Some(threshold) = threshold {
        let distance = texts.number((now - threshold).abs(), value.decimals);
        let is_zero = distance.trim_matches(['0', ',', '.']).is_empty();
        let distance = format!("{distance} {unit}");
        let limit = format!("{} {unit}", texts.plain(threshold));
        reading.remark = match reading.alarm {
            true if is_zero => fill(texts.threshold_reached, &[&limit]),
            true => fill(texts.above_threshold, &[&distance]),
            false => fill(texts.headroom, &[&distance, &limit]),
        }
        .into();
    }
    match settings.design {
        Design::Calm | Design::Bench => reading.room = digits::room(&reading.number),
        Design::Racing => (reading.shape, reading.shape_width) = digits::shape(&reading.number),
    }
    reading
}

fn flags_reading(
    value: &Value,
    flags: &[(&str, &str)],
    samples: &Samples,
    texts: &Texts,
) -> Reading {
    let states = flags.iter().filter_map(|(id, name)| Some((samples.now(id)?, *name)));
    let states: Vec<_> = states.collect();
    let active: Vec<&str> =
        states.iter().filter(|(state, _)| *state > 0.0).map(|(_, name)| *name).collect();
    Reading {
        label: value.label.as_str().into(),
        number: match (states.is_empty(), active.is_empty()) {
            (true, _) => texts.not_available.into(),
            (false, true) => texts.none.into(),
            (false, false) => active.join(", ").into(),
        },
        words: true,
        missing: states.is_empty(),
        limit_a: -1.0,
        limit_b: -1.0,
        ..Reading::default()
    }
}

pub fn trace(curve: &CurveSpec, samples: &Samples, alarm: bool, design: Design) -> Trace {
    let Some(series) = samples.series(&curve.id) else {
        return Trace { missing: true, ..Trace::default() };
    };
    let y = |v: f32| 100.0 - ((v - curve.min) / (curve.max - curve.min)).clamp(0.0, 1.0) * 100.0;
    let first = HISTORY - series.history.len();
    let mut trace = Trace { alarm, missing: series.now.is_none(), ..Trace::default() };
    let mut commands = String::with_capacity(HISTORY * 11);
    let mut area = String::new();
    let mut drawing = false;
    for (index, value) in series.history.iter().enumerate() {
        let Some(value) = value else {
            drawing = false;
            continue;
        };
        let (x, y) = (first + index, y(*value));
        // Writing to a string cannot fail.
        let _ = write!(commands, "{}{x} {y:.1}", if drawing { "L" } else { "M" });
        if design == Design::Racing {
            // Every gap in the curve is a gap in the area as well.
            if !drawing {
                close(&mut area, trace.end_x);
                let _ = write!(area, "M{x} 100");
            }
            let _ = write!(area, "L{x} {y:.1}");
        }
        drawing = true;
        (trace.has_end, trace.end_x, trace.end_y) = (true, x as f32, y);
    }
    close(&mut area, trace.end_x);
    trace.commands = commands.into();
    trace.area = area.into();
    trace
}

/// Leads the outline below a curve back to the bottom.
fn close(area: &mut String, x: f32) {
    if !area.is_empty() {
        let _ = write!(area, "L{x} 100Z");
    }
}

/// Sensors that delivered values since the start and do not any more.
pub fn failed_sensors(catalog: &Catalog, samples: &Samples) -> usize {
    catalog
        .values
        .iter()
        .filter(|value| !matches!(value.kind, Kind::Game | Kind::Flags(_)))
        .filter_map(|value| samples.series(&value.id))
        .filter(|series| series.now.is_none() && series.max.is_some())
        .count()
}

/// Short text of the most important warning for title bar and tray.
pub fn warning(catalog: &Catalog, readings: &[Reading]) -> Option<String> {
    let mut alarms = catalog.values.iter().zip(readings).filter(|(_, reading)| reading.alarm);
    let (value, first) = alarms.next()?;
    let owner = if value.area == Area::Ssd { "SSD" } else { catalog.name(value.area) };
    let mut text = format!("{owner} {} {}", first.number, first.unit);
    match alarms.count() {
        0 => {}
        1 => text = format!("{text} {}", catalog.texts.one_more),
        more => text = format!("{text} {}", fill(catalog.texts.more, &[&more.to_string()])),
    }
    Some(text)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::catalog::Hardware;
    use crate::texts::Language;

    fn series(values: &[Option<f32>]) -> Series {
        let known = || values.iter().flatten().copied();
        Series {
            now: *values.last().unwrap(),
            min: known().reduce(f32::min),
            max: known().reduce(f32::max),
            history: values.iter().copied().collect(),
        }
    }

    fn read(id: &str, channels: &[(&str, Unit, &[Option<f32>])]) -> Reading {
        let texts = Language::German.texts();
        let names: Vec<Channel> =
            channels.iter().map(|(id, unit, _)| Channel::measured(*id, "", *unit)).collect();
        let needed =
            ["cpu.temp", "cpu.tdc", "gpu.power", "gpu.fps", "gpu.limited.idle", "board.temp"]
                .map(|id| Channel::measured(id, "", Unit::Celsius));
        let all = [names.as_slice(), &needed].concat();
        let catalog = Catalog::new(&Hardware::default(), &all, texts);
        let values: Vec<Series> = channels.iter().map(|(.., values)| series(values)).collect();
        let samples = Samples { channels: &names, series: &values };
        reading(catalog.value(id).unwrap(), &samples, &Settings::default(), texts)
    }

    #[test]
    fn temperature_below_and_above_the_threshold() {
        let values = |now| [Some(40.0), Some(now)];
        let cool = read("cpu.temp", &[("cpu.temp", Unit::Celsius, &values(82.94))]);
        assert_eq!((cool.number.as_str(), cool.unit.as_str()), ("82,9", "°C"));
        assert_eq!((cool.low.as_str(), cool.high.as_str()), ("40,0", "82,9"));
        assert_eq!(cool.remark, "2,1 °C Spielraum bis 85 °C");
        assert!(!cool.alarm && cool.has_scale);
        assert_eq!((cool.start, cool.limit_a, cool.limit_b), (0.25, 0.8125, -1.0));

        let hot = read("cpu.temp", &[("cpu.temp", Unit::Celsius, &values(88.0))]);
        assert!(hot.alarm);
        assert_eq!(hot.remark, "Warnung: 3,0 °C über der Schwelle");
        let exact = read("cpu.temp", &[("cpu.temp", Unit::Celsius, &values(85.0))]);
        assert_eq!(exact.remark, "Warnung: Schwelle 85 °C erreicht");
    }

    #[test]
    fn missing_value_is_never_a_number() {
        let gone = read("cpu.temp", &[("cpu.temp", Unit::Celsius, &[Some(40.0), None])]);
        assert!(gone.missing && !gone.alarm);
        assert_eq!(gone.number, "nicht verfügbar");
        assert_eq!(gone.low, "");
        assert_eq!(read("cpu.temp", &[]).number, "nicht verfügbar");
        assert_eq!(read("gpu.fps", &[]).number, "–");
    }

    #[test]
    fn limit_from_the_hardware_becomes_scale_and_label() {
        let power: (&str, Unit, &[Option<f32>]) = ("cpu.ppt", Unit::Watt, &[Some(71.0)]);
        let reading = read("cpu.ppt", &[power, ("cpu.ppt.limit", Unit::Watt, &[Some(142.0)])]);
        assert_eq!((reading.label.as_str(), reading.position), ("PPT / 142 W", 0.5));
        let unknown = read("cpu.ppt", &[power]);
        assert_eq!((unknown.label.as_str(), unknown.has_scale), ("PPT", false));
    }

    #[test]
    fn rail_outside_of_five_percent_is_an_alarm() {
        let rail = |now| read("psu.12v", &[("psu.12v", Unit::Volt, &[Some(now)])]);
        assert!(!rail(12.096).alarm);
        assert!(!rail(11.45).alarm);
        assert!(rail(11.3).alarm);
        assert!(rail(12.7).alarm);
        assert!((rail(12.0).position - 0.5).abs() < 0.001);
    }

    #[test]
    fn standing_fan_and_empty_header() {
        let fan = |id, values: &[Option<f32>]| read(id, &[(id, Unit::Rpm, values)]);
        assert_eq!(fan("board.fan.1", &[Some(0.0)]).number, "steht");
        assert_eq!(fan("board.fan.4", &[Some(0.0)]).number, "kein Signal");
        let stopped = fan("board.fan.4", &[Some(900.0), Some(0.0)]);
        assert_eq!((stopped.number.as_str(), stopped.high.as_str()), ("steht", "900"));
        assert!(stopped.words && !fan("board.fan.4", &[Some(900.0)]).words);
    }

    #[test]
    fn active_limits_are_listed() {
        let on: &[Option<f32>] = &[Some(1.0)];
        let off: &[Option<f32>] = &[Some(0.0)];
        let flags = |power, voltage| {
            read(
                "gpu.limited",
                &[
                    ("gpu.limited.power", Unit::Flag, power),
                    ("gpu.limited.voltage", Unit::Flag, voltage),
                ],
            )
            .number
        };
        assert_eq!(flags(on, on), "Leistung, Spannung");
        assert_eq!(flags(off, off), "keine");
        assert!(read("gpu.limited", &[]).missing);
    }

    #[test]
    fn curve_ends_at_the_right_edge_and_keeps_gaps() {
        let curve =
            CurveSpec { id: "a".into(), label: String::new(), min: 0.0, max: 10.0, shown: true };
        let channels = [Channel::measured("a", "", Unit::Watt)];
        let values = [series(&[Some(0.0), None, Some(5.0), Some(20.0)])];
        let samples = Samples { channels: &channels, series: &values };
        let trace = trace(&curve, &samples, false, Design::Racing);
        assert_eq!(trace.commands, "M56 100.0M58 50.0L59 0.0");
        assert_eq!(trace.area, "M56 100L56 100.0L56 100ZM58 100L58 50.0L59 0.0L59 100Z");
        assert_eq!((trace.end_x, trace.end_y), (59.0, 0.0));
    }
}
