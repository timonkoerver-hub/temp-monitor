//! Draws the real UI into memory and operates it with simulated mouse events. No window, no
//! hardware and no administrator rights needed. The pictures land in `target/ui`.

use std::fs;
use std::path::PathBuf;
use std::rc::Rc;
use std::sync::Arc;
use std::sync::atomic::AtomicU32;
use std::time::Duration;

use slint::platform::software_renderer::{MinimalSoftwareWindow, RepaintBufferType};
use slint::platform::{Key, Platform, PointerEventButton, WindowAdapter, WindowEvent};
use slint::{
    ComponentHandle, LogicalPosition, Model, PhysicalSize, PlatformError, Rgb8Pixel, SharedString,
};
use temp_sensors::model::{Channel, Monitor, Unit};
use temp_sensors::monitors::{board, cpu, gpu, psu, ssd};
use temp_sensors::sampler::Series;

use crate::app::{App, Setup};
use crate::catalog::{Area, Catalog, Hardware, Kind};
use crate::settings::{Appearance, Design, Settings, Tint, Tints};
use crate::stress::{Ending, PartReport, Report, Run, State};
use crate::texts::Language;
use crate::view::Status;
use crate::worker::Controls;
use crate::{Actions, Drag, Stress, Theme};

struct Headless(Rc<MinimalSoftwareWindow>);

impl Platform for Headless {
    fn create_window_adapter(&self) -> Result<Rc<dyn WindowAdapter>, PlatformError> {
        Ok(self.0.clone())
    }
}

struct Stage {
    app: Rc<App>,
    window: Rc<MinimalSoftwareWindow>,
}

impl Stage {
    fn new(width: u32, height: u32, settings: Settings) -> Self {
        // The language of Windows would make the pictures and texts depend on the PC.
        let language = settings.language.or(Some(Language::German));
        Self::with(width, height, Settings { language, ..settings }, this_pc(), channels())
    }

    fn with(
        width: u32,
        height: u32,
        settings: Settings,
        hardware: Hardware,
        channels: Vec<Channel>,
    ) -> Self {
        // One platform per thread, and every test has its own thread.
        let window = MinimalSoftwareWindow::new(RepaintBufferType::NewBuffer);
        slint::platform::set_platform(Box::new(Headless(window.clone()))).unwrap();
        let app = App::new(Setup {
            hardware,
            channels,
            controls: Arc::new(Controls::default()),
            base_load: Arc::new(AtomicU32::new(50)),
            settings,
            path: std::env::temp_dir()
                .join(format!("ui-test-{:?}.toml", std::thread::current().id())),
            status: Status {
                autostart: true,
                installed: true,
                elevated: true,
                pawnio: true,
                error: String::new(),
            },
        })
        .unwrap();
        app.window.show().unwrap();
        let stage = Self { app, window };
        stage.window.set_size(PhysicalSize::new(width, height));
        stage.settle();
        stage
    }

    /// Lets timers and `changed` callbacks run.
    fn settle(&self) {
        for _ in 0..3 {
            slint::platform::update_timers_and_animations();
            self.draw();
        }
    }

    fn draw(&self) -> (Vec<Rgb8Pixel>, usize) {
        let size = self.app.window.window().size();
        let mut buffer = vec![Rgb8Pixel::default(); (size.width * size.height) as usize];
        self.window.request_redraw();
        self.window.draw_if_needed(|renderer| {
            renderer.render(&mut buffer, size.width as usize);
        });
        (buffer, size.width as usize)
    }

    /// Portable pixmap: simple enough to write without a further package.
    fn picture(&self, name: &str) {
        self.settle();
        let (buffer, width) = self.draw();
        let folder = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../target/ui");
        fs::create_dir_all(&folder).unwrap();
        let mut data = format!("P6 {width} {} 255\n", buffer.len() / width).into_bytes();
        data.extend(buffer.iter().flat_map(|pixel| [pixel.r, pixel.g, pixel.b]));
        fs::write(folder.join(format!("{name}.ppm")), data).unwrap();
    }

    fn event(&self, event: WindowEvent) {
        self.app.window.window().dispatch_event(event);
        self.settle();
    }

    fn move_to(&self, x: f32, y: f32) {
        self.event(WindowEvent::PointerMoved { position: LogicalPosition::new(x, y) });
    }

    fn press(&self, x: f32, y: f32) {
        self.move_to(x, y);
        let position = LogicalPosition::new(x, y);
        self.event(WindowEvent::PointerPressed { position, button: PointerEventButton::Left });
    }

