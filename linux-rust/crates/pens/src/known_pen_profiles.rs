//! Translation of `Pens/KnownPenProfiles.cs`.

use std::collections::HashMap;
use std::io::ErrorKind;
use std::path::Path;
use std::sync::LazyLock;

use sky_feather_base::{app_paths, json_file, log};

use crate::device_profile::DeviceProfileDto;
use crate::{PenCapabilities, PenProfileSource, PenReportLayout};

/// Our own hand-tuned pen profiles, taking priority over the OTD database.
/// Built-in JSON files are compiled into the program; user profiles load from disk.
///
/// Integrated AES/I2C pens (like the WACF2200) are not enumerated with a normal
/// VID/PID — their hardware id is a bare name — so profiles are matched by a
/// substring of the device path. That also lets one profile pin a device quirk:
/// the WACF2200's lower button rides the Invert bit, which generic discovery
/// would misread as "pen inverted".
pub struct KnownPenProfiles {
    profiles: HashMap<(i32, i32), PenCapabilities>,
    by_path_keyword: Vec<(String, PenCapabilities)>,
    layout_by_path_keyword: Vec<(String, PenReportLayout)>,
    default_layout: PenReportLayout,
    persons_own: Vec<String>,
    refused: Vec<ProfileRefusal>,
}

/// A profile file (or the person's folder itself) that was found and is not used, and why.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ProfileRefusal {
    pub file: String,
    pub reason: String,
}

static INSTANCE: LazyLock<KnownPenProfiles> = LazyLock::new(KnownPenProfiles::load);

impl KnownPenProfiles {
    /// Hand-tuned profiles keyed by VID/PID, for USB pens that expose them.
    pub fn profiles() -> &'static HashMap<(i32, i32), PenCapabilities> {
        &INSTANCE.profiles
    }

    /// Capabilities keyed by a substring of the device path (keywords compare
    /// case-insensitively; load order is preserved).
    pub fn by_path_keyword() -> &'static [(String, PenCapabilities)] {
        &INSTANCE.by_path_keyword
    }

    /// Input report layouts keyed by device-path keyword. Only devices
    /// with an entry here can have their buttons captured.
    pub fn layout_by_path_keyword() -> &'static [(String, PenReportLayout)] {
        &INSTANCE.layout_by_path_keyword
    }

    /// A layout to start the reader with before the active pen is
    /// resolved. Just needs to be non-null; the real one is set on connect.
    pub fn default_layout() -> &'static PenReportLayout {
        &INSTANCE.default_layout
    }

    /// The keywords whose profile in use is a file of the person's own folder, not a shipped one.
    pub fn persons_own() -> &'static [String] {
        &INSTANCE.persons_own
    }

    /// Every profile file, shipped or own, that was found and is not used, in the order met.
    pub fn refused() -> &'static [ProfileRefusal] {
        &INSTANCE.refused
    }

    fn load() -> Self {
        let (shipped, mut refused) = shipped_profiles();
        let (own, own_refused) = load_profiles_from(&app_paths::user_profiles_directory());
        refused.extend(own_refused);
        Self::from_profiles(shipped, own, refused)
    }

    // Shipped profiles first, then the person's. An own profile with the same
    // keyword overwrites the bundled one, and because it lives outside the
    // installation folder it also survives an update.
    fn from_profiles(
        shipped: Vec<DeviceProfileDto>,
        own: Vec<DeviceProfileDto>,
        refused: Vec<ProfileRefusal>,
    ) -> Self {
        let mut caps: Vec<(String, PenCapabilities)> = Vec::new();
        let mut layouts: Vec<(String, PenReportLayout)> = Vec::new();
        let mut owned: Vec<(String, bool)> = Vec::new();

        let shipped = shipped.into_iter().map(|profile| (profile, false));
        for (profile, is_own) in shipped.chain(own.into_iter().map(|profile| (profile, true))) {
            set_by_keyword(&mut caps, &profile.path_keyword, capabilities_of(&profile));
            set_by_keyword(&mut owned, &profile.path_keyword, is_own);

            let r = &profile.report;
            set_by_keyword(
                &mut layouts,
                &profile.path_keyword,
                PenReportLayout {
                    report_id: r.report_id,
                    status_byte_offset: r.status_byte_offset.max(0) as usize,
                    button0_mask: r.button0_mask,
                    button1_mask: r.button1_mask,
                    tip_mask: r.tip_mask,
                    eraser_mask: r.eraser_mask,
                    x_offset: r.x_offset.max(0) as usize,
                    y_offset: r.y_offset.max(0) as usize,
                    max_x: f64::from(profile.max_x),
                    max_y: f64::from(profile.max_y),
                    pressure_offset: usize::try_from(r.pressure_offset).ok(),
                    max_pressure: profile.max_pressure,
                    in_range_mask: r.in_range_mask,
                },
            );
        }

        let default_layout = layouts.first().map(|(_, layout)| *layout).unwrap_or(PenReportLayout {
            report_id: 0,
            status_byte_offset: 1,
            button0_mask: 0,
            button1_mask: 0,
            tip_mask: 0,
            eraser_mask: 0,
            x_offset: 2,
            y_offset: 4,
            max_x: 1.0,
            max_y: 1.0,
            pressure_offset: None,
            max_pressure: 0,
            in_range_mask: 0,
        });

        Self {
            profiles: HashMap::new(),
            by_path_keyword: caps,
            layout_by_path_keyword: layouts,
            default_layout,
            persons_own: owned.into_iter().filter(|(_, is_own)| *is_own).map(|(keyword, _)| keyword).collect(),
            refused,
        }
    }
}

