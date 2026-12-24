//! Translation of `Pens/OtdProfileIndex.cs`.

use std::collections::HashMap;
use std::io::Read;
use std::path::PathBuf;
use std::sync::OnceLock;

use chrono::{DateTime, FixedOffset};
use serde::{Deserialize, Serialize};
use sky_feather_base::{app_paths, log};

/// The most a pen database may weigh. It comes unsigned from a public repository and stays in memory, so the sync
/// refuses the whole update above a limit and `load` refuses a saved index above it. The real database is some hundreds
/// of tablets in files of a few KB, a few identifiers each, names of a few dozen characters, a few MB to download: the
/// limits are generous, from several times (name length, unpacked size) to some hundred times (identifiers) above that.
#[derive(Debug, Clone, Copy)]
pub(crate) struct OtdLimits {
    /// Bytes of the unpacked archive; the download is a few MB compressed.
    pub unpacked_bytes: u64,
    pub name_chars: usize,
    pub ids_per_file: usize,
    pub profiles: usize,
    /// Above what `profiles` profiles with `name_chars` names take even when JSON escapes every character (about 35 MB).
    pub index_bytes: u64,
}

pub(crate) const LIMITS: OtdLimits = OtdLimits {
    unpacked_bytes: 64 * 1024 * 1024,
    name_chars: 256,
    ids_per_file: 1024,
    profiles: 20_000,
    index_bytes: 48 * 1024 * 1024,
};

impl OtdLimits {
    pub fn check_name(&self, name: &str) -> Result<(), String> {
        if name.chars().count() > self.name_chars {
            return Err(format!("pen database refused: a pen name is longer than {} characters", self.name_chars));
        }
        Ok(())
    }

    pub fn check_profiles(&self, count: usize) -> Result<(), String> {
        if count > self.profiles {
            return Err(format!("pen database refused: more than {} pen profiles", self.profiles));
        }
        Ok(())
    }
}

/// Reads at most `limit` bytes and FAILS on a longer stream: a quiet end of file would pass a cut input for a whole one.
pub(crate) struct Limited<R> {
    inner: R,
    left: u64,
    limit: u64,
    what: &'static str,
}

impl<R: Read> Limited<R> {
    pub fn new(inner: R, limit: u64, what: &'static str) -> Self {
        Self { inner, left: limit, limit, what }
    }
}

impl<R: Read> Read for Limited<R> {
    fn read(&mut self, buffer: &mut [u8]) -> std::io::Result<usize> {
        if buffer.is_empty() {
            return Ok(0);
        }
        if self.left == 0 {
            // Exactly `limit` bytes are allowed: only one more byte proves the stream is longer.
            return match self.inner.read(&mut [0u8; 1])? {
                0 => Ok(0),
                _ => Err(std::io::Error::other(format!(
                    "pen database refused: {} is larger than {} bytes",
                    self.what, self.limit
                ))),
            };
        }
        let most = usize::try_from(self.left).map_or(buffer.len(), |left| left.min(buffer.len()));
        let read = self.inner.read(&mut buffer[..most])?;
        self.left -= read as u64;
        Ok(read)
    }
}

/// One pen's metadata distilled from an OpenTabletDriver configuration. We keep
/// only identity + capabilities — never OTD's report parsers or init reports,
/// because Pen Menu reads the device generically through the OS (coexistence
/// mode), not by taking it over the way OTD does.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "PascalCase")]
pub struct OtdPenProfile {
    pub vendor_id: i32,
    pub product_id: i32,
    pub name: String,
    pub button_count: i32,
    pub max_x: i32,
    pub max_y: i32,
    pub max_pressure: i32,
}

/// The compact, on-disk index built from an OTD sync: a flat list of
/// `OtdPenProfile` plus a version stamp. Loading it is cheap (tens of
/// KB) and lookup is O(1) by VID/PID, so startup never scans the 350+ source
/// JSONs — it reads this one file.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(rename_all = "PascalCase", default)]
pub struct OtdProfileIndex {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub source_version: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub updated: Option<DateTime<FixedOffset>>,
    pub profiles: Vec<OtdPenProfile>,