    fn release(&self, x: f32, y: f32) {
        let position = LogicalPosition::new(x, y);
        self.event(WindowEvent::PointerReleased { position, button: PointerEventButton::Left });
    }

    fn click(&self, x: f32, y: f32) {
        self.press(x, y);
        self.release(x, y);
    }

    fn key(&self, key: Key) {
        let text: SharedString = char::from(key).into();
        self.event(WindowEvent::KeyPressed { text: text.clone() });
        self.event(WindowEvent::KeyReleased { text });
    }

    fn drag(&self, from: (f32, f32), to: (f32, f32)) {
        self.press(from.0, from.1);
        for step in 1..=4 {
            let part = step as f32 / 4.0;
            self.move_to(from.0 + (to.0 - from.0) * part, from.1 + (to.1 - from.1) * part);
        }
        self.release(to.0, to.1);
    }

    fn settings(&self) -> Settings {
        self.app.settings_copy()
    }
}

fn this_pc() -> Hardware {
    Hardware {
        cpu: "Ryzen 7 5800X3D".into(),
        cpu_is_checked: true,
        gpu: "RTX 5060 Ti".into(),
        gpu_is_checked: true,
        board: "ROG STRIX X570-F".into(),
        drives: vec![("990 PRO 1TB".into(), "C:".into()), ("980 250GB".into(), "D:".into())],
        cpu_temperature_limit: Some(90.0),
        cpu_power_limit: Some(142.0),
        gpu_power_limit: Some(180.0),
    }
}

/// Recorded, so that the tests also run on a PC without these sensors.
fn channels() -> Vec<Channel> {
    recorded(include_str!("fixtures/channels.txt"))
}

/// One id and unit per line.
fn recorded(text: &str) -> Vec<Channel> {
    let units = [
        Unit::Celsius,
        Unit::Watt,
        Unit::Volt,
        Unit::Ampere,
        Unit::Megahertz,
        Unit::Percent,
        Unit::Rpm,
        Unit::Megabyte,
        Unit::Gigabyte,
        Unit::Terabyte,
        Unit::MegabytePerSecond,
        Unit::Hours,
        Unit::FramesPerSecond,
        Unit::Milliseconds,
        Unit::Count,
        Unit::Flag,
    ];
    text.lines()
        .map(|line| {
            let (id, name) = line.split_once(' ').unwrap();
            let unit = units.into_iter().find(|unit| format!("{unit:?}") == name).unwrap();
            Channel::measured(id, "", unit)
        })
        .collect()
}

fn channels_of_the_hardware() -> Vec<Channel> {
    let monitors: [Box<dyn Monitor>; 5] = [
        Box::new(cpu::CpuMonitor::new()),
        Box::new(gpu::GpuMonitor::new()),
        Box::new(ssd::SsdMonitor::new()),
        Box::new(board::BoardMonitor::new()),
        Box::new(psu::PsuMonitor::new(Arc::default())),
    ];
    monitors.iter().flat_map(|monitor| monitor.channels().to_vec()).collect()
}

