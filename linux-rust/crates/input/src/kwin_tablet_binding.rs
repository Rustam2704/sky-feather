//! The other half of the original's `Resolve()`: which output the compositor
//! binds the pen to. On KDE the owner is KWin; it publishes every input device
//! on the session bus (`org.kde.KWin.InputDevice`: `outputName`,
//! `mapToWorkspace`, `outputArea`). This module reads the settings of every
//! tablet tool and hands them to [`pen_screen_mapper`].
//!
//! KWin owns the binding and does not announce changes: it sends no `PropertiesChanged`
//! for these properties although their introspection says `emits-change` (measured:
//! `busctl monitor` stays silent while `outputName` is set). So the settings are read
//! again on these events: KWin's `deviceAdded`/`deviceRemoved` signals, KWin appearing on
//! the bus or changing owner, a save of `kcminputrc` (inotify), and, because a change can
//! leave that file as it was, the pen coming into range of a digitizer ([`request_refresh`]):
//! the binding is read when it is about to be needed.
//!
//! The pen's screen is found in KWin's own order: the UUID KWin saved for it (`OutputUuid=` in
//! `kcminputrc`), then `outputName`, so the menu opens where the pen draws. The name alone is not
//! enough: it can be empty although KWin draws on the right screen (a pen that KWin adds while its
//! screen is off gets the screen back by UUID, its name on the bus stays empty; KWin 6.8.4,
//! `Connection::applyScreenToDevice`), and it stays stale after the monitor comes back on another
//! connector. The monitor behind the UUID is found by its EDID ([`current_output`]).
//!
//! KWin may not be on the bus yet when the app starts (login) or may restart: `start`
//! does not fail for that. It subscribes to `NameOwnerChanged` of `org.kde.KWin`, so
//! the settings are read the moment KWin appears. Until a read succeeds the mapper is
//! told that the binding source is not running ([`pen_screen_mapper::set_binding_source`]),
//! which reports the problem where a binding is needed and otherwise leaves the mapper
//! with its own default (the built-in panel, else the first output).
//!
//! Every trigger (device signals, KWin appearing, `kcminputrc` saved, pen in range) only
//! queues a request; one thread reads and publishes, one request at a time, so an older read can
//! never overwrite a newer one.

use crate::pen_screen_mapper::{self, TabletBinding};
use sky_feather_base::health::{self, Problem};
use sky_feather_base::pens::tablet_instance::{instances, physical_device_of_event_node};
use sky_feather_base::pens::TabletId;
use std::cell::OnceCell;
use std::collections::HashMap;
use std::ffi::CString;
use std::fs::File;
use std::io::Read;
use std::os::fd::FromRawFd;
use std::os::unix::ffi::OsStrExt;
use std::path::{Path, PathBuf};
use std::sync::mpsc::{self, Receiver, Sender};
use std::sync::OnceLock;
use zbus::blocking::{Connection, MessageIterator};
use zbus::zvariant::OwnedValue;
use zbus::MatchRule;

const SOURCE: &str = "PEN-MAP";
const KWIN: &str = "org.kde.KWin";
const ROOT: &str = "/org/kde/KWin/InputDevice";
const DEVICE: &str = "org.kde.KWin.InputDevice";
const MANAGER: &str = "org.kde.KWin.InputDeviceManager";
const PROPERTIES: &str = "org.freedesktop.DBus.Properties";
const BUS: &str = "org.freedesktop.DBus";
const BUS_PATH: &str = "/org/freedesktop/DBus";
/// The file KWin saves the input device settings to.
const CONFIG_FILE: &str = "kcminputrc";
/// The file KWin saves the outputs to, each with its UUID, connector and EDID hash.
const OUTPUTS_FILE: &str = "kwinoutputconfig.json";
/// The kernel's connectors, each with the EDID of the monitor on it.
const DRM: &str = "/sys/class/drm";

/// The queue of the refresh thread, for [`request_refresh`].
static REQUESTS: OnceLock<Sender<()>> = OnceLock::new();

