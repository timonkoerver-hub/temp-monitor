//! What the widget shows: names, decimals, scales, curves and the order of the lists.
//! The sensor crate decides what is measured, this file only how it appears.

use std::ops::RangeInclusive;

use serde::{Deserialize, Serialize};
use temp_sensors::model::Channel;
use temp_sensors::monitors::psu::{RAILS, Rail};

use crate::texts::{Texts, fill};

/// The panels. Which of them exist depends on the hardware, see [`Catalog::panel`].
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Area {
    Cpu,
    Gpu,
    Ssd,
    Board,
    Psu,
    Stress,
}

impl Area {
    pub const ALL: [Area; 6] =
        [Area::Cpu, Area::Gpu, Area::Ssd, Area::Board, Area::Psu, Area::Stress];
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Scale {
    None,
    Range(f32, f32),
    /// From 0 to the channel with the suffix `.limit`.
    Limit,
    Rail(Rail),
}

#[derive(Debug, Clone, PartialEq)]
pub enum Kind {
    Measured,
    /// Changes over months. Minimum and maximum since start would say nothing.
    Slow,
    /// Only exists while a game is running. Its absence is not a failure.
    Game,
    Fan,
    /// Fan header that may have nothing connected.
    Header,
    /// Names of the active flags, each with the id of its channel.
    Flags(Vec<(&'static str, &'static str)>),
}

#[derive(Debug, Clone, PartialEq)]
pub struct Value {
    pub id: String,
    pub area: Area,
    pub label: String,
    pub decimals: usize,
    pub scale: Scale,
    /// Default threshold. The settings can change it.
    pub threshold: Option<f32>,
    pub kind: Kind,
}

impl Value {
    fn scale(mut self, scale: Scale) -> Self {
        self.scale = scale;
        self
    }

    fn percent(self) -> Self {
        self.scale(Scale::Range(0.0, 100.0))
    }

    fn threshold(mut self, threshold: f32) -> Self {
        self.threshold = Some(threshold);
        self.scale(Scale::Range(20.0, 100.0))
    }