/// The profiles of one folder alone, by the rules the program loads the person's folder with,
/// and the files of it that are refused (for the self test tool).
pub fn profiles_in(directory: &Path) -> (Vec<(String, PenCapabilities)>, Vec<ProfileRefusal>) {
    let (profiles, refused) = load_profiles_from(directory);
    let mut caps = Vec::new();
    for profile in &profiles {
        set_by_keyword(&mut caps, &profile.path_keyword, capabilities_of(profile));
    }
    (caps, refused)
}

fn capabilities_of(profile: &DeviceProfileDto) -> PenCapabilities {
    PenCapabilities::new(
        profile.name.clone(),
        profile.button_count,
        profile.max_x,
        profile.max_y,
        profile.max_pressure,
        PenProfileSource::Builtin,
    )
}

#[cfg(test)]
pub(crate) type ByKeyword<T> = Vec<(String, T)>;

/// What the program ships, without the person's folder: the layouts and capabilities.
#[cfg(test)]
pub(crate) fn shipped_only() -> (ByKeyword<PenReportLayout>, ByKeyword<PenCapabilities>) {
    let (shipped, refused) = shipped_profiles();
    let known = KnownPenProfiles::from_profiles(shipped, Vec::new(), refused);
    (known.layout_by_path_keyword, known.by_path_keyword)
}

/// Insert-or-replace by keyword, case-insensitively; a replaced entry keeps its position.
fn set_by_keyword<T>(list: &mut Vec<(String, T)>, keyword: &str, value: T) {
    let lowered = keyword.to_lowercase();
    match list.iter_mut().find(|(existing, _)| existing.to_lowercase() == lowered) {
        Some(slot) => slot.1 = value,
        None => list.push((keyword.to_string(), value)),
    }
}

fn shipped_profiles() -> (Vec<DeviceProfileDto>, Vec<ProfileRefusal>) {
    // Keep the file-name order used by the former directory loader.
    const BUILTIN: &[(&str, &str)] = &[
        ("elan2513.json", include_str!("../../../Profiles/elan2513.json")),
        ("elan9008.json", include_str!("../../../Profiles/elan9008.json")),
        ("elan9009.json", include_str!("../../../Profiles/elan9009.json")),
        ("wacf2200.json", include_str!("../../../Profiles/wacf2200.json")),
    ];
    let mut all = Vec::new();
    let mut refused = Vec::new();
    for (name, text) in BUILTIN {
        match parse_profile(text) {
            Ok(dto) => all.push(dto),
            Err(err) => {
                log::write_err("PROFILE", &format!("Failed to load profile {name}"), &err);
                refused.push(ProfileRefusal { file: (*name).to_string(), reason: err });
            }
        }
    }
    (all, refused)
}

fn parse_profile(text: &str) -> Result<DeviceProfileDto, String> {
    DeviceProfileDto::from_json(text).and_then(|dto| validate(&dto).map(|()| dto))
}

