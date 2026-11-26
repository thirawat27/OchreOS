//! Persistent settings: `/home/settings.ini` holds `name=value` lines that
//! the desktop applies at login (see apps/desktop).

use alloc::string::String;

use crate::fs;

pub const PATH: &str = "/home/settings.ini";

/// Config key for a settings.ini name.
pub fn key_of(name: &str) -> Option<usize> {
    use abi::config::*;
    Some(match name {
        "language" => LANGUAGE,
        "theme" => THEME,
        "timezone" => TZ_OFFSET,
        "wallpaper" => WALLPAPER,
        "resolution" => RESOLUTION,
        "volume" => VOLUME,
        "mouse_speed" => MOUSE_SPEED,
        "effects" => EFFECTS,
        _ => return None,
    })
}

/// Write `name=value` to settings.ini (replacing an existing line).
pub fn store(name: &str, v: i64) {
    let old = fs::read_to_string(PATH).unwrap_or_default();
    let mut out = String::new();
    let mut found = false;
    for l in old.lines() {
        if l.split('=').next().map(|x| x.trim()) == Some(name) {
            out.push_str(&alloc::format!("{}={}\n", name, v));
            found = true;
        } else if !l.trim().is_empty() {
            out.push_str(l);
            out.push('\n');
        }
    }
    if !found {
        out.push_str(&alloc::format!("{}={}\n", name, v));
    }
    let _ = fs::write(PATH, out.as_bytes());
}

/// Apply a setting now and persist it.
pub fn set(name: &str, v: i64) -> Result<(), isize> {
    if let Some(k) = key_of(name) {
        crate::config_set(k, v)?;
    }
    store(name, v);
    Ok(())
}

/// Apply every setting from settings.ini (at login).
pub fn apply_all() {
    let Ok(s) = fs::read_to_string(PATH) else { return };
    for line in s.lines() {
        let Some((k, v)) = line.split_once('=') else { continue };
        let Ok(v) = v.trim().parse::<i64>() else { continue };
        if let Some(key) = key_of(k.trim()) {
            let _ = crate::config_set(key, v);
        }
    }
}