/// Values of the design draft: now, minimum, maximum.
fn example(id: &str) -> Option<(f32, f32, f32)> {
    let values = [
        ("cpu.temp", 82.9, 41.2, 83.8),
        ("cpu.load", 55.0, 3.0, 97.0),
        ("cpu.ppt", 91.8, 24.6, 112.4),
        ("cpu.ppt.limit", 142.0, 142.0, 142.0),
        ("cpu.tdc", 62.0, 14.0, 78.0),
        ("cpu.tdc.limit", 95.0, 95.0, 95.0),
        ("cpu.edc", 98.0, 22.0, 131.0),
        ("cpu.edc.limit", 140.0, 140.0, 140.0),
        ("cpu.voltage", 1.181, 0.944, 1.269),
        ("cpu.soc.voltage", 1.081, 1.075, 1.094),
        ("cpu.ram", 24.3, 11.8, 25.1),
        ("cpu.ram.limit", 31.9, 31.9, 31.9),
        ("cpu.power", 71.2, 12.0, 92.0),
        ("cpu.soc.power", 14.1, 11.0, 15.2),
        ("gpu.temp", 69.0, 38.0, 71.0),
        ("gpu.fps", 142.0, 61.0, 165.0),
        ("gpu.load", 91.0, 4.0, 99.0),
        ("gpu.power", 149.0, 18.0, 171.0),
        ("gpu.power.limit", 180.0, 180.0, 180.0),
        ("gpu.hotspot", 81.4, 46.0, 84.2),
        ("gpu.memory.temp", 78.0, 44.0, 80.0),
        ("gpu.clock", 2737.0, 210.0, 2790.0),
        ("gpu.memory.clock", 14001.0, 405.0, 14001.0),
        ("gpu.voltage", 1.025, 0.72, 1.035),
        ("gpu.vram", 7052.0, 1204.0, 7398.0),
        ("gpu.vram.limit", 8151.0, 8151.0, 8151.0),
        ("gpu.limited.power", 1.0, 0.0, 1.0),
        ("gpu.limited.voltage", 1.0, 0.0, 1.0),
        ("gpu.limited.temp", 0.0, 0.0, 0.0),
        ("gpu.limited.idle", 0.0, 0.0, 0.0),
        ("gpu.frametime", 7.0, 6.1, 16.4),
        ("ssd.1.temp", 47.0, 34.0, 52.0),
        ("ssd.1.read", 312.0, 0.0, 3480.0),
        ("ssd.1.written", 36.34, 36.3, 36.34),
        ("ssd.2.temp", 41.0, 33.0, 43.0),
        ("ssd.2.read", 0.0, 0.0, 512.0),
        ("board.temp", 38.0, 31.0, 39.0),
        ("board.cpu.temp", 45.5, 39.0, 48.0),
        ("board.vcore", 1.184, 0.952, 1.272),
        ("board.fan.3", 0.0, 0.0, 0.0),
        ("board.fan.4", 0.0, 0.0, 0.0),
        ("board.fan.5", 0.0, 0.0, 0.0),
        ("psu.load", 298.0, 96.0, 402.0),
        ("psu.12v", 12.096, 12.0, 12.096),
        ("psu.5v", 5.04, 5.04, 5.04),
        ("psu.3v3", 3.296, 3.296, 3.296),
    ];
    if let Some((_, now, min, max)) = values.iter().find(|(known, ..)| *known == id) {
        return Some((*now, *min, *max));
    }
    // Everything else gets a value that fits its name.
    let last = id.rsplit('.').next().unwrap();
    match last {
        "clock" => Some((4275.0, 3400.0, 4450.0)),
        "fclk" | "uclk" | "mclk" => Some((1600.0, 1600.0, 1600.0)),
        "power" => Some((9.3, 0.8, 12.4)),
        "load" | "active" | "speed" => Some((63.0, 1.0, 88.0)),
        "health" | "spare" => Some((97.0, 97.0, 97.0)),
        "temp" => Some((74.2, 41.0, 78.8)),
        "voltage" => Some((1.05, 0.9, 1.2)),
        "rpm" => Some((2470.0, 0.0, 2590.0)),
        "cpu" | "1" | "2" => Some((1420.0, 640.0, 1510.0)),
        "standby" | "battery" => Some((3.344, 3.328, 3.36)),
        "hours" => Some((5300.0, 5300.0, 5300.0)),
        _ => Some((18.0, 0.0, 121.0)),
    }
}

fn series(channels: &[Channel], change: impl Fn(&str) -> Option<Option<f32>>) -> Vec<Series> {
    let build = |channel: &Channel| {
        let Some((mut now, min, mut max)) = example(&channel.id) else { return Series::default() };
        let swing = (max - min) * 0.04;
        let mut history: Vec<Option<f32>> =
            (0..60).map(|i| Some(now + ((i * i) as f32 * 0.37).sin() * swing)).collect();
        match change(&channel.id) {
            None => {}
            Some(None) => {
                history[42..].fill(None);
                let history = history.into();
                return Series { now: None, min: Some(min), max: Some(max), history };
            }
            Some(Some(value)) => {
                for (step, slot) in history[44..].iter_mut().enumerate() {
                    *slot = Some(now + (value - now) * step as f32 / 15.0);
                }
                now = value;
                max = max.max(value);
            }
        }
        history[59] = Some(now);
        Series { now: Some(now), min: Some(min.min(now)), max: Some(max), history: history.into() }
    };
    channels.iter().map(build).collect()
}

fn normal(_: &str) -> Option<Option<f32>> {
    None
}

#[test]
#[ignore = "needs the PC on which the fixture was recorded"]
fn fixture_matches_the_hardware() {
    let lines = channels_of_the_hardware();
    let text: String =
        lines.iter().map(|channel| format!("{} {:?}\n", channel.id, channel.unit)).collect();
    let folder = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../target/ui");
    fs::create_dir_all(&folder).unwrap();
    fs::write(folder.join("channels.txt"), &text).unwrap();
    let ids = |channels: Vec<Channel>| -> Vec<String> {
        channels.into_iter().map(|channel| channel.id).collect()
    };
    assert_eq!(ids(lines), ids(channels()));
}

