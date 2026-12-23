fn main() {
    // Debug info lets the UI tests find elements; a release build does not carry it.
    let debug = std::env::var("PROFILE").is_ok_and(|profile| profile == "debug");
    let config = slint_build::CompilerConfiguration::new().with_debug_info(debug);
    if let Err(err) = slint_build::compile_with_config("ui/app.slint", config) {
        eprintln!("{err}");
        std::process::exit(1);
    }
}
