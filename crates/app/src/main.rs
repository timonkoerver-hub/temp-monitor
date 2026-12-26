#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

mod app;
mod autostart;
mod catalog;
mod colours;
mod csv_log;
mod diagnosis;
mod digits;
mod icon;
mod layout;
mod present;
mod settings;
mod stress;
mod stress_view;
mod system;
mod texts;
mod view;
mod worker;

#[cfg(test)]
mod ui_tests;

slint::include_modules!();

use std::error::Error;
use std::rc::Rc;
use std::sync::atomic::{AtomicU32, Ordering};
use std::sync::{Arc, Mutex};

use temp_sensors::monitors::{board, cpu, gpu, psu, ssd};
use temp_sensors::sampler::Sampler;
use temp_sensors::{pawnio, platform};

use app::{App, Setup};
use catalog::Hardware;
use present::Samples;
use settings::Settings;
use worker::{Controls, Event};

/// Runs with the rights at hand instead of asking for more. For tests without a prompt.
const NO_ELEVATION: &str = "--no-elevation";
/// Changes the task and ends. Called by the setup.
const ENABLE_AUTOSTART: &str = "--enable-autostart";
const DISABLE_AUTOSTART: &str = "--disable-autostart";
/// Ends the running app. Called by the setup before it replaces or removes the files.
const QUIT: &str = "--quit";

fn main() -> Result<(), Box<dyn Error>> {
    let has_argument = |wanted| std::env::args().any(|argument| argument == wanted);
    if has_argument(ENABLE_AUTOSTART) {
        return Ok(autostart::enable()?);
    }
    if has_argument(DISABLE_AUTOSTART) {
        return Ok(autostart::disable()?);
    }
    if has_argument(QUIT) {
        system::quit_running_instance();
        return Ok(());
    }
    let elevated = system::is_elevated();
    // The task needs no prompt. If the user declines the prompt, the app still starts and says
    // that sensors are missing.
    if !elevated && !has_argument(NO_ELEVATION) && (autostart::run() || system::restart_elevated())
    {
        return Ok(());
    }
    if !system::become_only_instance() {
        return Ok(());
    }

    let path = Settings::path();
    let settings = Settings::load(&path);
    let base_load = Arc::new(AtomicU32::new(settings.base_load));
    let cpu = cpu::CpuMonitor::new();
    let gpu = gpu::GpuMonitor::new();
    let ssd = ssd::SsdMonitor::new();
    let mut hardware = Hardware {
        cpu: short_name(&platform::processor().name),
        // Without rights there are no values that could be wrong.
        cpu_is_checked: cpu.is_checked() || !elevated,
        gpu: gpu.name().map(short_name).unwrap_or_default(),
        // Without a name there is no supported card, only the frame rates of any card.
        gpu_is_checked: gpu.is_checked() || gpu.name().is_none(),
        board: platform::mainboard()
            .map(|board| board.product.trim_end_matches(" GAMING").to_owned())
            .unwrap_or_default(),
        drives: ssd
            .drives()
            .iter()
            .map(|drive| {
                let letters: Vec<String> =
                    drive.letters.iter().map(|letter| format!("{letter}:")).collect();
                (short_name(&drive.model), letters.join(" "))
            })
            .collect(),
        ..Hardware::default()
    };
    // The power supply estimate needs CPU and graphics card before it. Drives answer slowly
    // and come last.
    let mut sampler = Sampler::new(vec![
        Box::new(cpu),
        Box::new(gpu),
        Box::new(board::BoardMonitor::new()),
        Box::new(psu::PsuMonitor::new(base_load.clone())),
        Box::new(ssd),
    ]);
    // The panels need the limits of the hardware for their scales.
    sampler.sample();
    let first = Samples { channels: sampler.channels(), series: sampler.series() };
    hardware.cpu_temperature_limit = Some(stress::cpu_limit(&first, platform::processor()));
    hardware.cpu_power_limit = first.now("cpu.ppt.limit");
    hardware.gpu_power_limit = first.now("gpu.power.limit");

    slint::BackendSelector::new().backend_name("winit".into()).select()?;
    let controls = Arc::new(Controls::default());
    let app = App::new(Setup {
        hardware,
        channels: sampler.channels().to_vec(),
        controls: controls.clone(),
        base_load,
        settings,
        path,
        status: view::Status {
            autostart: autostart::is_enabled(),
            installed: autostart::is_installed(),
            elevated,
            pawnio: pawnio::is_installed(),
            error: String::new(),
        },
    })?;
    app.window.set_symbol(app::icon_image(false));
    let _tray = create_tray(&app)?;

    let worker = worker::start(sampler, controls.clone(), notifier(&app));
    app.show();
    slint::run_event_loop_until_quit()?;
    app.hide();
    // Lets a running CSV line and the in-game display end properly.
    controls.stop.store(true, Ordering::Relaxed);
    let _ = worker.join();
    Ok(())
}

