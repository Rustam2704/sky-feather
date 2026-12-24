//! A build on trial: made current, and not yet seen running its event loop. The record is on disk, so it outlives the
//! updater and the build. The build ends the trial itself; a start that finds a counted and unended trial takes it back.
use std::fs::{self, File};
use std::io::{self, Write as _};
use std::os::unix::process::CommandExt as _;
use std::process::Command;

use rustam_update::layout::{self, Dirs, Lock};
use sky_feather_base::log;

use crate::update_service::POST_UPDATE_ARGUMENT;
use crate::updater;

const RECORD: &str = "trial";

struct Record {
    build: String,
    starts: u32,
}

/// The two fields this module writes; a build id has no character that JSON would escape.
fn read(dirs: &Dirs) -> io::Result<Option<Record>> {
    let text = fs::read_to_string(dirs.root().join(RECORD))?;
    let fields = text.strip_prefix("{\"build\":\"").and_then(|rest| rest.strip_suffix('}'));
    Ok(fields.and_then(|fields| fields.split_once("\",\"starts\":")).and_then(|(build, starts)| {
        layout::valid_id(build).then_some(())?;
        Some(Record { build: build.to_owned(), starts: starts.parse().ok()? })
    }))
}

/// Whole or not at all, and on the disk when this returns.
fn write(dirs: &Dirs, id: &str, starts: u32) -> io::Result<()> {
    let root = dirs.root();
    let temp = root.join(format!(".{RECORD}.tmp-{}", std::process::id()));
    let mut file = File::create(&temp)?;
    file.write_all(format!("{{\"build\":\"{id}\",\"starts\":{starts}}}").as_bytes())?;
    file.sync_all()?;
    fs::rename(&temp, root.join(RECORD))?;
    File::open(&root)?.sync_all()
}

/// Written by whoever makes `id` the current build (under the updater's lock).
pub fn begin(dirs: &Dirs, id: &str) -> io::Result<()> { write(dirs, id, 0) }

/// The trial ended: confirmed, or the build was taken back. `Ok(true)` when there was a record.
pub fn end(dirs: &Dirs) -> io::Result<bool> {
    match fs::remove_file(dirs.root().join(RECORD)) {
        Ok(()) => File::open(dirs.root())?.sync_all().map(|()| true),
        Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(false),
        Err(error) => Err(error),
    }
}

#[derive(Debug, PartialEq, Eq)]
pub enum AtStart {
    NotOnTrial,
    First,
    Failed,
}

/// Called by a start of build `own` that is the running copy-to-be. `by_updater`: an updater started it. One from
/// before the trial existed writes no record, so without a record that start begins the trial itself, counted:
/// the update to the first build that knows the trial is guarded too.
pub fn at_start(dirs: &Dirs, own: &str, by_updater: bool) -> AtStart {
    let record = match read(dirs) {
        Err(error) if error.kind() == io::ErrorKind::NotFound => {
            if !by_updater || layout::current(dirs).as_deref() != Some(own) { return AtStart::NotOnTrial }
            return match write(dirs, own, 1) {
                Ok(()) => AtStart::First,
                Err(error) => {
                    log::write("UPDATE", &format!("The trial of build {own} could not be begun at its start: {error}"));
                    AtStart::NotOnTrial
                }
            };
        }
        read => read.ok().flatten(),
    };
    match record {
        Some(record) if record.build == own && layout::current(dirs).as_deref() == Some(own) => {
            if record.starts > 0 { return AtStart::Failed }
            match write(dirs, own, 1) {
                Ok(()) => AtStart::First,
                Err(error) => {
                    log::write("UPDATE", &format!("The start of build {own} on trial could not be counted: {error}"));
                    AtStart::NotOnTrial
                }
            }
        }
        _ => {
            if let Err(error) = end(dirs) {
                log::write("UPDATE", &format!("A stale trial record could not be removed: {error}"));
            }
            AtStart::NotOnTrial
        }
    }
}

/// A counted start that proved nothing: it leaves to the copy that already runs.
pub fn uncount(dirs: &Dirs, own: &str) {
    if !read(dirs).ok().flatten().is_some_and(|record| record.build == own) { return }
    if let Err(error) = write(dirs, own, 0) {
        log::write("UPDATE", &format!("The start of build {own} on trial could not be uncounted: {error}"));
    }
}

