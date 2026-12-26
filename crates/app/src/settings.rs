//! User settings, stored as TOML in `%LOCALAPPDATA%\TempMonitor`.

use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};
use std::{env, fs, io};

use serde::{Deserialize, Serialize};

use crate::catalog::{Area, CurveSpec, Value};
use crate::layout::Arrangement;
use crate::texts::Language;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Appearance {
    Dark,
    Light,
    System,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Design {
    Calm,
    Bench,
    Racing,
}

impl Design {
    pub const ALL: [Self; 3] = [Self::Calm, Self::Bench, Self::Racing];
}

/// Place on the colour wheel.
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub struct Tint {
    /// Degrees from red over yellow and green to blue.
    pub hue: f32,
    /// 0 in the centre of the wheel, 1 at its edge.
    pub saturation: f32,
}

impl Tint {
    fn is_valid(&self) -> bool {
        (0.0..=360.0).contains(&self.hue) && (0.0..=1.0).contains(&self.saturation)
    }
}

/// Colours chosen by the user. `None`: the original colour of the design.
#[derive(Debug, Clone, Copy, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Tints {
    /// Curves, bars, marks and switches.
    pub primary: Option<Tint>,
    /// Window, panels, lines and buttons.
    pub secondary: Option<Tint>,
}

#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub struct Placement {
    /// Physical pixels on the virtual desktop.
    pub x: i32,
    pub y: i32,
    /// Logical pixels.
    pub width: f32,
    pub height: f32,
}

#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct PanelState {
    pub shown: bool,
    pub open: bool,
    /// List behind the "more" button is visible.
    pub expanded: bool,
    /// Logical pixels. `None`: as high as the content.
    pub height: Option<f32>,
}

impl Default for PanelState {
    fn default() -> Self {
        Self { shown: true, open: true, expanded: false, height: None }
    }
}

impl PanelState {
    /// The stress test is needed rarely, so it starts as a single line.
    fn first(area: Area) -> Self {
        Self { open: area != Area::Stress, ..Self::default() }
    }
}

/// Last selection in the stress test panel.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct StressChoice {
    pub cpu: bool,
    pub gpu: bool,
    pub ram: bool,
    pub ssd: bool,
    /// Letter of the drive. `None`: the first one.
    pub drive: Option<char>,
    pub minutes: u32,
    /// The advice to save all work was confirmed once.
    pub understood: bool,
}

