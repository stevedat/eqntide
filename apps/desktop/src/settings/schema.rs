//! Declarative single-source-of-truth schema, per-field merge, and versioned migration.

use super::{
    sanitize_error_report_dir, BackgroundMode, IconStyle, Settings, StartupFocus, ThemeMode,
    BACKGROUND_OPACITY_RANGE, CANVAS_OPACITY_RANGE, DEFAULT_BACKGROUND_OPACITY,
    DEFAULT_CANVAS_OPACITY, DEFAULT_FONT_PT, DEFAULT_LATEX_FONT_PT, DEFAULT_TARGET, DEFAULT_ZOOM,
    FONT_PT_RANGE, LATEX_FONT_PT_RANGE, ZOOM_RANGE,
};
use crate::{batch, palette, shortcuts};
use serde::de::DeserializeOwned;
use serde_json::{Map, Value};
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

const SETTINGS_SCHEMA: &[SettingSpec] = &[
    SettingSpec::float_range(
        "zoom",
        ZOOM_RANGE,
        100.0,
        DEFAULT_ZOOM,
        |settings| settings.zoom,
        |settings, value| settings.zoom = value,
    ),
    SettingSpec::custom(
        "theme",
        |settings, value| settings.theme = parse_or_default::<ThemeMode>(value),
        noop_sanitize,
    ),
    SettingSpec::custom(
        "icon_style",
        |settings, value| settings.icon_style = parse_or_default::<IconStyle>(value),
        noop_sanitize,
    ),
    SettingSpec::custom(
        "background_mode",
        |settings, value| settings.background_mode = parse_or_default::<BackgroundMode>(value),
        noop_sanitize,
    ),
    SettingSpec::custom(
        "background_image",
        |settings, value| {
            settings.background_image = value
                .and_then(Value::as_str)
                .and_then(super::sanitize_background_filename);
        },
        |settings| {
            settings.background_image = settings
                .background_image
                .as_deref()
                .and_then(super::sanitize_background_filename);
        },
    ),
    SettingSpec::float_range(
        "background_opacity",
        BACKGROUND_OPACITY_RANGE,
        100.0,
        DEFAULT_BACKGROUND_OPACITY,
        |settings| settings.background_opacity,
        |settings, value| settings.background_opacity = value,
    ),
    SettingSpec::float_range(
        "canvas_opacity",
        CANVAS_OPACITY_RANGE,
        100.0,
        DEFAULT_CANVAS_OPACITY,
        |settings| settings.canvas_opacity,
        |settings, value| settings.canvas_opacity = value,
    ),
    SettingSpec::boolean("background_accent_enabled", true, |settings, value| {
        settings.background_accent_enabled = value;
    }),
    SettingSpec::custom(
        "background_accent",
        |settings, value| {
            settings.background_accent =
                value.and_then(|raw| serde_json::from_value::<[u8; 3]>(raw.clone()).ok());
        },
        noop_sanitize,
    ),
    SettingSpec::custom(
        "startup_focus",
        |settings, value| settings.startup_focus = parse_or_default::<StartupFocus>(value),
        noop_sanitize,
    ),
    SettingSpec::boolean("caret_underline", false, |settings, value| {
        settings.caret_underline = value;
    }),
    SettingSpec::float_range(
        "font_pt",
        FONT_PT_RANGE,
        2.0,
        DEFAULT_FONT_PT,
        |settings| settings.font_pt,
        |settings, value| settings.font_pt = value,
    ),
    SettingSpec::option_float_range(
        "batch_font_pt",
        FONT_PT_RANGE,
        2.0,
        |settings| settings.batch_font_pt,
        |settings, value| settings.batch_font_pt = value,
    ),
    SettingSpec::float_range(
        "latex_font_pt",
        LATEX_FONT_PT_RANGE,
        2.0,
        DEFAULT_LATEX_FONT_PT,
        |settings| settings.latex_font_pt,
        |settings, value| settings.latex_font_pt = value,
    ),
    SettingSpec::custom(
        "target",
        |settings, value| {
            settings.target = normalize_target(value.and_then(Value::as_str));
        },
        |settings| {
            settings.target = normalize_target(Some(settings.target.as_str()));
        },
    ),
    SettingSpec::custom(
        "category",
        |settings, value| {
            settings.category = normalize_category(value.and_then(Value::as_str));
        },
        |settings| {
            settings.category = normalize_category(Some(settings.category.as_str()));
        },
    ),
    SettingSpec::boolean("sidebar_collapsed", false, |settings, value| {
        settings.sidebar_collapsed = value;
    }),
    SettingSpec::custom(
        "palette_shortcuts",
        |settings, value| {
            settings.palette_shortcuts = merge_palette_shortcuts(value);
        },
        |settings| {
            settings.palette_shortcuts = shortcuts::sanitize_overrides(&settings.palette_shortcuts);
        },
    ),
    SettingSpec::custom(
        "batch_target",
        |settings, value| {
            settings.batch_target = value
                .and_then(Value::as_u64)
                .and_then(|idx| usize::try_from(idx).ok())
                .filter(|&idx| idx < batch::TARGETS.len())
                .unwrap_or(0);
        },
        |settings| {
            if settings.batch_target >= batch::TARGETS.len() {
                settings.batch_target = 0;
            }
        },
    ),
    SettingSpec::boolean("batch_overwrite", false, |settings, value| {
        settings.batch_overwrite = value;
    }),
    SettingSpec::custom(
        "error_report_dir",
        |settings, value| {
            settings.error_report_dir = value
                .and_then(Value::as_str)
                .and_then(sanitize_error_report_dir);
        },
        |settings| {
            settings.error_report_dir = settings
                .error_report_dir
                .as_deref()
                .and_then(sanitize_error_report_dir);
        },
    ),
    SettingSpec::custom(
        "vision_url",
        |settings, value| {
            settings.vision_url = value.and_then(Value::as_str).and_then(sanitize_vision_url);
        },
        |settings| {
            settings.vision_url = settings.vision_url.as_deref().and_then(sanitize_vision_url);
        },
    ),
    SettingSpec::custom(
        "vision_model",
        |settings, value| {
            settings.vision_model = value
                .and_then(Value::as_str)
                .and_then(sanitize_vision_model);
        },
        |settings| {
            settings.vision_model = settings
                .vision_model
                .as_deref()
                .and_then(sanitize_vision_model);
        },
    ),
];

