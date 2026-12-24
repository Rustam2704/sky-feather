//! Replacement for the original's WM_DEVICECHANGE hook: a udev monitor on the
//! `hidraw` subsystem, and on `misc` for `uinput` alone: after `modprobe uinput` no
//! pen is announced, yet keys can be sent from then on. The thread blocks in `poll`
//! on the monitor descriptor and a stop pipe, drains the pending events, then calls
//! `on_change` once per wake-up, unless it brought only `misc` events that do not count.

use crate::raw_button_reader::poll_with_stop;
use sky_feather_base::log;
use std::ffi::OsStr;
use std::io::{self, PipeWriter};
use std::os::fd::AsRawFd;
use std::sync::mpsc;
use std::thread::JoinHandle;

/// Whether an event tells of a change: any `hidraw` event, and of `misc` only `uinput` appearing or changing.
fn counts(subsystem: Option<&OsStr>, sysname: &OsStr, removed: bool) -> bool {
    subsystem != Some(OsStr::new("misc")) || (sysname == "uinput" && !removed)
}

pub struct DeviceMonitor {
    stop: Option<PipeWriter>,
    thread: Option<JoinHandle<()>>,
}

impl DeviceMonitor {
    pub fn start(on_change: Box<dyn Fn() + Send>) -> io::Result<Self> {
        let (stop_reader, stop_writer) = std::io::pipe()?;
        // The udev socket is not `Send`, so it is created on the monitor thread;
        // the outcome of the set-up comes back over this channel.
        let (ready_tx, ready_rx) = mpsc::channel::<io::Result<()>>();
        // A refused thread is a start failure like any other, not a panic.
        let thread = std::thread::Builder::new().name("device-monitor".into()).spawn(move || {
            let socket = match udev::MonitorBuilder::new()
                .and_then(|builder| builder.match_subsystem("hidraw"))
                .and_then(|builder| builder.match_subsystem("misc"))
                .and_then(|builder| builder.listen())
            {
                Ok(socket) => {
                    let _ = ready_tx.send(Ok(()));
                    socket
                }
                Err(err) => {
                    let _ = ready_tx.send(Err(err));
                    return;
                }
            };
            loop {
                let polled = match poll_with_stop(socket.as_raw_fd(), stop_reader.as_raw_fd()) {
                    Ok(polled) => polled,
                    Err(err) => {
                        log::write_err("DEVICE-MONITOR", "poll failed; monitor stopped", &err);
                        return;
                    }
                };
                if polled.stopped {
                    return;
                }
                // Drain every pending event; one notification per wake-up. A wake-up that brings none
                // means the socket lost some (its buffer overran): those may have been the pen's.
                let (mut any, mut change) = (false, false);
                for event in socket.iter() {
                    any = true;
                    let removed = matches!(event.event_type(), udev::EventType::Remove);
                    change |= counts(event.subsystem(), event.sysname(), removed);
                }
                if change || !any {
                    on_change();
                }
            }
        })?;
        match ready_rx.recv() {
            Ok(Ok(())) => Ok(Self { stop: Some(stop_writer), thread: Some(thread) }),
            Ok(Err(err)) => {
                let _ = thread.join();
                Err(err)
            }
            Err(_) => {
                let _ = thread.join();
                Err(io::Error::other("device monitor thread ended during start-up"))
            }
        }
    }
}

impl Drop for DeviceMonitor {
    fn drop(&mut self) {
        drop(self.stop.take());
        if let Some(thread) = self.thread.take() {
            let _ = thread.join();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn of_the_misc_devices_only_uinput_appearing_counts() {
        let event = |subsystem: &str, name: &str, removed| counts(Some(OsStr::new(subsystem)), OsStr::new(name), removed);
        assert!(event("hidraw", "hidraw0", false));
        assert!(event("hidraw", "hidraw0", true));
        assert!(event("misc", "uinput", false));
        assert!(!event("misc", "uinput", true));
        assert!(!event("misc", "rfkill", false));
    }
}