#[test]
fn every_value_exists_on_the_first_pc() {
    // A typing error in an id would hide the value without any other sign.
    let channels = channels();
    let texts = Language::German.texts();
    let catalog = Catalog::new(&this_pc(), &channels, texts);
    let complete = Catalog::complete(&this_pc(), &channels, texts);
    let ids = |catalog: &Catalog| -> Vec<String> {
        catalog.values.iter().map(|value| value.id.clone()).collect()
    };
    assert_eq!(ids(&catalog), ids(&complete));
    assert_eq!(catalog.panels, complete.panels);
    for value in &complete.values {
        if let Kind::Flags(flags) = &value.kind {
            assert!(flags.iter().all(|(id, _)| channels.iter().any(|c| c.id == *id)));
        }
    }
}

#[test]
fn pictures_of_all_states() {
    let stage = Stage::new(1000, 720, Settings::default());
    let channels = channels();
    stage.app.sampled(series(&channels, normal));
    stage.picture("normal");

    stage.app.sampled(series(&channels, |id| match id {
        "cpu.temp" => Some(Some(88.0)),
        "psu.12v" => Some(Some(11.232)),
        _ => None,
    }));
    stage.picture("warnung");
    assert_eq!(stage.app.warning().as_deref(), Some("CPU 88,0 °C und 1 weitere"));

    stage.app.sampled(series(&channels, |id| {
        ["cpu.temp", "ssd.2.temp", "board.fan.cpu", "gpu.fps"].contains(&id).then_some(None)
    }));
    stage.picture("nicht-verfuegbar");
    assert_eq!(stage.app.warning(), None);

    stage.app.sampled(series(&channels, normal));
    let tabs =
        ["allgemein", "hauptfenster", "design", "cpu", "gpu", "ssd", "board", "psu", "ueber"];
    for (tab, name) in tabs.iter().enumerate() {
        stage.app.open_settings(tab as i32);
        stage.picture(&format!("einstellungen-{name}"));
    }
}

#[test]
fn pictures_of_other_sizes() {
    let settings = Settings { appearance: Appearance::Light, ..Settings::default() };
    let stage = Stage::new(1000, 720, settings);
    let channels = channels();
    stage.app.sampled(series(&channels, normal));
    stage.picture("hell");

    stage.window.set_size(PhysicalSize::new(700, 720));
    stage.settle();
    stage.picture("zwei-spalten");
    stage.window.set_size(PhysicalSize::new(420, 900));
    stage.settle();
    for panel in 0..3 {
        stage.app.window.global::<Actions>().invoke_toggle_open(panel);
    }
    stage.app.window.global::<Actions>().invoke_toggle_expanded(Area::Board as i32);
    stage.picture("saeule");
}

/// Panels of a PC that differs from the first one: many cores, AMD graphics card, one drive,
/// unknown mainboard.
fn other_pc() -> (Hardware, Vec<Channel>) {
    let mut ids: Vec<(String, Unit)> = [
        ("cpu.temp", Unit::Celsius),
        ("cpu.temp.limit", Unit::Celsius),
        ("cpu.ppt", Unit::Watt),
        ("cpu.ppt.limit", Unit::Watt),
        ("cpu.voltage", Unit::Volt),
        ("cpu.clock", Unit::Megahertz),
        ("cpu.load", Unit::Percent),
        ("cpu.ram", Unit::Gigabyte),
        ("cpu.ram.limit", Unit::Gigabyte),
        ("gpu.temp", Unit::Celsius),
        ("gpu.hotspot", Unit::Celsius),
        ("gpu.load", Unit::Percent),
        ("gpu.power", Unit::Watt),
        ("gpu.clock", Unit::Megahertz),
        ("gpu.fan.1.rpm", Unit::Rpm),
        ("gpu.fps", Unit::FramesPerSecond),
        ("ssd.1.temp", Unit::Celsius),
        ("ssd.1.read", Unit::MegabytePerSecond),
        ("ssd.1.write", Unit::MegabytePerSecond),
        ("ssd.1.load", Unit::Percent),
        ("psu.load", Unit::Watt),
    ]
    .map(|(id, unit)| (id.to_owned(), unit))
    .to_vec();
    for core in 1..=16 {
        ids.push((format!("cpu.core.{core}.clock"), Unit::Megahertz));
        ids.push((format!("cpu.core.{core}.load"), Unit::Percent));
        ids.push((format!("cpu.core.{core}.temp"), Unit::Celsius));
    }
    let hardware = Hardware {
        cpu: "Core i7-13700K".into(),
        gpu: "Radeon RX 7800 XT".into(),
        drives: vec![("SN850X 2TB".into(), "C: E:".into())],
        cpu_temperature_limit: Some(100.0),
        cpu_power_limit: Some(253.0),
        ..Hardware::default()
    };
    let channels = ids.into_iter().map(|(id, unit)| Channel::measured(id, "", unit)).collect();
    (hardware, channels)
}

