//! Translation of `Log.cs`: one append-only log file with a single rollover.

use std::fmt::Display;
use std::fs;
use std::io::Write;
use std::path::PathBuf;
use std::sync::Mutex;

static SYNC: Mutex<()> = Mutex::new(());

pub fn current_path() -> PathBuf { crate::app_paths::log_directory().join("sky-feather.log") }

pub fn write(source: &str, message: &str) { write_line(source, message, None) }

pub fn write_err(source: &str, message: &str, error: &dyn Display) {
    write_line(source, message, Some(error))
}

fn write_line(source: &str, message: &str, error: Option<&dyn Display>) {
    let _guard = SYNC.lock().unwrap_or_else(|poisoned| poisoned.into_inner());
    let directory = crate::app_paths::log_directory();
    if fs::create_dir_all(&directory).is_err() { return; }
    let path = current_path();
    if fs::metadata(&path).map(|m| m.len() > 2_000_000).unwrap_or(false) {
        let _ = fs::rename(&path, directory.join("sky-feather.previous.log"));
    }
    let mut line = format!("{} [{}] {}", chrono::Local::now().to_rfc3339_opts(chrono::SecondsFormat::Micros, false), source, message);
    if let Some(error) = error { line.push_str(&format!(" | {error}")); }
    line.push('\n');
    if let Ok(mut file) = fs::OpenOptions::new().create(true).append(true).open(&path) {
        let _ = file.write_all(line.as_bytes());
    }
}
