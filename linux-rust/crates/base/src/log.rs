//! Translation of `Log.cs`: one append-only log file with a single rollover.
//!
//! The file is written by a thread of its own: among the callers is the reader of the pen's reports,
//! which must never wait for the disk (the kernel keeps only 64 reports, and a lost button release
//! leaves the key chord held). What is still queued dies with the process, so every way out of the
//! process calls `flush`.

use std::cell::Cell;
use std::fmt::Display;
use std::fs;
use std::io::Write;
use std::path::PathBuf;
use std::sync::mpsc::{self, Receiver, SendError, Sender};
use std::sync::{Mutex, OnceLock};

/// Orders the callers that write the file themselves. The writer thread never holds it while it
/// writes: a panic there logs through this lock.
static SYNC: Mutex<()> = Mutex::new(());

/// The way to the writer thread; `None` when it could not be started.
static WRITER: OnceLock<Option<Sender<Request>>> = OnceLock::new();

thread_local! {
    /// The writer must not queue for itself: a flush from its panic hook would wait for ever.
    static IS_WRITER: Cell<bool> = const { Cell::new(false) };
}

enum Request {
    Line(String),
    /// Answered when every request before it has been served.
    Flush(Sender<()>),
}

pub fn current_path() -> PathBuf { crate::app_paths::log_directory().join("sky-feather.log") }

pub fn write(source: &str, message: &str) { write_line(source, message, None) }

pub fn write_err(source: &str, message: &str, error: &dyn Display) {
    write_line(source, message, Some(error))
}

/// Returns when everything handed in before the call is on the disk.
pub fn flush() {
    if IS_WRITER.get() { return; }
    let Some(Some(writer)) = WRITER.get() else { return };
    let (reply, done) = mpsc::channel();
    // Either call fails only when the writer has ended, and then there is nothing to wait for.
    if writer.send(Request::Flush(reply)).is_ok() { let _ = done.recv(); }
}

fn write_line(source: &str, message: &str, error: Option<&dyn Display>) {
    let writer = if IS_WRITER.get() { None } else { WRITER.get_or_init(start_writer).as_ref() };
    stamp_and_send(writer, source, message, error);
}

/// The line gets the time of the caller here, not the time the writer comes to it.
fn stamp_and_send(writer: Option<&Sender<Request>>, source: &str, message: &str, error: Option<&dyn Display>) {
    let line = line(chrono::Local::now(), source, message, error);
    if let Err(line) = hand_over(writer, line) {
        let _guard = SYNC.lock().unwrap_or_else(|poisoned| poisoned.into_inner());
        append(&line);
    }
}

fn line(now: chrono::DateTime<chrono::Local>, source: &str, message: &str, error: Option<&dyn Display>) -> String {
    let mut line = format!("{} [{}] {}", now.to_rfc3339_opts(chrono::SecondsFormat::Micros, false), source, message);
    if let Some(error) = error { line.push_str(&format!(" | {error}")); }
    line.push('\n');
    line
}

fn start_writer() -> Option<Sender<Request>> {
    let (sender, requests) = mpsc::channel();
    std::thread::Builder::new()
        .name("SkyFeather.Log".to_string())
        .spawn(move || {
            IS_WRITER.set(true);
            serve(requests, append);
        })
        .ok()?;
    Some(sender)
}

/// Gives the line back when there is no writer to take it: the caller writes it itself.
fn hand_over(writer: Option<&Sender<Request>>, line: String) -> Result<(), String> {
    let Some(writer) = writer else { return Err(line) };
    match writer.send(Request::Line(line)) {
        Err(SendError(Request::Line(line))) => Err(line),
        _ => Ok(()),
    }
}

fn serve(requests: Receiver<Request>, mut append: impl FnMut(&str)) {
    for request in requests {
        match request {
            Request::Line(line) => append(&line),
            Request::Flush(reply) => { let _ = reply.send(()); }
        }
    }
}