fn load_profiles_from(directory: &Path) -> (Vec<DeviceProfileDto>, Vec<ProfileRefusal>) {
    let mut result = Vec::new();
    let mut refused = Vec::new();
    let entries = match std::fs::read_dir(directory) {
        Ok(entries) => entries,
        // No folder (or no folder at that path) means no own profiles, which is not a fault.
        Err(err) if matches!(err.kind(), ErrorKind::NotFound | ErrorKind::NotADirectory) => {
            return (result, refused);
        }
        Err(err) => {
            let message = format!("Failed to list the profile folder {}", directory.display());
            log::write_err("PROFILE", &message, &err);
            refused.push(ProfileRefusal { file: directory.display().to_string(), reason: err.to_string() });
            return (result, refused);
        }
    };
    let mut files: Vec<_> = entries
        .flatten()
        .map(|entry| entry.path())
        .filter(|path| path.is_file() && path.extension().is_some_and(|ext| ext == "json"))
        .collect();
    files.sort();
    for file in files {
        let loaded = std::fs::read(&file).map_err(|e| e.to_string()).and_then(|bytes| {
            let text = std::str::from_utf8(json_file::text(&bytes)).map_err(|e| e.to_string())?;
            parse_profile(text)
        });
        match loaded {
            Ok(dto) => result.push(dto),
            Err(err) => {
                log::write_err("PROFILE", &format!("Failed to load profile {}", file.display()), &err);
                refused.push(ProfileRefusal { file: file.display().to_string(), reason: err });
            }
        }
    }
    (result, refused)
}

