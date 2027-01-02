# Building NewFM

[NewFM](../README.md) · [Testing](#tests) · [Startup](#measuring-startup) · [Packaging](#release-builds) · [Credits](#credits)

## Local build

Use Rustup with the [pinned toolchain](../rust-toolchain.toml), a C toolchain and pkg-config. On Linux, install development headers for GLib, xkbcommon with X11, Wayland, Fontconfig, OpenSSL, libarchive, liblzma and zlib. The [CI dependency list](../packaging/ci-dependencies) gives Ubuntu 24.04 package names.

```sh
cargo build --release --locked
./newfm
./newfm ~/Documents ~/Downloads
```

The checkout’s `newfm` symlink starts `target/release/newfm-launch`. Keep that launcher beside the main executable. For the installed copy use `~/.local/bin/newfm`. The two can run together. [Installation and updates](install.md) explains which copy owns the login service.

### Direct launches

These commands also work as desktop key bindings. Commands that take a file open a review or configuration view. You still choose whether to run, install, convert or write anything.

| Command | Opens |
| --- | --- |
| `newfm --search` | System search, ready for input |
| `newfm --search ~/Projects` | Search within a folder |
| `newfm --disk-usage ~/Downloads` | Directory tree and space map |
| `newfm --tasks` · `newfm --services` | Task or service manager |
| `newfm --packages` | Package manager, optionally with a local package |
| `newfm --wine` | Steam and Wine library, or launch options for an EXE or MSI |
| `newfm --convert clip.mp4` | Conversion settings |
| `newfm --boot-media installer.iso` | Boot media review |

The desktop supplies the graphics driver, shell, default apps and session services. Use Doctor for [preview dependencies](previews.md#what-you-can-preview). Git, xdg-open, GIO, UDisks2 and GVfs support repository, desktop, Trash and storage features. The native build uses the host’s media stack.

## Tests

```sh
cargo test --release --locked
packaging/check-command
```

The installer test extracts the actual one-liner from the README and uses local fixtures, including a checksum mismatch and a release changing between requests.

### SSH builder

[The desktop script](../scripts/desktop) builds on the SSH host `computer` by default. Set `NEWFM_BUILDER` to another compatible Linux host. Jobs upload a source snapshot to a temporary directory, share a locked target cache in `~/.cache/newfm-build` and copy the resulting binaries back.

| Command | Result |
| --- | --- |
| `scripts/desktop build` | Release build and launcher |
| `scripts/desktop test` | Release build and tests |
| `scripts/desktop smoke` | Headless UI suite with screenshots in `target/` |
| `scripts/desktop dist` | Distribution binaries in `target/dist/` |
| `scripts/desktop update-test` | Distribution build plus a compatible older UI fixture |
| `scripts/desktop update-smoke` | Exercise both retained and replacement windows on the builder |

The [smoke suite](../scripts/smoke) runs Sway with a temporary home and real Wayland input events. Its `ui-test` build also injects pinch events. The normal executable is built separately. [smoke-parallel](../scripts/smoke-parallel) runs the same checks in shards, each with a private compositor and home. Pass shards to run a few, such as `scripts/smoke-parallel UI_TEST_APP APP workspace "tasks task-traffic"`. Use Sway, grim, wtype, Fish, wl-clipboard, Git, Fontconfig, wayland-scanner, a C compiler, Python with Pillow and JPEG 2000 support, poppler-glib, LibreOffice, Bubblewrap, bsdtar and the media tools. MinGW enables the Windows icon fixture.

## Measuring startup

```sh
scripts/check-startup ./newfm --gpu radeon --runs 20 --strict --input
scripts/check-startup ./newfm --gpu nvidia --runs 20 --strict --input
```

[The benchmark](../scripts/check-startup) starts timing before launcher spawn. It waits for both the first visible WGPU submission and compositor window creation. Physical display scanout is outside the measurement. It checks GPU selection, folder rows and sidebar contents, and reports three cold launches separately. Each warm trial prepares its own renderer. Strict mode fails a warm trial at 16 ms or above, or if content is missing. The input check creates an item after the last timed launch.

Use Python 3, dbus-run-session, Sway, Hyprland with Lua configuration, kwin_wayland for nested Hyprland, XWayland and the appropriate Vulkan driver. Input tests require wtype or xdotool. To restrict the run, pass `--session sway sway-x11`. Use `--node` to select the headless Sway renderer, `--files` for folder size and `--idle` for time between renderer readiness and activation.

- [check-scroll-cost](../scripts/check-scroll-cost) scrolls a folder on a hidden display of any mode and scale. It reports CPU time, the real frame rate, missed refreshes and memory, and can save a profile. With `--compare DIR` it instead freezes the app mid-scroll and checks that the rows and everything around them are the pixels the window shows at rest.
- [check-flash](../scripts/check-flash) records launches through the compositor and lists every frame that changes after the window appears.
- `NEWFM_TIMING=1` prints startup milestones. `NEWFM_SYSTEM_GPU=1` leaves adapter selection to the system on hybrid laptops where the launcher would normally prefer the integrated Radeon.
- A cold launch overlaps directory work with display and driver setup. A warm launch gives folder and sidebar workers a shared 32 ms budget, so a folder of thousands of files still opens complete. Ordinary folders finish in about 2 ms. Slow reads continue asynchronously. A compatible AppImage launch can reach a waiting renderer before creating another FUSE mount.
- Settings and bookmarks live in `$XDG_CONFIG_HOME/newfm/settings.json`, normally under `~/.config`. The private cache in `$XDG_CACHE_HOME/newfm` includes folder availability, storage capacities and the optional [system index](tools.md#what-gets-indexed). Live data refreshes the cached sidebar.
- Hovering or resting the selection for about 115 ms can warm a folder, syntax preview, image or adjacent thumbnails on a recognised local SSD. The thumbnail cache in `thumbs-v1` includes converted documents. Startup pruning targets 512 MiB.

### Text rendering

GPUI uses cosmic-text and HarfRust for shaping. Swash uses Skrifa for TrueType hints and automatic hinting. It hints at physical pixels per em before stretching outlines for LCD scan conversion. Glyph origins use four horizontal phases and a snapped baseline. Shaping retains fractional advances and mark offsets.

On an LCD cache miss, the renderer produces a three-times-wide mask. A five-tap filter combines neighbouring stripes and mixes in 3/8 neutral coverage to limit colour fringes. GPUI caches the mask. The WGPU shader applies channel order, contrast and gamma correction. Grayscale, bitmap strikes and colour emoji use separate paths. See the [Linux](../vendor/gpui-fast-linux) and [WGPU](../vendor/gpui-fast-wgpu) sources.

```sh
cargo run --release --example font_raster -- "DejaVu Sans"
```

The example measures printable ASCII at 12.5 px across all four phases and reports a median over 41 passes. It excludes discovery, shaping, atlas packing, GPU uploads and presentation.

## Release builds

The [AppImage workflow](../.github/workflows/appimage.yml) builds Rust and the media libraries in parallel on Ubuntu 24.04. The dependency cache and NewFM’s incremental state have separate keys. Documentation changes skip release builds. Successful release builds on main update the [rolling preview](https://github.com/Jaycadox/newfm/releases/tag/preview).

1. [packaging/rust](../packaging/rust) builds the native host, UI, launcher and update packer with the locked distribution profile. Set `NEWFM_PACK_RELOCS=0` to disable compact relocations when the linker or target loader lacks RELR support.
2. [packaging/native](../packaging/native) checks both revisions against `GITHUB_SHA` and creates the native archive. [packaging/launcher](../packaging/launcher) then builds the static outer entry point for the AppImage.
3. [packaging/build](../packaging/build) takes the media prefix, splits out the display and application modules, builds the AppImage, generates its checksum and runs [packaging checks](../packaging/check). The job checks library resolution, playback, thumbnails, waveforms and PDF linkage on cache hits too.

The native executable embeds the display runtime and UI. The AppImage mounts them as separate files. An open window can take the next build in place when both contain the same GPUI core and standard library, byte for byte, and agree on the contract in [packaging/modules](../packaging/modules). The renderers, lockfile and assets are compiled into the application module and don’t count. Changing [runtime](../runtime/src/lib.rs) or the GPUI version costs every open window one restart, so keep that crate small and register additions through `provide`. Earlier code stays mapped for outstanding callbacks, from unnamed files the kernel can page out. A build that fails to load or panics while attaching falls back to the restart path. See [what stays open](install.md#what-stays-open).

### Media sources

The AppImage bundles a local-file playback build of FFmpeg, libmpv and libplacebo. It omits capture, networking and most encoders. [packaging/stubs](../packaging/stubs) stands in for libraries Ubuntu links for features NewFM can't reach, such as opening a PDF from a URL. Packaging checks that the features next to them still work. For the corresponding sources, extract `NewFM-media-source.tar` from the preview in an empty directory on an Ubuntu 24.04 builder with the workflow dependencies. Run `dpkg-source -x` on each of the three `.dsc` files and run `./media /absolute/path/to/prefix` there. In the checkout, run `packaging/rust`, `packaging/launcher` and `packaging/build /absolute/path/to/prefix` in order.

### Delta updates

The publisher packs checked patches into `NewFM-x86_64.updates`. Its JSON index describes available revisions, byte ranges and digests. Direct updates cover up to ten earlier releases per format. Consecutive patches let clients bridge gaps. Missing bases, package layout changes and size limits can shorten the history. A full download is always available.

NewFM selects the smallest path, requests up to four ranges concurrently and reuses matching blocks from the current file. It can reconstruct verified portions while later ranges download. The native archive and AppImage UI module use independent level-3 Zstandard frames. The rest of the AppImage uses level 18. The final SHA-256 must match the published file. A failed range or digest check falls back to a full download.

Most bytes that change between two builds are addresses. One function grows, and every call, pointer and unwind entry that crosses it is different. [The packer](../examples/update_delta) pairs functions using their unwind records, contents, order and callers. [Both sides](../src/update/predict.rs) then work out where each reference went, and the patch carries only what that gets wrong. Across 11 ordinary releases this made AppImage patches 4.4 times smaller and native patches 5.5 times smaller. Builds from before this format still receive the earlier one. Set `NEWFM_DELTA_STATS=1` to see which ELF sections a patch spends its bytes on.

To verify standalone patch steps after building the packer, run

```sh
target/dist/examples/update_delta verify OLD_FILE NEW_FILE PATCH_1 PATCH_2
```

## Credits

- Run `./newfm --syntax-licenses` for syntax and theme acknowledgements.
- Filled Material Design Icons 7.4.47 from Pictogrammers are included with their [licence](../assets/mdi/LICENSE).
- The fallback EXE and DLL images in [assets/windows](../assets/windows) are Microsoft Windows 11 shell resources 3 and 154 from [Windows11-all-icons](https://github.com/FengZhen77/Windows11-all-icons/tree/main/shell32). Microsoft retains the rights to these images.
- The [screenshot gallery](gallery.md) uses Papirus application icons and original demo artwork.