/// Hands events of the sensor thread to the UI thread. Only the newest values count, so a busy
/// UI does not build up a queue.
fn notifier(app: &Rc<App>) -> impl Fn(Event) + Send + 'static {
    let weak = Rc::downgrade(app);
    APP.set(Some(weak));
    let latest = Arc::new(Mutex::new(None));
    move |event| {
        let result = match event {
            Event::Sampled(series) => {
                let waiting = latest.lock().map(|mut slot| slot.replace(series).is_some());
                if waiting.unwrap_or(true) {
                    return;
                }
                let latest = latest.clone();
                slint::invoke_from_event_loop(move || {
                    let series = latest.lock().ok().and_then(|mut slot| slot.take());
                    if let (Some(series), Some(app)) = (series, current_app()) {
                        app.sampled(series);
                    }
                })
            }
            Event::ShowWindow => slint::invoke_from_event_loop(|| {
                if let Some(app) = current_app() {
                    app.show();
                }
            }),
            Event::Quit => slint::quit_event_loop(),
        };
        // An error means that the event loop has ended. The thread is stopped right after.
        let _ = result;
    }
}

thread_local! {
    /// The app for closures that come from another thread and cannot carry an `Rc`.
    static APP: std::cell::Cell<Option<std::rc::Weak<App>>> = const { std::cell::Cell::new(None) };
}

fn current_app() -> Option<Rc<App>> {
    let weak = APP.take()?;
    let app = weak.upgrade();
    APP.set(Some(weak));
    app
}

fn create_tray(app: &Rc<App>) -> Result<Tray, slint::PlatformError> {
    let tray = Tray::new()?;
    let with_app = |action: fn(&App)| {
        let weak = Rc::downgrade(app);
        move || {
            if let Some(app) = weak.upgrade() {
                action(&app);
            }
        }
    };
    tray.on_toggle(with_app(|app| if app.is_shown() { app.hide() } else { app.show() }));
    tray.on_toggle_pinned(with_app(App::toggle_pinned));
    tray.on_settings(with_app(|app| {
        app.open_settings(0);
        app.show();
    }));
    tray.on_quit(|| {
        let _ = slint::quit_event_loop();
    });

    let icons = [app::icon_image(false), app::icon_image(true)];
    tray.set_symbol(icons[0].clone());
    let weak = tray.as_weak();
    let warned = std::cell::Cell::new(false);
    app.on_state(move |app| {
        let Some(tray) = weak.upgrade() else { return };
        app::set_words(&tray.global::<Words>(), app.texts());
        let warning = app.warning();
        if warned.replace(warning.is_some()) != warning.is_some() {
            tray.set_symbol(icons[usize::from(warning.is_some())].clone());
        }
        tray.set_message(warning.unwrap_or_else(|| "Temp Monitor".into()).into());
        tray.set_shown(app.is_shown());
        tray.set_pinned(app.is_pinned());
    });
    tray.show()?;
    Ok(tray)
}

/// `NVIDIA GeForce RTX 5060 Ti` and `13th Gen Intel(R) Core(TM) i9-13900K` are too long for the
/// head of a panel.
fn short_name(name: &str) -> String {
    const NEEDLESS: [&str; 9] =
        ["NVIDIA", "GeForce", "AMD", "Intel", "Samsung", "SSD", "Processor", "Gen", "CPU"];
    let name = name.replace("(R)", "").replace("(TM)", "");
    // Behind these follow the base clock or the integrated graphics.
    let end = |word: &&str| !["@", "w/", "with"].contains(word);
    let mut words: Vec<&str> = name.split_whitespace().take_while(end).collect();
    words.retain(|word| {
        !NEEDLESS.contains(word) && !word.ends_with("-Core") && !word.ends_with("th")
    });
    words.join(" ")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn names_are_shortened() {
        assert_eq!(short_name("AMD Ryzen 7 5800X3D 8-Core Processor"), "Ryzen 7 5800X3D");
        assert_eq!(short_name("NVIDIA GeForce RTX 5060 Ti"), "RTX 5060 Ti");
        assert_eq!(short_name("Samsung SSD 990 PRO 1TB"), "990 PRO 1TB");
        assert_eq!(short_name("13th Gen Intel(R) Core(TM) i9-13900K"), "Core i9-13900K");
        assert_eq!(short_name("Intel(R) Core(TM) i7-8700K CPU @ 3.70GHz"), "Core i7-8700K");
        assert_eq!(short_name("AMD Ryzen 7 7840U w/ Radeon 780M Graphics"), "Ryzen 7 7840U");
        assert_eq!(short_name("AMD Radeon RX 7800 XT"), "Radeon RX 7800 XT");
    }
}