/// Merge only intersecting keys from `raw` into a validated [`Settings`] instance.
pub(super) fn merge_from_object(raw: &Map<String, Value>) -> Settings {
    let mut merged = Settings::default();
    for spec in SETTINGS_SCHEMA {
        spec.merge_into(&mut merged, raw.get(spec.key));
    }
    apply_background_invariants(&mut merged, raw.contains_key("background_mode"));
    merged
}

/// Normalize all fields on `settings` in place using the declarative schema rules.
pub(super) fn sanitize_settings(settings: &mut Settings) {
    for spec in SETTINGS_SCHEMA {
        spec.sanitize_in_place(settings);
    }
    if settings.background_image.is_none() {
        settings.background_mode = BackgroundMode::Solid;
        settings.background_accent = None;
    }
}

/// Load versioned settings for `current_version` inside `config_dir`, migrating or reconciling drift.
pub(super) fn load_or_migrate_in_dir(
    config_dir: &Path,
    current_version: &str,
) -> (Settings, PathBuf) {
    let target_path = config_dir.join(eqntide::config::settings_filename_for_version(
        current_version,
    ));
    normalize_legacy_settings_file(config_dir);

    if target_path.exists() {
        let settings = load_or_reconcile_existing(&target_path);
        return (settings, target_path);
    }

    let source_map = select_newest_valid_source(config_dir, &target_path);
    let merged = match source_map.as_ref() {
        Some(map) => merge_from_object(map),
        None => Settings::default(),
    };
    if let Err(err) = merged.save_to_path(&target_path) {
        eprintln!("Failed to save settings {}: {err}", target_path.display());
    }
    (merged, target_path)
}

/// Return the ordered schema keys declared in `SETTINGS_SCHEMA` for test coverage verification.
#[cfg(test)]
pub(super) fn schema_keys() -> Vec<&'static str> {
    SETTINGS_SCHEMA.iter().map(|spec| spec.key).collect()
}

struct SettingSpec {
    key: &'static str,
    codec: FieldCodec,
}

impl SettingSpec {
    const fn float_range(
        key: &'static str,
        range: std::ops::RangeInclusive<f32>,
        step_inv: f32,
        default: f32,
        get: fn(&Settings) -> f32,
        set: fn(&mut Settings, f32),
    ) -> Self {
        Self {
            key,
            codec: FieldCodec::FloatRange {
                range,
                step_inv,
                default,
                get,
                set,
            },
        }
    }

