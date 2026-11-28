//! Translation of `Pens/OtdSyncService.cs`.

use std::collections::HashSet;
use std::io::Read;
use std::time::Duration;

use flate2::read::GzDecoder;
use serde_json::Value;
use sky_feather_base::localization::t;
use sky_feather_base::log;

use crate::otd_profile_index::{OtdPenProfile, OtdProfileIndex};

/// Downloads the OpenTabletDriver configuration set and distils it into a
/// `OtdProfileIndex`. Only a handful of metadata fields are kept per
/// device; OTD's own runtime, parsers and init reports are ignored entirely.
///
/// The whole repository is pulled once as a gzip tarball (a few MB) rather than
/// fetching 350+ files individually, then only the configuration JSONs are read
/// out of it.
pub struct OtdSyncService;

// codeload serves the branch as a .tar.gz; the archive root is
// "OpenTabletDriver-master/…".
const TARBALL_URL: &str = "https://codeload.github.com/OpenTabletDriver/OpenTabletDriver/tar.gz/refs/heads/master";
/// The repository archive is a few megabytes; one tablet configuration a few kilobytes.
const MAX_DOWNLOAD_BYTES: u64 = 256 * 1024 * 1024;
const MAX_CONFIG_BYTES: u64 = 1024 * 1024;
const CONFIG_MARKER: &str = "/opentabletdriver.configurations/configurations/";

impl OtdSyncService {
    /// Synchronous; the app runs it on a worker thread.
    pub fn sync(&self, progress: &dyn Fn(String)) -> Result<OtdProfileIndex, String> {
        progress(t("SyncDownloading"));
        let agent: ureq::Agent = ureq::Agent::config_builder()
            .timeout_global(Some(Duration::from_secs(180)))
            .user_agent("PenMenu/1.0")
            .build()
            .into();

        // The archive is read as a stream: gunzip and tar straight off the network, one
        // entry at a time, so nothing but the entry in hand is held in memory. (The
        // original buffered the whole archive because its tar reader wanted a seekable
        // stream.) Both the download and each entry are capped, so a wrong or hostile
        // response cannot grow the process without bound.
        let response = agent.get(TARBALL_URL).call().map_err(|e| e.to_string())?;
        let network = response.into_body().into_with_config().limit(MAX_DOWNLOAD_BYTES).reader();

        progress(t("SyncParsing"));
        let mut archive = tar::Archive::new(GzDecoder::new(network));

        let mut index = OtdProfileIndex::default();
        index.updated = Some(chrono::Local::now().fixed_offset());
        index.source_version = Some("master".to_string());
        let mut seen: HashSet<(i32, i32)> = HashSet::new();
        let mut count = 0usize;

        for entry in archive.entries().map_err(|e| e.to_string())? {
            let mut entry = entry.map_err(|e| e.to_string())?;
            if !entry.header().entry_type().is_file() {
                continue;
            }
            let name = entry
                .path()
                .map_err(|e| e.to_string())?
                .to_string_lossy()
                .replace('\\', "/")
                .to_lowercase();
            if !name.contains(CONFIG_MARKER) || !name.ends_with(".json") {
                continue;
            }

            if entry.size() > MAX_CONFIG_BYTES {
                continue;
            }
            let mut data = Vec::new();
            (&mut entry).take(MAX_CONFIG_BYTES).read_to_end(&mut data).map_err(|e| e.to_string())?;
            let json = String::from_utf8_lossy(&data);
            let json = json.strip_prefix('\u{feff}').unwrap_or(&json);
            for profile in parse_config(json) {
                if seen.insert((profile.vendor_id, profile.product_id)) {
                    index.profiles.push(profile);
                    count += 1;
                    if count.is_multiple_of(25) {
                        progress(t("SyncProcessed").replace("{0}", &count.to_string()));
                    }
                }
            }
        }

        // An archive without a single tablet configuration is not an update (the
        // repository layout changed, or the response was not the repository): the index
        // on disk stays as it is.
        if index.profiles.is_empty() {
            return Err("no tablet configurations found in the downloaded archive".to_string());
        }
        index.profiles.sort_by(|a, b| a.name.cmp(&b.name));
        index.save().map_err(|e| e.to_string())?;
        progress(t("SyncComplete").replace("{0}", &index.profiles.len().to_string()));
        log::write("OTD", &format!("Sync complete: {} profiles", index.profiles.len()));
        Ok(index)
    }
}

// One OTD config can list several DigitizerIdentifiers (several VID/PID); we
// emit one profile per identifier so lookup by either pair works.
fn parse_config(json: &str) -> Vec<OtdPenProfile> {
    let Ok(root) = serde_json::from_str::<Value>(json) else {
        return Vec::new();
    };
    let name = root.get("Name").and_then(Value::as_str).unwrap_or("").to_string();

    let (mut button_count, mut max_x, mut max_y, mut max_pressure) = (0, 0, 0, 0);
    if let Some(spec) = root.get("Specifications") {
        if let Some(pen) = spec.get("Pen") {
            button_count = read_int(pen, "ButtonCount");
            max_pressure = read_int(pen, "MaxPressure");
        }
        if let Some(dig) = spec.get("Digitizer") {
            max_x = read_int(dig, "MaxX");
            max_y = read_int(dig, "MaxY");
        }
    }

    let Some(ids) = root.get("DigitizerIdentifiers").and_then(Value::as_array) else {
        return Vec::new();
    };

    let mut profiles = Vec::new();
    for id in ids {
        let vid = read_int(id, "VendorID");
        let pid = read_int(id, "ProductID");
        if vid == 0 && pid == 0 {
            continue;
        }
        profiles.push(OtdPenProfile {
            vendor_id: vid,
            product_id: pid,
            name: name.clone(),
            button_count,
            max_x,
            max_y,
            max_pressure,
        });
    }
    profiles
}

fn read_int(element: &Value, property: &str) -> i32 {
    element
        .get(property)
        .and_then(Value::as_i64)
        .and_then(|v| i32::try_from(v).ok())
        .unwrap_or(0)
}
