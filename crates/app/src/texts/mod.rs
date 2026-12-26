//! All words of the user interface. One file per language with the same fields, so the program
//! does not compile while a translation is missing.
//!
//! `{0}` and `{1}` are places for values, see [`fill`].

mod chinese;
mod english;
mod german;
mod japanese;
mod spanish;

use serde::{Deserialize, Serialize};
use windows::Win32::Globalization::GetUserDefaultUILanguage;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Language {
    German,
    English,
    Spanish,
    Japanese,
    Chinese,
}

impl Language {
    pub const ALL: [Language; 5] = [
        Language::German,
        Language::English,
        Language::Spanish,
        Language::Japanese,
        Language::Chinese,
    ];

    /// Language of the Windows interface, English if there is no translation for it.
    pub fn of_windows() -> Self {
        // The lower ten bits are the language, the others the region.
        match unsafe { GetUserDefaultUILanguage() } & 0x3FF {
            0x07 => Language::German,
            0x0A => Language::Spanish,
            0x11 => Language::Japanese,
            0x04 => Language::Chinese,
            _ => Language::English,
        }
    }

    pub fn texts(self) -> &'static Texts {
        match self {
            Language::German => &german::TEXTS,
            Language::English => &english::TEXTS,
            Language::Spanish => &spanish::TEXTS,
            Language::Japanese => &japanese::TEXTS,
            Language::Chinese => &chinese::TEXTS,
        }
    }
}

/// Replaces `{0}`, `{1}` and so on.
pub fn fill(template: &str, values: &[&str]) -> String {
    let mut text = template.to_owned();
    for (index, value) in values.iter().enumerate() {
        text = text.replace(&format!("{{{index}}}"), value);
    }
    text
}

#[derive(Debug)]
pub struct Texts {
    /// Name of the language in itself.
    pub language: &'static str,
    /// Chinese and Japanese share character codes with different shapes, so the font decides
    /// which ones appear.
    pub font: &'static str,
    pub decimal_comma: bool,

