//! Connects window, settings and measured values. Runs on the UI thread only.

use std::cell::{Cell, RefCell};
use std::path::PathBuf;
use std::rc::Rc;
use std::sync::Arc;
use std::sync::atomic::{AtomicU32, Ordering};
use std::time::Duration;

use slint::winit_030::WinitWindowAccessor;
use slint::winit_030::winit::platform::windows::{CornerPreference, WindowExtWindows};
use slint::{
    ComponentHandle, Image, LogicalSize, Model, ModelRc, PhysicalPosition, PhysicalSize,
    Rgba8Pixel, SharedPixelBuffer, SharedString, VecModel,
};
use temp_monitor_stress::{Part, Plan};
use temp_sensors::model::Channel;
use temp_sensors::platform;
use temp_sensors::sampler::Series;

use crate::catalog::{Area, Catalog, Hardware};
use crate::layout::{self, Arrangement, ColumnBox, PanelBox, Target};
use crate::present::{self, Samples};
use crate::settings::{self, Appearance, Design, Placement, Settings, Tint};
use crate::stress::{self, Run};
use crate::stress_view::{self, Situation};
use crate::texts::{Language, Texts, fill};
use crate::view::{self, Status};
use crate::worker::Controls;
use crate::{
    Actions, Chip, Column, Drag, Live, MainWindow, Reading, Setting, Stress, StressFact,
    StressPart, Theme, Trace, Words,
};
use crate::{autostart, colours, diagnosis, icon, system};

/// Room for three columns.
const FIRST_SIZE: LogicalSize = LogicalSize::new(1000.0, 730.0);

type Callback = Box<dyn Fn(&App)>;

pub struct App {
    pub window: MainWindow,
    pub controls: Arc<Controls>,
    base_load: Arc<AtomicU32>,
    hardware: Hardware,
    /// Built again for another language.
    catalog: RefCell<Rc<Catalog>>,
    channels: Vec<Channel>,
    series: RefCell<Vec<Series>>,
    settings: RefCell<Settings>,
    saved: RefCell<Settings>,
    path: PathBuf,
    status: RefCell<Status>,
    column_count: Cell<usize>,
    warning: RefCell<Option<String>>,
    on_state: RefCell<Callback>,

    readings: Rc<VecModel<Reading>>,
    traces: Rc<VecModel<Trace>>,
    alarms: Rc<VecModel<bool>>,
    columns: Rc<VecModel<Column>>,
    chips: Rc<VecModel<Chip>>,
    settings_rows: Rc<VecModel<Setting>>,

    /// The last stress test, running or finished.
    stress: RefCell<Option<Run>>,
    /// The advice before the first stress test is on screen.
    stress_asks: Cell<bool>,
    stress_error: RefCell<String>,
    stress_parts: Rc<VecModel<StressPart>>,
    stress_facts: Rc<VecModel<StressFact>>,
    stress_drives: Rc<VecModel<SharedString>>,
    stress_durations: Rc<VecModel<SharedString>>,

    column_boxes: RefCell<Vec<ColumnBox>>,
    panel_boxes: RefCell<Vec<PanelBox>>,
    target: Cell<Option<Target>>,
}

pub struct Setup {
    pub hardware: Hardware,
    pub channels: Vec<Channel>,
    pub controls: Arc<Controls>,
    pub base_load: Arc<AtomicU32>,
    pub settings: Settings,
    pub path: PathBuf,
    pub status: Status,
}