/// The two signal subscriptions: KWin's `deviceAdded`/`deviceRemoved`, and KWin's bus name
/// changing owner (appearing at login, restarting, going away).
fn match_rules() -> Result<[MatchRule<'static>; 2], String> {
    let devices = MatchRule::builder()
        .msg_type(zbus::message::Type::Signal)
        .sender(KWIN)
        .and_then(|b| b.path(ROOT))
        .and_then(|b| b.interface(MANAGER))
        .map_err(|e| format!("match rule: {e}"))?
        .build();
    let owner = MatchRule::builder()
        .msg_type(zbus::message::Type::Signal)
        .sender(BUS)
        .and_then(|b| b.path(BUS_PATH))
        .and_then(|b| b.interface(BUS))
        .and_then(|b| b.member("NameOwnerChanged"))
        .and_then(|b| b.arg(0, KWIN))
        .map_err(|e| format!("match rule: {e}"))?
        .build();
    Ok([devices, owner])
}

/// Reads the binding and starts the listeners. An error means there is no session bus (or no
/// refresh thread), so nothing more can be read; KWin merely being absent is not an error: it is
/// waited for. The signal listeners and the settings watch only say "read again": one that cannot
/// start is reported as [`Problem::BindingWatch`] and the rest work without it.
pub fn start() -> Result<(), String> {
    pen_screen_mapper::set_binding_source(false);
    let connection = Connection::session().map_err(|e| format!("session bus: {e}"))?;

    // Subscribe before the first read, so a change in between is queued, not lost.
    let [devices, owner] = match_rules()?;
    let device_signals =
        MessageIterator::for_match_rule(devices, &connection, Some(64)).map_err(|e| format!("subscribe: {e}"));
    let owner_signals =
        MessageIterator::for_match_rule(owner, &connection, Some(8)).map_err(|e| format!("subscribe: {e}"));

    // Nothing else refreshes yet, so this first read cannot race with another.
    let mut failure = publish(&connection).err();
    if let Some(err) = &failure {
        sky_feather_base::log::write(
            SOURCE,
            &format!("compositor tablet settings not available yet ({err}); waiting for KWin"),
        );
    }

    let (requests, queue) = mpsc::channel::<()>();
    std::thread::Builder::new()
        .name("pen-tablet-refresh".into())
        .spawn(move || {
            serve_requests(&queue, || read_bindings(&connection), |result| apply(result, &mut failure));
            sky_feather_base::log::write(SOURCE, "tablet refresh ended");
        })
        .map_err(|e| format!("thread: {e}"))?;
    let _ = REQUESTS.set(requests.clone());

    let spawn_listener = |name: &str, signals: Result<MessageIterator, String>| -> Result<(), String> {
        let signals = signals.map_err(|e| format!("{name}: {e}"))?;
        let requests = requests.clone();
        let listener = name.to_owned();
        std::thread::Builder::new()
            .name(name.into())
            .spawn(move || {
                // Device added/removed, or KWin's bus name changed hands.
                for _signal in signals.flatten() {
                    let _ = requests.send(());
                }
                sky_feather_base::log::write(SOURCE, &format!("{listener} ended"));
            })
            .map(|_| ())
            .map_err(|e| format!("{name}: thread: {e}"))
    };
    let watch_settings = || -> Result<(), String> {
        let config = watch_config_directory()?;
        let on_config = requests.clone();
        std::thread::Builder::new()
            .name("pen-tablet-settings".into())
            .spawn(move || {
                read_config_events(config, || {
                    let _ = on_config.send(());
                });
                sky_feather_base::log::write(SOURCE, "tablet settings listener ended");
            })
            .map(|_| ())
            .map_err(|e| format!("pen-tablet-settings: thread: {e}"))
    };
    let started = [
        spawn_listener("pen-tablet-devices", device_signals),
        spawn_listener("pen-tablet-kwin-owner", owner_signals),
        watch_settings(),
    ];
    match watch_failures(started) {
        Some(errors) => {
            sky_feather_base::log::write(SOURCE, &format!("changes of the tablet settings are not all watched: {errors}"));
            health::report(Problem::BindingWatch, errors);
        }
        None => health::clear(Problem::BindingWatch),
    }
    Ok(())
}

/// The errors of the sources of "read again" that could not start, as one text; `None` when all run.
fn watch_failures(started: impl IntoIterator<Item = Result<(), String>>) -> Option<String> {
    let errors: Vec<String> = started.into_iter().filter_map(Result::err).collect();
    (!errors.is_empty()).then(|| errors.join("; "))
}

/// The one owner of read-and-publish: handles one request at a time, in order. Requests
/// that piled up while it was busy are one request (the read that follows sees the newest
/// state anyway), and a request that arrives during a read gets a read of its own after
/// it, so the last thing published is always the last thing read.
fn serve_requests<T>(queue: &Receiver<()>, mut read: impl FnMut() -> T, mut apply: impl FnMut(T)) {
    while queue.recv().is_ok() {
        while queue.try_recv().is_ok() {}
        apply(read());
    }
}

