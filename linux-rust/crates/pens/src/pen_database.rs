//! Translation of `Pens/PenDatabase.cs`.

use std::path::PathBuf;

use sky_feather_base::log;

use crate::otd_profile_index::OtdProfileIndex;

/// Small helpers around the pen-profile database: the "offer sync on the very
/// first launch only" marker.
pub struct PenDatabase;

impl PenDatabase {
    fn marker_path() -> PathBuf {
        OtdProfileIndex::directory().join("firstrun.done")
    }

    /// True only until `mark_first_run_done` is called once — i.e. the genuine
    /// first launch after install, not later restarts.
    pub fn is_first_run() -> bool {
        !Self::marker_path().exists()
    }

    pub fn mark_first_run_done() {
        let result = std::fs::create_dir_all(OtdProfileIndex::directory()).and_then(|()| {
            let stamp = chrono::Local::now().to_rfc3339_opts(chrono::SecondsFormat::Micros, false);
            std::fs::write(Self::marker_path(), stamp)
        });
        if let Err(err) = result {
            log::write_err("OTD", "Failed to write first-run marker", &err);
        }
    }
}