#[test]
fn other_hardware_shows_only_what_it_has() {
    let (hardware, channels) = other_pc();
    let settings = Settings { language: Some(Language::English), ..Settings::default() };
    let stage = Stage::with(1000, 720, settings, hardware, channels.clone());
    stage.app.sampled(series(&channels, normal));
    stage.picture("andere-hardware");
    let columns = stage.app.window.get_columns();
    let names: Vec<String> = columns
        .iter()
        .flat_map(|column| {
            column.panels.iter().map(|panel| panel.name.to_string()).collect::<Vec<_>>()
        })
        .collect();
    assert_eq!(names, ["CPU", "GPU", "SSDs", "Power supply", "Stress test"]);
    assert!(columns.row_data(0).unwrap().panels.row_data(0).unwrap().beta);
    // The gear of a panel opens its own tab although the mainboard has none.
    let power_supply = columns.row_data(2).unwrap().panels.row_data(1).unwrap();
    stage.app.open_settings(power_supply.tab);
    stage.picture("andere-hardware-einstellungen");
}

fn report(ending: Option<Ending>, over: bool) -> Report {
    let part = |temperature: f32, power: Option<f32>, clock: Option<f32>| PartReport {
        state: State::Running,
        highest_temperature: Some(temperature),
        highest_power: power,
        lowest_clock: clock,
        ..PartReport::default()
    };
    Report {
        duration: Duration::from_secs(600),
        elapsed: Duration::from_secs(201),
        parts: [
            part(84.2, Some(112.4), Some(4275.0)),
            part(71.0, Some(171.2), Some(2610.0)),
            PartReport { state: State::Running, ..PartReport::default() },
            part(58.0, None, None),
        ],
        ending,
        over,
    }
}

/// Stress test panel in all states.
#[test]
fn pictures_of_the_stress_test() {
    let mut settings = Settings::default();
    settings.panel_mut(Area::Stress).open = true;
    for area in [Area::Ssd, Area::Board, Area::Psu] {
        settings.panel_mut(area).open = false;
    }
    (settings.stress.ram, settings.stress.ssd) = (true, true);
    let stage = Stage::new(1000, 720, settings);
    stage.app.sampled(series(&channels(), normal));
    stage.picture("stress-bereit");
    stage.app.show_run(Run::finished(report(None, false)));
    stage.picture("stress-laeuft");
    stage.app.show_run(Run::finished(report(Some(Ending::Passed), true)));
    stage.picture("stress-bestanden");
    let mut failed = report(Some(Ending::Errors), true);
    (failed.parts[0].errors, failed.parts[0].core) = (3, Some(2));
    failed.parts[1].state = State::Failed(temp_monitor_stress::Reason::DeviceLost);
    stage.app.show_run(Run::finished(failed));
    stage.picture("stress-fehler");
    stage.app.window.global::<Actions>().invoke_toggle_open(Area::Stress as i32);
    stage.picture("stress-geschlossen");
}

/// Made-up values that would fit together on a real PC, for `docs/images` in the README.
fn believable(id: &str) -> Option<Option<f32>> {
    let core = id.strip_prefix("cpu.core.").and_then(|rest| rest.split_once('.'));
    let value = match core {
        Some((number, name)) => {
            let step = (number.parse::<f32>().ok()? * 2.4).sin();
            match name {
                "clock" => 4290.0 + 55.0 * step,
                "power" => 6.1 + 2.2 * step,
                "load" => 55.0 + 21.0 * step,
                _ => return None,
            }
        }
        None => match id {
            "gpu.fps.average" => 138.0,
            "gpu.fps.low1" => 104.0,
            "gpu.fps.low01" => 88.0,
            "gpu.load" => 97.0,
            "gpu.fb.load" => 41.0,
            "gpu.video.load" => 0.0,
            "gpu.bus.load" => 12.0,
            "gpu.fan.1.speed" | "gpu.fan.2.speed" => 58.0,
            "gpu.fan.1.rpm" | "gpu.fan.2.rpm" => 1640.0,
            "ssd.1.load" => 34.0,
            "ssd.2.load" => 2.0,
            "ssd.2.write" => 1.0,
            _ => return None,
        },
    };
    Some(Some(value))
}

