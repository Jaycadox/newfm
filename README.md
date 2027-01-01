# NewFM

A native Linux file manager for Wayland and X11. Browse a ZIP like a folder, edit a file in its preview or dock a terminal beside it.

[Download AppImage](https://github.com/Jaycadox/newfm/releases/download/preview/NewFM-x86_64.AppImage) · [Native archive](https://github.com/Jaycadox/newfm/releases/download/preview/NewFM-x86_64.tar.zst) · [Checksums](https://github.com/Jaycadox/newfm/releases/tag/preview) · [Screenshot gallery](docs/gallery.md)

![Twelve illustrated posters with an Alpine print open in the preview pane, in the Midnight theme](docs/images/alpine.webp)

## Install for your account

On x86-64 Linux with glibc 2.39 or newer, run this from your desktop session. It downloads the latest preview, verifies the AppImage against the SHA-256 published on GitHub, installs it under your home directory and opens NewFM. Requires Bash, curl and coreutils.

```sh
bash -c 'set -euo pipefail; d=$(mktemp -d "$HOME/.newfm.XXXXXXXX"); clean(){ rm -rf -- "$d"; }; trap clean EXIT; cd "$d"; n=NewFM-x86_64.AppImage; u=https://github.com/Jaycadox/newfm/releases/download/preview/$n; for i in 1 2; do curl -q -fL --fail-early --proto "=https" --retry 3 --retry-all-errors --progress-bar -O "$u.sha256" -O "$u"; read -r hash file < "$n.sha256"; [[ $file == "$n" && $hash =~ ^[a-f0-9]{64}$ ]]; if printf "%s  %s\n" "$hash" "$n" | sha256sum -c -; then chmod 700 "$n"; "./$n" --install; exit; fi; done; exit 1'
```

Prefer a portable copy? Make the AppImage executable and open it, or unpack the native archive and run `./newfm-launch`. Check for updates in **Settings → Updates**. Automatic checks are off by default. [Installation, updates and background service](docs/install.md)

## Browse

Type a name to filter the current folder. **Ctrl+Shift+F** searches the system. Drag a tab to an edge to split a pane, or right-click it to move it to another window.

| Folders and files scroll independently | Files, code and a terminal in one window |
| --- | --- |
| ![Folders pinned above a split list in Pine](docs/images/folders.webp) | ![Rust preview beside a Git checkout with the shell docked below in Dracula](docs/images/workspace.webp) |
| **Search with a live preview** | **Disk usage by folder** |
| ![JPEG results with a lighthouse illustration selected](docs/images/search.webp) | ![Folder sizes and a treemap of the same index in Nord](docs/images/usage.webp) |

## Preview and edit

Press **Space** to preview a selection, **Shift+Space** to pin it or **F11** for fullscreen. **Ctrl+E** edits text and images. Right-click a file and choose **Convert** to change formats.

| [Rotate a 3MF model](docs/images/orbit.webp) | Scrub video thumbnails |
| --- | --- |
| ![A lit knot model beside its thumbnail grid](docs/images/model.webp) | ![Video grid with a hover timeline and a paused preview](docs/images/video.webp) |
| **Read a PDF** | **Seek on a waveform** |
| ![An illustrated field guide in the Paper theme](docs/images/pdf.webp) | ![A FLAC recording with a waveform and playback controls](docs/images/audio.webp) |
| **Browse a SQLite table** | **Edit code with optional Vim controls** |
| ![The catalogue table, with schema and export controls](docs/images/database.webp) | ![Rust source open in Normal mode in Tokyo Night](docs/images/editor.webp) |

## Tools

Open **Places → Tools** to inspect processes, manage services and packages, or browse Steam games and Wine prefixes. Press **Ctrl+P** and type **Doctor** to see which features are available on your system.

| CPU, GPU, power and I/O | Steam, Proton and Wine |
| --- | --- |
| ![Live resource graphs with per-core CPU activity in OLED Black](docs/images/performance.webp) | ![Steam games ordered by installed size in Carbon](docs/images/steam.webp) |

## Appearance

Press **Ctrl+,** to try 20 themes, adjust the accent and scale, or preview fonts and syntax colours live.

| Latte | Midnight with transparency |
| --- | --- |
| ![An eclipse poster in the light Latte theme](docs/images/eclipse.webp) | ![Glass opacity and blur controls over an illustrated desktop](docs/images/glass.webp) |

[See the full gallery](docs/gallery.md) · [Keyboard shortcuts](docs/files.md#shortcuts) · [File operations](docs/files.md) · [Preview formats](docs/previews.md) · [Tools guide](docs/tools.md)

## Build from source

```sh
cargo build --release --locked
./newfm ~/Documents ~/Downloads
```

NewFM is written in Rust with GPUI Fast and GPUI Kit. See the [build guide](docs/development.md) for dependencies, tests, packaging and credits.
