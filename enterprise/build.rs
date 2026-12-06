//! Bakes the release date of this build into the binary as `VOLTRUS_RELEASED_AT`
//! (Unix seconds). The perpetual fallback licence keeps the add-on on builds released
//! on or before a key's `fallback_until` (src/licensing/verification.rs).
//!
//! Source, in order: `VOLTRUS_RELEASED_AT` from the environment, `SOURCE_DATE_EPOCH`
//! (reproducible builds), the commit time of HEAD (for a tagged release, the release
//! commit), else the time of the build, which can only make a build newer than it is.
use std::process::Command;

fn git(args: &[&str]) -> Option<String> {
    let out = Command::new("git").args(args).output().ok()?;
    out.status
        .success()
        .then(|| String::from_utf8_lossy(&out.stdout).trim().to_string())
        .filter(|s| !s.is_empty())
}

fn main() {
    println!("cargo:rerun-if-env-changed=VOLTRUS_RELEASED_AT");
    println!("cargo:rerun-if-env-changed=SOURCE_DATE_EPOCH");
    if let Some(dir) = git(&["rev-parse", "--absolute-git-dir"]) {
        // Moves on every commit and checkout.
        println!("cargo:rerun-if-changed={dir}/HEAD");
        println!("cargo:rerun-if-changed={dir}/logs/HEAD");
    }
    let released = ["VOLTRUS_RELEASED_AT", "SOURCE_DATE_EPOCH"]
        .iter()
        .find_map(|name| std::env::var(name).ok())
        .or_else(|| git(&["log", "-1", "--format=%ct", "HEAD"]))
        .and_then(|s| s.trim().parse::<i64>().ok())
        .unwrap_or_else(|| {
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map(|d| d.as_secs() as i64)
                .unwrap_or(i64::MAX)
        });
    println!("cargo:rustc-env=VOLTRUS_RELEASED_AT={released}");
}
