use std::collections::BTreeMap;
use std::fs;
use std::path::Path;

use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};

use crate::atomic::write_json_atomic;
use crate::error::Result;

fn is_false(b: &bool) -> bool {
    !*b
}

fn is_zero_i32(v: &i32) -> bool {
    *v == 0
}

/// Persisted window geometry (`window-state.json`), compatible with Go `mygo.WindowState`.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct WindowState {
    #[serde(default)]
    pub x: i32,
    #[serde(default)]
    pub y: i32,
    #[serde(default)]
    pub width: i32,
    #[serde(default)]
    pub height: i32,
    #[serde(default, skip_serializing_if = "is_false")]
    pub maximized: bool,
    #[serde(rename = "fullScreen", default, skip_serializing_if = "is_false")]
    pub full_screen: bool,
    #[serde(rename = "pixelX", default, skip_serializing_if = "is_zero_i32")]
    pub pixel_x: i32,
    #[serde(rename = "pixelY", default, skip_serializing_if = "is_zero_i32")]
    pub pixel_y: i32,
    #[serde(rename = "pixelWidth", default, skip_serializing_if = "is_zero_i32")]
    pub pixel_width: i32,
    #[serde(rename = "pixelHeight", default, skip_serializing_if = "is_zero_i32")]
    pub pixel_height: i32,
}

#[derive(Debug, Clone, Copy, Deserialize)]
struct LegacyRect {
    #[serde(default, alias = "X")]
    x: i32,
    #[serde(default, alias = "Y")]
    y: i32,
    #[serde(default, alias = "Width")]
    width: i32,
    #[serde(default, alias = "Height")]
    height: i32,
}

#[derive(Debug, Deserialize)]
struct LegacyWindowEntry {
    #[serde(rename = "pixelWidth", default)]
    pixel_width: i32,
    #[serde(rename = "pixelHeight", default)]
    pixel_height: i32,
    #[serde(rename = "windowsBounds", default)]
    windows_bounds: Option<LegacyRect>,
}

/// Migrates legacy `windowsBounds` entries in `window-state.json` to `pixelX`/`pixelY`/`pixelWidth`/`pixelHeight`.
///
/// Mirrors Go `migrateWindowStates` (`internal/app/window_state.go`):
/// - Missing files, files without `"windowsBounds"`, and damaged JSON files are left untouched.
/// - Preserves unknown fields and 64-bit integers.
/// - Only overwrites `pixelX`/`pixelY`/`pixelWidth`/`pixelHeight` when both `pixelWidth <= 0` and `pixelHeight <= 0`.
pub fn migrate_window_states(path: &Path) -> Result<bool> {
    let data = match fs::read(path) {
        Ok(bytes) => bytes,
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => return Ok(false),
        Err(err) => return Err(err.into()),
    };

    if !data.windows(15).any(|w| w == b"\"windowsBounds\"") {
        return Ok(false);
    }

    let Ok(parsed) = serde_json::from_slice::<BTreeMap<String, LegacyWindowEntry>>(&data) else {
        return Ok(false);
    };
    let Ok(mut raw_states) =
        serde_json::from_slice::<BTreeMap<String, Map<String, Value>>>(&data)
    else {
        return Ok(false);
    };

    let mut changed = false;
    for (key, entry) in parsed {
        let Some(bounds) = entry.windows_bounds else {
            continue;
        };
        let Some(fields) = raw_states.get_mut(&key) else {
            continue;
        };
        if entry.pixel_width <= 0 && entry.pixel_height <= 0 {
            fields.insert("pixelX".into(), Value::from(bounds.x));
            fields.insert("pixelY".into(), Value::from(bounds.y));
            fields.insert("pixelWidth".into(), Value::from(bounds.width));
            fields.insert("pixelHeight".into(), Value::from(bounds.height));
        }
        fields.remove("windowsBounds");
        changed = true;
    }

    if changed {
        write_json_atomic(path, &raw_states)?;
    }
    Ok(changed)
}

/// Loads `window-state.json`, migrating any legacy `windowsBounds` entries first.
pub fn load_window_states(path: &Path) -> Result<BTreeMap<String, WindowState>> {
    let _ = migrate_window_states(path);
    match fs::read(path) {
        Ok(bytes) => Ok(serde_json::from_slice(&bytes)?),
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => Ok(BTreeMap::new()),
        Err(err) => Err(err.into()),
    }
}

/// Atomically writes `window-state.json`.
pub fn save_window_states(path: &Path, states: &BTreeMap<String, WindowState>) -> Result<()> {
    write_json_atomic(path, states)
}
