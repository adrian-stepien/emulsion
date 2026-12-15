use std::{env, fs, process::Command};

fn git(args: &[&str]) -> Option<String> {
    let output = Command::new("git").args(args).output().ok()?;
    output
        .status
        .success()
        .then(|| String::from_utf8_lossy(&output.stdout).trim().to_owned())
}

fn version() -> String {
    // Several tags can point at one commit. Prefer the tag that started the run.
    let tag = env::var("GITHUB_REF")
        .ok()
        .and_then(|r| r.strip_prefix("refs/tags/").map(str::to_owned))
        .or_else(|| {
            git(&[
                "describe",
                "--tags",
                "--abbrev=0",
                "--match",
                "v[0-9]*.[0-9]*",
            ])
        });
    let Some(tag) = tag else {
        let package = env!("CARGO_PKG_VERSION");
        return package.strip_suffix(".0").unwrap_or(package).to_owned();
    };
    let version = tag.strip_prefix('v').expect("expected a v-prefixed tag");
    let (number, suffix) = version.split_once('-').unwrap_or((version, ""));
    let parts = number.split('.').collect::<Vec<_>>();
    assert!(
        (2..=3).contains(&parts.len())
            && parts
                .iter()
                .all(|s| !s.is_empty() && s.bytes().all(|c| c.is_ascii_digit()))
            && !version.ends_with('-')
            && suffix
                .bytes()
                .all(|c| c.is_ascii_alphanumeric() || matches!(c, b'.' | b'-')),
        "invalid Emulsion version tag: {tag}"
    );
    version.to_owned()
}

fn main() {
    println!("cargo:rerun-if-env-changed=EMULSION_BUILD");
    println!("cargo:rerun-if-env-changed=GITHUB_REF");
    println!("cargo:rerun-if-changed=../.git/HEAD");
    println!("cargo:rerun-if-changed=../.git/refs/tags");
    if fs::metadata("../.git/packed-refs").is_ok() {
        println!("cargo:rerun-if-changed=../.git/packed-refs");
    }
    if let Ok(head) = fs::read_to_string("../.git/HEAD")
        && let Some(name) = head.trim().strip_prefix("ref: refs/heads/")
    {
        println!("cargo:rerun-if-changed=../.git/refs/heads/{name}");
    }
    let id = env::var("EMULSION_BUILD")
        .ok()
        .or_else(|| git(&["rev-parse", "--short", "HEAD"]))
        .unwrap_or_else(|| "local".to_string());
    println!("cargo:rustc-env=EMULSION_BUILD={id}");
    println!("cargo:rustc-env=EMULSION_VERSION={}", version());
}
