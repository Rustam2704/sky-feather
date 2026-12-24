//! Translation of `Pens/OtdSyncService.cs`.

use std::collections::HashSet;
use std::io::Read;
use std::time::Duration;

use flate2::read::GzDecoder;
use serde_json::Value;
use sky_feather_base::localization::t;
use sky_feather_base::{json_file, log};

use crate::otd_profile_index::{Limited, OtdLimits, OtdPenProfile, OtdProfileIndex, LIMITS};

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
        // entry at a time. (The original buffered the whole archive because its tar reader
        // wanted a seekable stream.) What a wrong or hostile response can make the process
        // hold is bounded by the download limit, by the limit on the UNPACKED stream that
        // `tar` reads through (it takes long names and PAX entries into memory whole) and
        // by the limits on what is kept from it (`LIMITS`).
        let response = agent.get(TARBALL_URL).call().map_err(|e| e.to_string())?;
        let network = response.into_body().into_with_config().limit(MAX_DOWNLOAD_BYTES).reader();

        progress(t("SyncParsing"));
        let mut index = OtdProfileIndex::default();
        index.updated = Some(chrono::Local::now().fixed_offset());
        index.source_version = Some("master".to_string());
        index.profiles = read_archive(GzDecoder::new(network), &LIMITS, progress)?;
        index.save().map_err(|e| e.to_string())?;
        progress(t("SyncComplete").replace("{0}", &index.profiles.len().to_string()));
        log::write("OTD", &format!("Sync complete: {} profiles", index.profiles.len()));
        Ok(index)
    }
}

/// The profiles of the unpacked repository archive, sorted by name. An error means "no update".
fn read_archive(unpacked: impl Read, limits: &OtdLimits, progress: &dyn Fn(String)) -> Result<Vec<OtdPenProfile>, String> {
    let mut archive = tar::Archive::new(Limited::new(unpacked, limits.unpacked_bytes, "the unpacked archive"));
    let mut profiles = Vec::new();
    let mut seen: HashSet<(i32, i32)> = HashSet::new();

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
        let json = String::from_utf8_lossy(json_file::text(&data));
        let before = profiles.len();
        add_config(&json, limits, &mut seen, &mut profiles)?;
        for count in before + 1..=profiles.len() {
            if count.is_multiple_of(25) {
                progress(t("SyncProcessed").replace("{0}", &count.to_string()));
            }
        }
    }

    // An archive without a single tablet configuration is not an update (the
    // repository layout changed, or the response was not the repository): the index
    // on disk stays as it is.
    if profiles.is_empty() {
        return Err("no tablet configurations found in the downloaded archive".to_string());
    }
    profiles.sort_by(|a, b| a.name.cmp(&b.name));
    Ok(profiles)
}

// One OTD config can list several DigitizerIdentifiers (several VID/PID); we
// emit one profile per identifier so lookup by either pair works. A broken or
// foreign file adds nothing; a file above a limit refuses the whole update.
fn add_config(
    json: &str,
    limits: &OtdLimits,
    seen: &mut HashSet<(i32, i32)>,
    profiles: &mut Vec<OtdPenProfile>,
) -> Result<(), String> {
    let Ok(root) = serde_json::from_str::<Value>(json) else {
        return Ok(());
    };
    let name = root.get("Name").and_then(Value::as_str).unwrap_or("");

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
        return Ok(());
    };
    limits.check_name(name)?;
    if ids.len() > limits.ids_per_file {
        return Err(format!("pen database refused: a file lists more than {} identifiers", limits.ids_per_file));
    }

    for id in ids {
        let vid = read_int(id, "VendorID");
        let pid = read_int(id, "ProductID");
        // Repeats are dropped before the name is copied for them.
        if (vid == 0 && pid == 0) || !seen.insert((vid, pid)) {
            continue;
        }
        limits.check_profiles(profiles.len() + 1)?;
        profiles.push(OtdPenProfile {
            vendor_id: vid,
            product_id: pid,
            name: name.to_string(),
            button_count,
            max_x,
            max_y,
            max_pressure,
        });
    }
    Ok(())
}

fn read_int(element: &Value, property: &str) -> i32 {
    element
        .get(property)
        .and_then(Value::as_i64)
        .and_then(|v| i32::try_from(v).ok())
        .unwrap_or(0)
}

#[cfg(test)]
mod tests {
    use super::*;

    const PATH: &str = "OpenTabletDriver-master/OpenTabletDriver.Configurations/Configurations/V";

