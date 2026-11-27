fn main() {
    if let Err(err) = slint_build::compile("ui/app.slint") {
        eprintln!("{err}");
        std::process::exit(1);
    }
}