/// Queues a read of the tablet settings. Never blocks; does nothing while there is no refresh
/// thread: before [`start`] has made it, or when `start` failed (no session bus, no thread).
pub fn request_refresh() {
    if let Some(requests) = REQUESTS.get() {
        let _ = requests.send(());
    }
}

/// Logs a failed read unless it repeats the one before it.
fn log_failure(last: &mut Option<String>, failure: Option<&str>, mut log: impl FnMut(&str)) {
    if let Some(err) = failure.filter(|err| last.as_deref() != Some(*err)) {
        log(err);
    }
    *last = failure.map(str::to_owned);
}

/// Publishes the outcome of a read: the bindings and a running source, or a source that is not.
/// `failure` is the error of the read before this one.
fn apply(result: Result<Vec<TabletBinding>, String>, failure: &mut Option<String>) {
    log_failure(failure, result.as_ref().err().map(String::as_str), |err| {
        sky_feather_base::log::write(SOURCE, &format!("tablet settings unreadable: {err}"));
    });
    match result {
        Ok(bindings) => {
            pen_screen_mapper::set_tablet_bindings(bindings);
            pen_screen_mapper::set_binding_source(true);
        }
        Err(_) => pen_screen_mapper::set_binding_source(false),
    }
}

/// `read_bindings` and `apply` in one step, for the first read; its error is returned, not logged here.
fn publish(connection: &Connection) -> Result<(), String> {
    let bindings = read_bindings(connection)?;
    apply(Ok(bindings), &mut None);
    Ok(())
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
    let mut found: Vec<(TabletBinding, Option<PathBuf>)> = Vec::new();
    // Each read once per call, and only when a device needs it.
    let kcminputrc = OnceCell::new();
    let screens = OnceCell::new();
    let saved = |file: &str| {
        config_directory().and_then(|directory| std::fs::read_to_string(directory.join(file)).ok()).unwrap_or_default()
    };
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
        let text = |key: &str| value(key).and_then(|v| String::try_from(v).ok()).unwrap_or_default();
        let mut output_name = text("outputName");
        let devices = kcminputrc.get_or_init(|| saved(CONFIG_FILE));
        if let Some(uuid) = saved_uuid(devices, vendor_id, product_id, &text("name")) {
            let (outputs, monitors) = screens.get_or_init(|| (saved(OUTPUTS_FILE), connected_monitors(Path::new(DRM))));
            output_name = current_output(output_name, uuid, outputs, monitors);
        }
        let binding = TabletBinding {
            id: TabletId::new(vendor_id, product_id),
            output_name,
            map_to_workspace: value("mapToWorkspace").and_then(|v| bool::try_from(v).ok()).unwrap_or(false),
            output_area: value("outputArea")
                .and_then(|v| <(f64, f64, f64, f64)>::try_from(v).ok())
                .unwrap_or((0.0, 0.0, 1.0, 1.0)),
        };
        // KWin's device list holds the sysNames (`event5`): the physical device behind the node
        // tells identical twins apart, by the rule the hidraw side numbers them with.
        found.push((binding, physical_device_of_event_node(&name)));
    }
    Ok(number_twins(found))
}

/// The UUID of the output a device is bound to, as KWin saved it in `devices` (`kcminputrc`).
fn saved_uuid<'a>(devices: &'a str, vendor: i32, product: i32, name: &str) -> Option<&'a str> {
    let group = format!("[Libinput][{vendor}][{product}][{name}]");
    devices
        .lines()
        .map(str::trim)
        .skip_while(|line| *line != group)
        .skip(1)
        .take_while(|line| !line.starts_with('['))
        .find_map(|line| line.strip_prefix("OutputUuid="))
        .filter(|uuid| !uuid.is_empty())
}

