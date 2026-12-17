fn main() {
    println!("cargo:rerun-if-changed=../assets/icons/webridge.ico");
    println!("cargo:rerun-if-changed=../assets/icons/webridge-tray.ico");
    // OUT_DIR is <actual target>/<profile>/build/<package-hash>/out,
    // including --target-dir and explicit target triples.
    let out = std::path::PathBuf::from(std::env::var_os("OUT_DIR").expect("Cargo OUT_DIR"));
    let profile = out.ancestors().nth(3).expect("Cargo profile directory");
    println!(
        "cargo:rustc-env=WEBRIDGE_BUILD_PROFILE_DIR={}",
        profile.display()
    );
    tauri_build::build();
}