/// Takes the failed build back. `Ok(Some(version))`: that build is current now. `Ok(None)`: there is nothing to go
/// back to, this build stays.
pub fn take_back(dirs: &Dirs, lock: &Lock, own: &str) -> Result<Option<String>, String> {
    match layout::undo_switch(dirs, lock, own) {
        Ok(true) => {}
        stays => {
            if let Err(error) = stays {
                log::write("UPDATE", &format!("Build {own} could not be taken back: {error}"));
            }
            end(dirs).map_err(|error| format!("removing the trial record: {error}"))?;
            return Ok(None);
        }
    }
    // The link has moved: a step that fails from here on does not stop the way back.
    if let Err(error) = layout::mark_failed(dirs, lock, own) {
        log::write("UPDATE", &format!("Build {own} could not be marked as failed: {error}"));
    }
    if let Err(error) = layout::make_true(dirs, lock) {
        log::write("UPDATE", &format!("The files of the previous build could not all be restored: {error}"));
    }
    if let Err(error) = end(dirs) {
        log::write("UPDATE", &format!("The trial record could not be removed: {error}"));
    }
    let version = layout::current(dirs).and_then(|now| layout::build_of(dirs, &now)).map_or_else(|| "unknown".to_string(), |build| build.version);
    Ok(Some(version))
}

/// The arguments the previous build is started with: those of this start, without what the updater said about this one.
fn back_args(args: &[String], version: &str) -> Vec<String> {
    let mut kept = Vec::new();
    let mut words = args.iter();
    while let Some(word) = words.next() {
        match word.as_str() {
            POST_UPDATE_ARGUMENT => {}
            "--update-note" => {
                words.next();
            }
            _ => kept.push(word.clone()),
        }
    }
    kept.extend(["--update-note".to_string(), format!("came-back {version}")]);
    kept
}

/// What a start of an installed copy does before anything else. `Some`: this build is on trial and has to confirm it
/// from its event loop. A build that failed its last start is replaced by the previous one, and this does not return.
pub fn guard(args: &[String]) -> Option<(Dirs, String)> {
    let dirs = Dirs::from_env(&updater::APP, &|name| std::env::var_os(name)).ok()?;
    let exe = std::env::current_exe().ok()?;
    let layout::Origin::Managed { id, .. } = layout::origin(&dirs, &exe) else { return None };
    match at_start(&dirs, &id, args.iter().any(|word| word == POST_UPDATE_ARGUMENT)) {
        AtStart::NotOnTrial => return None,
        AtStart::First => return Some((dirs, id)),
        AtStart::Failed => {}
    }
    let lock = match Lock::try_take(&dirs) {
        Ok(Some(lock)) => lock,
        // An update is running and judges this very start.
        Ok(None) => return Some((dirs, id)),
        Err(error) => {
            log::write("UPDATE", &format!("Build {id} is on trial and the install cannot be locked: {error}"));
            return Some((dirs, id));
        }
    };
    match take_back(&dirs, &lock, &id) {
        Ok(Some(version)) => {
            log::write("UPDATE", &format!("build {id} did not reach its event loop at its last start: taken back to {version}"));
            drop(lock);
            // `exec` ends the thread that writes the log.
            log::flush();
            let error = Command::new(dirs.bin.join("sky-feather")).args(back_args(args, &version)).exec();
            log::write("UPDATE", &format!("The previous build could not be started: {error}"));
        }
        Ok(None) => log::write("UPDATE", &format!("Build {id} did not reach its event loop and has no previous build: it stays")),
        Err(error) => log::write("UPDATE", &format!("Build {id} could not be taken back: {error}")),
    }
    None
}

