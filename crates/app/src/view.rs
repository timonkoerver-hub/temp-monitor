//! Builds the structure of the panels and the settings sheet from catalog and settings.

use slint::{ModelRc, SharedString, VecModel};

use crate::catalog::{Area, Block, Catalog, CurveSpec, Kind, PanelSpec, Scale};
use crate::colours;
use crate::settings::{Appearance, Design, Settings};
use crate::texts::{Language, Texts, fill};
use crate::{Column, Curve, Drive, Panel, Row, RowKind, Setting, SettingKind, Side};

/// Shown as text only: a browser started from here would run with administrator rights.
const PROJECT_PAGE: &str = "github.com/timonkoerver-hub/temp-monitor";

/// Curves of all panels in a fixed order. The position is the index of the trace in the UI.
pub fn curves(catalog: &Catalog) -> impl Iterator<Item = &CurveSpec> {
    catalog.panels.iter().flat_map(|panel| &panel.curves)
}

fn model<T: Clone + 'static>(entries: Vec<T>) -> ModelRc<T> {
    ModelRc::new(VecModel::from(entries))
}

/// Index of the reading in the UI, -1 for a place that stays empty.
fn reading(catalog: &Catalog, id: &str) -> i32 {
    catalog.index(id).map_or(-1, |index| index as i32)
}

pub fn columns(catalog: &Catalog, settings: &Settings, count: usize) -> Vec<Column> {
    let arrangement = &settings.arrangements[count - 1];
    let columns = arrangement.columns.iter().zip(&arrangement.weights);
    columns
        .map(|(areas, weight)| Column {
            panels: model(
                areas
                    .iter()
                    .filter(|area| settings.panel(**area).shown)
                    .filter_map(|area| catalog.panel(*area))
                    .map(|spec| panel(catalog, settings, spec))
                    .collect(),
            ),
            weight: *weight,
        })
        .collect()
}

fn panel(catalog: &Catalog, settings: &Settings, spec: &PanelSpec) -> Panel {
    let area = spec.area;
    let state = settings.panel(area);
    let shown: Vec<Curve> = spec
        .curves
        .iter()
        .filter(|curve| settings.shows_curve(curve))
        .map(|curve| self::curve(catalog, settings, curve))
        .collect();
    let sides = |entries: &[(String, String)]| {
        let shown = entries.iter().filter(|(_, id)| settings.is_visible(&head_key(id)));
        model(
            shown
                .map(|(label, id)| Side { label: label.into(), reading: reading(catalog, id) })
                .collect(),
        )
    };
    let drives = spec.drives.iter().map(|drive| {
        let curve = spec.curves.iter().find(|curve| curve.id == drive.main);
        let curve = curve.filter(|curve| settings.shows_curve(curve));
        Drive {
            name: drive.name.as_str().into(),
            reading: reading(catalog, &drive.main),
            curves: model(curve.map(|c| self::curve(catalog, settings, c)).into_iter().collect()),
            sides: sides(&drive.sides),
        }
    });
    // Little space: small curve next to the value, or a strip without caption.
    let (sparks, curves) = match area {
        Area::Psu => (shown, Vec::new()),
        Area::Ssd => (Vec::new(), Vec::new()),
        _ => (Vec::new(), shown),
    };
    let expanded = state.expanded || spec.more.is_empty();
    let has_scale = catalog.value(&spec.main).is_some_and(|value| value.scale != Scale::None);
    let tab = tabs(catalog).iter().position(|tab| *tab == Tab::Area(area));
    Panel {
        index: area as i32,
        name: catalog.name(area).into(),
        subtitle: spec.subtitle.as_str().into(),
        beta: spec.beta,
        tab: tab.map_or(-1, |index| index as i32),
        open: state.open,
        height: state.height.unwrap_or(0.0),
        main: reading(catalog, &spec.main),
        scaled: spec.drives.is_empty() && has_scale,
        estimated: area == Area::Psu,
        stress: area == Area::Stress,
        sides: sides(&spec.sides),
        sparks: model(sparks),
        curves: model(curves),
        plain_curves: area == Area::Board,
        drives: model(drives.collect()),
        more: spec.more.into(),
        expanded: state.expanded,
        rows: model(if expanded { rows(catalog, settings, spec) } else { Vec::new() }),
    }
}

/// Key in [`Settings::hidden`] for the place next to the main value.
fn head_key(id: &str) -> String {
    format!("head:{id}")
}