fn picture_for_the_readme(design: Design, name: &str) -> Stage {
    let settings = Settings { design, language: Some(Language::English), ..Settings::default() };
    let stage = Stage::new(1000, 728, settings);
    stage.app.sampled(series(&channels(), believable));
    stage.picture(&format!("readme-{name}"));
    stage
}

#[test]
fn picture_of_the_overview_for_the_readme() {
    let stage = picture_for_the_readme(Design::Calm, "overview");
    stage.app.open_settings(2);
    stage.picture("readme-colours");
}

#[test]
fn picture_of_the_bench_design_for_the_readme() {
    picture_for_the_readme(Design::Bench, "test-bench");
}

#[test]
fn picture_of_the_racing_design_for_the_readme() {
    picture_for_the_readme(Design::Racing, "redline");
}

#[test]
fn picture_of_the_stress_test_for_the_readme() {
    let mut settings = Settings { language: Some(Language::English), ..Settings::default() };
    settings.panel_mut(Area::Stress).open = true;
    (settings.stress.ram, settings.stress.ssd) = (true, true);
    let stage = Stage::new(1000, 1100, settings);
    stage.app.sampled(series(&channels(), believable));
    stage.app.show_run(Run::finished(report(None, false)));
    stage.picture("readme-stress");
}

#[test]
fn stress_test_needs_a_confirmation_and_a_temperature() {
    let mut settings = Settings::default();
    settings.panel_mut(Area::Stress).open = true;
    let stage = Stage::new(1000, 720, settings);
    let stress = || stage.app.window.global::<Stress>();
    stage.app.sampled(series(&channels(), |id| (id == "gpu.temp").then_some(None)));
    assert!(!stress().get_state().can_start);
    assert_eq!(stress().get_state().note, "GPU: ohne Temperatur kein Test");
    stress().invoke_toggle(1);
    assert!(stress().get_state().can_start);
    stress().invoke_toggle(0);
    assert!(!stress().get_state().can_start);
    stress().invoke_toggle(0);

    assert_eq!(stress().get_state().action, "Starten");
    stress().invoke_press();
    // The first press only shows the advice.
    assert_eq!(stress().get_state().action, "Verstanden");
    assert!(!stress().get_state().running && !stage.settings().stress.understood);
}

/// Every language with open settings, and the panels with a warning.
#[test]
fn pictures_of_all_languages() {
    let mut settings = Settings::default();
    settings.panel_mut(Area::Stress).open = true;
    settings.panel_mut(Area::Board).expanded = true;
    let stage = Stage::new(1000, 1150, settings);
    let channels = channels();
    // Words in the place of numbers need the font of the language.
    stage.app.sampled(series(&channels, |id| match id {
        "cpu.temp" => Some(Some(88.0)),
        "gpu.fan.2.rpm" => Some(Some(0.0)),
        "gpu.hotspot" => Some(None),
        _ => None,
    }));
    for language in Language::ALL {
        let name = format!("{language:?}").to_lowercase();
        stage.app.window.global::<Actions>().invoke_close_settings();
        stage.app.set_language(Some(language));
        stage.picture(&format!("sprache-{name}"));
        stage.app.open_settings(0);
        stage.picture(&format!("sprache-{name}-allgemein"));
        stage.app.open_settings(2);
        stage.picture(&format!("sprache-{name}-design"));
        stage.app.open_settings(3);
        stage.picture(&format!("sprache-{name}-cpu"));
        stage.app.open_settings(8);
        stage.picture(&format!("sprache-{name}-ueber"));
    }
}