impl App {
    pub fn new(setup: Setup) -> Result<Rc<Self>, slint::PlatformError> {
        let texts = setup.settings.language().texts();
        let catalog = Catalog::new(&setup.hardware, &setup.channels, texts);
        let app = Rc::new(Self {
            window: MainWindow::new()?,
            controls: setup.controls,
            base_load: setup.base_load,
            readings: Rc::new(VecModel::default()),
            traces: Rc::new(VecModel::default()),
            alarms: Rc::new(VecModel::from(vec![false; Area::ALL.len()])),
            columns: Rc::default(),
            chips: Rc::default(),
            settings_rows: Rc::default(),
            stress: RefCell::default(),
            stress_asks: Cell::new(false),
            stress_error: RefCell::default(),
            stress_parts: Rc::default(),
            stress_facts: Rc::default(),
            stress_drives: Rc::default(),
            stress_durations: Rc::default(),
            catalog: RefCell::new(Rc::new(catalog)),
            hardware: setup.hardware,
            series: RefCell::new(vec![Series::default(); setup.channels.len()]),
            channels: setup.channels,
            saved: RefCell::new(setup.settings.clone()),
            settings: RefCell::new(setup.settings),
            path: setup.path,
            status: RefCell::new(setup.status),
            column_count: Cell::new(3),
            warning: RefCell::default(),
            on_state: RefCell::new(Box::new(|_| {})),
            column_boxes: RefCell::default(),
            panel_boxes: RefCell::default(),
            target: Cell::new(None),
        });
        let live = app.window.global::<Live>();
        live.set_readings(ModelRc::from(app.readings.clone()));
        live.set_traces(ModelRc::from(app.traces.clone()));
        live.set_alarms(ModelRc::from(app.alarms.clone()));
        app.window.set_columns(ModelRc::from(app.columns.clone()));
        app.window.set_chips(ModelRc::from(app.chips.clone()));
        app.window.set_settings(ModelRc::from(app.settings_rows.clone()));
        let stress = app.window.global::<Stress>();
        stress.set_parts(ModelRc::from(app.stress_parts.clone()));
        stress.set_facts(ModelRc::from(app.stress_facts.clone()));
        stress.set_drives(ModelRc::from(app.stress_drives.clone()));
        stress.set_durations(ModelRc::from(app.stress_durations.clone()));
        app.connect();
        app.show_language();
        app.apply_settings();
        Ok(app)
    }

    /// Called whenever pinned state, visibility or warning may have changed, for the tray.
    pub fn on_state(&self, callback: impl Fn(&App) + 'static) {
        *self.on_state.borrow_mut() = Box::new(callback);
    }

    fn state_changed(&self) {
        (self.on_state.borrow())(self);
    }

    pub fn is_pinned(&self) -> bool {
        self.settings.borrow().pinned
    }

    pub fn warning(&self) -> Option<String> {
        self.warning.borrow().clone()
    }

    fn catalog(&self) -> Rc<Catalog> {
        self.catalog.borrow().clone()
    }

