# Install and update NewFM

[NewFM](../README.md) · [Updates](#updates) · [Fast startup](#fast-startup) · [Building from source](development.md)

## Choose a build

The [rolling preview](https://github.com/Jaycadox/newfm/releases/tag/preview) targets x86-64 Linux with glibc 2.39 or newer. For a desktop entry and a launcher in your account, use the [one-line installer](../README.md#install-for-your-account).

| Portable download | How to run it |
| --- | --- |
| [AppImage](https://github.com/Jaycadox/newfm/releases/download/preview/NewFM-x86_64.AppImage) · [SHA-256](https://github.com/Jaycadox/newfm/releases/download/preview/NewFM-x86_64.AppImage.sha256) | Includes fonts, Git, preview and playback tools. Make it executable and open it. |
| [Native archive](https://github.com/Jaycadox/newfm/releases/download/preview/NewFM-x86_64.tar.zst) · [SHA-256](https://github.com/Jaycadox/newfm/releases/download/preview/NewFM-x86_64.tar.zst.sha256) | Uses your system libraries. Extract both binaries into the same folder and run `./newfm-launch`. |

For example, download the AppImage and its checksum into the same directory, then run

```sh
sha256sum -c NewFM-x86_64.AppImage.sha256 &&
  chmod +x NewFM-x86_64.AppImage &&
  ./NewFM-x86_64.AppImage
```

If FUSE is unavailable, use `./NewFM-x86_64.AppImage --appimage-extract-and-run`. The checksum detects a damaged download. It relies on GitHub as the source of the digest.

**Already running a portable copy?** Press **Ctrl+,**, search for **Install** and select it. NewFM keeps the original copy, adds an application menu entry and icon, and reopens your workspace from the installation. The default paths are `~/.local/share/newfm/application` for the files and `~/.local/bin/newfm` for the launcher. Use `--install-only` to install without opening a window.

## First launch

Quick setup sits at the foot of Places. Choose **Default** for one list and double-click navigation, or **Advanced** for compact rows, single-click folders, sticky pins, a combined toolbar and an adaptive folder/file split. Advanced also starts programs without a terminal and detaches them on close. Both presets keep your colours, fonts, bookmarks and saved folder views. Close the card with **×** and restore it under **Settings → Quick setup**.

Open **Doctor** with **Ctrl+P** to check feature support. The card links to it when a feature is limited or unavailable. Search by feature or provider, hover for details or click a missing requirement to copy it. The report refreshes every two seconds while open. Installed tools can still lack a codec, permission or desktop service.

## Updates

Open **Settings → Updates**. Choose **Check for updates**, **Download**, then **Apply update**. You can cancel a download or follow it in **Downloads & activity**. The download can finish with the window closed.

| Auto updates | When NewFM installs |
| --- | --- |
| **Never** (default) | You check, download and apply manually. |
| **Download** | NewFM checks on schedule and prepares the download. You choose when to apply it. |
| **Download & apply** | NewFM installs after the last window of this copy closes. |

**Check every** offers an hour, a day, three days, a week or a month. The optional background service can check for its copy while closed. Without it, NewFM catches up on the next launch.

**Apply updates when inactive** also allows **Download & apply** to update an open window after 24 hours without keyboard or pointer input. It waits for other instances of that copy to close, unsaved edits to be saved and file operations to finish.

### What changes on disk

Each copy has its own policy and queue. Portable builds update in place. Installed builds update in the installation directory. Updates keep the original format. Use your package manager for a system-owned executable. Run `newfm --version` to print the revision or `newfm --check-for-updates` to check without downloading.

Recent versions can fetch just the changed blocks. NewFM verifies the complete file against GitHub’s SHA-256, retries with a full download if a patch fails, and verifies again before installing. A failed launch check rolls back the replacement. The updater uses the release’s small metadata file first, so a routine check can work when the GitHub API is rate-limited. [How patches work](development.md#release-builds)

### What stays open

Compatible releases keep the window, graphics device and Wayland or X11 connection. The running process swaps in the new interface, usually without a visible frame in between. This works without a background service, and nearly every release is compatible.

A new version of GPUI or Rust, a detached panel or a standalone development build triggers a replacement window. An update to the renderer takes effect the next time you open NewFM. The original window waits for its replacement. A private socket carries workspace state and terminal handles. The compositor connection stays with the process that opened it.

- Shells keep running, including input you have typed but have yet to submit. A transferred program can show “finished” if its exit code is unavailable.
- Manual updates preserve text drafts, selection, scroll position and Vim mode. Undo history starts fresh. If a file changed on disk, use **Save as**.
- Finish image edits and file operations, and leave open archives before restarting. A handoff can carry 64 terminals, 12 MiB of terminal display data and a 16 MiB workspace. An oversized workspace stays open in the original window.

## Fast startup

By default, closing the main window prepares a renderer for up to three minutes. A compatible launch sends it the requested paths. NewFM reads current settings and directory contents on activation. Changing the display, GPU, build or configuration root can require a fresh launch.

**Settings → Background service → Enable** prepares the first window at login, keeps Fast startup on and can maintain the [search index](tools.md#what-gets-indexed). It runs as your user. Keeping a renderer ready uses memory and can keep a discrete GPU awake.

- **Disable** stops the service, removes login registration and restores your previous Fast startup setting.
- After a week without opening a window the service turns itself off. The next launch restores it unless you disabled it yourself.
- NewFM uses a systemd user unit, OpenRC user service, private runit supervisor or XDG desktop autostart. The last two need a session that processes XDG autostart entries.
- An installed copy owns the login service. A build started with `./newfm` can keep its own temporary renderer. Both share preferences and the file index. With only portable copies, the service follows the one you open.

Use `newfm --prewarm` for manual preparation or `NEWFM_NO_STANDBY=1 newfm` for a standalone launch. Service preferences live in `$XDG_CONFIG_HOME/newfm/prewarm.json`, with session data under `$XDG_RUNTIME_DIR/newfm-prewarm`.