/// A profile's numbers become report indexes, bit masks and divisors, and its keyword
/// selects which devices are opened — so a profile that cannot be right is refused
/// here, with the reason in the log, and never reaches the reader.
fn validate(profile: &DeviceProfileDto) -> Result<(), String> {
    /// No HID report is longer than this many bytes on hidraw.
    const MAX_OFFSET: i32 = 4096;
    if profile.path_keyword.trim().len() < 3 {
        return Err("pathKeyword must be at least 3 characters (an empty one would match every device)".into());
    }
    if profile.max_x <= 0 || profile.max_y <= 0 || profile.max_pressure < 0 {
        return Err("maxX and maxY must be positive, maxPressure not negative".into());
    }
    let report = &profile.report;
    for (name, offset) in [
        ("statusByteOffset", report.status_byte_offset),
        ("xOffset", report.x_offset),
        ("yOffset", report.y_offset),
    ] {
        // Byte 0 is the report id, so data starts at 1.
        if !(1..MAX_OFFSET).contains(&offset) {
            return Err(format!("{name} {offset} is outside 1..{MAX_OFFSET}"));
        }
    }
    if report.tip_mask == 0 {
        return Err("tipMask is 0: the menu must know when the pen touches the screen".into());
    }
    if !(-1..MAX_OFFSET).contains(&report.pressure_offset) || report.pressure_offset == 0 {
        return Err(format!("pressureOffset {} is neither -1 nor inside 1..{MAX_OFFSET}", report.pressure_offset));
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A user profile replaces the shipped one of the same pen: one without the tip bit would
    /// open the menu while the pen touches the screen, one without a field would silence the pen.
    #[test]
    fn a_profile_that_cannot_be_right_is_refused() {
        let good = include_str!("../../../Profiles/elan9008.json");
        assert!(parse_profile(good).is_ok());
        for (from, to) in [
            ("\"tipMask\": 2", "\"tipMask\": 0"),
            ("\"tipMask\"", "\"tipMsk\""),
            ("\"reportId\"", "\"reportld\""),
            ("\"button1Mask\"", "\"button1\""),
            ("\"xOffset\": 2", "\"xOffset\": 0"),
        ] {
            let bad = good.replacen(from, to, 1);
            assert_ne!(bad, good, "{from} is not in the profile");
            assert!(parse_profile(&bad).is_err(), "accepted with {to}");
        }
    }

    #[test]
    fn a_folder_reports_the_profiles_in_use_and_the_files_it_refuses() {
        let good = include_str!("../../../Profiles/elan9008.json");
        let lower = include_str!("../../../Profiles/elan9009.json")
            .replacen("\"pathKeyword\"", "\"PATHKEYWORD\"", 1)
            .replacen("\"tipMask\"", "\"TIPMASK\"", 1);
        let dir = std::env::temp_dir().join(format!("sf-profile-folder-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(dir.join("a.json"), good).unwrap();
        std::fs::write(dir.join("b.json"), lower).unwrap();
        // The same keyword in another letter case: replaces a.json and keeps its place.
        let replacing = good.replace("ELAN9008", "elan9008").replacen("main screen eDP-1", "replaced", 1);
        std::fs::write(dir.join("c.json"), replacing).unwrap();
        std::fs::write(dir.join("d.json"), good.replacen("\"tipMask\": 2", "\"tipMask\": 0", 1)).unwrap();
        std::fs::write(dir.join("e.json"), "not JSON").unwrap();
        let (caps, refused) = profiles_in(&dir);
        let missing = profiles_in(&dir.join("absent"));
        let _ = std::fs::remove_dir_all(dir);

        let keywords: Vec<&str> = caps.iter().map(|(keyword, _)| keyword.as_str()).collect();
        assert_eq!(keywords, ["ELAN9008", "ELAN9009"]);
        assert!(caps[0].1.name.contains("replaced"), "{}", caps[0].1.name);
        assert_eq!(refused.len(), 2);
        assert!(refused[0].file.ends_with("d.json") && refused[0].reason.contains("tipMask"), "{:?}", refused[0]);
        assert!(refused[1].file.ends_with("e.json") && !refused[1].reason.is_empty(), "{:?}", refused[1]);
        assert!(missing.0.is_empty() && missing.1.is_empty());
    }

    #[test]
    fn only_a_profile_from_the_persons_folder_counts_as_their_own() {
        let (shipped, refused) = shipped_profiles();
        let text = include_str!("../../../Profiles/elan9009.json").replace("ELAN9009", "elan9009");
        let own = vec![parse_profile(&text).unwrap()];
        let known = KnownPenProfiles::from_profiles(shipped, own, refused);
        assert_eq!(known.persons_own.len(), 1);
        assert!(known.persons_own[0].eq_ignore_ascii_case("ELAN9009"));
        assert!(known.by_path_keyword.iter().any(|(keyword, _)| keyword == "ELAN9008"));
    }
}

#[cfg(test)]
mod profile_random {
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

    const BASES: [&str; 4] = [
        include_str!("../../../Profiles/elan2513.json"),
        include_str!("../../../Profiles/elan9008.json"),
        include_str!("../../../Profiles/elan9009.json"),
        include_str!("../../../Profiles/wacf2200.json"),
    ];
    const ATOMS: &[&str] = &[
        "0", "-1", "1", "255", "256", "4095", "4096", "65535", "2147483647", "2147483648", "4294967295",
        "9007199254740993", "1e308", "1e999", "-0.0", "2.5", "\"7\"", "null", "[[[[]]]]", "{}", "true", "\"\"",
        "\"é\"", ",", "}", "{", "\"TIPMASK\": 0,", "\u{feff}",
    ];

    fn mutate(rng: &mut Rng) -> String {
        if rng.below(8) == 0 {
            let n = rng.below(4097);
            let bytes: Vec<u8> = (0..n).map(|_| rng.next() as u8).collect();
            return String::from_utf8_lossy(&bytes).into_owned();
        }
        let mut t: Vec<char> = BASES[rng.below(4)].chars().collect();
        for _ in 0..1 + rng.below(4) {
            let at = rng.below(t.len() + 1);
            let end = (at + rng.below(30)).min(t.len());
            match rng.below(6) {
                0 => t.truncate(at),
                1 => {
                    let span = t[at..end].to_vec();
                    t.splice(at..at, span);
                }
                2 => {
                    t.drain(at..end);
                }
                3 => {
                    let atom = ATOMS[rng.below(ATOMS.len())];
                    t.splice(at..at, atom.chars());
                }
                _ => {
                    // Replace one number by an atom.
                    if let Some(first) = (at..t.len()).find(|&i| t[i].is_ascii_digit() && i > 0 && t[i - 1] == ' ') {
                        let last = (first..t.len()).find(|&i| !t[i].is_ascii_digit()).unwrap_or(t.len());
                        t.splice(first..last, ATOMS[rng.below(ATOMS.len())].chars());
                    }
                }
            }
        }
        t.into_iter().collect()
    }

    #[test]
    fn mutated_profiles_never_panic_and_accepted_ones_follow_the_rules() {
        let mut rng = Rng(0x5EED_0002);
        let mut accepted = 0;
        for case in 0..20_000 {
            let text = mutate(&mut rng);
            let Ok(dto) = parse_profile(&text) else { continue };
            accepted += 1;
            let r = &dto.report;
            let ok = |o: i32| (1..4096).contains(&o);
            assert!(
                r.tip_mask != 0
                    && ok(r.status_byte_offset)
                    && ok(r.x_offset)
                    && ok(r.y_offset)
                    && (r.pressure_offset == -1 || ok(r.pressure_offset))
                    && dto.max_x > 0
                    && dto.max_y > 0
                    && dto.max_pressure >= 0
                    && dto.path_keyword.trim().len() >= 3,
                "seed 5EED0002 case {case}: {text}"
            );
        }
        println!("accepted {accepted}");
    }

    /// Windows' File.ReadAllText, which the original used, drops a byte order mark.
    #[test]
    fn a_user_profile_with_a_byte_order_mark_is_read() {
        let dir = std::env::temp_dir().join(format!("sf-profile-mark-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(dir.join("pen.json"), format!("\u{feff}{}", BASES[1])).unwrap();
        let (loaded, _) = load_profiles_from(&dir);
        let _ = std::fs::remove_dir_all(dir);
        assert_eq!(loaded.len(), 1);
    }
}
