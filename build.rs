use std::{env, process::Command};

fn main() {
    println!("cargo:rerun-if-changed=build.rs");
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
    }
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
