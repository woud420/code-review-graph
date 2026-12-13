use std::collections::HashSet;
use std::fmt::Display;
use std::sync::{LazyLock, Mutex};

fn setting<T: Display>(name: &str, default: T, parse: impl FnOnce(&str) -> Option<T>) -> T {
    let Ok(raw) = std::env::var(name) else {
        return default;
    };
    if let Some(value) = parse(raw.trim()) {
        return value;
    }
    static WARNED: LazyLock<Mutex<HashSet<String>>> = LazyLock::new(Mutex::default);
    if WARNED
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .insert(name.to_owned())
    {
        eprintln!(
            "WARNING: Ignoring invalid {name}='{}' (not a number); using the default {default}.",
            raw.escape_default()
        );
    }
    default
}

pub fn env_int(name: &str, default: i64) -> i64 {
    setting(name, default, |s| s.parse().ok())
}

pub fn env_float(name: &str, default: f64) -> f64 {
    setting(name, default, |s| {
        s.parse().ok().filter(|v: &f64| v.is_finite())
    })
}
