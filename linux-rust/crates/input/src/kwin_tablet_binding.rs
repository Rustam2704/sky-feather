//! The other half of the original's `Resolve()`: which output the compositor
//! binds the pen to. On KDE the owner is KWin; it publishes every input device
//! on the session bus (`org.kde.KWin.InputDevice`: `outputName`,
//! `mapToWorkspace`, `outputArea`). This module reads the settings of every
//! tablet tool and hands them to [`pen_screen_mapper`].
//!
//! When to read again, event-driven: on KWin's `deviceAdded`/`deviceRemoved`
//! signals, and whenever KWin saves `kcminputrc` (inotify). The latter is needed
//! because KWin sends no `PropertiesChanged` for these properties although their
//! introspection says `emits-change` (measured: `busctl monitor` stays silent
//! while `outputName` is set); it saves every change to that file at once.
//!
//! Without KWin on the bus `start` returns an error and the mapper keeps its
//! own default (the built-in panel, else the first output).

use crate::pen_screen_mapper::{self, TabletBinding};
use sky_feather_base::pens::TabletId;
use std::collections::HashMap;
use std::ffi::CString;
use std::fs::File;
use std::io::Read;
use std::os::fd::FromRawFd;
use std::os::unix::ffi::OsStrExt;
use std::path::PathBuf;
use zbus::blocking::{Connection, MessageIterator};
use zbus::zvariant::OwnedValue;
use zbus::MatchRule;

const SOURCE: &str = "PEN-MAP";
const KWIN: &str = "org.kde.KWin";
const ROOT: &str = "/org/kde/KWin/InputDevice";
const DEVICE: &str = "org.kde.KWin.InputDevice";
const MANAGER: &str = "org.kde.KWin.InputDeviceManager";
const PROPERTIES: &str = "org.freedesktop.DBus.Properties";
/// The file KWin saves the input device settings to.
const CONFIG_FILE: &str = "kcminputrc";

pub fn start() -> Result<(), String> {
    let connection = Connection::session().map_err(|e| format!("session bus: {e}"))?;
    pen_screen_mapper::set_tablet_bindings(read_bindings(&connection)?);

    let rule = MatchRule::builder()
        .msg_type(zbus::message::Type::Signal)
        .sender(KWIN)
        .and_then(|b| b.path(ROOT))
        .and_then(|b| b.interface(MANAGER))
        .map_err(|e| format!("match rule: {e}"))?
        .build();
    let signals =
        MessageIterator::for_match_rule(rule, &connection, Some(64)).map_err(|e| format!("subscribe: {e}"))?;
    let on_signal = connection.clone();
    std::thread::Builder::new()
        .name("pen-tablet-devices".into())
        .spawn(move || {
            // Only deviceAdded / deviceRemoved arrive through this rule.
            for _signal in signals.flatten() {
                refresh(&on_signal);
            }
            sky_feather_base::log::write(SOURCE, "tablet device listener ended");
        })
        .map_err(|e| format!("thread: {e}"))?;

    let config = watch_config_directory()?;
    std::thread::Builder::new()
        .name("pen-tablet-settings".into())
        .spawn(move || {
            read_config_events(config, || refresh(&connection));
            sky_feather_base::log::write(SOURCE, "tablet settings listener ended");
        })
        .map_err(|e| format!("thread: {e}"))?;
    Ok(())
}

fn refresh(connection: &Connection) {
    match read_bindings(connection) {
        Ok(bindings) => pen_screen_mapper::set_tablet_bindings(bindings),
        Err(err) => sky_feather_base::log::write(SOURCE, &format!("tablet settings unreadable: {err}")),
    }
}

/// `$XDG_CONFIG_HOME`, else `~/.config`.
fn config_directory() -> Option<PathBuf> {
    std::env::var_os("XDG_CONFIG_HOME")
        .filter(|v| !v.is_empty())
        .map(PathBuf::from)
        .or_else(|| std::env::var_os("HOME").map(|home| PathBuf::from(home).join(".config")))
}