    const fn option_float_range(
        key: &'static str,
        range: std::ops::RangeInclusive<f32>,
        step_inv: f32,
        get: fn(&Settings) -> Option<f32>,
        set: fn(&mut Settings, Option<f32>),
    ) -> Self {
        Self {
            key,
            codec: FieldCodec::OptionFloatRange {
                range,
                step_inv,
                get,
                set,
            },
        }
    }

    const fn boolean(key: &'static str, default: bool, set: fn(&mut Settings, bool)) -> Self {
        Self {
            key,
            codec: FieldCodec::Bool { default, set },
        }
    }

    const fn custom(
        key: &'static str,
        merge: fn(&mut Settings, Option<&Value>),
        sanitize: fn(&mut Settings),
    ) -> Self {
        Self {
            key,
            codec: FieldCodec::Custom { merge, sanitize },
        }
    }

    fn merge_into(&self, settings: &mut Settings, raw_value: Option<&Value>) {
        match &self.codec {
            FieldCodec::FloatRange {
                range,
                step_inv,
                default,
                set,
                ..
            } => {
                let merged = raw_value
                    .and_then(parse_finite_f32)
                    .map_or(*default, |num| clamp_snap(num, range, *step_inv));
                set(settings, merged);
            }
            FieldCodec::OptionFloatRange {
                range,
                step_inv,
                set,
                ..
            } => {
                let merged = raw_value
                    .and_then(parse_finite_f32)
                    .map(|num| clamp_snap(num, range, *step_inv));
                set(settings, merged);
            }
            FieldCodec::Bool { default, set } => {
                let merged = raw_value.and_then(Value::as_bool).unwrap_or(*default);
                set(settings, merged);
            }
            FieldCodec::Custom { merge, .. } => merge(settings, raw_value),
        }
    }

    fn sanitize_in_place(&self, settings: &mut Settings) {
        match &self.codec {
            FieldCodec::FloatRange {
                range,
                step_inv,
                default,
                get,
                set,
            } => {
                let current = get(settings);
                let normalized = if current.is_finite() {
                    clamp_snap(current, range, *step_inv)
                } else {
                    *default
                };
                set(settings, normalized);
            }
            FieldCodec::OptionFloatRange {
                range,
                step_inv,
                get,
                set,
            } => {
                let normalized = get(settings)
                    .filter(|num| num.is_finite())
                    .map(|num| clamp_snap(num, range, *step_inv));
                set(settings, normalized);
            }
            FieldCodec::Bool { .. } => {}
            FieldCodec::Custom { sanitize, .. } => sanitize(settings),
        }
    }
}

enum FieldCodec {
    FloatRange {
        range: std::ops::RangeInclusive<f32>,
        step_inv: f32,
        default: f32,
        get: fn(&Settings) -> f32,
        set: fn(&mut Settings, f32),
    },
    OptionFloatRange {
        range: std::ops::RangeInclusive<f32>,
        step_inv: f32,
        get: fn(&Settings) -> Option<f32>,
        set: fn(&mut Settings, Option<f32>),
    },
    Bool {
        default: bool,
        set: fn(&mut Settings, bool),
    },
    Custom {
        merge: fn(&mut Settings, Option<&Value>),
        sanitize: fn(&mut Settings),
    },
}

fn normalize_legacy_settings_file(config_dir: &Path) {
    let legacy_path = config_dir.join(eqntide::config::LEGACY_SETTINGS_FILENAME);
    let versioned_legacy_path = config_dir.join(eqntide::config::settings_filename_for_version(
        eqntide::config::LEGACY_SETTINGS_VERSION,
    ));
    if legacy_path.is_file() && !versioned_legacy_path.exists() {
        let _ = std::fs::rename(&legacy_path, &versioned_legacy_path);
    }
}

fn load_or_reconcile_existing(target_path: &Path) -> Settings {
    let raw_text = match std::fs::read_to_string(target_path) {
        Ok(text) => text,
        Err(err) => {
            eprintln!("Failed to read settings {}: {err}", target_path.display());
            return Settings::default();
        }
    };

    if let Ok(raw_value) = serde_json::from_str::<Value>(&raw_text) {
        if let Some(map) = raw_value.as_object() {
            let merged = merge_from_object(map);
            let canonical = canonical_settings_value(&merged);
            if canonical.as_ref() != Some(&raw_value) {
                if let Err(err) = merged.save_to_path(target_path) {
                    eprintln!("Failed to save settings {}: {err}", target_path.display());
                }
            }
            return merged;
        }
    }

    let defaults = Settings::default();
    if let Err(err) = defaults.save_to_path(target_path) {
        eprintln!("Failed to save settings {}: {err}", target_path.display());
    }
    defaults
}

