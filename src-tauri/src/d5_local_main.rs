#[cfg(windows)]
fn main() {
    webridge_lib::d5_local_acceptance::run();
}

#[cfg(not(windows))]
fn main() {
    eprintln!("Windows-only local acceptance");
    std::process::exit(2);
}
