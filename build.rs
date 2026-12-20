// Exposes the target triple and optional nightly commit SHA to the code, so
// `bird self-update` downloads the release archive for this platform and knows
// whether the running binary is a stable or nightly build.
fn main() {
    println!(
        "cargo:rustc-env=BIRD_TARGET={}",
        std::env::var("TARGET").expect("cargo sets TARGET")
    );
    println!("cargo:rerun-if-env-changed=BIRD_NIGHTLY_COMMIT");
    let pkg_version = std::env::var("CARGO_PKG_VERSION").expect("cargo sets CARGO_PKG_VERSION");
    let version = match std::env::var("BIRD_NIGHTLY_COMMIT") {
        Ok(raw) => {
            let sha = raw.trim();
            if sha.len() >= 7 && sha.bytes().all(|b| b.is_ascii_hexdigit()) {
                println!("cargo:rustc-env=BIRD_NIGHTLY_COMMIT={sha}");
                format!("nightly-{}", sha[..7].to_ascii_lowercase())
            } else {
                pkg_version
            }
        }
        Err(_) => pkg_version,
    };
    println!("cargo:rustc-env=BIRD_VERSION={version}");
    println!("cargo:rerun-if-changed=build.rs");
}