impl Default for StressChoice {
    fn default() -> Self {
        Self {
            cpu: true,
            gpu: true,
            ram: false,
            ssd: false,
            drive: None,
            minutes: 10,
            understood: false,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Settings {
    /// `None`: the language of Windows.
    pub language: Option<Language>,
    pub appearance: Appearance,
    pub design: Design,
    /// Every design remembers its own colours.
    pub colours: BTreeMap<Design, Tints>,
    pub pinned: bool,
    /// Panels cannot be dragged.
    pub locked: bool,
    pub csv: bool,
    pub overlay: bool,
    /// Watts of everything except CPU and graphics card.
    pub base_load: u32,
    pub window: Option<Placement>,
    /// Hidden values: id, or id with the prefix `head:` for the place next to the main value.
    pub hidden: BTreeSet<String>,
    /// Curves that differ from the default.
    pub curves: BTreeMap<String, bool>,
    /// Thresholds that differ from the default.
    pub thresholds: BTreeMap<String, f32>,
    pub stress: StressChoice,
    pub panels: BTreeMap<Area, PanelState>,
    /// For one, two and three columns.
    pub arrangements: Vec<Arrangement>,
}

impl Default for Settings {
    fn default() -> Self {
        Self {
            language: None,
            appearance: Appearance::Dark,
            design: Design::Calm,
            colours: BTreeMap::new(),
            pinned: false,
            locked: false,
            csv: false,
            overlay: false,
            base_load: 50,
            window: None,
            hidden: BTreeSet::new(),
            curves: BTreeMap::new(),
            thresholds: BTreeMap::new(),
            stress: StressChoice::default(),
            panels: BTreeMap::new(),
            arrangements: Arrangement::defaults(),
        }
    }
}

pub const BASE_LOAD: std::ops::RangeInclusive<f32> = 0.0..=500.0;
pub const THRESHOLD: std::ops::RangeInclusive<f32> = 20.0..=110.0;
/// Durations of the stress test in minutes.
pub const DURATIONS: [u32; 4] = [1, 10, 30, 60];

impl Settings {
    /// Missing file: defaults. Unreadable file: defaults, and the file is kept under a second
    /// name instead of being overwritten.
    pub fn load(path: &Path) -> Self {
        let Ok(text) = fs::read_to_string(path) else { return Self::default() };
        match toml::from_str::<Self>(&text) {
            Ok(settings) => settings.repaired(),
            Err(_) => {
                let _ = fs::rename(path, path.with_extension("unreadable.toml"));
                Self::default()
            }
        }
    }

    pub fn save(&self, path: &Path) -> io::Result<()> {
        let text = toml::to_string_pretty(self).map_err(io::Error::other)?;
        if let Some(folder) = path.parent() {
            fs::create_dir_all(folder)?;
        }
        // A crash or power loss while writing must not leave half a file behind.
        let temporary = path.with_extension("tmp");
        fs::write(&temporary, text)?;
        fs::rename(temporary, path)
    }

    /// Values from a file edited by hand can be out of range.
    fn repaired(mut self) -> Self {
        self.arrangements.iter_mut().for_each(Arrangement::add_missing);
        if !DURATIONS.contains(&self.stress.minutes) {
            self.stress.minutes = StressChoice::default().minutes;
        }
        if !Arrangement::all_valid(&self.arrangements) {
            self.arrangements = Arrangement::defaults();
        }
        self.thresholds.retain(|_, value| THRESHOLD.contains(value));
        for tints in self.colours.values_mut() {
            tints.primary = tints.primary.filter(Tint::is_valid);
            tints.secondary = tints.secondary.filter(Tint::is_valid);
        }
        self.base_load = self.base_load.min(*BASE_LOAD.end() as u32);
        self
    }

    pub fn path() -> PathBuf {
        let folder = env::var_os("LOCALAPPDATA").map(PathBuf::from).unwrap_or_else(env::temp_dir);
        folder.join("TempMonitor").join("settings.toml")
    }

    pub fn panel(&self, area: Area) -> PanelState {
        self.panels.get(&area).copied().unwrap_or_else(|| PanelState::first(area))
    }

    pub fn panel_mut(&mut self, area: Area) -> &mut PanelState {
        self.panels.entry(area).or_insert_with(|| PanelState::first(area))
    }

    /// Colours for the design in use.
    pub fn tints(&self) -> Tints {
        self.colours.get(&self.design).copied().unwrap_or_default()
    }

    pub fn is_visible(&self, key: &str) -> bool {
        !self.hidden.contains(key)
    }

    pub fn set_visible(&mut self, key: &str, visible: bool) {
        if visible {
            self.hidden.remove(key);
        } else {
            self.hidden.insert(key.to_owned());
        }
    }

    pub fn shows_curve(&self, curve: &CurveSpec) -> bool {
        self.curves.get(&curve.id).copied().unwrap_or(curve.shown)
    }

    pub fn threshold(&self, value: &Value) -> Option<f32> {
        value.threshold.map(|default| self.thresholds.get(&value.id).copied().unwrap_or(default))
    }

    pub fn language(&self) -> Language {
        self.language.unwrap_or_else(Language::of_windows)
    }

    pub fn reset_layout(&mut self) {
        self.arrangements = Arrangement::defaults();
        self.panels.clear();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn folder(name: &str) -> PathBuf {
        let folder = env::temp_dir().join(format!("temp-monitor-{name}-{}", std::process::id()));
        fs::create_dir_all(&folder).unwrap();
        folder
    }

    #[test]
    fn survives_a_round_trip() {
        let folder = folder("round-trip");
        let path = folder.join("settings.toml");
        let mut settings = Settings { base_load: 65, pinned: true, ..Settings::default() };
        settings.window = Some(Placement { x: -1900, y: 20, width: 1000.0, height: 720.5 });
        settings.language = Some(Language::Japanese);
        settings.stress.drive = Some('D');
        settings.design = Design::Racing;
        let primary = Some(Tint { hue: 210.0, saturation: 0.8 });
        settings.colours.insert(Design::Bench, Tints { primary, secondary: None });
        settings.set_visible("cpu.fclk", false);
        settings.thresholds.insert("cpu.temp".into(), 88.0);
        settings.panel_mut(Area::Ssd).height = Some(300.0);
        settings.save(&path).unwrap();
        assert_eq!(Settings::load(&path), settings);
        fs::remove_dir_all(folder).unwrap();
    }

    #[test]
    fn broken_file_is_kept_and_defaults_are_used() {
        let folder = folder("broken");
        let path = folder.join("settings.toml");
        fs::write(&path, "pinned = maybe").unwrap();
        assert_eq!(Settings::load(&path), Settings::default());
        assert!(folder.join("settings.unreadable.toml").exists());
        fs::remove_dir_all(folder).unwrap();
    }

    #[test]
    fn invalid_content_is_repaired() {
        let text = "base_load = 9000\narrangements = []\n[thresholds]\n\"cpu.temp\" = 900.0\n\
                    [colours.bench]\nprimary = { hue = nan, saturation = 0.5 }\n\
                    secondary = { hue = 20.0, saturation = 0.5 }\n";
        let settings = toml::from_str::<Settings>(text).unwrap().repaired();
        assert_eq!(settings.base_load, 500);
        assert_eq!(settings.arrangements, Arrangement::defaults());
        assert!(settings.thresholds.is_empty());
        let secondary = Some(Tint { hue: 20.0, saturation: 0.5 });
        assert_eq!(settings.colours[&Design::Bench], Tints { primary: None, secondary });
    }
}