/// The connector KWin binds the pen to. `bus_name` is KWin's `outputName`, `uuid` the saved
/// `OutputUuid`, `outputs` is `kwinoutputconfig.json`, `monitors` are the connected ones (connector,
/// EDID hash).
///
/// The order is KWin's (6.8.4, `Connection::applyScreenToDevice`), right or wrong, so that the menu
/// opens where the pen draws:
/// `if (!device->outputUuid().isEmpty())` the output with that uuid, then
/// `if (!deviceOutput && !device->outputName().isEmpty())` the output with that name.
///
/// 1. The monitor the UUID stands for, found by its EDID: on the connector its entry names, else on
///    the only connector with that EDID, unless another saved entry has the same EDID (identical
///    monitors: that connector is, or may be, the twin). KWin saves the entry at every hotplug, so
///    its connector and EDID are current for a connected monitor and stale only for an absent one.
/// 2. Else `bus_name`: KWin binds by that name whatever monitor is there.
/// 3. Else the UUID itself: no output is called so, so the mapper treats the pen as bound to an
///    absent output (its policy applies).
///
/// Without an entry `bus_name` stays. Without an EDID hash in the entry, or with no monitor listed,
/// nothing can be decided: `bus_name`, or the entry's connector when that is empty.
fn current_output(bus_name: String, uuid: &str, outputs: &str, monitors: &[(String, String)]) -> String {
    let sections: serde_json::Value = serde_json::from_str(outputs).unwrap_or_default();
    let entries: Vec<&serde_json::Value> = sections
        .as_array()
        .into_iter()
        .flatten()
        .filter(|section| section["name"] == "outputs")
        .filter_map(|section| section["data"].as_array())
        .flatten()
        .collect();
    let Some(entry) = entries.iter().find(|output| output["uuid"] == uuid) else {
        return bus_name;
    };
    let own = entry["connectorName"].as_str().unwrap_or_default();
    let edid = entry["edidHash"].as_str().unwrap_or_default();
    if edid.is_empty() || monitors.is_empty() {
        return if bus_name.is_empty() { own.to_owned() } else { bus_name };
    }
    let holding: Vec<&str> =
        monitors.iter().filter(|(_, hash)| hash == edid).map(|(connector, _)| connector.as_str()).collect();
    if holding.contains(&own) {
        return own.to_owned();
    }
    let twin_saved = entries.iter().any(|other| other["uuid"] != uuid && other["edidHash"] == edid);
    match holding[..] {
        [moved] if !twin_saved => moved.to_owned(),
        _ if !bus_name.is_empty() => bus_name,
        _ => uuid.to_owned(),
    }
}

/// Every connector under `drm` (folders `card<N>-<connector>`) with a monitor, and the MD5 of its
/// EDID in the form KWin saves (`edidHash`), sorted by connector.
fn connected_monitors(drm: &Path) -> Vec<(String, String)> {
    let Ok(entries) = std::fs::read_dir(drm) else { return Vec::new() };
    let mut monitors: Vec<(String, String)> = entries
        .flatten()
        .filter_map(|entry| {
            let folder = entry.file_name().into_string().ok()?;
            let (_card, connector) = folder.strip_prefix("card")?.split_once('-')?;
            let edid = std::fs::read(entry.path().join("edid")).ok().filter(|edid| !edid.is_empty())?;
            Some((connector.to_owned(), format!("{:x}", md5::compute(edid))))
        })
        .collect();
    monitors.sort();
    monitors
}

