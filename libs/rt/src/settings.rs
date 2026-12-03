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
        "clock_12h" => CLOCK_12H,
        "era_ce" => ERA_CE,
        "dnd" => DND,
        _ => return None,
    })
}

/// A text setting (`name=value` in settings.ini), e.g. a default app.
pub fn get_str(name: &str) -> Option<String> {
    let s = fs::read_to_string(PATH).ok()?;
    s.lines().find_map(|l| {
        let (k, v) = l.split_once('=')?;
        (k.trim() == name).then(|| String::from(v.trim()))
    })
}

/// Write a text setting. Names and values are single words (letters,
/// digits, `_`, `-`, `.`): anything else is refused with `EINVAL`.
pub fn store_str(name: &str, v: &str) -> Result<(), isize> {
    let word = |s: &str| !s.is_empty() && s.len() <= 64 && s.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'_' || b == b'-' || b == b'.');
    if !word(name) || !word(v) {
        return Err(-abi::err::EINVAL);
    }
    write_line(name, v);
    Ok(())
}

/// Write `name=value` to settings.ini (replacing an existing line).
pub fn store(name: &str, v: i64) {
    write_line(name, &alloc::format!("{}", v));
}

fn write_line(name: &str, v: &str) {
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