    pub fn texts(&self) -> &'static Texts {
        self.catalog.borrow().texts
    }

    /// Brings everything that is not rebuilt with the panels into the current language.
    fn show_language(&self) {
        let catalog = self.catalog();
        set_words(&self.window.global::<Words>(), catalog.texts);
        self.window.set_tabs(ModelRc::new(VecModel::from(view::tab_names(&catalog))));
    }

    fn connect(self: &Rc<Self>) {
        // Every callback gets a weak reference, otherwise window and app keep each other alive.
        macro_rules! on {
            ($global:ident, $register:ident, |$app:ident $(, $argument:ident)*| $body:expr) => {{
                let weak = Rc::downgrade(self);
                self.window.global::<$global>().$register(move |$($argument),*| {
                    if let Some($app) = weak.upgrade() {
                        $body
                    }
                });
            }};
        }
        on!(Actions, on_toggle_open, |app, panel| app.change_panel(panel, |p| p.open = !p.open));
        on!(Actions, on_toggle_expanded, |app, panel| {
            app.change_panel(panel, |p| p.expanded = !p.expanded)
        });
        on!(Actions, on_hide_panel, |app, panel| app.change_panel(panel, |p| p.shown = false));
        on!(Actions, on_show_all, |app| {
            app.change(|settings| Area::ALL.map(|area| settings.panel_mut(area).shown = true));
        });
        on!(Actions, on_open_settings, |app, tab| app.open_settings(tab));
        on!(Actions, on_close_settings, |app| app.window.set_settings_open(false));
        on!(Actions, on_toggle_pinned, |app| app.toggle_pinned());
        on!(Actions, on_minimize, |app| app.window.window().set_minimized(true));
        on!(Actions, on_close, |app| app.hide());
        on!(Actions, on_set_switch, |app, key, on| app.set_switch(&key, on));
        on!(Actions, on_set_number, |app, key, value| app.set_number(&key, &value));
        on!(Actions, on_set_choice, |app, key, index| app.set_choice(&key, index));
        on!(Actions, on_press, |app, key| app.press(&key));
        on!(Actions, on_pick_colour, |app, key, hue, saturation| {
            app.pick_colour(&key, hue, saturation)
        });
        on!(Stress, on_toggle, |app, part| app.toggle_stress(part as usize));
        on!(Stress, on_choose_drive, |app, index| {
            let drive = app.stress_letters().get(index as usize).copied();
            app.change(|settings| settings.stress.drive = drive);
        });
        on!(Stress, on_choose_duration, |app, index| {
            let minutes = settings::DURATIONS[index as usize];
            app.change(|settings| settings.stress.minutes = minutes);
        });
        on!(Stress, on_press, |app| app.press_stress());
        on!(Actions, on_nudge, |app, panel, columns, places| {
            let area = Area::ALL[panel as usize];
            app.arrange(|arrangement| arrangement.nudge(area, columns, places));
        });
        on!(Actions, on_resize, |app, panel, column, width, height| {
            app.resize(Area::ALL[panel as usize], column as usize, width, height)
        });
        on!(Actions, on_auto_height, |app, panel| app.change_panel(panel, |p| p.height = None));
        on!(Actions, on_width_changed, |app, width| {
            if app.column_count.replace(layout::column_count(width)) != app.column_count.get() {
                app.rebuild();
            }
        });
        on!(Drag, on_begin, |app, panel| {
            app.column_boxes.borrow_mut().clear();
            app.panel_boxes.borrow_mut().clear();
            app.target.set(None);
            let drag = app.window.global::<Drag>();
            drag.set_name(app.catalog().name(Area::ALL[panel as usize]).into());
            drag.set_panel(panel);
        });
        on!(Drag, on_report_column, |app, column, x, y, width, height| {
            let mut boxes = app.column_boxes.borrow_mut();
            let index = column as usize;
            if boxes.len() <= index {
                let empty = ColumnBox { x: 0.0, y: 0.0, width: 0.0, height: 0.0 };
                boxes.resize(index + 1, empty);
            }
            boxes[index] = ColumnBox { x, y, width, height };
        });
        on!(Drag, on_report_panel, |app, panel, column, y, height| {
            let area = Area::ALL[panel as usize];
            let column = column as usize;
            app.panel_boxes.borrow_mut().push(PanelBox { area, column, y, height });
        });
        on!(Drag, on_move, |app, x, y| app.drag_to(x, y));
        on!(Drag, on_end, |app| {
            let drag = app.window.global::<Drag>();
            let area = Area::ALL[drag.get_panel() as usize];
            drag.set_panel(-1);
            drag.set_line_visible(false);
            if let Some(target) = app.target.take() {
                app.arrange(|arrangement| arrangement.place(area, target.column, target.before));
            }
        });
    }

    fn drag_to(&self, x: f32, y: f32) {
        let drag = self.window.global::<Drag>();
        drag.set_x(x);
        drag.set_y(y);
        let area = Area::ALL[drag.get_panel() as usize];
        let columns = self.column_boxes.borrow();
        let target = layout::drop_target(area, x, y, &columns, &self.panel_boxes.borrow());
        drag.set_line_visible(target.is_some());
        if let Some(target) = target {
            drag.set_line_x(columns[target.column].x);
            drag.set_line_width(columns[target.column].width);
            drag.set_line_y(target.line_y);
            drag.set_line_height(target.line_height);
        }
        self.target.set(target);
    }

    // ---- Settings ----

    fn change<R>(&self, change: impl FnOnce(&mut Settings) -> R) {
        change(&mut self.settings.borrow_mut());
        self.apply_settings();
    }

    fn change_panel(&self, panel: i32, change: impl FnOnce(&mut settings::PanelState)) {
        self.change(|settings| change(settings.panel_mut(Area::ALL[panel as usize])));
    }

    fn arrange(&self, change: impl FnOnce(&mut Arrangement)) {
        let index = self.column_count.get() - 1;
        self.change(|settings| change(&mut settings.arrangements[index]));
    }

    /// Brings everything outside of the settings in line with them.
    fn apply_settings(&self) {
        {
            let settings = self.settings.borrow();
            self.window.set_pinned(settings.pinned);
            self.window.global::<Drag>().set_locked(settings.locked);
            self.controls.csv.store(settings.csv, Ordering::Relaxed);
            self.controls.overlay.store(settings.overlay, Ordering::Relaxed);
            self.base_load.store(settings.base_load, Ordering::Relaxed);
        }
        self.show_design();
        self.rebuild();
        self.state_changed();
    }

    fn show_design(&self) {
        let settings = self.settings.borrow();
        let theme = self.window.global::<Theme>();
        theme.set_appearance(match settings.appearance {
            Appearance::Dark => crate::Appearance::Dark,
            Appearance::Light => crate::Appearance::Light,
            Appearance::System => crate::Appearance::System,
        });
        theme.set_design(match settings.design {
            Design::Calm => crate::Design::Calm,
            Design::Bench => crate::Design::Bench,
            Design::Racing => crate::Design::Racing,
        });
        theme.set_dark(colours::colours(settings.design, false, settings.tints()));
        theme.set_bright(colours::colours(settings.design, true, settings.tints()));
        let corners = corners(settings.design);
        self.window.window().with_winit_window(|native| native.set_corner_preference(corners));
    }

    /// Called for every move of the mouse on a colour wheel, so it changes nothing but colours.
    fn pick_colour(&self, key: &str, hue: f32, saturation: f32) {
        {
            let mut settings = self.settings.borrow_mut();
            let design = settings.design;
            let tints = settings.colours.entry(design).or_default();
            let tint = Some(Tint { hue, saturation });
            match key {
                "primary" => tints.primary = tint,
                _ => tints.secondary = tint,
            }
        }
        self.show_design();
        self.rebuild_settings();
    }

    fn rebuild(&self) {
        {
            let settings = self.settings.borrow();
            let count = self.column_count.get();
            let catalog = self.catalog();
            let columns = view::columns(&catalog, &settings, count);
            self.window.set_empty(!catalog.areas().any(|area| settings.panel(area).shown));
            if self.columns.row_count() == columns.len() {
                // Keeps the scroll position of the columns.
                for (index, column) in columns.into_iter().enumerate() {
                    self.columns.set_row_data(index, column);
                }
            } else {
                self.columns.set_vec(columns);
            }
        }
        self.rebuild_settings();
        self.present();
    }

    fn rebuild_settings(&self) {
        if self.window.get_settings_open() {
            let catalog = self.catalog();
            let tabs = view::tabs(&catalog);
            let Some(tab) = tabs.get(self.window.get_tab() as usize) else { return };
            let (settings, status) = (self.settings.borrow(), self.status.borrow());
            sync(&self.settings_rows, view::settings_rows(&catalog, &settings, &status, *tab));
        }
    }

    pub fn open_settings(&self, tab: i32) {
        self.status.borrow_mut().error.clear();
        self.window.set_tab(tab);
        self.window.set_settings_open(true);
        self.rebuild_settings();
    }

    pub fn toggle_pinned(&self) {
        self.change(|settings| settings.pinned = !settings.pinned);
    }

    fn set_switch(&self, key: &str, on: bool) {
        match key.split_once(':') {
            Some(("show", index)) => {
                if let Some(area) = index.parse().ok().and_then(|i: usize| Area::ALL.get(i)) {
                    self.change(|settings| settings.panel_mut(*area).shown = on);
                }
            }
            Some(("value", id)) => self.change(|settings| settings.set_visible(id, on)),
            Some(("curve", id)) => {
                self.change(|settings| settings.curves.insert(id.to_owned(), on));
            }
            _ => match key {
                "pinned" => self.change(|settings| settings.pinned = on),
                "locked" => self.change(|settings| settings.locked = on),
                "csv" => self.change(|settings| settings.csv = on),
                "overlay" => self.change(|settings| settings.overlay = on),
                "autostart" => self.set_autostart(on),
                _ => {}
            },
        }
    }

    fn set_autostart(&self, on: bool) {
        let result = if on { autostart::enable() } else { autostart::disable() };
        {
            let mut status = self.status.borrow_mut();
            status.error = match result {
                Ok(()) => String::new(),
                Err(error) => fill(self.texts().not_possible, &[&error.to_string()]),
            };
            status.autostart = autostart::is_enabled();
        }
        self.rebuild_settings();
    }

    fn set_number(&self, key: &str, text: &str) {
        let Ok(number) = text.trim().replace(',', ".").parse::<f32>() else { return };
        if key == "base-load" && settings::BASE_LOAD.contains(&number) {
            self.change(|settings| settings.base_load = number.round() as u32);
        } else if let Some(id) = key.strip_prefix("threshold:")
            && settings::THRESHOLD.contains(&number)
        {
            self.change(|settings| settings.thresholds.insert(id.to_owned(), number));
        }
    }

    fn set_choice(&self, key: &str, index: i32) {
        match key {
            "appearance" => {
                let appearance = match index {
                    0 => Appearance::Dark,
                    1 => Appearance::Light,
                    _ => Appearance::System,
                };
                self.change(|settings| settings.appearance = appearance);
            }
            "design" => {
                if let Some(design) = Design::ALL.get(index as usize) {
                    self.change(|settings| settings.design = *design);
                }
            }
            "language" => {
                // The first entry stands for the language of Windows.
                let language = (index as usize).checked_sub(1);
                self.set_language(language.and_then(|index| Language::ALL.get(index)).copied());
            }
            _ => {}
        }
    }

    pub fn set_language(&self, language: Option<Language>) {
        self.settings.borrow_mut().language = language;
        let texts = self.settings.borrow().language().texts();
        let catalog = Catalog::new(&self.hardware, &self.channels, texts);
        self.catalog.replace(Rc::new(catalog));
        self.show_language();
        self.apply_settings();
    }

    /// Writes the file for bug reports and shows it in its folder.
    fn save_diagnosis(&self) {
        let series = self.series.borrow();
        let samples = Samples { channels: &self.channels, series: &series };
        let text = diagnosis::text(&self.hardware, &self.status.borrow(), &samples);
        let result = diagnosis::save(&system::log_folder(), &text);
        self.status.borrow_mut().error = match result {
            Ok(()) => {
                system::open_folder(&system::log_folder());
                String::new()
            }
            Err(error) => fill(self.texts().not_possible, &[&error.to_string()]),
        };
        self.rebuild_settings();
    }

    // ---- Stress test ----

    /// Letters of the drives that the sensors know.
    fn stress_letters(&self) -> Vec<char> {
        let letters = |(_, letters): &(String, String)| letters.replace([':', ' '], "");
        self.hardware.drives.iter().map(letters).collect::<String>().chars().collect()
    }

    fn toggle_stress(&self, part: usize) {
        self.change(|settings| {
            let choice = &mut settings.stress;
            let on = match Part::ALL[part] {
                Part::Cpu => &mut choice.cpu,
                Part::Gpu => &mut choice.gpu,
                Part::Ram => &mut choice.ram,
                Part::Ssd => &mut choice.ssd,
            };
            *on = !*on;
        });
    }

    /// One button: start, confirm the advice before the first start, stop.
    fn press_stress(&self) {
        if let Some(run) = &*self.stress.borrow()
            && !run.report().over
        {
            run.stop();
            return;
        }
        let understood = self.settings.borrow().stress.understood;
        if understood || self.stress_asks.replace(false) {
            self.settings.borrow_mut().stress.understood = true;
            self.start_stress();
        } else {
            self.stress_asks.set(true);
        }
        self.present();
    }

    fn start_stress(&self) {
        let choice = self.settings.borrow().stress.clone();
        let letters = self.stress_letters();
        let letter = choice.drive.filter(|letter| letters.contains(letter));
        let ssd = letter.or(letters.first().copied()).filter(|_| choice.ssd);
        let plan = Plan {
            duration: Duration::from_secs(u64::from(choice.minutes) * 60),
            cpu: choice.cpu,
            gpu: choice.gpu,
            ram: choice.ram,
            ssd,
        };
        // The number of the drive in the channel ids.
        let drive = ssd.and_then(|letter| {
            let place = self.hardware.drives.iter().position(|(_, all)| all.contains(letter));
            place.map(|index| index + 1)
        });
        let series = self.series.borrow();
        let samples = Samples { channels: &self.channels, series: &series };
        let limits = stress::limits(&samples, drive, platform::processor());
        let first = stress::sample(&samples, drive);
        let started = std::env::current_exe().and_then(|own| {
            let program = own.with_file_name(stress::PROGRAM);
            Run::start(&program, &plan, limits, &self.hardware.gpu, &first)
        });
        match started {
            Ok(run) => {
                if let Ok(mut feed) = self.controls.stress.lock() {
                    *feed = Some(run.feed(drive));
                }
                self.stress.replace(Some(run));
                self.stress_error.borrow_mut().clear();
            }
            Err(error) => {
                let text = fill(self.texts().not_possible, &[&error.to_string()]);
                self.stress_error.replace(text);
            }
        }
    }

    fn present_stress(&self, catalog: &Catalog, samples: &Samples, settings: &Settings) {
        let now = stress::sample(samples, None);
        let blind = [Part::Cpu, Part::Gpu]
            .into_iter()
            .filter(|part| now[*part as usize].temperature.is_none());
        let situation = Situation {
            choice: &settings.stress,
            drives: &self.stress_letters(),
            blind: &blind.collect::<Vec<_>>(),
            asks: self.stress_asks.get(),
            error: &self.stress_error.borrow(),
        };
        let report = self.stress.borrow().as_ref().map(Run::report);
        self.show_stress(stress_view::content(catalog, &situation, report.as_ref()));
    }

    fn show_stress(&self, content: stress_view::Content) {
        self.window.global::<Stress>().set_state(content.state);
        sync(&self.stress_parts, content.parts);
        sync(&self.stress_facts, content.facts);
        sync(&self.stress_drives, content.drives);
        sync(&self.stress_durations, content.durations);
    }

    fn press(&self, key: &str) {
        match key {
            "reset-min-max" => self.controls.reset_min_max.store(true, Ordering::Relaxed),
            "reset-layout" => self.change(Settings::reset_layout),
            "original-colours" => self.change(|settings| settings.colours.remove(&settings.design)),
            "open-log" => {
                system::open_folder(&system::log_folder());
            }
            "diagnosis" => self.save_diagnosis(),
            _ => {}
        }
    }

    /// Changes only the two numbers, so that the element under the mouse stays alive.
    fn resize(&self, area: Area, column: usize, width: f32, height: f32) {
        let index = self.column_count.get() - 1;
        let mut settings = self.settings.borrow_mut();
        let height = height.max(layout::MIN_HEIGHT).round();
        settings.panel_mut(area).height = Some(height);
        let window = self.window.window();
        let window_width = window.size().to_logical(window.scale_factor()).width;
        let arrangement = &mut settings.arrangements[index];
        let used = |column| self.columns.row_data(column).is_some_and(|c| c.panels.row_count() > 0);
        arrangement.resize_column(column, width, window_width, used);
        for (row, weight) in arrangement.weights.iter().enumerate() {
            let Some(mut entry) = self.columns.row_data(row) else { continue };
            if row == column {
                let place = entry.panels.iter().position(|panel| panel.index == area as i32);
                if let Some(place) = place
                    && let Some(mut panel) = entry.panels.row_data(place)
                {
                    panel.height = height;
                    entry.panels.set_row_data(place, panel);
                }
            }
            if entry.weight != *weight {
                entry.weight = *weight;
                self.columns.set_row_data(row, entry);
            }
        }
    }

    #[cfg(test)]
    pub fn show_run(&self, run: Run) {
        self.stress.replace(Some(run));
        self.present();
    }

    #[cfg(test)]
    pub fn replace_settings(&self, settings: Settings) {
        self.change(|current| *current = settings);
    }

    #[cfg(test)]
    pub fn settings_copy(&self) -> Settings {
        self.settings.borrow().clone()
    }

    // ---- Measured values ----

    pub fn sampled(&self, series: Vec<Series>) {
        self.series.replace(series);
        self.remember_placement();
        self.save();
        self.present();
        self.state_changed();
    }

    /// Writes only if something has changed.
    pub fn save(&self) {
        let settings = self.settings.borrow();
        if *settings != *self.saved.borrow() {
            // Tried once per change: a full disk must not cause a write attempt every second.
            let _ = settings.save(&self.path);
            self.saved.replace(settings.clone());
        }
    }

    fn present(&self) {
        let series = self.series.borrow();
        let samples = Samples { channels: &self.channels, series: &series };
        let settings = self.settings.borrow();
        let catalog = self.catalog();
        let readings: Vec<Reading> = catalog
            .values
            .iter()
            .map(|value| present::reading(value, &samples, &settings, catalog.texts))
            .collect();
        self.warning.replace(present::warning(&catalog, &readings));
        // A hidden window needs the warning for the tray and nothing else.
        if self.is_shown() {
            let traces = view::curves(&catalog)
                .map(|curve| {
                    let alarm = catalog.index(&curve.id).is_some_and(|i| readings[i].alarm);
                    present::trace(curve, &samples, alarm, settings.design)
                })
                .collect();
            let alarms = Area::ALL.map(|area| {
                let mut values = catalog.values.iter().zip(&readings);
                values.any(|(value, reading)| value.area == area && reading.alarm)
            });
            self.present_stress(&catalog, &samples, &settings);
            sync(&self.chips, self.chips(&catalog, &samples, &settings));
            sync(&self.alarms, alarms.to_vec());
            sync(&self.traces, traces);
            sync(&self.readings, readings);
        }
    }

    fn chips(&self, catalog: &Catalog, samples: &Samples, settings: &Settings) -> Vec<Chip> {
        let t = catalog.texts;
        let chip = |label: String| Chip { label: label.into(), ..Chip::default() };
        let mut chips = Vec::new();
        if let Some(warning) = self.warning() {
            chips.push(Chip { warning: true, ..chip(warning) });
        }
        let status = self.status.borrow();
        if !status.elevated {
            chips.push(chip(t.without_rights.into()));
        } else if !status.pawnio {
            chips.push(chip(t.without_pawnio.into()));
        }
        match present::failed_sensors(catalog, samples) {
            0 => {}
            1 => chips.push(chip(t.one_sensor_silent.into())),
            count => chips.push(chip(fill(t.sensors_silent, &[&count.to_string()]))),
        }
        if self.controls.csv_failed.load(Ordering::Relaxed) {
            chips.push(chip(t.csv_failed.into()));
        } else if settings.csv {
            chips.push(chip(t.csv_running.into()));
        }
        if settings.overlay {
            chips.push(chip(t.overlay_on.into()));
        }
        let hidden = catalog.areas().filter(|area| !settings.panel(*area).shown).count();
        if hidden > 0 {
            let label = fill(t.hidden, &[&hidden.to_string()]);
            chips.push(Chip { opens_settings: true, ..chip(label) });
        }
        chips
    }

    // ---- Window ----

    pub fn is_shown(&self) -> bool {
        let window = self.window.window();
        window.is_visible() && !window.is_minimized()
    }

    pub fn show(&self) {
        let window = self.window.window();
        if !window.is_visible() {
            let placement = self.settings.borrow().window;
            if let Some(placement) = placement {
                window.set_size(LogicalSize::new(placement.width, placement.height));
                window.set_position(PhysicalPosition::new(placement.x, placement.y));
            } else {
                // Without this the window starts with its smallest width.
                window.set_size(FIRST_SIZE);
            }
            // Fails only if the platform cannot create a window at all. Then the tray remains.
            let _ = self.window.show();
            self.prepare_native_window();
        }
        window.set_minimized(false);
        self.present();
        self.state_changed();
    }

    /// Settings that Slint does not offer. The native window only exists once the event loop
    /// runs, therefore this waits for it.
    fn prepare_native_window(&self) {
        let window = self.window.as_weak();
        let corners = corners(self.settings.borrow().design);
        let prepare = async move {
            let Some(window) = window.upgrade() else { return };
            let Ok(native) = window.window().winit_window().await else { return };
            native.set_corner_preference(corners);

            // A monitor may be missing since the last start.
            let title_bar = PhysicalSize::new(
                native.outer_size().width,
                (layout::TITLE_BAR * native.scale_factor() as f32) as u32,
            );
            let monitors = native.available_monitors().map(|m| (m.position(), m.size()));
            let monitors: Vec<_> = monitors
                .map(|(at, size)| {
                    let at = PhysicalPosition::new(at.x, at.y);
                    (at, PhysicalSize::new(size.width, size.height))
                })
                .collect();
            let position = window.window().position();
            if let Some((first, _)) = monitors.first()
                && !layout::is_reachable(position, title_bar, &monitors)
            {
                let corner = PhysicalPosition::new(first.x + 80, first.y + 80);
                window.window().set_position(corner);
            }
        };
        // Fails only without an event loop, and then there is no window either.
        let _ = slint::spawn_local(prepare);
    }

    pub fn hide(&self) {
        self.remember_placement();
        let _ = self.window.hide();
        self.save();
        self.state_changed();
    }

    fn remember_placement(&self) {
        let window = self.window.window();
        if !self.is_shown() || window.is_maximized() {
            return;
        }
        let (position, size) = (window.position(), window.size());
        let size = size.to_logical(window.scale_factor());
        self.settings.borrow_mut().window = Some(Placement {
            x: position.x,
            y: position.y,
            width: size.width,
            height: size.height,
        });
    }
}