/// Gives identical tablet tools (same vendor:product) their instance, by the path of the
/// physical device; a machine without twins keeps instance 0 everywhere.
fn number_twins(found: Vec<(TabletBinding, Option<PathBuf>)>) -> Vec<TabletBinding> {
    let keys: Vec<(i32, i32, Option<&Path>)> =
        found.iter().map(|(b, physical)| (b.id.vendor_id, b.id.product_id, physical.as_deref())).collect();
    let numbered = instances(&keys);
    found
        .into_iter()
        .zip(numbered)
        .map(|((mut binding, _), instance)| {
            binding.id.instance = instance;
            binding
        })
        .collect()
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn an_empty_output_name_is_found_by_the_saved_uuid() {
        let devices = "[Libinput][1267][16488][ELAN9009:00 04F3:4068]\nEnabled=true\nOutputUuid=other\n\n\
                       [Libinput][1267][16488][ELAN9009:00 04F3:4068 Stylus]\nOutputUuid=a0b2\nTabletToolPressureCurve=0,0;1,1;\n\n\
                       [Libinput][1267][16483][Free Stylus]\nEnabled=true\n\n[Mouse]\nOutputUuid=a0b2\n";
        let outputs = r#"[{"name":"outputs","data":[{"connectorName":"eDP-1","uuid":"8440"},{"connectorName":"DP-1","uuid":"a0b2"}]},
                          {"name":"setups","data":[{"lidClosed":false}]}]"#;
        let find = |product, name, outputs: &str| {
            saved_uuid(devices, 1267, product, name).map(|uuid| current_output(String::new(), uuid, outputs, &[]))
        };
        assert_eq!(find(16488, "ELAN9009:00 04F3:4068 Stylus", outputs).as_deref(), Some("DP-1"));
        // Its saved UUID has no entry: the empty name of the bus stays.
        assert_eq!(find(16488, "ELAN9009:00 04F3:4068", outputs).as_deref(), Some(""));
        assert_eq!(find(16483, "Free Stylus", outputs), None);
        assert_eq!(find(1, "Unknown", outputs), None);
        assert_eq!(find(16488, "ELAN9009:00 04F3:4068 Stylus", "").as_deref(), Some(""));
    }

    const BOUND: &str = r#"[{"name":"outputs","data":[{"connectorName":"DP-3","uuid":"a0b2","edidHash":"aaa"},
                                                      {"connectorName":"DP-1","uuid":"old"}]}]"#;

    fn found(bus_name: &str, uuid: &str, monitors: &[(&str, &str)]) -> String {
        found_in(BOUND, bus_name, uuid, monitors)
    }

    fn found_in(outputs: &str, bus_name: &str, uuid: &str, monitors: &[(&str, &str)]) -> String {
        let monitors: Vec<(String, String)> = monitors.iter().map(|&(c, h)| (c.to_owned(), h.to_owned())).collect();
        current_output(bus_name.to_owned(), uuid, outputs, &monitors)
    }

    #[test]
    fn a_monitor_on_another_connector_is_followed_despite_the_stale_names() {
        assert_eq!(found("DP-3", "a0b2", &[("DP-5", "aaa"), ("eDP-1", "eee")]), "DP-5");
        assert_eq!(found("", "a0b2", &[("DP-5", "aaa")]), "DP-5");
    }

    #[test]
    fn a_foreign_monitor_on_the_saved_connector_is_not_taken() {
        assert_eq!(found("", "a0b2", &[("DP-3", "bbb"), ("eDP-1", "eee")]), "a0b2");
    }

    #[test]
    fn a_foreign_monitor_on_the_bus_name_is_taken_by_that_name_as_kwin_does() {
        assert_eq!(found("DP-3", "a0b2", &[("DP-3", "bbb"), ("eDP-1", "eee")]), "DP-3");
    }

    #[test]
    fn a_twin_with_its_own_entry_is_not_taken_for_the_unplugged_monitor() {
        let twins = r#"[{"name":"outputs","data":[{"connectorName":"DP-3","uuid":"a0b2","edidHash":"aaa"},
                                                  {"connectorName":"DP-4","uuid":"c3d4","edidHash":"aaa"}]}]"#;
        assert_eq!(found_in(twins, "", "a0b2", &[("DP-4", "aaa")]), "a0b2");
        assert_eq!(found_in(twins, "DP-3", "a0b2", &[("DP-4", "aaa")]), "DP-3");
    }

    #[test]
    fn identical_monitors_are_told_apart_by_the_connector() {
        assert_eq!(found("DP-4", "a0b2", &[("DP-2", "aaa"), ("DP-3", "aaa"), ("DP-4", "aaa")]), "DP-3");
        assert_eq!(found("DP-4", "a0b2", &[("DP-2", "aaa"), ("DP-4", "aaa")]), "DP-4");
        assert_eq!(found("DP-9", "a0b2", &[("DP-2", "aaa"), ("DP-4", "aaa")]), "DP-9");
    }

    #[test]
    fn without_an_edid_to_compare_the_names_are_used() {
        assert_eq!(found("DP-7", "a0b2", &[]), "DP-7");
        assert_eq!(found("", "a0b2", &[]), "DP-3");
        assert_eq!(found("", "old", &[("DP-5", "aaa")]), "DP-1");
        assert_eq!(found("DP-7", "gone", &[("DP-5", "aaa")]), "DP-7");
    }

    #[test]
    fn connected_monitors_are_the_connectors_with_an_edid() {
        let drm = std::env::temp_dir().join(format!("sky-feather-drm-{}", std::process::id()));
        for (folder, edid) in [("card1-HDMI-A-1", "abc"), ("card1-DP-1", ""), ("card1", "abc"), ("renderD128", "abc")] {
            std::fs::create_dir_all(drm.join(folder)).unwrap();
            std::fs::write(drm.join(folder).join("edid"), edid).unwrap();
        }
        let listed = connected_monitors(&drm);
        std::fs::remove_dir_all(&drm).unwrap();
        assert_eq!(listed, [("HDMI-A-1".to_owned(), "900150983cd24fb0d6963f7d28e17f72".to_owned())]);
    }

    #[test]
    fn every_source_that_did_not_start_is_named() {
        assert_eq!(watch_failures([Ok(()), Ok(())]), None);
        let failed = [Err("devices: full".to_owned()), Ok(()), Err("inotify: too many".to_owned())];
        assert_eq!(watch_failures(failed).as_deref(), Some("devices: full; inotify: too many"));
    }

    #[test]
    fn requests_that_piled_up_are_one_read() {
        let (requests, queue) = mpsc::channel();
        for _ in 0..3 {
            requests.send(()).unwrap();
        }
        drop(requests);
        let mut reads = 0;
        let mut applied = Vec::new();
        serve_requests(&queue, || { reads += 1; reads }, |read| applied.push(read));
        assert_eq!(applied, vec![1]);
    }

    #[test]
    fn a_request_during_a_read_is_read_after_it_and_applied_last() {
        let (requests, queue) = mpsc::channel();
        requests.send(()).unwrap();
        // The first read triggers a second request (a change while reading), then the sender is gone.
        let mut during = Some(requests);
        let mut reads = 0;
        let mut applied = Vec::new();
        serve_requests(
            &queue,
            || {
                reads += 1;
                if let Some(requests) = during.take() {
                    requests.send(()).unwrap();
                }
                reads
            },
            |read| applied.push(read),
        );
        // Applied in read order: the newer read is the last one published.
        assert_eq!(applied, vec![1, 2]);
    }

    fn tool(vendor_id: i32, product_id: i32, output: &str, physical: Option<&str>) -> (TabletBinding, Option<PathBuf>) {
        let binding = TabletBinding {
            id: TabletId::new(vendor_id, product_id),
            output_name: output.into(),
            map_to_workspace: false,
            output_area: (0.0, 0.0, 1.0, 1.0),
        };
        (binding, physical.map(PathBuf::from))
    }

    #[test]
    fn kwin_tools_with_different_ids_are_all_instance_zero() {
        let numbered = number_twins(vec![
            tool(0x04F3, 0x4063, "eDP-1", Some("/sys/devices/a/i2c-ELAN9008:00")),
            tool(0x04F3, 0x4068, "eDP-2", Some("/sys/devices/b/i2c-ELAN9009:00")),
            tool(0x056A, 0x0314, "", None),
        ]);
        assert!(numbered.iter().all(|b| b.id.instance == 0));
        assert_eq!(numbered[1].output_name, "eDP-2");
    }

    #[test]
    fn kwin_twins_are_numbered_by_path_not_by_kwins_order() {
        let numbered = number_twins(vec![
            tool(0x04F3, 0x4063, "DP-1", Some("/sys/devices/b/i2c-ELAN9008:00")),
            tool(0x04F3, 0x4063, "eDP-1", Some("/sys/devices/a/i2c-ELAN9008:00")),
        ]);
        assert_eq!((numbered[0].id.instance, numbered[0].output_name.as_str()), (1, "DP-1"));
        assert_eq!((numbered[1].id.instance, numbered[1].output_name.as_str()), (0, "eDP-1"));
    }

    #[test]
    fn a_repeated_read_failure_is_logged_once() {
        let mut last = None;
        let mut logged = Vec::new();
        for failure in [Some("no KWin"), Some("no KWin"), Some("no KWin"), Some("other"), None, Some("other")] {
            log_failure(&mut last, failure, |err| logged.push(err.to_owned()));
        }
        // Again after a success: that is a new failure.
        assert_eq!(logged, ["no KWin", "other", "other"]);
    }

    /// `cargo test -p sky-feather-input --release -- --ignored --nocapture read_bindings_timing`.
    #[test]
    #[ignore = "reads the live KWin over the session bus; prints timings"]
    fn read_bindings_timing() {
        let connection = Connection::session().unwrap();
        for round in 0..5 {
            let start = std::time::Instant::now();
            let bindings = read_bindings(&connection).unwrap();
            let elapsed = start.elapsed().as_secs_f64() * 1000.0;
            println!("round {round}: {elapsed:.2} ms, {} tablet tools", bindings.len());
        }
    }

    #[test]
    fn both_subscriptions_build() {
        let [devices, owner] = match_rules().unwrap();
        assert_eq!(devices.interface().map(|i| i.as_str()), Some(MANAGER));
        assert_eq!(owner.member().map(|m| m.as_str()), Some("NameOwnerChanged"));
    }
}