    /// Small numbers, so that the inputs stay tiny.
    const SMALL: OtdLimits =
        OtdLimits { unpacked_bytes: 64 * 1024, name_chars: 8, ids_per_file: 3, profiles: 4, index_bytes: 4096 };

    fn config(name: &str, products: &[i32]) -> String {
        let ids: Vec<String> = products.iter().map(|p| format!(r#"{{"VendorID":1,"ProductID":{p}}}"#)).collect();
        format!(r#"{{"Name":"{name}","DigitizerIdentifiers":[{}]}}"#, ids.join(","))
    }

    fn add(builder: &mut tar::Builder<Vec<u8>>, kind: tar::EntryType, path: &str, data: &[u8]) {
        let mut header = tar::Header::new_ustar();
        if path.len() > 100 {
            header = tar::Header::new_gnu(); // only GNU headers get a long-name entry
        }
        header.set_entry_type(kind);
        header.set_size(data.len() as u64);
        header.set_mode(0o644);
        builder.append_data(&mut header, path, data).unwrap();
    }

    fn archive(configs: &[String]) -> Vec<u8> {
        let mut builder = tar::Builder::new(Vec::new());
        for (i, json) in configs.iter().enumerate() {
            add(&mut builder, tar::EntryType::Regular, &format!("{PATH}/{i}.json"), json.as_bytes());
        }
        builder.into_inner().unwrap()
    }

    fn read(bytes: &[u8], limits: &OtdLimits) -> Result<Vec<OtdPenProfile>, String> {
        read_archive(bytes, limits, &|_| {})
    }

    fn refusal(bytes: &[u8], limits: &OtdLimits) -> String {
        read(bytes, limits).expect_err("the update must be refused")
    }

    #[test]
    fn a_legal_archive_gives_its_profiles_sorted_by_name() {
        let bytes = archive(&[config("b", &[1, 2, 3]), "not json".to_string(), config("a", &[4])]);
        let profiles = read(&bytes, &SMALL).unwrap();
        let got: Vec<(&str, i32)> = profiles.iter().map(|p| (p.name.as_str(), p.product_id)).collect();
        assert_eq!(got, [("a", 4), ("b", 1), ("b", 2), ("b", 3)]);
    }

    #[test]
    fn a_configuration_with_a_byte_order_mark_is_read() {
        let bytes = archive(&[format!("\u{feff}{}", config("a", &[1]))]);
        assert_eq!(read(&bytes, &SMALL).unwrap().len(), 1);
    }

    #[test]
    fn an_unpacked_stream_above_the_limit_refuses_the_update_instead_of_being_cut() {
        let bytes = archive(&[config("a", &[1]), config("b", &[2])]);
        // Two entries of a header and a data block each, then the block of zeros that ends the reading.
        let whole = OtdLimits { unpacked_bytes: 5 * 512, ..SMALL };
        assert_eq!(read(&bytes, &whole).unwrap().len(), 2);
        // The limit falls between the two entries: a quiet end of file there would keep one profile.
        let err = refusal(&bytes, &OtdLimits { unpacked_bytes: 2 * 512, ..SMALL });
        assert!(err.contains("unpacked archive is larger"), "{err}");
    }

    #[test]
    fn a_long_name_or_pax_entry_above_the_limit_refuses_the_update() {
        let limits = OtdLimits { unpacked_bytes: 8 * 1024, ..SMALL };

        let mut long_name = tar::Builder::new(Vec::new());
        let path = format!("{PATH}/{}.json", "n".repeat(16 * 1024));
        add(&mut long_name, tar::EntryType::Regular, &path, config("a", &[1]).as_bytes());

        let mut pax = tar::Builder::new(Vec::new());
        add(&mut pax, tar::EntryType::XHeader, "pax", &[b'x'; 16 * 1024]);
        add(&mut pax, tar::EntryType::Regular, &format!("{PATH}/a.json"), config("a", &[1]).as_bytes());

        for builder in [long_name, pax] {
            let err = refusal(&builder.into_inner().unwrap(), &limits);
            assert!(err.contains("unpacked archive is larger"), "{err}");
        }
    }

    #[test]
    fn one_value_above_a_limit_refuses_the_whole_update() {
        let good = config("good", &[9]);
        for (bad, said) in [
            (config("ninechars", &[1]), "pen name"),
            (config("a", &[1, 1, 1, 1]), "identifiers"),
        ] {
            let err = refusal(&archive(&[good.clone(), bad]), &SMALL);
            assert!(err.contains(said), "{err}");
        }
        let err = refusal(&archive(&[config("a", &[1, 2, 3]), config("b", &[4, 5])]), &SMALL);
        assert!(err.contains("pen profiles"), "{err}");
    }

    #[test]
    fn repeats_of_an_identifier_are_one_profile_and_do_not_count_against_the_total() {
        let limits = OtdLimits { profiles: 1, ..SMALL };
        let bytes = archive(&[config("first", &[1, 1, 1]), config("second", &[1])]);
        let profiles = read(&bytes, &limits).unwrap();
        assert_eq!(profiles.len(), 1);
        assert_eq!(profiles[0].name, "first");
    }
}

#[cfg(test)]
mod otd_random {
    use super::*;

    struct Rng(u64);
    impl Rng {
        fn next(&mut self) -> u64 {
            self.0 ^= self.0 >> 12;
            self.0 ^= self.0 << 25;
            self.0 ^= self.0 >> 27;
            self.0.wrapping_mul(0x2545_F491_4F6C_DD1D)
        }
        fn below(&mut self, n: usize) -> usize {
            (self.next() % n.max(1) as u64) as usize
        }
    }

    const BASE: &str = r#"{"Name":"Wacom X","Specifications":{"Digitizer":{"Width":152,"Height":95,"MaxX":15200,"MaxY":9500},
        "Pen":{"MaxPressure":8191,"ButtonCount":2}},"DigitizerIdentifiers":[{"VendorID":1386,"ProductID":890},{"VendorID":1386,"ProductID":891}]}"#;
    const ATOMS: &[&str] = &[
        "0", "-1", "65535", "2147483647", "4294967295", "9007199254740993", "1e308", "-0.0", "2.5", "\"7\"", "null",
        "[[[[]]]]", "{}", ",", "[", "]", "}", "{",
    ];

    /// The profiles one configuration file adds.
    fn parse_config(json: &str) -> Vec<OtdPenProfile> {
        let mut profiles = Vec::new();
        // A file above a limit is refused; what it added before that is checked all the same.
        let _ = add_config(json, &LIMITS, &mut HashSet::new(), &mut profiles);
        profiles
    }

    #[test]
    fn mutated_configurations_never_panic() {
        let start = std::time::Instant::now();
        let mut rng = Rng(0x5EED_0003);
        for _ in 0..20_000 {
            let mut t: Vec<char> = BASE.chars().collect();
            for _ in 0..1 + rng.below(4) {
                let at = rng.below(t.len() + 1);
                let end = (at + rng.below(30)).min(t.len());
                match rng.below(4) {
                    0 => t.truncate(at),
                    1 => {
                        let span = t[at..end].to_vec();
                        t.splice(at..at, span);
                    }
                    2 => {
                        t.drain(at..end);
                    }
                    _ => {
                        t.splice(at..end, ATOMS[rng.below(ATOMS.len())].chars());
                    }
                }
            }
            let text: String = t.into_iter().collect();
            let profiles = parse_config(&text);
            assert!(profiles.len() <= text.len());
        }
        let deep = "[".repeat(1_000_000);
        assert!(parse_config(&deep).is_empty());
        assert!(start.elapsed().as_secs() < 30);
    }

    /// The saved index (`serde_json::to_string`, as `save` writes it) reads back the same.
    #[test]
    fn a_saved_index_reads_back_the_same() {
        const CHARS: &[char] = &['a', '"', '\\', '\n', '\r', '\0', '\u{1}', 'é', '☃', '\u{2028}', '😀', ' ', '/', '\u{7f}'];
        let mut rng = Rng(0x5EED_0004);
        for case in 0..3_000 {
            let mut index = OtdProfileIndex::default();
            if rng.below(2) == 0 {
                index.updated = Some(chrono::Local::now().fixed_offset());
                index.source_version = Some("master".into());
            }
            for _ in 0..rng.below(5) {
                index.profiles.push(OtdPenProfile {
                    vendor_id: rng.next() as i32,
                    product_id: rng.next() as i32,
                    name: (0..rng.below(8)).map(|_| CHARS[rng.below(CHARS.len())]).collect(),
                    button_count: rng.next() as i32,
                    max_x: rng.next() as i32,
                    max_y: rng.next() as i32,
                    max_pressure: rng.next() as i32,
                });
            }
            let json = serde_json::to_string(&index).unwrap();
            let back: OtdProfileIndex = serde_json::from_str(&json).unwrap_or_else(|e| panic!("case {case}: {e} {json}"));
            assert_eq!(serde_json::to_string(&back).unwrap(), json, "seed 5EED0004 case {case}");
            assert_eq!(back.updated, index.updated, "case {case}");
        }
    }
}
