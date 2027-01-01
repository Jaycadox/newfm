//! Keep repeat launches independent of relocations in the full GUI binary.
#[path = "../activation.rs"]
mod activation;
#[path = "../meter_reader.rs"]
mod meter_reader;
use std::{env, fs, os::unix::process::CommandExt, path::Path, process::Command};

fn prefer_integrated() -> bool {
    if [
        "VK_DRIVER_FILES",
        "VK_ICD_FILENAMES",
        "GPUI_DEVICE_ID",
        "DRI_PRIME",
        "__NV_PRIME_RENDER_OFFLOAD",
        "NEWFM_SYSTEM_GPU",
    ]
    .iter()
    .any(|k| env::var_os(k).is_some_and(|v| !v.is_empty()))
    {
        return false;
    }
    let drivers = Path::new("/usr/share/vulkan/icd.d");
    drivers.join("radeon_icd.json").is_file()
        && drivers.join("nvidia_icd.json").is_file()
        && fs::read_dir("/sys/class/drm").is_ok_and(|entries| {
            entries.flatten().any(|entry| {
                let name = entry.file_name();
                let Some((card, _)) = name.to_str().and_then(|s| s.split_once("-eDP-")) else {
                    return false;
                };
                fs::read_to_string(entry.path().join("status"))
                    .is_ok_and(|s| s.trim() == "connected")
                    && fs::read_to_string(
                        Path::new("/sys/class/drm").join(card).join("device/vendor"),
                    )
                    .is_ok_and(|s| s.trim() == "0x1002")
            })
        })
}

fn main() -> std::io::Result<()> {
    if env::args_os()
        .nth(1)
        .is_some_and(|arg| arg == meter_reader::ARG)
    {
        return meter_reader::run();
    }
    if env::args_os()
        .nth(1)
        .is_some_and(|arg| arg == "--newfm-component")
    {
        println!("NewFM launcher v1 {}", env!("NEWFM_REVISION"));
        return Ok(());
    }
    let exe = env::current_exe()?.with_file_name("newfm");
    if prefer_integrated() {
        // SAFETY: this launcher is single-threaded until exec.
        unsafe { env::set_var("VK_DRIVER_FILES", "/usr/share/vulkan/icd.d/radeon_icd.json") };
    }
    let request = activation::Request::current();
    if (request.tool.is_some()
        || !env::args_os()
            .nth(1)
            .is_some_and(|s| s.as_encoded_bytes().starts_with(b"--") && s != "--"))
        && activation::activate(&exe, &request)
    {
        return Ok(());
    }
    Err(Command::new(exe)
        .env("NEWFM_LAUNCHER", env::current_exe()?)
        .args(env::args_os().skip(1))
        .exec())
}