fn curve(catalog: &Catalog, settings: &Settings, spec: &CurveSpec) -> Curve {
    let t = catalog.texts;
    let threshold = catalog
        .value(&spec.id)
        .and_then(|value| settings.threshold(value))
        .filter(|threshold| (spec.min..spec.max).contains(threshold));
    let unit = match spec.id.rsplit('.').next() {
        Some("temp") => " °C",
        Some("load") if spec.id != "psu.load" => " %",
        Some("fps") => "",
        _ => " W",
    };
    let with_unit = |value: f32| format!("{}{unit}", t.plain(value));
    Curve {
        trace: curves(catalog).position(|other| other.id == spec.id).unwrap_or_default() as i32,
        label: format!("{}, 60 s", spec.label).into(),
        note: match threshold {
            Some(threshold) => fill(t.threshold, &[&with_unit(threshold)]),
            None => fill(t.range, &[&t.plain(spec.min), &with_unit(spec.max)]),
        }
        .into(),
        threshold: threshold
            .map_or(-1.0, |t| 100.0 - (t - spec.min) / (spec.max - spec.min) * 100.0),
        estimated: spec.id == "psu.load",
    }
}

fn rows(catalog: &Catalog, settings: &Settings, spec: &PanelSpec) -> Vec<Row> {
    let mut rows = Vec::new();
    for block in &spec.blocks {
        match block {
            Block::Values { title, first_column, ids } => {
                let ids: Vec<&String> = ids.iter().filter(|id| settings.is_visible(id)).collect();
                if ids.is_empty() {
                    continue;
                }
                match title {
                    Some(title) => rows.push(row(RowKind::Title, title)),
                    None => rows.push(row(RowKind::Columns, first_column)),
                }
                rows.extend(ids.into_iter().filter_map(|id| {
                    let value = catalog.value(id)?;
                    let wide = matches!(value.kind, Kind::Flags(_));
                    Some(Row {
                        reading: reading(catalog, id),
                        scaled: value.scale != Scale::None,
                        ..row(if wide { RowKind::Wide } else { RowKind::Value }, "")
                    })
                }));
            }
            Block::Cores { key, title, columns } => {
                if !settings.is_visible(key) {
                    continue;
                }
                // Fewer than three columns stand at the right edge.
                let column = |place: usize| {
                    (place + columns.len()).checked_sub(3).map_or(("", ""), |index| columns[index])
                };
                rows.push(row(RowKind::CoreTitle, title));
                rows.push(Row {
                    second: column(0).0.into(),
                    third: column(1).0.into(),
                    fourth: column(2).0.into(),
                    ..row(RowKind::CoreColumns, catalog.texts.core)
                });
                rows.extend((1..=catalog.cores).map(|core| {
                    let index = |place: usize| {
                        reading(catalog, &format!("cpu.core.{core}.{}", column(place).1))
                    };
                    Row {
                        reading: index(0),
                        reading_b: index(1),
                        reading_c: index(2),
                        ..row(RowKind::Core, &core.to_string())
                    }
                }));
            }
        }
    }
    rows
}

fn row(kind: RowKind, label: &str) -> Row {
    Row {
        kind,
        label: label.into(),
        second: SharedString::default(),
        third: SharedString::default(),
        fourth: SharedString::default(),
        reading: -1,
        reading_b: -1,
        reading_c: -1,
        scaled: false,
    }
}

/// Tabs of the settings sheet.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Tab {
    General,
    Window,
    Design,
    Area(Area),
    About,
}

pub fn tabs(catalog: &Catalog) -> Vec<Tab> {
    // The stress test has nothing to set apart from what its panel offers.
    let areas = catalog.areas().filter(|area| *area != Area::Stress).map(Tab::Area);
    [Tab::General, Tab::Window, Tab::Design].into_iter().chain(areas).chain([Tab::About]).collect()
}

pub fn tab_names(catalog: &Catalog) -> Vec<SharedString> {
    let name = |tab: &Tab| match tab {
        Tab::General => catalog.texts.general,
        Tab::Window => catalog.texts.main_window,
        Tab::Design => catalog.texts.design,
        Tab::Area(area) => catalog.name(*area),
        Tab::About => catalog.texts.about,
    };
    tabs(catalog).iter().map(name).map(SharedString::from).collect()
}

/// State outside of the settings file that the sheet shows.
#[derive(Default)]
pub struct Status {
    pub autostart: bool,
    pub installed: bool,
    pub elevated: bool,
    /// The driver that reads the sensors is on this PC.
    pub pawnio: bool,
    /// Text of the last failed action.
    pub error: String,
}

pub fn settings_rows(
    catalog: &Catalog,
    settings: &Settings,
    status: &Status,
    tab: Tab,
) -> Vec<Setting> {
    match tab {
        Tab::General => general_settings(catalog.texts, settings, status),
        Tab::Window => window_settings(catalog, settings),
        Tab::Design => design_settings(catalog.texts, settings),
        Tab::Area(area) => {
            catalog.panel(area).map_or(Vec::new(), |spec| area_settings(catalog, settings, spec))
        }
        Tab::About => about(catalog.texts, status),
    }
}