    #[serde(skip)]
    by_id: OnceLock<HashMap<(i32, i32), usize>>,
}

impl OtdProfileIndex {
    pub fn directory() -> PathBuf {
        app_paths::pens_directory()
    }

    pub fn index_file() -> PathBuf {
        Self::directory().join("otd-index.json")
    }

    pub fn find(&self, vendor_id: i32, product_id: i32) -> Option<&OtdPenProfile> {
        let lookup = self.by_id.get_or_init(|| self.build_lookup());
        lookup.get(&(vendor_id, product_id)).and_then(|&i| self.profiles.get(i))
    }

    fn build_lookup(&self) -> HashMap<(i32, i32), usize> {
        let mut map = HashMap::new();
        for (i, p) in self.profiles.iter().enumerate() {
            map.insert((p.vendor_id, p.product_id), i);
        }
        map
    }

    pub fn load() -> Self {
        let file = Self::index_file();
        if file.exists() {
            let loaded = std::fs::File::open(&file)
                .map_err(|e| e.to_string())
                .and_then(|opened| Self::read(opened, &LIMITS));
            match loaded {
                Ok(index) => return index,
                Err(err) => log::write_err("OTD", "Failed to load profile index; using empty", &err),
            }
        }
        Self::default()
    }

    /// The size is bounded while reading, before anything is parsed; what was parsed is then held to the sync's limits.
    fn read(source: impl Read, limits: &OtdLimits) -> Result<Self, String> {
        let mut text = String::new();
        Limited::new(source, limits.index_bytes, "the profile index")
            .read_to_string(&mut text)
            .map_err(|e| e.to_string())?;
        let index: Self = serde_json::from_str(&text).map_err(|e| e.to_string())?;
        limits.check_profiles(index.profiles.len())?;
        index.profiles.iter().try_for_each(|p| limits.check_name(&p.name))?;
        Ok(index)
    }

    pub fn save(&mut self) -> std::io::Result<()> {
        std::fs::create_dir_all(Self::directory())?;
        let file = Self::index_file();
        let mut temporary = file.clone().into_os_string();
        temporary.push(".tmp");
        let temporary = PathBuf::from(temporary);
        let json = serde_json::to_string(self).map_err(std::io::Error::other)?;
        std::fs::write(&temporary, json)?;
        std::fs::rename(&temporary, &file)?;
        self.by_id = OnceLock::new();
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn saved(names: &[&str]) -> String {
        let profile = |(i, name): (usize, &&str)| OtdPenProfile {
            vendor_id: 1,
            product_id: i as i32,
            name: name.to_string(),
            button_count: 2,
            max_x: 1,
            max_y: 1,
            max_pressure: 1,
        };
        let index = OtdProfileIndex {
            profiles: names.iter().enumerate().map(profile).collect(),
            ..OtdProfileIndex::default()
        };
        serde_json::to_string(&index).unwrap()
    }

    #[test]
    fn a_saved_index_within_the_limits_is_loaded() {
        let text = saved(&["abcd", "efgh"]);
        let limits = OtdLimits { name_chars: 4, profiles: 2, index_bytes: text.len() as u64, ..LIMITS };
        let index = OtdProfileIndex::read(text.as_bytes(), &limits).unwrap();
        assert_eq!(index.profiles.len(), 2);
    }

    #[test]
    fn a_saved_index_above_a_limit_is_not_loaded() {
        let text = saved(&["abcd", "efgh"]);
        for (limits, said) in [
            (OtdLimits { index_bytes: text.len() as u64 - 1, ..LIMITS }, "profile index is larger"),
            (OtdLimits { profiles: 1, ..LIMITS }, "pen profiles"),
            (OtdLimits { name_chars: 3, ..LIMITS }, "pen name"),
        ] {
            let err = OtdProfileIndex::read(text.as_bytes(), &limits).unwrap_err();
            assert!(err.contains(said), "{err}");
        }
    }
}
