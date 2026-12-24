//! The one owner of "something is not working": every part that can fail for good (not a
//! one-off message) reports its problem here and clears it itself when it works again.
//! The settings window shows the active problems next to its last status message, so a
//! later "settings saved" can no longer hide a reader that does not read.
//!
//! Not in the original: there a failure was a MessageBox or the status line.

use std::collections::BTreeMap;
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};

use crate::localization::t;

/// A lasting failure of one part. Each variant is set and cleared only by its own part.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum Problem {
    /// The radial menu has no Wayland connection / layer-shell (crates/radial).
    RadialMenu,
    /// The uinput virtual device cannot be created: no key chord or click is sent (crates/input).
    VirtualInput,
    /// One or more pen readers cannot read; the detail names the pens (crates/input).
    PenReader,
    /// The compositor's pen-to-screen binding cannot be read (crates/input).
    CompositorBinding,
    /// No mouse or touchpad can be read: an outside click does not dismiss the menu (crates/input).
    OutsideClick,
    /// The settings file could not be read and was set aside; defaults are in use (crates/base).
    Config,
    /// The settings file could not be read; it is left alone and defaults are in use (crates/base).
    ConfigUnread,
    /// The settings file does not parse and could not be set aside yet; defaults are in use (crates/base).
    ConfigBad,
    /// The ring of the settings file has another number of sectors; the default one is in use (crates/base).
    ConfigRing,
    /// The settings could not be saved at the start (app).
    ConfigSave,
    /// The installed udev rules are not the ones this version ships (app).
    UdevRules,
    /// The udev rules are installed but not in force; the detail is the command that is missing (app).
    UdevApply,
    /// No shipped udev rule names a pen that may not be read; the detail is the rule to add (app).
    UdevPen,
    /// Changes of KWin's pen-to-screen binding cannot be listened for (crates/input).
    BindingWatch,
    /// A button's action could not get a thread (app).
    ActionThread,
    /// Waking from suspend is not watched (crates/input).
    ResumeWatch,
}

impl Problem {
    /// The localization key of the problem's text.
    fn key(self) -> &'static str {
        match self {
            Problem::RadialMenu => "HealthRadialMenu",
            Problem::VirtualInput => "HealthVirtualInput",
            Problem::PenReader => "HealthPenReader",
            Problem::CompositorBinding => "HealthCompositorBinding",
            Problem::OutsideClick => "HealthOutsideClick",
            Problem::Config => "HealthConfig",
            Problem::ConfigUnread => "HealthConfigUnread",
            Problem::ConfigBad => "HealthConfigBad",
            Problem::ConfigRing => "HealthConfigRing",
            Problem::ConfigSave => "HealthConfigSave",
            Problem::UdevRules => "HealthUdevRules",
            Problem::UdevApply => "HealthUdevApply",
            Problem::UdevPen => "HealthUdevPen",
            Problem::BindingWatch => "HealthBindingWatch",
            Problem::ActionThread => "HealthActionThread",
            Problem::ResumeWatch => "HealthResumeWatch",
        }
    }

    /// The problem in the current language, with its detail in parentheses if it has one.
    pub fn text(self, detail: &str) -> String {
        if detail.is_empty() {
            t(self.key())
        } else {
            format!("{} ({detail})", t(self.key()))
        }
    }
}

type Listener = Arc<dyn Fn(Vec<(Problem, String)>) + Send + Sync>;

struct State {
    active: BTreeMap<Problem, String>,
    listener: Option<Listener>,
}

static STATE: Mutex<State> = Mutex::new(State { active: BTreeMap::new(), listener: None });

fn state() -> MutexGuard<'static, State> {
    STATE.lock().unwrap_or_else(PoisonError::into_inner)
}

/// The active problems, in a fixed order, each with its detail ("" when none).
pub fn active() -> Vec<(Problem, String)> {
    state().active.iter().map(|(problem, detail)| (*problem, detail.clone())).collect()
}

/// Sets the one listener (the settings window). It is called at once with the current
/// problems and then after every change, outside the lock, from the reporting thread.
pub fn listen(listener: impl Fn(Vec<(Problem, String)>) + Send + Sync + 'static) {
    let listener: Listener = Arc::new(listener);
    state().listener = Some(Arc::clone(&listener));
    listener(active());
}

/// Marks `problem` active with `detail` (may be empty). Nothing happens if it is already
/// active with the same detail.
pub fn report(problem: Problem, detail: impl Into<String>) {
    let detail = detail.into();
    let mut state = state();
    if state.active.get(&problem) == Some(&detail) {
        return;
    }
    state.active.insert(problem, detail);
    notify(state);
}

/// Marks `problem` resolved. Nothing happens if it was not active.
pub fn clear(problem: Problem) {
    let mut state = state();
    if state.active.remove(&problem).is_none() {
        return;
    }
    notify(state);
}

fn notify(state: MutexGuard<'static, State>) {
    let listener = state.listener.clone();
    let snapshot: Vec<(Problem, String)> =
        state.active.iter().map(|(problem, detail)| (*problem, detail.clone())).collect();
    drop(state);
    if let Some(listener) = listener {
        listener(snapshot);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    // One test only: the state is process-global.
    #[test]
    fn report_clear_and_listen() {
        let seen = Arc::new(Mutex::new(Vec::new()));
        let sink = Arc::clone(&seen);
        listen(move |problems| sink.lock().unwrap().push(problems));
        report(Problem::PenReader, "ELAN9009");
        report(Problem::PenReader, "ELAN9009"); // unchanged: no notification
        report(Problem::RadialMenu, "");
        clear(Problem::PenReader);
        clear(Problem::PenReader); // not active: no notification
        let seen = seen.lock().unwrap();
        assert_eq!(seen.len(), 4);
        assert!(seen[0].is_empty());
        assert_eq!(seen[1], vec![(Problem::PenReader, "ELAN9009".to_string())]);
        assert_eq!(seen[2].len(), 2);
        assert_eq!(seen[3], vec![(Problem::RadialMenu, String::new())]);
        assert_eq!(active(), vec![(Problem::RadialMenu, String::new())]);
    }
}
