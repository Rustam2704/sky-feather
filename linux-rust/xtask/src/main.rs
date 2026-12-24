//! Sky Feather's release tool: `cargo run --release -p xtask -- install [--prefix <dir>]` builds the app,
//! stages a package, and has `sky-feather` seal and install it beside earlier versions.
//! `dist`, `keygen`, `manifest`, and `publish` make and publish releases; run `cargo run -p xtask -- --help`.
//! The tree root is `linux-rust/`, a subfolder of the git repository. One GitHub release per version
//! also holds the Windows (Velopack) files. The shared `rustam-release` does the release work.

use std::path::Path;
use std::process::ExitCode;

use rustam_release::{Addresses, Product, Tree};

const SKY_FEATHER: Product<'static> = Product {
    name: "sky-feather",
    binaries: &["sky-feather"],
    packages: &["sky-feather"],
    ctl: "sky-feather",
    window: "sky-feather",
    desktop: true,
    icon_sizes: &[16, 22, 24, 32, 48, 64, 128, 256, 512],
    files: &[],
    sources: &["app", "crates", "xtask", "Cargo.toml", "Cargo.lock", ".cargo", "dist", "keys.txt", "Profiles", "udev"],
    keys_file: "keys.txt",
    addresses: Addresses::Download,
};

const REPOSITORY: &str = "https://github.com/Rustam2704/sky-feather";

fn main() -> ExitCode {
    let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("..");
    let tree = Tree { root: &root, repository: &|| Ok(REPOSITORY.to_string()) };
    let args: Vec<String> = std::env::args().skip(1).collect();
    rustam_release::run(&SKY_FEATHER, &tree, &args)
}