    fn kind(mut self, kind: Kind) -> Self {
        self.kind = kind;
        self
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct CurveSpec {
    pub id: String,
    pub label: String,
    pub min: f32,
    pub max: f32,
    pub shown: bool,
}

#[derive(Debug, Clone, PartialEq)]
pub enum Block {
    /// Title above the list. `None`: the list starts with the column titles only.
    Values { title: Option<&'static str>, first_column: String, ids: Vec<String> },
    /// One line per core. Columns: title and last part of the id.
    Cores { key: &'static str, title: &'static str, columns: Vec<(&'static str, &'static str)> },
}

#[derive(Debug, Clone, PartialEq)]
pub struct DriveSpec {
    pub name: String,
    /// Drive letters, for labels in the settings.
    pub short: String,
    pub main: String,
    pub sides: Vec<(String, String)>,
}

#[derive(Debug, Clone, PartialEq)]
pub struct PanelSpec {
    pub area: Area,
    pub subtitle: String,
    /// The values were never compared with another program on such hardware.
    pub beta: bool,
    pub main: String,
    /// Label and id of the values next to the main value.
    pub sides: Vec<(String, String)>,
    pub drives: Vec<DriveSpec>,
    pub curves: Vec<CurveSpec>,
    pub blocks: Vec<Block>,
    /// Label of the button that opens the list.
    pub more: &'static str,
}

impl PanelSpec {
    fn new(area: Area, subtitle: String, main: &str) -> Self {
        Self {
            area,
            subtitle,
            beta: false,
            main: main.into(),
            sides: Vec::new(),
            drives: Vec::new(),
            curves: Vec::new(),
            blocks: Vec::new(),
            more: "",
        }
    }
}

/// Facts that are only known at run time.
#[derive(Debug, Clone, Default)]
pub struct Hardware {
    pub cpu: String,
    pub cpu_is_checked: bool,
    pub gpu: String,
    pub gpu_is_checked: bool,
    pub board: String,
    /// Model and letters, for example `990 PRO 1TB` and `C: E:`.
    pub drives: Vec<(String, String)>,
    /// Limits that the hardware reports, for scales and thresholds.
    pub cpu_temperature_limit: Option<f32>,
    pub cpu_power_limit: Option<f32>,
    pub gpu_power_limit: Option<f32>,
}

#[derive(Debug, Clone)]
pub struct Catalog {
    pub texts: &'static Texts,
    pub values: Vec<Value>,
    pub panels: Vec<PanelSpec>,
    pub cores: usize,
}

impl Catalog {
    /// Values without a channel do not exist on this hardware and appear nowhere.
    pub fn new(hardware: &Hardware, channels: &[Channel], texts: &'static Texts) -> Self {
        let exists = |id: &str| channels.iter().any(|channel| channel.id == id);
        let mut catalog = Self::complete(hardware, channels, texts);
        catalog.values.retain(|value| match &value.kind {
            Kind::Flags(flags) => flags.iter().any(|(id, _)| exists(id)),
            _ => exists(&value.id),
        });
        // A bar needs an end.
        for value in &mut catalog.values {
            if value.scale == Scale::Limit && !exists(&format!("{}.limit", value.id)) {
                value.scale = Scale::None;
            }
        }
        for panel in &mut catalog.panels {
            panel.sides.retain(|(_, id)| exists(id));
            panel.curves.retain(|curve| exists(&curve.id));
            for block in &mut panel.blocks {
                match block {
                    Block::Values { ids, .. } => {
                        ids.retain(|id| catalog.values.iter().any(|value| value.id == *id));
                    }
                    Block::Cores { columns, .. } => {
                        columns.retain(|(_, name)| exists(&format!("cpu.core.1.{name}")));
                    }
                }
            }
            panel.blocks.retain(|block| match block {
                Block::Values { ids, .. } => !ids.is_empty(),
                Block::Cores { columns, .. } => !columns.is_empty(),
            });
            if !exists(&panel.main) {
                let fallback = match panel.area {
                    Area::Cpu => "cpu.load",
                    Area::Gpu => "gpu.fps",
                    _ => continue,
                };
                panel.main = fallback.into();
                panel.sides.retain(|(_, id)| id != fallback);
            }
        }
        // The estimate adds up CPU and graphics card. Without one of them it never has a value.
        let has_estimate = exists("cpu.ppt") && exists("gpu.power");
        catalog.panels.retain(|panel| match panel.area {
            Area::Stress => true,
            Area::Psu => has_estimate || exists(RAILS[0].id),
            _ => exists(&panel.main),
        });
        catalog.values.retain(|value| catalog.panels.iter().any(|panel| panel.area == value.area));
        catalog
    }

    /// Everything that the app can show, whether this PC has it or not.
    pub(crate) fn complete(
        hardware: &Hardware,
        channels: &[Channel],
        texts: &'static Texts,
    ) -> Self {
        // Highest number in ids such as `cpu.core.16.load`.
        let highest = |before: &str, after: &str| {
            let number = |channel: &Channel| -> Option<usize> {
                channel.id.strip_prefix(before)?.strip_suffix(after)?.parse().ok()
            };
            channels.iter().filter_map(number).max().unwrap_or(0)
        };
        let cores = highest("cpu.core.", ".load");
        let fans = highest("gpu.fan.", ".rpm").max(highest("gpu.fan.", ".speed"));
        let mut values = Vec::new();
        let has_currents = channels.iter().any(|channel| channel.id == "cpu.tdc");
        let panels = vec![
            cpu(&mut values, hardware, texts, 1..=cores, has_currents),
            gpu(&mut values, hardware, texts, 1..=fans),
            ssd(&mut values, hardware, texts),
            board(&mut values, hardware, texts),
            psu(&mut values, hardware, texts),
            PanelSpec::new(Area::Stress, String::new(), ""),
        ];
        Self { texts, values, panels, cores }
    }

    pub fn panel(&self, area: Area) -> Option<&PanelSpec> {
        self.panels.iter().find(|panel| panel.area == area)
    }

    /// Panels of this PC in the order of [`Area::ALL`].
    pub fn areas(&self) -> impl Iterator<Item = Area> {
        self.panels.iter().map(|panel| panel.area)
    }

    pub fn name(&self, area: Area) -> &'static str {
        self.texts.areas[area as usize]
    }

    pub fn index(&self, id: &str) -> Option<usize> {
        self.values.iter().position(|value| value.id == id)
    }

    pub fn value(&self, id: &str) -> Option<&Value> {
        self.values.iter().find(|value| value.id == id)
    }
}

fn value(area: Area, id: impl Into<String>, label: &str, decimals: usize) -> Value {
    Value {
        id: id.into(),
        area,
        label: label.into(),
        decimals,
        scale: Scale::None,
        threshold: None,
        kind: Kind::Measured,
    }
}

fn curve(id: &str, label: &str, range: (f32, f32), shown: bool) -> CurveSpec {
    CurveSpec { id: id.into(), label: label.into(), min: range.0, max: range.1, shown }
}

fn sides(entries: &[(&str, &str)]) -> Vec<(String, String)> {
    entries.iter().map(|(label, id)| (label.to_string(), id.to_string())).collect()
}

fn list(title: Option<&'static str>, ids: &[&str]) -> Block {
    Block::Values {
        title,
        first_column: String::new(),
        ids: ids.iter().map(|id| id.to_string()).collect(),
    }
}

fn cpu(
    values: &mut Vec<Value>,
    hardware: &Hardware,
    t: &'static Texts,
    cores: RangeInclusive<usize>,
    has_currents: bool,
) -> PanelSpec {
    let v = |id: &str, label: &str, decimals| value(Area::Cpu, id, label, decimals);
    // A little before the processor slows itself down.
    let threshold = hardware.cpu_temperature_limit.map_or(85.0, |limit| limit - 5.0);
    // PPT is a term of AMD and only means something next to the other two limits.
    let package = if has_currents { "PPT" } else { t.power };
    values.extend([
        v("cpu.temp", t.temperature, 1).threshold(threshold),
        v("cpu.load", t.usage, 0).percent(),
        v("cpu.ppt", package, 1).scale(Scale::Limit),
        v("cpu.tdc", "TDC", 0).scale(Scale::Limit),
        v("cpu.edc", "EDC", 0).scale(Scale::Limit),
        v("cpu.voltage", t.voltage, 3),
        v("cpu.soc.voltage", t.soc_voltage, 3),
        v("cpu.fclk", "Infinity Fabric", 0),
        v("cpu.uclk", t.memory_controller, 0),
        v("cpu.mclk", t.memory_clock, 0),
        v("cpu.ram", "RAM", 1).scale(Scale::Limit),
        v("cpu.clock", t.highest_clock, 0),
        v("cpu.power", t.cores_and_cache, 1),
        v("cpu.soc.power", t.soc_power, 1),
        v("cpu.vddp.voltage", "VDDP", 3),
        v("cpu.vddg.ccd.voltage", "VDDG CCD", 3),
        v("cpu.vddg.iod.voltage", "VDDG IOD", 3),
    ]);
    for core in cores {
        let v = |name: &str, decimals| v(&format!("cpu.core.{core}.{name}"), "", decimals);
        values.extend([
            v("clock", 0),
            v("power", 1),
            v("load", 0),
            v("temp", 1),
            v("voltage", 3),
            v("active", 0),
        ]);
    }
    let power = hardware.cpu_power_limit.unwrap_or(142.0);
    PanelSpec {
        beta: !hardware.cpu_is_checked,
        sides: sides(&[(t.usage, "cpu.load"), (t.power, "cpu.ppt")]),
        curves: vec![
            curve("cpu.temp", t.temperature, (30.0, threshold + 10.0), true),
            curve("cpu.load", t.usage, (0.0, 100.0), true),
            curve("cpu.ppt", t.power, (0.0, power), false),
        ],
        blocks: vec![
            list(
                None,
                &[
                    "cpu.ppt",
                    "cpu.tdc",
                    "cpu.edc",
                    "cpu.voltage",
                    "cpu.soc.voltage",
                    "cpu.fclk",
                    "cpu.uclk",
                    "cpu.mclk",
                    "cpu.ram",
                ],
            ),
            Block::Cores {
                key: "cpu.cores",
                title: t.cores,
                columns: vec![(t.clock, "clock"), (t.power, "power"), (t.load, "load")],
            },
            Block::Cores {
                key: "cpu.cores.more",
                title: t.cores_more,
                columns: vec![
                    (t.temperature, "temp"),
                    (t.voltage, "voltage"),
                    (t.active, "active"),
                ],
            },
            list(
                Some(t.more_values),
                &[
                    "cpu.clock",
                    "cpu.power",
                    "cpu.soc.power",
                    "cpu.vddp.voltage",
                    "cpu.vddg.ccd.voltage",
                    "cpu.vddg.iod.voltage",
                ],
            ),
        ],
        ..PanelSpec::new(Area::Cpu, hardware.cpu.clone(), "cpu.temp")
    }
}

fn gpu(
    values: &mut Vec<Value>,
    hardware: &Hardware,
    t: &'static Texts,
    fans: RangeInclusive<usize>,
) -> PanelSpec {
    let v = |id: &str, label: &str, decimals| value(Area::Gpu, id, label, decimals);
    let limits = vec![
        ("gpu.limited.temp", t.temperature),
        ("gpu.limited.power", t.power),
        ("gpu.limited.voltage", t.voltage),
        ("gpu.limited.idle", t.idle),
    ];
    values.extend([
        v("gpu.temp", t.temperature, 0).threshold(83.0),
        v("gpu.fps", "FPS", 0).kind(Kind::Game),
        v("gpu.load", t.load, 0).percent(),
        v("gpu.power", t.power, 0).scale(Scale::Limit),
        v("gpu.hotspot", "Hotspot", 1).threshold(95.0),
        v("gpu.memory.temp", t.memory, 0).threshold(95.0),
        v("gpu.clock", t.core_clock, 0),
        v("gpu.memory.clock", t.video_memory_clock, 0),
        v("gpu.voltage", t.voltage, 3),
        v("gpu.vram", "VRAM", 0).scale(Scale::Limit),
        v("gpu.fb.load", "FB", 0).percent(),
        v("gpu.video.load", "VID", 0).percent(),
        v("gpu.bus.load", "BUS", 0).percent(),
        v("gpu.limited", t.limited, 0).kind(Kind::Flags(limits)),
        v("gpu.frametime", t.frame_time, 1).kind(Kind::Game),
        v("gpu.fps.average", t.average, 0).kind(Kind::Game),
        v("gpu.fps.low1", "1 % Low", 0).kind(Kind::Game),
        v("gpu.fps.low01", &format!("{} % Low", t.number(0.1, 1)), 0).kind(Kind::Game),
    ]);
    let mut fan_ids = Vec::new();
    for fan in fans {
        let label = fill(t.fan, &[&fan.to_string()]);
        let (speed, rpm) = (format!("gpu.fan.{fan}.speed"), format!("gpu.fan.{fan}.rpm"));
        values.push(v(&speed, &label, 0).percent());
        values.push(v(&rpm, &label, 0).kind(Kind::Fan));
        fan_ids.extend([speed, rpm]);
    }
    let mut ids: Vec<&str> = vec![
        "gpu.hotspot",
        "gpu.memory.temp",
        "gpu.power",
        "gpu.clock",
        "gpu.memory.clock",
        "gpu.voltage",
        "gpu.vram",
    ];
    ids.extend(fan_ids.iter().map(String::as_str));
    ids.extend(["gpu.fb.load", "gpu.video.load", "gpu.bus.load", "gpu.limited"]);
    let power = hardware.gpu_power_limit.unwrap_or(300.0);
    PanelSpec {
        beta: !hardware.gpu_is_checked,
        sides: sides(&[("FPS", "gpu.fps"), (t.load, "gpu.load"), (t.power, "gpu.power")]),
        curves: vec![
            curve("gpu.temp", t.temperature, (30.0, 90.0), true),
            curve("gpu.fps", "FPS", (0.0, 180.0), true),
            curve("gpu.load", t.load, (0.0, 100.0), false),
            curve("gpu.power", t.power, (0.0, power), false),
        ],
        blocks: vec![
            list(None, &ids),
            list(
                Some(t.frame_rate),
                &["gpu.frametime", "gpu.fps.average", "gpu.fps.low1", "gpu.fps.low01"],
            ),
        ],
        ..PanelSpec::new(Area::Gpu, hardware.gpu.clone(), "gpu.temp")
    }
}

fn ssd(values: &mut Vec<Value>, hardware: &Hardware, t: &'static Texts) -> PanelSpec {
    let subtitle = match hardware.drives.len() {
        1 => t.one_drive.into(),
        count => fill(t.drives, &[&count.to_string()]),
    };
    let mut panel =
        PanelSpec { more: t.all_values, ..PanelSpec::new(Area::Ssd, subtitle, "ssd.1.temp") };
    for (number, (model, letters)) in (1..).zip(&hardware.drives) {
        let id = |name: &str| format!("ssd.{number}.{name}");
        let v = |name: &str, label: &str, decimals| value(Area::Ssd, id(name), label, decimals);
        let entries = [
            v("temp", t.temperature, 0).threshold(70.0),
            v("read", t.read, 0),
            v("write", t.write, 0),
            v("load", t.load, 0).percent(),
            v("health", t.health, 0).percent().kind(Kind::Slow),
            v("spare", t.spare, 0).percent().kind(Kind::Slow),
            v("written", t.written, 1).kind(Kind::Slow),
            v("hours", t.hours, 0).kind(Kind::Slow),
            v("errors", t.media_errors, 0).kind(Kind::Slow),
            v("unsafe_shutdowns", t.unsafe_shutdowns, 0).kind(Kind::Slow),
        ];
        panel.blocks.push(Block::Values {
            title: None,
            first_column: model.clone(),
            ids: entries.iter().map(|value| value.id.clone()).collect(),
        });
        values.extend(entries);
        let (name, short) = match letters.is_empty() {
            true => (model.clone(), fill(t.drive, &[&number.to_string()])),
            false => (format!("{model} ({letters})"), letters.clone()),
        };
        let label = format!("{short} {}", t.temperature);
        panel.curves.push(curve(&id("temp"), &label, (25.0, 75.0), true));
        panel.drives.push(DriveSpec {
            name,
            short,
            main: id("temp"),
            sides: vec![
                (t.read.into(), id("read")),
                (t.write.into(), id("write")),
                (t.load.into(), id("load")),
            ],
        });
    }
    panel
}

fn board(values: &mut Vec<Value>, hardware: &Hardware, t: &'static Texts) -> PanelSpec {
    let v = |id: &str, label: &str, decimals| value(Area::Board, id, label, decimals);
    let standby = fill(t.standby, &[&format!("{} V", t.number(3.3, 1))]);
    values.extend([
        v("board.temp", t.board, 0).threshold(60.0),
        v("board.cpu.temp", t.cpu_socket, 1),
        v("board.vcore", "Vcore", 3),
        v("board.fan.cpu", t.cpu_fan, 0).kind(Kind::Fan),
        v("board.fan.1", &fill(t.case_fan, &["1"]), 0).kind(Kind::Fan),
        v("board.fan.2", &fill(t.case_fan, &["2"]), 0).kind(Kind::Fan),
        v("board.fan.3", t.m2_fan, 0).kind(Kind::Header),
        v("board.fan.4", t.aio_pump, 0).kind(Kind::Header),
        v("board.fan.5", t.water_pump, 0).kind(Kind::Header),
        v("board.standby", &standby, 3),
        v("board.battery", t.battery, 3),
    ]);
    PanelSpec {
        sides: sides(&[(t.cpu_socket, "board.cpu.temp"), ("Vcore", "board.vcore")]),
        curves: vec![curve("board.temp", t.board, (20.0, 60.0), true)],
        blocks: vec![list(
            None,
            &[
                "board.fan.cpu",
                "board.fan.1",
                "board.fan.2",
                "board.fan.3",
                "board.fan.4",
                "board.fan.5",
                "board.standby",
                "board.battery",
            ],
        )],
        more: t.fans_and_sensors,
        ..PanelSpec::new(Area::Board, hardware.board.clone(), "board.temp")
    }
}

fn psu(values: &mut Vec<Value>, hardware: &Hardware, t: &'static Texts) -> PanelSpec {
    values.push(value(Area::Psu, "psu.load", t.total_load, 0));
    values.extend(RAILS.iter().map(|rail| {
        let label = format!("+{} V", t.plain(rail.nominal));
        value(Area::Psu, rail.id, &label, 3).scale(Scale::Rail(*rail))
    }));
    let limits = hardware.cpu_power_limit.zip(hardware.gpu_power_limit);
    let highest = limits.map_or(500.0, |(cpu, gpu)| cpu + gpu + 100.0).max(500.0);
    PanelSpec {
        curves: vec![curve("psu.load", t.estimated_load, (0.0, highest), true)],
        blocks: vec![Block::Values {
            title: None,
            first_column: t.rail.into(),
            ids: RAILS.iter().map(|rail| rail.id.to_owned()).collect(),
        }],
        ..PanelSpec::new(Area::Psu, String::new(), "psu.load")
    }
}