/// The build runs its event loop: its trial is over.
pub fn confirm(dirs: &Dirs, id: &str) {
    match end(dirs) {
        Ok(true) => log::write("UPDATE", &format!("build {id} runs: its trial is over")),
        Ok(false) => {}
        Err(error) => log::write("UPDATE", &format!("The trial of build {id} could not be ended: {error}")),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::updater::stand::{sealed, setup, Fake, Temp};
    use crate::updater::{go_to, install};
    use std::collections::VecDeque;

    fn record(dirs: &Dirs) -> Option<(String, u32)> {
        read(dirs).ok().flatten().map(|record| (record.build, record.starts))
    }

    fn gone(dirs: &Dirs) -> bool { !dirs.root().join(RECORD).exists() }

    #[test]
    fn a_second_start_of_an_unended_trial_is_failed_and_a_stale_record_is_removed() {
        let temp = Temp::new("trial-at-start");
        let (dirs, old, new) = setup(&temp);
        end(&dirs).unwrap();
        assert_eq!(at_start(&dirs, &old.id, false), AtStart::NotOnTrial);
        begin(&dirs, &old.id).unwrap();
        assert_eq!(at_start(&dirs, &old.id, false), AtStart::First);
        uncount(&dirs, &new.id);
        assert_eq!(at_start(&dirs, &old.id, false), AtStart::Failed);
        uncount(&dirs, &old.id);
        assert_eq!(at_start(&dirs, &old.id, false), AtStart::First);
        // Another build's record, and the record of a build that is not current.
        for (named, own) in [(&new.id, &old.id), (&new.id, &new.id)] {
            begin(&dirs, named).unwrap();
            assert_eq!(at_start(&dirs, own, false), AtStart::NotOnTrial);
            assert!(gone(&dirs));
        }
        // Started by an updater that keeps no record: the trial begins at that start, counted; a plain start begins none.
        assert_eq!(at_start(&dirs, &old.id, true), AtStart::First);
        assert_eq!(record(&dirs), Some((old.id.clone(), 1)));
        assert_eq!(at_start(&dirs, &old.id, false), AtStart::Failed);
        end(&dirs).unwrap();
        assert_eq!(at_start(&dirs, &new.id, true), AtStart::NotOnTrial);
        assert!(gone(&dirs));
        fs::write(dirs.root().join(RECORD), "not a record").unwrap();
        assert_eq!(at_start(&dirs, &old.id, false), AtStart::NotOnTrial);
        assert!(gone(&dirs));
    }

    #[test]
    fn an_update_puts_the_new_build_on_trial_before_any_start_of_it() {
        let temp = Temp::new("trial-go-to");
        let (dirs, _old, new) = setup(&temp);
        end(&dirs).unwrap();
        let mut fake = Fake { running: true, ..Fake::default() };
        go_to(&dirs, &new.id, &mut fake, "updated 2.0", &mut |_| {}).unwrap();
        assert_eq!(record(&dirs), Some((new.id.clone(), 0)));
    }

    #[test]
    fn an_update_that_does_not_come_up_leaves_no_trial() {
        let temp = Temp::new("trial-failed-start");
        let (dirs, old, new) = setup(&temp);
        let mut fake = Fake { running: true, starts: VecDeque::from([Err("not READY".into()), Ok(())]), ..Fake::default() };
        assert!(go_to(&dirs, &new.id, &mut fake, "updated 2.0", &mut |_| {}).is_err());
        assert!(gone(&dirs));
        assert_eq!(layout::current(&dirs), Some(old.id));
    }

    #[test]
    fn an_install_puts_the_new_build_on_trial() {
        let temp = Temp::new("trial-install");
        let (dirs, _old, new) = setup(&temp);
        install(&dirs, &new.dir, None, &mut |_| {}).unwrap();
        assert_eq!(record(&dirs), Some((new.id, 0)));
    }

    #[test]
    fn a_build_that_never_confirmed_is_taken_back_at_its_next_start() {
        let temp = Temp::new("trial-round");
        let (dirs, old, new) = setup(&temp);
        go_to(&dirs, &new.id, &mut Fake::default(), "updated 2.0", &mut |_| {}).unwrap();
        assert_eq!(at_start(&dirs, &new.id, false), AtStart::First);
        // No confirm: it died.
        assert_eq!(at_start(&dirs, &new.id, false), AtStart::Failed);
        let lock = Lock::take(&dirs).unwrap();
        assert_eq!(take_back(&dirs, &lock, &new.id), Ok(Some("1.0".to_string())));
        assert_eq!(layout::current(&dirs), Some(old.id));
        assert_eq!(layout::failed(&dirs).map(|failed| failed.id), Some(new.id));
        assert!(gone(&dirs));
    }

    #[test]
    fn a_build_with_nothing_to_go_back_to_stays_and_ends_its_trial() {
        let temp = Temp::new("trial-only-build");
        let dirs = Dirs::under(&updater::APP, &temp.path().join("prefix"));
        let only = sealed(temp.path(), "only", "1.0");
        install(&dirs, &only.dir, None, &mut |_| {}).unwrap();
        assert_eq!(record(&dirs), Some((only.id.clone(), 0)));
        let lock = Lock::take(&dirs).unwrap();
        assert_eq!(take_back(&dirs, &lock, &only.id), Ok(None));
        assert_eq!(layout::current(&dirs), Some(only.id));
        assert!(gone(&dirs));
    }

    #[test]
    fn the_previous_build_is_not_told_that_it_is_the_new_one() {
        let args = ["--post-update", "--update-note", "updated 2.0", "--autostart"].map(String::from);
        assert_eq!(back_args(&args, "1.0"), ["--autostart", "--update-note", "came-back 1.0"]);
    }
}