fn select_newest_valid_source(config_dir: &Path, target_path: &Path) -> Option<Map<String, Value>> {
    let legacy_version = eqntide::version::SemVer::new(1, 9, 0);
    let legacy_path = config_dir.join(eqntide::config::LEGACY_SETTINGS_FILENAME);
    let mut legacy_checked = legacy_path == target_path || !legacy_path.is_file();

    for (version, candidate_path) in eqntide::config::discover_versioned_settings_files(config_dir)
    {
        // Unrenamed legacy `settings.json` has virtual SemVer 1.9.0: after explicit `1.9.0`, before `< 1.9.0`.
        if !legacy_checked && version < legacy_version {
            legacy_checked = true;
            if let Some(map) = read_json_object(&legacy_path) {
                return Some(map);
            }
        }
        if candidate_path == target_path {
            continue;
        }
        if let Some(map) = read_json_object(&candidate_path) {
            return Some(map);
        }
    }

    if !legacy_checked {
        return read_json_object(&legacy_path);
    }

    None
}

fn read_json_object(path: &Path) -> Option<Map<String, Value>> {
    let raw = std::fs::read_to_string(path).ok()?;
    match serde_json::from_str::<Value>(&raw).ok()? {
        Value::Object(map) => Some(map),
        _ => None,
    }
}

fn canonical_settings_value(settings: &Settings) -> Option<Value> {
    let serialized = serde_json::to_string(settings).ok()?;
    serde_json::from_str(&serialized).ok()
}

fn apply_background_invariants(settings: &mut Settings, background_mode_present: bool) {
    if settings.background_image.is_none() {
        settings.background_mode = BackgroundMode::Solid;
        settings.background_accent = None;
    } else if !background_mode_present {
        settings.background_mode = BackgroundMode::Image;
    }
}

fn parse_finite_f32(value: &Value) -> Option<f32> {
    let number = value.as_f64()?;
    if !number.is_finite() {
        return None;
    }
    let as_f32 = number as f32;
    as_f32.is_finite().then_some(as_f32)
}

fn clamp_snap(value: f32, range: &std::ops::RangeInclusive<f32>, step_inv: f32) -> f32 {
    let clamped = value.clamp(*range.start(), *range.end());
    (clamped * step_inv).round() / step_inv
}

fn parse_or_default<T: DeserializeOwned + Default>(value: Option<&Value>) -> T {
    value
        .and_then(|raw| serde_json::from_value::<T>(raw.clone()).ok())
        .unwrap_or_default()
}

fn normalize_target(raw: Option<&str>) -> String {
    match raw {
        Some("mathtype") => "mathtype".to_owned(),
        _ => DEFAULT_TARGET.to_owned(),
    }
}

fn normalize_category(raw: Option<&str>) -> String {
    raw.filter(|group| palette::ui_group(group).is_some())
        .map_or_else(|| palette::DEFAULT_GROUP.into(), str::to_owned)
}

fn merge_palette_shortcuts(value: Option<&Value>) -> BTreeMap<String, Option<String>> {
    let Some(entries) = value.and_then(Value::as_object) else {
        return BTreeMap::new();
    };
    let mut parsed = BTreeMap::new();
    for (source, entry_value) in entries {
        match entry_value {
            Value::Null => {
                parsed.insert(source.clone(), None);
            }
            Value::String(chord) => {
                parsed.insert(source.clone(), Some(chord.clone()));
            }
            _ => {}
        }
    }
    shortcuts::sanitize_overrides(&parsed)
}

fn sanitize_vision_url(raw: &str) -> Option<String> {
    let trimmed = raw.trim();
    if trimmed.is_empty() || trimmed.len() > 512 {
        return None;
    }
    if trimmed.starts_with("http://") || trimmed.starts_with("https://") {
        Some(trimmed.to_owned())
    } else {
        None
    }
}

fn sanitize_vision_model(raw: &str) -> Option<String> {
    let trimmed = raw.trim();
    if trimmed.is_empty() || trimmed.len() > 128 {
        return None;
    }
    Some(trimmed.to_owned())
}

fn noop_sanitize(_settings: &mut Settings) {}
