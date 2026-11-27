//! Translation of `Pens/OtdProfileIndex.cs`.

use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::OnceLock;

use chrono::{DateTime, FixedOffset};
use serde::{Deserialize, Serialize};
use sky_feather_base::{app_paths, log};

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
            let loaded = std::fs::read_to_string(&file)
                .map_err(|e| e.to_string())
                .and_then(|text| serde_json::from_str::<OtdProfileIndex>(&text).map_err(|e| e.to_string()));
            match loaded {
                Ok(index) => return index,
                Err(err) => log::write_err("OTD", "Failed to load profile index; using empty", &err),
            }
        }
        Self::default()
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