/// Corners of the window that fit those of the panels.
fn corners(design: Design) -> CornerPreference {
    match design {
        Design::Calm => CornerPreference::Round,
        Design::Bench => CornerPreference::RoundSmall,
        Design::Racing => CornerPreference::DoNotRound,
    }
}

/// Fixed words of a window. Window and tray menu have their own copy.
pub fn set_words(words: &Words, t: &Texts) {
    words.set_font(t.font.into());
    words.set_now(t.now.into());
    words.set_min(t.min.into());
    words.set_max(t.max.into());
    words.set_estimated(t.estimated.into());
    words.set_warning(t.warning.into());
    words.set_no_data(t.no_data.into());
    words.set_not_available(t.not_available.into());
    words.set_settings(t.settings.into());
    words.set_all_hidden(t.all_hidden.into());
    words.set_show_all(t.show_all.into());
    words.set_show(t.show.into());
    words.set_hide(t.hide.into());
    words.set_quit(t.quit.into());
    words.set_always_on_top(t.always_on_top.into());
    words.set_duration(t.duration.into());
    words.set_running(t.running.into());
}

/// Updates a model in place. Unchanged rows cause no redraw.
fn sync<T: Clone + PartialEq + 'static>(model: &VecModel<T>, rows: Vec<T>) {
    while model.row_count() > rows.len() {
        model.remove(model.row_count() - 1);
    }
    for (index, row) in rows.into_iter().enumerate() {
        match model.row_data(index) {
            None => model.push(row),
            Some(old) if old != row => model.set_row_data(index, row),
            Some(_) => {}
        }
    }
}

pub fn icon_image(warning: bool) -> Image {
    const SIZE: u32 = 32;
    let pixels = icon::pixels(SIZE, warning);
    Image::from_rgba8(SharedPixelBuffer::<Rgba8Pixel>::clone_from_slice(&pixels, SIZE, SIZE))
}