/// The other designs in every state that they draw in their own way.
fn pictures_of(design: Design, name: &str) {
    let settings = Settings { design, ..Settings::default() };
    let stage = Stage::new(1000, 720, settings);
    let channels = channels();
    let warning = |id: &str| match id {
        "cpu.temp" => Some(Some(88.0)),
        "gpu.power" => Some(Some(182.0)),
        "ssd.2.temp" => Some(Some(74.0)),
        "psu.12v" => Some(Some(11.232)),
        _ => None,
    };
    let show = |settings: Settings, picture: &str| {
        stage.app.replace_settings(settings);
        stage.picture(&format!("{name}-{picture}"));
    };
    let normal_settings = stage.settings();
    let light = Settings { appearance: Appearance::Light, ..normal_settings.clone() };

    stage.app.sampled(series(&channels, warning));
    show(normal_settings.clone(), "warnung");
    show(light.clone(), "warnung-hell");
    stage.app.sampled(series(&channels, |id| {
        ["cpu.temp", "ssd.2.temp", "board.fan.cpu", "gpu.fps"].contains(&id).then_some(None)
    }));
    show(normal_settings.clone(), "nicht-verfuegbar");

    stage.app.sampled(series(&channels, normal));
    show(normal_settings.clone(), "normal");
    show(light, "hell");
    let mut coloured = normal_settings.clone();
    let tint = |hue, saturation| Some(Tint { hue, saturation });
    coloured
        .colours
        .insert(design, Tints { primary: tint(330.0, 0.8), secondary: tint(150.0, 0.7) });
    show(coloured, "eigene-farben");
    show(normal_settings.clone(), "normal");
    stage.app.open_settings(2);
    stage.picture(&format!("{name}-einstellungen-design"));
    stage.app.open_settings(3);
    stage.picture(&format!("{name}-einstellungen-cpu"));
    stage.app.window.global::<Actions>().invoke_close_settings();

    let mut stress = normal_settings.clone();
    stress.panel_mut(Area::Stress).open = true;
    for area in [Area::Cpu, Area::Gpu, Area::Ssd] {
        stress.panel_mut(area).open = false;
    }
    stage.app.show_run(Run::finished(report(None, false)));
    show(stress, "stress-und-eingeklappt");

    stage.window.set_size(PhysicalSize::new(420, 1400));
    stage.settle();
    let mut narrow = normal_settings;
    narrow.panel_mut(Area::Board).expanded = true;
    show(narrow, "saeule");
    stage.app.set_language(Some(Language::Japanese));
    stage.picture(&format!("{name}-saeule-japanisch"));
}

#[test]
fn pictures_of_the_bench_design() {
    pictures_of(Design::Bench, "pruefstand");
}

#[test]
fn pictures_of_the_racing_design() {
    pictures_of(Design::Racing, "grenzbereich");
}

/// The narrowest window with three columns, and the longest numbers. Nothing may overlap.
fn pictures_of_narrow_columns(design: Design, name: &str) {
    let settings = Settings { design, ..Settings::default() };
    let stage = Stage::new(920, 720, settings.clone());
    stage.app.sampled(series(&channels(), |id| {
        Some(match id {
            "cpu.temp" => Some(100.3),
            "cpu.load" | "gpu.temp" | "gpu.load" => Some(100.0),
            "cpu.ppt" => Some(142.7),
            "gpu.fps" => Some(1420.0),
            "gpu.power" => Some(182.0),
            "ssd.1.temp" => Some(101.0),
            "ssd.1.read" => Some(6412.0),
            "ssd.1.write" => Some(5210.0),
            "ssd.2.temp" => None,
            "psu.load" => Some(1050.0),
            _ => return None,
        })
    }));
    stage.picture(&format!("{name}-enge-spalten"));
    let mut closed = settings;
    for area in [Area::Cpu, Area::Gpu, Area::Ssd, Area::Board, Area::Psu] {
        closed.panel_mut(area).open = false;
    }
    stage.app.replace_settings(closed);
    stage.app.set_language(Some(Language::Spanish));
    stage.picture(&format!("{name}-enge-spalten-eingeklappt"));
}

#[test]
fn pictures_of_narrow_columns_in_the_calm_design() {
    pictures_of_narrow_columns(Design::Calm, "ruhig");
}

#[test]
fn pictures_of_narrow_columns_in_the_bench_design() {
    pictures_of_narrow_columns(Design::Bench, "pruefstand");
}

#[test]
fn pictures_of_narrow_columns_in_the_racing_design() {
    pictures_of_narrow_columns(Design::Racing, "grenzbereich");
}