fn general_settings(t: &Texts, settings: &Settings, status: &Status) -> Vec<Setting> {
    let autostart_hint = match (status.error.is_empty(), status.installed, status.elevated) {
        (false, ..) => status.error.as_str(),
        (_, false, _) => t.autostart_not_installed,
        (_, _, false) => t.autostart_no_rights,
        _ => t.autostart_hint,
    };
    let languages = Language::ALL.map(|language| language.texts().language);
    let language = Language::ALL.iter().position(|other| Some(*other) == settings.language);
    vec![
        heading(t.language_title),
        choice(
            "language",
            [&[t.like_windows], languages.as_slice()].concat(),
            language.map_or(0, |index| index + 1),
        ),
        heading(t.start),
        Setting {
            on: status.autostart,
            enabled: status.installed && status.elevated,
            ..setting(SettingKind::Switch, "autostart", t.autostart, autostart_hint)
        },
        heading(t.record_and_show),
        switch("csv", t.csv, t.csv_hint, settings.csv),
        button("open-log", t.logs, t.logs_hint, t.open_folder),
        switch("overlay", t.overlay, t.overlay_hint, settings.overlay),
        heading(t.min_and_max),
        button("reset-min-max", t.since_start, t.since_start_hint, t.reset),
    ]
}

fn design_settings(t: &Texts, settings: &Settings) -> Vec<Setting> {
    let appearance = match settings.appearance {
        Appearance::Dark => 0,
        Appearance::Light => 1,
        Appearance::System => 2,
    };
    let names = Design::ALL.map(|design| match design {
        Design::Calm => t.calm,
        Design::Bench => t.bench,
        Design::Racing => t.racing,
    });
    let design = Design::ALL.iter().position(|design| *design == settings.design);
    let tints = settings.tints();
    let original = colours::original_tints(settings.design);
    let (primary, secondary) =
        (tints.primary.unwrap_or(original.0), tints.secondary.unwrap_or(original.1));
    vec![
        heading(t.design),
        choice("design", names.to_vec(), design.unwrap_or_default()),
        heading(t.appearance),
        choice("appearance", vec![t.dark, t.light, t.like_windows], appearance),
        heading(t.colours),
        text(t.colours_hint),
        Setting {
            hue: primary.hue,
            saturation: primary.saturation,
            second_key: "secondary".into(),
            second_label: t.secondary.into(),
            second_hue: secondary.hue,
            second_saturation: secondary.saturation,
            ..setting(SettingKind::Wheels, "primary", t.primary, "")
        },
        Setting {
            enabled: tints != Default::default(),
            ..button("original-colours", t.original_colours, "", t.reset)
        },
    ]
}

fn window_settings(catalog: &Catalog, settings: &Settings) -> Vec<Setting> {
    let t = catalog.texts;
    let mut rows = vec![
        heading(t.window),
        switch("pinned", t.always_on_top, "", settings.pinned),
        switch("locked", t.lock, t.lock_hint, settings.locked),
        heading(t.show_panels),
    ];
    let areas = catalog
        .areas()
        .map(|area| (show_key(area), catalog.name(area).to_owned(), settings.panel(area).shown));
    rows.extend(checks(areas.collect()));
    rows.push(heading(t.arrangement));
    rows.push(button("reset-layout", t.order_and_sizes, "", t.reset));
    rows
}

fn about(t: &Texts, status: &Status) -> Vec<Setting> {
    let error = |hint| if status.error.is_empty() { hint } else { status.error.as_str() };
    vec![
        heading(&format!("Temp Monitor {}", env!("CARGO_PKG_VERSION"))),
        text(t.about_free),
        text(t.about_read_only),
        text(t.about_network),
        text(t.about_beta),
        heading(t.project_page),
        text(PROJECT_PAGE),
        heading(t.licences),
        text(t.made_with),
        heading(t.report_problem),
        button("diagnosis", t.diagnosis, error(t.diagnosis_hint), t.save),
    ]
}

pub fn show_key(area: Area) -> String {
    format!("show:{}", area as usize)
}

