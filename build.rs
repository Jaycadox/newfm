use std::{env, process::Command};

fn main() {
    println!("cargo:rustc-check-cfg=cfg(newfm_type2)");
    println!("cargo:rerun-if-changed=build.rs");
    println!("cargo:rerun-if-env-changed=NEWFM_BUILD_REVISION");
    println!("cargo:rerun-if-env-changed=NEWFM_BUILD_HISTORY");
    println!("cargo:rerun-if-env-changed=GITHUB_SHA");
    let revision = env::var("NEWFM_BUILD_REVISION")
        .ok()
        .or_else(|| env::var("GITHUB_SHA").ok())
        .or_else(|| {
            if !std::path::Path::new(".git").exists() {
                return None;
            }
            // Keep a local cargo build current when only the branch tip changes.
            for name in ["HEAD", "packed-refs"] {
                if let Some(path) = git(&["rev-parse", "--git-path", name])
                    .filter(|p| std::path::Path::new(p).is_file())
                {
                    println!("cargo:rerun-if-changed={path}");
                }
            }
            if let Some(head) = git(&["symbolic-ref", "-q", "HEAD"])
                && let Some(path) = git(&["rev-parse", "--git-path", &head])
            {
                println!("cargo:rerun-if-changed={path}");
            }
            git(&["rev-parse", "HEAD"])
        })
        .filter(|s| s.len() == 40 && s.bytes().all(|c| c.is_ascii_hexdigit()))
        .unwrap_or_default();
    println!("cargo:rustc-env=NEWFM_REVISION={revision}");
    println!(
        "cargo:rustc-env=NEWFM_PRIOR_BUILDS={}",
        prior_builds(&revision)
    );
    println!("cargo:rerun-if-env-changed=NEWFM_PACK_RELOCS");
    // Only the host loader is known here. Cross builds and older loaders
    // keep ordinary RELA records. The native Rust x86-64 linker supports RELR.
    if env::var("TARGET").as_deref() != Ok("x86_64-unknown-linux-gnu")
        || env::var_os("HOST") != env::var_os("TARGET")
        || env::var("NEWFM_PACK_RELOCS").as_deref() == Ok("0")
    {
        return;
    }
    if glibc_version().is_some_and(|v| v >= (2, 36)) {
        println!("cargo:rustc-link-arg-bin=newfm=-Wl,-z,pack-relative-relocs");
        println!("cargo:rustc-link-arg-cdylib=-Wl,-z,pack-relative-relocs");
    }
}

// A local build can be ahead of the published binary while CI runs.
// Recognize recent predecessors without querying the comparison API.
fn prior_builds(revision: &str) -> String {
    if revision.is_empty() || env::var_os("GITHUB_SHA").is_some() {
        return String::new();
    }
    let history = env::var("NEWFM_BUILD_HISTORY")
        .ok()
        .or_else(|| {
            if std::path::Path::new(".git").exists() {
                git(&["rev-list", "--max-count=33", revision])
            } else {
                None
            }
        })
        .unwrap_or_default();
    let mut ids = history.split_ascii_whitespace();
    if ids.next() != Some(revision) {
        return String::new();
    }
    ids.take(32)
        .filter(|id| id.len() == 40 && id.bytes().all(|b| b.is_ascii_hexdigit()))
        .collect::<Vec<_>>()
        .join(" ")
}

fn glibc_version() -> Option<(u32, u32)> {
    let output = Command::new("getconf")
        .arg("GNU_LIBC_VERSION")
        .output()
        .ok()?;
    let (major, minor) = std::str::from_utf8(&output.stdout)
        .ok()?
        .trim()
        .strip_prefix("glibc ")?
        .split_once('.')?;
    Some((major.parse().ok()?, minor.parse().ok()?))
}

fn git(args: &[&str]) -> Option<String> {
    let out = Command::new("git").args(args).output().ok()?;
    out.status
        .success()
        .then(|| String::from_utf8_lossy(&out.stdout).trim().to_owned())
}