fn append(line: &str) {
    let directory = crate::app_paths::log_directory();
    if fs::create_dir_all(&directory).is_err() { return; }
    let path = current_path();
    if fs::metadata(&path).map(|m| m.len() > 2_000_000).unwrap_or(false) {
        let _ = fs::rename(&path, directory.join("sky-feather.previous.log"));
    }
    if let Ok(mut file) = fs::OpenOptions::new().create(true).append(true).open(&path) {
        let _ = file.write_all(line.as_bytes());
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn a_time() -> chrono::DateTime<chrono::Local> {
        chrono::TimeZone::timestamp_micros(&chrono::Local, 1_000_000_123_456).unwrap()
    }

    fn stamp(time: chrono::DateTime<chrono::Local>) -> String {
        time.to_rfc3339_opts(chrono::SecondsFormat::Micros, false)
    }

    /// The test log is shared and outlives a run: a test looks only at lines with its own mark.
    fn mark(test: &str) -> String {
        format!("{test} {}-{}", std::process::id(), chrono::Local::now().timestamp_micros())
    }

    fn logged(mark: &str) -> Vec<String> {
        let path = current_path();
        [path.with_file_name("sky-feather.previous.log"), path]
            .iter()
            .filter_map(|path| fs::read(path).ok())
            .flat_map(|bytes| {
                String::from_utf8_lossy(&bytes).lines().filter(|line| line.contains(mark)).map(str::to_string).collect::<Vec<_>>()
            })
            .collect()
    }

    #[test]
    fn lines_of_one_thread_are_in_the_file_in_call_order_after_flush() {
        let mark = mark("order");
        for number in 0..200 {
            write("TEST", &format!("{mark} #{number}"));
        }
        flush();
        let numbers: Vec<String> = logged(&mark).iter().filter_map(|line| line.split_once('#').map(|(_, number)| number.to_string())).collect();
        assert_eq!(numbers, (0..200).map(|number| number.to_string()).collect::<Vec<_>>());
    }

    #[test]
    fn a_flush_is_answered_only_after_the_lines_before_it() {
        let (sender, requests) = mpsc::channel();
        let (reply, done) = mpsc::channel();
        for request in [Request::Line("first".to_string()), Request::Line("second".to_string()), Request::Flush(reply)] {
            assert!(sender.send(request).is_ok());
        }
        drop(sender);
        let mut written = Vec::new();
        serve(requests, |line| {
            assert!(done.try_recv().is_err(), "the flush was answered before {line} was written");
            written.push(line.to_string());
        });
        assert_eq!(written, ["first", "second"]);
        assert!(done.try_recv().is_ok());
    }

    #[test]
    fn a_queued_line_keeps_the_time_of_the_call() {
        let (sender, requests) = mpsc::channel();
        stamp_and_send(Some(&sender), "TEST", "queued", None);
        let called = chrono::Local::now();
        std::thread::sleep(std::time::Duration::from_millis(5));
        drop(sender);
        let mut written = Vec::new();
        serve(requests, |line| written.push(line.to_string()));
        let (time, rest) = written[0].split_once(' ').unwrap();
        assert!(chrono::DateTime::parse_from_rfc3339(time).unwrap() <= called, "{time} is after the call");
        assert_eq!(rest, "[TEST] queued\n");
    }

    #[test]
    fn a_line_no_writer_takes_comes_back_to_the_caller() {
        let (sender, requests) = mpsc::channel();
        drop(requests);
        assert_eq!(hand_over(Some(&sender), "ended".to_string()), Err("ended".to_string()));
        assert_eq!(hand_over(None, "never started".to_string()), Err("never started".to_string()));
    }

    #[test]
    fn a_line_has_the_time_source_message_and_error() {
        let time = stamp(a_time());
        assert_eq!(line(a_time(), "APP", "Started", None), format!("{time} [APP] Started\n"));
        assert_eq!(line(a_time(), "UI", "Failed", Some(&"no display")), format!("{time} [UI] Failed | no display\n"));
    }
}