/// An inotify descriptor on the config directory. The directory is watched, not the
/// file: KConfig saves by writing a new file and renaming it over the old one.
fn watch_config_directory() -> Result<File, String> {
    let directory = config_directory().ok_or("no config directory")?;
    let path = CString::new(directory.as_os_str().as_bytes()).map_err(|e| e.to_string())?;
    // SAFETY: a plain syscall without pointers.
    let fd = unsafe { libc::inotify_init1(libc::IN_CLOEXEC) };
    if fd < 0 {
        return Err(format!("inotify: {}", std::io::Error::last_os_error()));
    }
    // SAFETY: `fd` is a fresh descriptor that nothing else owns.
    let file = unsafe { File::from_raw_fd(fd) };
    // SAFETY: `path` is a valid NUL-terminated string that outlives the call.
    let watch = unsafe { libc::inotify_add_watch(fd, path.as_ptr(), libc::IN_CLOSE_WRITE | libc::IN_MOVED_TO) };
    if watch < 0 {
        return Err(format!("inotify watch {}: {}", directory.display(), std::io::Error::last_os_error()));
    }
    Ok(file)
}

/// Blocks on the inotify descriptor; calls `changed` once per read that names the file.
fn read_config_events(mut events: File, changed: impl Fn()) {
    const HEADER: usize = std::mem::size_of::<libc::inotify_event>();
    let mut buffer = [0u8; 4096];
    loop {
        let length = match events.read(&mut buffer) {
            Ok(0) => return,
            Ok(length) => length,
            Err(err) if err.kind() == std::io::ErrorKind::Interrupted => continue,
            Err(err) => {
                sky_feather_base::log::write_err(SOURCE, "inotify read failed", &err);
                return;
            }
        };
        let mut offset = 0;
        let mut touched = false;
        while offset + HEADER <= length {
            // The header is wd, mask, cookie, len; `len` bytes of NUL-padded name follow.
            let len_bytes = [buffer[offset + 12], buffer[offset + 13], buffer[offset + 14], buffer[offset + 15]];
            let name_end = (offset + HEADER + u32::from_ne_bytes(len_bytes) as usize).min(length);
            let name = buffer[offset + HEADER..name_end].split(|&b| b == 0).next().unwrap_or_default();
            touched |= name == CONFIG_FILE.as_bytes();
            offset = name_end;
        }
        if touched {
            changed();
        }
    }
}

fn read_bindings(connection: &Connection) -> Result<Vec<TabletBinding>, String> {
    let names: Vec<String> = get(connection, ROOT, MANAGER, "devicesSysNames")?
        .try_into()
        .map_err(|e| format!("devicesSysNames: {e}"))?;
    let mut bindings = Vec::new();
    for name in names {
        let path = format!("{ROOT}/{name}");
        // A device removed between the list and this call is simply skipped.
        let Ok(properties) = get_all(connection, &path) else { continue };
        let value = |key: &str| properties.get(key).and_then(|v| v.try_clone().ok());
        let tablet_tool = value("tabletTool").and_then(|v| bool::try_from(v).ok()).unwrap_or(false);
        if !tablet_tool {
            continue;
        }
        let id = |key: &str| value(key).and_then(|v| u32::try_from(v).ok()).and_then(|v| i32::try_from(v).ok());
        let (Some(vendor_id), Some(product_id)) = (id("vendor"), id("product")) else { continue };
        bindings.push(TabletBinding {
            id: TabletId { vendor_id, product_id },
            output_name: value("outputName").and_then(|v| String::try_from(v).ok()).unwrap_or_default(),
            map_to_workspace: value("mapToWorkspace").and_then(|v| bool::try_from(v).ok()).unwrap_or(false),
            output_area: value("outputArea")
                .and_then(|v| <(f64, f64, f64, f64)>::try_from(v).ok())
                .unwrap_or((0.0, 0.0, 1.0, 1.0)),
        });
    }
    Ok(bindings)
}

fn get(connection: &Connection, path: &str, interface: &str, property: &str) -> Result<OwnedValue, String> {
    connection
        .call_method(Some(KWIN), path, Some(PROPERTIES), "Get", &(interface, property))
        .and_then(|reply| reply.body().deserialize::<OwnedValue>())
        .map_err(|e| format!("{path} {property}: {e}"))
}

fn get_all(connection: &Connection, path: &str) -> Result<HashMap<String, OwnedValue>, String> {
    connection
        .call_method(Some(KWIN), path, Some(PROPERTIES), "GetAll", &(DEVICE,))
        .and_then(|reply| reply.body().deserialize::<HashMap<String, OwnedValue>>())
        .map_err(|e| format!("{path}: {e}"))
}
