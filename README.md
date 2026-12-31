# NewFM

A native Linux file manager built with Rust, GPUI Fast and GPUI Kit. The interface runs in one window on Wayland or X11.

## Run

Build locally with `cargo build --release --locked`, or use the desktop builder below. From the project directory run

```sh
./newfm                             # Home
./newfm ~/Downloads                 # One pane
./newfm ~/Documents ~/Downloads     # Two panes
```

The launcher uses the build in `target/release`. On hybrid laptops with a connected AMD internal display and both Radeon and NVIDIA Vulkan drivers, it prefers Radeon to avoid waking the discrete GPU. Set `NEWFM_SYSTEM_GPU=1` to leave GPU selection to the system. Set `NEWFM_TIMING=1` to print startup milestones.

File opening uses xdg-open and trash uses GIO. Previews use ImageMagick, ffmpegthumbnailer, FFmpeg, Poppler and GNU timeout. When a decoder is missing or fails, NewFM keeps a file-type icon. On Arch Linux, the runtime packages include `xdg-utils glib2 imagemagick ffmpegthumbnailer ffmpeg poppler coreutils` plus a working graphics driver.

## Navigation

| Shortcut | Action |
| --- | --- |
| Ctrl+P | Search commands |
| Ctrl+L | Browse paths, Tab to expand, Ctrl+Enter for the other pane |
| / or Ctrl+F | Fuzzy search this folder. Use Up and Down to select a result, Enter to keep the filter, Escape to clear it |
| Escape | Go back in the current tab when no dialog or search is active |
| Alt+Left / Alt+Right | Go back or forward and restore the scroll position |
| Ctrl+grave | Show or hide the embedded terminal |
| Ctrl+Shift+T | Open an external terminal |
| Ctrl+plus / Ctrl+minus / Ctrl+0 | Zoom in, zoom out or reset the current view |
| Ctrl+T / Ctrl+W / Ctrl+Tab | Open, close or cycle tabs |
| F3 / Tab | Toggle split view or switch panes |
| Ctrl+1 / Ctrl+2 | Details or thumbnails |
| Space | Toggle the inspector |
| Ctrl+H | Toggle hidden files (visible by default) |
| Ctrl+D | Bookmark the current folder |
| Ctrl+, | Settings |
| Ctrl+N / Ctrl+Shift+N | Create a file or folder |
| F2 | Rename one or more selected items |
| Ctrl+C / Ctrl+X / Ctrl+V | Copy, cut or paste in NewFM |
| Ctrl+Shift+C | Copy paths as system clipboard text |
| Delete | Confirm moving items to trash |

Click the path bar to append to the current path. Ctrl+A selects the entire path. Pinch or hold Ctrl while scrolling to zoom around the pointer. Details and grid have separate zoom levels. Explicit view choices are shared across tabs and panes for the same folder. New folders use Details by default, except ~/Videos which starts in grid view.

Use the terminal icon in a pane footer to start a shell in that folder. Hiding the dock keeps the session running. Reopening it from the same folder restores that session, including any directory changes made in the shell. Use the × in the terminal header to end it. Ctrl+Shift+V pastes into the shell.

Create and rename directly in the file list. Enter commits the name and Escape cancels. Drag the split divider to resize panes or double-click it to reset. Middle-click a folder to open it in a new tab. Drag a file into another pane to copy it. Right-click to search applicable actions.

Batch rename follows the visible sort order. Use `{n}` for the sequence number and `{name}` for the original stem. File extensions are preserved. Existing destinations block the batch. Operations are not transactional, so a later I/O error can leave partially completed work. Moves across filesystems are unsupported. Copy first and verify before removing originals.

## State and performance

Settings and bookmarks live in `$XDG_CONFIG_HOME/newfm/settings.json` (default `~/.config/newfm`). Thumbnail files live under `$XDG_CACHE_HOME/newfm` (default `~/.cache/newfm`). The cache is pruned toward 512 MiB at startup. Decoded previews have separate bounded caches for rows and the inspector. Directory reads run in the background, with an initial batch for large directories and cached snapshots on return. The list and grid use virtual rows.

The inspector loads syntax definitions on demand. It checks the filename, extension and first line, then falls back to plain text. It also handles UTF-16 with a byte order mark. Preview work runs off the UI thread and the eight most recent results are cached. Previews stop at 128 KiB or 2,000 lines, clip individual lines at 2,048 bytes and limit syntax styling to approximately 16,000 spans. Run `./newfm --syntax-licenses` for syntax and theme acknowledgements.

## Desktop builds and headless tests

```sh
scripts/desktop build
scripts/desktop test
scripts/desktop smoke
```

The scripts sync a source snapshot to the SSH host `computer` (override with `NEWFM_BUILDER`). Each job uses its own temporary source directory and a locked Cargo target cache under `~/.cache/newfm-build`. Successful builds return the release executable. The builder and client need compatible Linux architectures and libraries.

The smoke suite starts an isolated Sway compositor with a temporary home and real Wayland keyboard and pointer events. It exercises the palette, path picker, inline creation and rename, transfers, batch rename, media fallback, fuzzy search, navigation history, terminal input and session restoration, touchpad momentum, zoom, syntax highlighting and divider alignment. Screenshots return to `target/`. The builder needs Sway, grim, wtype, wayland-scanner, a C compiler, Python with Pillow and the media tools above.

Filled Material Design Icons from Pictogrammers, version 7.4.47, are bundled under `assets/mdi` with their license.