fn area_settings(catalog: &Catalog, settings: &Settings, spec: &PanelSpec) -> Vec<Setting> {
    let t = catalog.texts;
    let area = spec.area;
    let show = fill(t.show_panel, &[catalog.name(area)]);
    let mut rows = vec![switch(&show_key(area), &show, "", settings.panel(area).shown)];

    // With several drives the same names appear once per drive.
    let drive = |index: usize, label: &str| match spec.drives.get(index) {
        Some(drive) => format!("{} {label}", drive.short),
        None => label.to_owned(),
    };
    let mut head: Vec<(String, String)> = spec.sides.clone();
    for (index, entry) in spec.drives.iter().enumerate() {
        head.extend(entry.sides.iter().map(|(label, id)| (drive(index, label), id.clone())));
    }
    if !head.is_empty() {
        rows.push(heading(t.next_to_main));
        rows.extend(checks(
            head.into_iter()
                .map(|(label, id)| {
                    let key = head_key(&id);
                    let on = settings.is_visible(&key);
                    (format!("value:{key}"), label, on)
                })
                .collect(),
        ));
    }

    let mut values = Vec::new();
    for (index, block) in spec.blocks.iter().enumerate() {
        match block {
            Block::Values { ids, .. } => values.extend(ids.iter().filter_map(|id| {
                let value = catalog.value(id)?;
                let label = match id.starts_with("gpu.") && id.ends_with(".rpm") {
                    true => fill(t.fan_rpm, &[&value.label]),
                    false => value.label.clone(),
                };
                Some((format!("value:{id}"), drive(index, &label), settings.is_visible(id)))
            })),
            Block::Cores { key, title, .. } => {
                values.push((format!("value:{key}"), title.to_string(), settings.is_visible(key)));
            }
        }
    }
    if !values.is_empty() {
        rows.push(heading(t.values_in_list));
        rows.extend(checks(values));
    }

    if !spec.curves.is_empty() {
        rows.push(heading(t.curves));
        rows.extend(checks(
            spec.curves
                .iter()
                .map(|c| (format!("curve:{}", c.id), c.label.clone(), settings.shows_curve(c)))
                .collect(),
        ));
    }

    let thresholds: Vec<Setting> = catalog
        .values
        .iter()
        .filter(|value| value.area == area)
        .filter_map(|value| {
            let threshold = settings.threshold(value)?;
            let index = spec.drives.iter().position(|drive| drive.main == value.id);
            Some(number(
                &format!("threshold:{}", value.id),
                &drive(index.unwrap_or_default(), &value.label),
                "",
                t.plain(threshold),
                "°C",
            ))
        })
        .collect();
    if !thresholds.is_empty() {
        rows.push(heading(t.thresholds));
        rows.extend(thresholds);
    }
    if area == Area::Psu {
        rows.push(heading(t.estimate));
        let watts = settings.base_load.to_string();
        rows.push(number("base-load", t.base_load, t.base_load_hint, watts, "W"));
    }
    rows
}

/// Two check boxes per line. Each entry: key, label, state.
fn checks(entries: Vec<(String, String, bool)>) -> Vec<Setting> {
    entries
        .chunks(2)
        .map(|pair| {
            let (key, label, on) = &pair[0];
            let second = pair.get(1);
            Setting {
                on: *on,
                second_key: second.map(|(key, ..)| key.into()).unwrap_or_default(),
                second_label: second.map(|(_, label, _)| label.into()).unwrap_or_default(),
                second_on: second.is_some_and(|(.., on)| *on),
                ..setting(SettingKind::Checks, key, label, "")
            }
        })
        .collect()
}

fn heading(label: &str) -> Setting {
    setting(SettingKind::Heading, "", label, "")
}

fn text(label: &str) -> Setting {
    setting(SettingKind::Text, "", label, "")
}

fn switch(key: &str, label: &str, hint: &str, on: bool) -> Setting {
    Setting { on, ..setting(SettingKind::Switch, key, label, hint) }
}

fn button(key: &str, label: &str, hint: &str, text: &str) -> Setting {
    Setting { value: text.into(), ..setting(SettingKind::Button, key, label, hint) }
}

fn number(key: &str, label: &str, hint: &str, value: String, unit: &str) -> Setting {
    Setting {
        value: value.into(),
        unit: unit.into(),
        ..setting(SettingKind::Number, key, label, hint)
    }
}

fn choice(key: &str, options: Vec<&str>, selected: usize) -> Setting {
    Setting {
        options: model(options.into_iter().map(SharedString::from).collect()),
        selected: selected as i32,
        ..setting(SettingKind::Choice, key, "", "")
    }
}

fn setting(kind: SettingKind, key: &str, label: &str, hint: &str) -> Setting {
    Setting {
        kind,
        key: key.into(),
        label: label.into(),
        hint: hint.into(),
        on: false,
        enabled: true,
        value: SharedString::default(),
        unit: SharedString::default(),
        hue: 0.0,
        saturation: 0.0,
        second_key: SharedString::default(),
        second_label: SharedString::default(),
        second_on: false,
        second_hue: 0.0,
        second_saturation: 0.0,
        options: ModelRc::default(),
        selected: 0,
    }
}