#[test]
fn colour_wheels_follow_mouse_and_keyboard() {
    let stage = Stage::new(1000, 720, Settings::default());
    stage.app.sampled(series(&channels(), normal));
    stage.app.open_settings(2);
    let tints = || stage.settings().tints();
    let theme = || stage.app.window.global::<Theme>();
    let accent = theme().get_accent();
    let window = theme().get_window();
    // Both wheels have a radius of 78.
    let (left, right, y) = (719.0, 901.0, 486.0);

    // Red is at the top, a third of the circle further is green.
    stage.click(left, y - 70.0);
    let red = tints().primary.unwrap();
    assert!(!(3.0..357.0).contains(&red.hue), "{red:?}");
    assert!((0.85..0.95).contains(&red.saturation), "{red:?}");
    assert!(theme().get_accent() != accent && theme().get_window() == window);

    // The colour follows the mouse, also to a place outside of the wheel.
    stage.press(right, y);
    assert!(tints().secondary.unwrap().saturation < 0.02);
    stage.move_to(right + 95.0, y + 55.0);
    let green = tints().secondary.unwrap();
    assert!((115.0..125.0).contains(&green.hue) && green.saturation == 1.0, "{green:?}");
    stage.release(right + 95.0, y + 55.0);
    assert!(theme().get_window() != window);
    assert_eq!(tints().primary, Some(red));
    stage.picture("ruhig-eigene-farben");

    // The wheel used last has the keyboard.
    stage.key(Key::RightArrow);
    stage.key(Key::DownArrow);
    let turned = tints().secondary.unwrap();
    assert!((turned.hue - green.hue - 5.0).abs() < 0.01, "{turned:?}");
    assert!((turned.saturation - 0.95).abs() < 0.01, "{turned:?}");

    // Every design keeps its own colours.
    let actions = stage.app.window.global::<Actions>();
    actions.invoke_set_choice("design".into(), 2);
    assert_eq!(tints(), Tints::default());
    actions.invoke_set_choice("design".into(), 0);
    assert_eq!(tints().secondary, Some(turned));
    actions.invoke_press("original-colours".into());
    assert_eq!(tints(), Tints::default());
    stage.settle();
    assert_eq!((theme().get_accent(), theme().get_window()), (accent, window));
}

#[test]
fn dragging_moves_a_panel_to_another_column() {
    let stage = Stage::new(1000, 720, Settings::default());
    stage.app.sampled(series(&channels(), normal));
    // From the head of the CPU panel to the lower half of the graphics card column.
    stage.press(60.0, 54.0);
    stage.move_to(200.0, 300.0);
    stage.move_to(500.0, 600.0);
    assert_eq!(stage.app.window.global::<Drag>().get_panel(), Area::Cpu as i32);
    stage.picture("ziehen");
    stage.release(500.0, 600.0);
    let columns = &stage.settings().arrangements[2].columns;
    assert_eq!(columns[..2], [vec![], vec![Area::Gpu, Area::Cpu]]);
    assert_eq!(stage.app.window.global::<Drag>().get_panel(), -1);
    stage.picture("nach-dem-ziehen");
    // The first column is only a strip now. Dropping next to it brings the panel back.
    stage.press(60.0, 54.0);
    stage.move_to(100.0, 100.0);
    stage.move_to(50.0, 300.0);
    stage.picture("ziehen-in-leere-spalte");
    stage.release(50.0, 300.0);
    assert_eq!(stage.settings().arrangements[2].columns[..2], [vec![Area::Gpu], vec![Area::Cpu]]);
}

#[test]
fn locked_panels_stay_where_they_are() {
    let stage = Stage::new(1000, 720, Settings { locked: true, ..Settings::default() });
    stage.drag((60.0, 54.0), (500.0, 600.0));
    assert_eq!(stage.settings().arrangements, Settings::default().arrangements);
}

#[test]
fn buttons_in_the_head_of_a_panel_work() {
    let stage = Stage::new(1000, 720, Settings::default());
    stage.app.sampled(series(&channels(), normal));
    // The first column ends at 8 + (1000 - 32) / 3. Buttons are 26 wide with a gap of 2.
    let edge = 8.0 + 968.0 / 3.0 - 4.0;
    stage.click(edge - 69.0, 54.0);
    assert!(!stage.settings().panel(Area::Cpu).open);
    stage.click(edge - 69.0, 54.0);
    assert!(stage.settings().panel(Area::Cpu).open);
    stage.click(edge - 41.0, 54.0);
    assert!(stage.app.window.get_settings_open());
    assert_eq!(stage.app.window.get_tab(), 3);
    stage.app.window.global::<Actions>().invoke_close_settings();
    stage.click(edge - 13.0, 54.0);
    assert!(!stage.settings().panel(Area::Cpu).shown);
    stage.picture("cpu-ausgeblendet");
}

#[test]
fn grip_changes_height_and_column_width() {
    let stage = Stage::new(1000, 720, Settings::default());
    stage.app.sampled(series(&channels(), normal));
    stage.app.window.global::<Actions>().invoke_resize(Area::Cpu as i32, 0, 322.0, 300.0);
    stage.settle();
    // The grip is now in the lower right corner of a panel 300 high.
    let edge = 8.0 + 968.0 / 3.0;
    stage.drag((edge - 5.0, 331.0), (edge + 25.0, 431.0));
    let settings = stage.settings();
    let height = settings.panel(Area::Cpu).height.unwrap();
    assert!((height - 400.0).abs() <= 1.0, "{height}");
    let weights = &settings.arrangements[2].weights;
    assert!(weights[0] > 1.05 && weights[1] < 0.95, "{weights:?}");
    stage.picture("groesse");
}
