fn main() {
    println!("cargo:rerun-if-env-changed=EMULSION_BUILD");
    println!("cargo:rerun-if-changed=../.git/HEAD");
    if let Ok(head) = std::fs::read_to_string("../.git/HEAD")
        && let Some(name) = head.trim().strip_prefix("ref: refs/heads/")
    {
        println!("cargo:rerun-if-changed=../.git/refs/heads/{name}");
    }
    let id = std::env::var("EMULSION_BUILD")
        .ok()
        .or_else(|| {
            let git = std::process::Command::new("git")
                .args(["rev-parse", "--short", "HEAD"])
                .output()
                .ok()?;
            git.status
                .success()
                .then(|| String::from_utf8_lossy(&git.stdout).trim().to_string())
        })
        .unwrap_or_else(|| "local".to_string());
    println!("cargo:rustc-env=EMULSION_BUILD={id}");
}
