//! Translation of `SkyFeather.SelfTest/Program.cs`.
//!
//! Standalone sanity checks for the parts of Sky Feather that need no hardware:
//! the configuration defaults and the pen profiles, read by the program's own loader, so the
//! verdict on a profile file is the program's. A file the program does not use fails the test.
//! Usage: `self_test [profiles-directory]`. Exit code 0 = all checks passed.

use std::collections::HashSet;
use std::path::PathBuf;
use std::process::ExitCode;

use sky_feather_base::config::{ActionKind, Config};
use sky_feather_pens::known_pen_profiles::{profiles_in, KnownPenProfiles, ProfileRefusal};
use sky_feather_pens::PenCapabilities;

struct Checks {
    failures: u32,
}

impl Checks {
    fn check(&mut self, name: &str, ok: bool, detail: Option<String>) {
        if ok {
            println!("PASS  {name}");
        } else {
            match detail {
                Some(detail) => println!("FAIL  {name} — {detail}"),
                None => println!("FAIL  {name}"),
            }
            self.failures += 1;
        }
    }
}

fn main() -> ExitCode {
    let mut c = Checks { failures: 0 };

    // --- configuration defaults -------------------------------------------------

    let config = Config::default();
    c.check("radial menu has 8 sectors", config.radial.len() == 8, Some(format!("got {}", config.radial.len())));
    let positions: HashSet<&str> = config.radial.iter().map(|sector| sector.position.as_str()).collect();
    c.check("radial sector positions are unique", positions.len() == config.radial.len(), None);
    c.check("upper side button opens the radial menu", config.upper_button.kind == ActionKind::RadialMenu, None);
    c.check("radial centre is a right click", config.radial_center.kind == ActionKind::RightClick, None);

    // --- pen profiles read from disk --------------------------------------------

    // With a directory: the profiles of that folder alone. Without: the profiles the
    // application uses — the built-in ones and the user's overrides. Every file must be used.
    let (profiles, refused, none_loaded): (Vec<(String, PenCapabilities)>, Vec<ProfileRefusal>, String) =
        match std::env::args().nth(1) {
            Some(directory) => {
                let directory = PathBuf::from(directory);
                let (loaded, refused) = profiles_in(&directory);
                (loaded, refused, format!("no usable profile *.json in {}", directory.display()))
            }
            None => (
                KnownPenProfiles::by_path_keyword().to_vec(),
                KnownPenProfiles::refused().to_vec(),
                "no built-in or user profiles".to_string(),
            ),
        };
    for refusal in &refused {
        c.check(&format!("profile {} is used", refusal.file), false, Some(refusal.reason.clone()));
    }
    if refused.is_empty() {
        c.check("every profile file is used", true, None);
    }
    c.check("at least one pen profile loaded", !profiles.is_empty(), Some(none_loaded));

    for (keyword, capabilities) in &profiles {
        c.check(
            &format!("[{keyword}] declares at least one side button"),
            capabilities.button_count >= 1,
            Some(format!("got {}", capabilities.button_count)),
        );
    }

    // The profile loading above logs.
    sky_feather_base::log::flush();

    if c.failures == 0 {
        println!("SELF_TEST_OK");
        ExitCode::SUCCESS
    } else {
        println!("SELF_TEST_FAILED ({})", c.failures);
        ExitCode::FAILURE
    }
}