    // Panels, in the order of `Area`.
    pub areas: [&'static str; 6],

    // Values
    pub temperature: &'static str,
    pub usage: &'static str,
    pub load: &'static str,
    pub power: &'static str,
    pub voltage: &'static str,
    pub clock: &'static str,
    pub memory: &'static str,
    pub memory_clock: &'static str,
    pub video_memory_clock: &'static str,
    pub soc_voltage: &'static str,
    pub memory_controller: &'static str,
    pub highest_clock: &'static str,
    pub cores_and_cache: &'static str,
    pub soc_power: &'static str,
    pub active: &'static str,
    pub core: &'static str,
    pub cores: &'static str,
    pub cores_more: &'static str,
    pub more_values: &'static str,
    pub core_clock: &'static str,
    /// Number of the fan.
    pub fan: &'static str,
    /// Name of a fan, to tell its speed in rpm from its speed in percent.
    pub fan_rpm: &'static str,
    pub limited: &'static str,
    pub idle: &'static str,
    pub average: &'static str,
    pub frame_time: &'static str,
    pub frame_rate: &'static str,
    pub one_drive: &'static str,
    /// Number of drives.
    pub drives: &'static str,
    /// Number of the drive.
    pub drive: &'static str,
    pub read: &'static str,
    pub write: &'static str,
    pub health: &'static str,
    pub spare: &'static str,
    pub written: &'static str,
    pub hours: &'static str,
    pub media_errors: &'static str,
    pub unsafe_shutdowns: &'static str,
    pub all_values: &'static str,
    pub board: &'static str,
    pub cpu_socket: &'static str,
    pub cpu_fan: &'static str,
    /// Number of the fan.
    pub case_fan: &'static str,
    pub m2_fan: &'static str,
    pub aio_pump: &'static str,
    pub water_pump: &'static str,
    /// Voltage, for example `3.3 V`.
    pub standby: &'static str,
    pub battery: &'static str,
    pub fans_and_sensors: &'static str,
    pub total_load: &'static str,
    pub estimated_load: &'static str,
    pub rail: &'static str,
    pub rpm: &'static str,

    // State of a value
    pub now: &'static str,
    pub min: &'static str,
    pub max: &'static str,
    pub estimated: &'static str,
    pub warning: &'static str,
    pub no_data: &'static str,
    pub not_available: &'static str,
    pub sensor_silent: &'static str,
    pub no_signal: &'static str,
    pub stopped: &'static str,
    pub none: &'static str,
    /// Threshold with unit.
    pub threshold_reached: &'static str,
    /// Distance with unit.
    pub above_threshold: &'static str,
    /// Distance and threshold with unit.
    pub headroom: &'static str,
    pub one_more: &'static str,
    /// Number of further warnings.
    pub more: &'static str,
    /// Threshold with unit.
    pub threshold: &'static str,
    /// Lower and upper end with unit.
    pub range: &'static str,

    // Window and tray
    pub all_hidden: &'static str,
    pub show_all: &'static str,
    pub show: &'static str,
    pub hide: &'static str,
    pub quit: &'static str,
    pub settings: &'static str,
    pub always_on_top: &'static str,
    pub without_rights: &'static str,
    pub without_pawnio: &'static str,
    pub one_sensor_silent: &'static str,
    /// Number of sensors.
    pub sensors_silent: &'static str,
    pub csv_failed: &'static str,
    pub csv_running: &'static str,
    pub overlay_on: &'static str,
    /// Number of hidden panels.
    pub hidden: &'static str,

    // Settings: general
    pub general: &'static str,
    pub language_title: &'static str,
    pub like_windows: &'static str,
    pub start: &'static str,
    pub autostart: &'static str,
    pub autostart_hint: &'static str,
    pub autostart_not_installed: &'static str,
    pub autostart_no_rights: &'static str,
    /// Message of Windows.
    pub not_possible: &'static str,
    pub record_and_show: &'static str,
    pub csv: &'static str,
    pub csv_hint: &'static str,
    pub logs: &'static str,
    pub logs_hint: &'static str,
    pub open_folder: &'static str,
    pub overlay: &'static str,
    pub overlay_hint: &'static str,
    pub min_and_max: &'static str,
    pub since_start: &'static str,
    pub since_start_hint: &'static str,
    pub reset: &'static str,

    // Settings: design
    pub design: &'static str,
    /// Names of the designs.
    pub calm: &'static str,
    pub bench: &'static str,
    pub racing: &'static str,
    pub appearance: &'static str,
    pub dark: &'static str,
    pub light: &'static str,
    pub colours: &'static str,
    pub colours_hint: &'static str,
    pub primary: &'static str,
    pub secondary: &'static str,
    pub original_colours: &'static str,

    // Settings: main window
    pub main_window: &'static str,
    pub window: &'static str,
    pub lock: &'static str,
    pub lock_hint: &'static str,
    pub show_panels: &'static str,
    pub arrangement: &'static str,
    pub order_and_sizes: &'static str,

    // Settings: one panel
    /// Name of the panel.
    pub show_panel: &'static str,
    pub next_to_main: &'static str,
    pub values_in_list: &'static str,
    pub curves: &'static str,
    pub thresholds: &'static str,
    pub estimate: &'static str,
    pub base_load: &'static str,
    pub base_load_hint: &'static str,

    // Settings: about
    pub about: &'static str,
    pub about_free: &'static str,
    pub about_read_only: &'static str,
    pub about_network: &'static str,
    pub about_beta: &'static str,
    pub project_page: &'static str,
    pub licences: &'static str,
    pub made_with: &'static str,
    pub report_problem: &'static str,
    pub diagnosis: &'static str,
    pub diagnosis_hint: &'static str,
    pub save: &'static str,

    // Stress test
    pub stress_warning: &'static str,
    pub understood: &'static str,
    pub stress_ssd_hint: &'static str,
    pub duration: &'static str,
    pub minutes: &'static str,
    pub begin: &'static str,
    pub stop: &'static str,
    /// Time as minutes and seconds.
    pub remaining: &'static str,
    pub ready: &'static str,
    pub preparing: &'static str,
    pub running: &'static str,
    pub no_errors: &'static str,
    pub one_error: &'static str,
    /// Number of errors.
    pub errors: &'static str,
    /// Number of the core.
    pub error_on_core: &'static str,
    pub passed: &'static str,
    pub stopped_by_user: &'static str,
    /// Part and temperature with unit.
    pub stopped_too_hot: &'static str,
    /// Part.
    pub stopped_no_temperature: &'static str,
    pub stopped_errors: &'static str,
    /// A part could not run or ended early.
    pub incomplete: &'static str,
    pub stopped_unexpectedly: &'static str,
    /// Part.
    pub needs_temperature: &'static str,
    pub choose_part: &'static str,
    pub no_graphics_card: &'static str,
    pub not_enough_memory: &'static str,
    pub not_enough_space: &'static str,
    pub driver_reset: &'static str,
    pub cannot_run: &'static str,
    pub highest_temperature: &'static str,
    pub highest_power: &'static str,
    pub lowest_clock: &'static str,
}

impl Texts {
    pub fn number(&self, value: f32, decimals: usize) -> String {
        self.decimal(format!("{value:.decimals$}"))
    }

    /// Without needless decimals: `85`, `85,5`.
    pub fn plain(&self, value: f32) -> String {
        self.decimal(value.to_string())
    }

    fn decimal(&self, number: String) -> String {
        if self.decimal_comma { number.replace('.', ",") } else { number }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn places_for_values_are_the_same_in_all_languages() {
        // The source files list the same fields in the same order, one per line.
        let places = |source: &str| -> Vec<(String, usize, usize)> {
            source
                .lines()
                .filter_map(|line| line.trim().split_once(": "))
                .map(|(field, text)| {
                    (field.to_owned(), text.matches("{0}").count(), text.matches("{1}").count())
                })
                .collect()
        };
        let english = places(include_str!("english.rs"));
        assert!(english.len() > 100);
        for source in [
            include_str!("german.rs"),
            include_str!("spanish.rs"),
            include_str!("japanese.rs"),
            include_str!("chinese.rs"),
        ] {
            assert_eq!(places(source), english);
        }
    }

    #[test]
    fn numbers_follow_the_language() {
        assert_eq!(Language::German.texts().number(82.94, 1), "82,9");
        assert_eq!(Language::Japanese.texts().number(82.94, 1), "82.9");
        assert_eq!(Language::Spanish.texts().plain(85.5), "85,5");
        assert_eq!(fill("{1} of {0}", &["a", "b"]), "b of a");
    }
}
