# NewFM

A native Linux file manager built with Rust, GPUI Fast and GPUI Kit. The interface supports tiled and detached panels on Wayland and X11.

## Install for your account

On x86-64 Linux, run this from your desktop session. It downloads the latest [GitHub preview](https://github.com/Jaycadox/newfm/releases/tag/preview), verifies the AppImage against its published SHA-256, installs it and opens NewFM. It needs Bash, curl and coreutils. No sudo is required.

```sh
bash -c 'set -euo pipefail; d=$(mktemp -d "$HOME/.newfm.XXXXXXXX"); clean(){ rm -rf -- "$d"; }; trap clean EXIT; cd "$d"; n=NewFM-x86_64.AppImage; u=https://github.com/Jaycadox/newfm/releases/download/preview/$n; for i in 1 2; do curl -q -fL --fail-early --proto "=https" --retry 3 --retry-all-errors --progress-bar -O "$u.sha256" -O "$u"; read -r hash file < "$n.sha256"; [[ $file == "$n" && $hash =~ ^[a-f0-9]{64}$ ]]; if printf "%s  %s\n" "$hash" "$n" | sha256sum -c -; then chmod 700 "$n"; "./$n" --install; exit; fi; done; exit 1'
```

Already running a portable build? Open **Settings** with **Ctrl+,**, search for **install** and choose **Install**. NewFM copies your AppImage or native binaries to `$XDG_DATA_HOME/newfm/application` (normally `~/.local/share/newfm/application`), adds `~/.local/bin/newfm`, an application menu entry and an icon, then continues with your workspace open. Your portable copy stays where it was. Use `--install-only` for the same installation without opening a window.

### Updates

In **Settings → Updates**, choose **Check for updates**, **Download**, then **Apply update**. The default for **Auto updates** is **Never**, so NewFM only checks when you ask. Manual checks and installation remain available in every mode.

- **Download** checks on your schedule and keeps the verified update ready for you to apply.
- **Download & apply** also installs after the last window of this copy closes. It can finish a download and install while closed. A failed launch check rolls back the replacement.
- **Apply updates when inactive** is an additional opt-in for **Download & apply**. It allows an open window to update after 24 hours without keyboard or pointer input. NewFM waits for other instances of this copy to close, unsaved edits to be saved and active file operations to finish.

Choose checks every hour, day, three days, week or calendar month. While the app is open it handles its own schedule. The optional **Background service** can check for its subscribed copy while the app is closed. Without it, overdue checks run when you next open NewFM. Each installation or portable path has separate preferences, so enabling updates for an installed build leaves your checkout alone.

Download progress also appears in **Downloads & activity**. You can close the window during a download or cancel it. NewFM verifies GitHub’s SHA-256 on completion and again before installing. This checks file integrity and relies on GitHub for the published digest.

NewFM reads a small file directly from the release, so normal checks work even when your network has used up GitHub’s API quota. No sign-in or token is needed. If this file is missing or invalid, NewFM checks the release API. For builds outside the known history, it asks GitHub to confirm the release is newer before offering an update.

For recent builds, Settings shows the smaller download and how much it saves. The preview offers direct updates from up to ten earlier releases of each format and keeps consecutive patches so you can skip versions. The built-in updater uses `NewFM-x86_64.updates` and `NewFM-x86_64.updates.json`. You can ignore both when installing by hand. Older versions that predate the bundle will download a full release once.

NewFM chooses the smallest available path and requests only those byte ranges, up to four at once. It reads the installed copy during the transfer and reuses identical compressed blocks from your AppImage. SHA-256 checkpoints let it start rebuilding the new version while the rest of the patch downloads. NewFM writes the result in batches to a private cache and checks the complete release against GitHub’s SHA-256. If a range is unavailable or a check fails, NewFM automatically downloads the full release.

Updates keep the same format. Portable builds update in place, and the installed copy updates in its own directory. Use your package manager for a system-owned executable. Each copy has its own update queue. To update the installed copy while developing, open it from the application menu or run `~/.local/bin/newfm`. Launch your checkout with `./newfm`.

You can keep working during verification and staging. Compatible releases keep the existing window, graphics device and compositor connection. NewFM swaps the application code and restores the workspace in that same window. This works with the background service off. The window dims only if the switch takes more than 90 ms.

When the display runtime or shared resources change, when you have detached panels open, or after two in-place switches in one process, NewFM opens a replacement window. It uses a private socket to transfer the workspace and rolls back if the new window fails to open. This path also covers standalone development builds. The two-switch limit bounds the memory used by older code that may still have active callbacks.

Running terminals keep their shells, working directories and pending input. NewFM transfers open terminal connections without replaying commands. The handoff supports up to 64 terminals and 12 MiB of terminal display data. A transferred local program shows “finished” on exit if its exit code is unavailable. Other windows and detached downloads keep running.

Unsaved text, selection, scroll position and Vim mode transfer with the window. The editor starts a new undo history. If the file changed on disk, use **Save As** to keep both versions. The whole workspace must fit in 16 MiB. If it’s too large, the original window stays open. Finish file operations and image edits and leave open archives before restarting.

## Try the AppImage

Download [NewFM-x86_64.AppImage](https://github.com/Jaycadox/newfm/releases/download/preview/NewFM-x86_64.AppImage) from the [rolling preview](https://github.com/Jaycadox/newfm/releases/tag/preview). In the download directory, run

```sh
chmod +x NewFM-x86_64.AppImage
./NewFM-x86_64.AppImage
```

On systems without FUSE, run `./NewFM-x86_64.AppImage --appimage-extract-and-run`. The build targets x86-64 Linux with glibc 2.39 or newer (Ubuntu 24.04 or equivalent). It includes Inter and DejaVu fonts, Git, the preview and playback tools, GIO, xdg-open and storage utilities. Your desktop provides the graphics driver, default applications, shell, terminal and services such as UDisks and GVfs.

For a smaller native download, use [NewFM-x86_64.tar.zst](https://github.com/Jaycadox/newfm/releases/download/preview/NewFM-x86_64.tar.zst) and its matching checksum. Keep both binaries together and start `newfm-launch`. This build uses the libraries and utilities on your system. Run `newfm --version` to see the build revision or `newfm --check-for-updates` to check without downloading.

Pushes that affect the release produce an [Actions artifact](https://github.com/Jaycadox/newfm/actions/workflows/appimage.yml). Successful main builds update the preview. Download the matching checksum alongside the AppImage and run `sha256sum -c NewFM-x86_64.AppImage.sha256` to verify it.

### Distribution builds

Run `packaging/rust` to build the native pair and the release packer with the locked Cargo distribution profile. Each dependency uses a single codegen unit. NewFM compiles incrementally with independent codegen units so edits can reuse optimized machine code from previous builds. The application, thumbnail resizer, JPEG decoder, fuzzy matcher and GPUI retain speed optimizations. Normal release builds keep the faster edit and rebuild cycle. Native x86-64 Linux builds with glibc 2.36 or newer use compact ELF relocations for the main executable. Use `NEWFM_PACK_RELOCS=0` when targeting an older runtime or using a linker without RELR support.

The [AppImage workflow](.github/workflows/appimage.yml) builds FFmpeg, libmpv and libplacebo from Ubuntu 24.04 source packages. The bundled tools share one local-file media stack for playback, scrubbing, thumbnails and audio fallback. They omit network protocols, capture devices, most encoders and the shader compilers unused by NewFM’s software video surface. They are private to the AppImage. The preview release includes `NewFM-media-source.tar` with the corresponding sources and build script. Only the AppImage is needed to run NewFM.

CI builds Rust and the playback stack in parallel. It caches compiled crates separately from NewFM’s incremental state. A change to a signed Ubuntu source package or the playback recipe refreshes the libraries and their matching source archive together. Packaging and playback checks run on every build, including cache hits. Documentation, the font example and developer scripts skip release builds. You can always run **AppImage** manually under **Actions**.

The release builder checks each new patch by replaying it. It caches up to nine steps in each direction per format, capped at 64 MiB per direction. A cold build can recover earlier bases from verified artifacts of successful main builds. Missing historical builds, oversized patches and changes to the package layout can shorten the available history. The full AppImage and native archive remain available independently. To verify individual steps from the Actions artifact locally, run `target/dist/examples/update_delta verify OLD_FILE NEW_FILE PATCH_1 PATCH_2` after building the packer.

The publisher combines the steps into one range-addressable asset. A hidden table in the release notes gives each step's format, revisions, length and SHA-256. NewFM checks that the table belongs to the published bundle before using it. The native archive and the application module inside the AppImage use independent Zstandard frames at level 3 for quick reconstruction. The rest of the AppImage stays at level 18.

To rebuild the media libraries on a Noble builder with the workflow dependencies installed, extract that tar into an empty directory, run `dpkg-source -x` on each of the three `.dsc` files, then run `./media /absolute/path/to/prefix` there. After `packaging/rust`, run `packaging/build /absolute/path/to/prefix` in the NewFM checkout. Packaging checks library resolution, H.264 and AAC playback, thumbnail generation, waveform fallback and PDF linkage.

## Run from source

Build locally with `cargo build --release --locked`, or use the desktop builder below. From the project directory run

```sh
./newfm                             # Home
./newfm ~/Downloads                 # One pane
./newfm ~/Documents ~/Downloads     # Two panes
./newfm --search                    # System search, ready to type
./newfm --search ~/Projects         # Search only this directory
./newfm --disk-usage ~/Downloads    # Space map and directory tree
./newfm --tasks                     # Task manager
```

The launcher uses the build in `target/release`. On hybrid laptops with a connected AMD internal display and both Radeon and NVIDIA Vulkan drivers, it prefers Radeon to avoid waking the discrete GPU. Set `NEWFM_SYSTEM_GPU=1` to leave GPU selection to the system. Set `NEWFM_TIMING=1` to print startup milestones.

NewFM runs executable ELF files and scripts with a shebang directly. Other files open with xdg-open. Trash uses the GIO library. Common images, SVG/SVGZ, ZIP and TAR previews work in-process. NewFM caches font discovery and manages helper deadlines and resource limits directly.

For additional formats and integrations on Arch Linux, install the packages you need. ImageMagick handles uncommon images, FFmpeg and ffmpegthumbnailer handle media previews, Poppler provides a PDF fallback, mpv provides playback and Git provides repository information. If a preview fails, NewFM keeps the file-type icon.

## Transparency and blur

Open **Settings → Transparency and blur** to try Subtle or Glass, or drag a slider for a custom mix. Files and tools, Places, tabs and toolbar, preview, terminal and menus have independent background opacity. Switching off keeps the last custom mix. Double-click a slider to reset it.

**Menu blur** filters the content behind menus and palettes on the GPU, independently of the desktop. **Desktop blur** asks the compositor to blur other windows behind NewFM. This works with compatible Wayland compositors and KWin on X11. Some desktops, including stock Sway, display transparency alone. All effects are off by default.

## Tools

Open a tool from **Places → Tools** or the command palette. Middle-click a tool to open it beside the current folder. Drag its tab to dock it, or right-click the tab to detach it. **Ctrl+W** closes a tab.

You can bind these commands to global shortcuts in your desktop settings. Direct launches work with Fast startup and the background service. Other tool shortcuts are `--services`, `--packages`, `--wine`, `--convert` and `--boot-media`. The last four accept an optional file to review. Opening a tool this way never starts an installation, runs an EXE, converts a file or writes a drive.

**System search** (Ctrl+Shift+F) opens at the filesystem root. With the query empty you can scroll through every indexed item. Combine fuzzy words with filters like `type:folder`, `ext:pdf,epub`, `path:projects`, `size:>1m` and `size:<4g`. Enter reveals a file or enters a folder. Double-click or press Shift+Enter to open a file. Right-click for actions, Alt+Enter for properties, or middle-click to reveal the item in a new tab. Ctrl+Space previews the current result. Once you select a row, Space also works, the preview follows the arrow keys and Ctrl+C copies the item for pasting in NewFM. Shift+Space pins it. Ctrl+Shift+C copies the path. Plain name searches rank all matching names. F5 refreshes the local tree.

Use Ctrl-click to toggle individual rows, Shift-click or Shift+Arrow to extend a range, and Escape to clear a group. After selecting a result, Ctrl+A selects the displayed results up to 10,000. Ctrl+F selects the query for editing. Right-click a group to copy files, copy paths, edit properties or convert compatible files together. These controls also work in Disk usage. Copying a directory includes selected descendants once.

**Filters** adds a file kind or size to your query. Click the same choice again to remove it. Terms separated by spaces all have to match. Use double quotes for a phrase, a star for any number of characters, a question mark for one character, and an exclamation mark to exclude matches. Sizes use powers of 1024.

| Search | Finds |
| --- | --- |
| `"summer concert" type:audio,video` | Recordings with the phrase in their name |
| `*.jpg path:"Family photos" !path:/cache/` | JPEG files under a matching path, skipping cache folders |
| `type:archive size:1.5g..4g !ext:iso` | Archives in the inclusive size range, excluding ISOs |
| `type:code !test ext:rs,py` | Rust and Python files whose names omit “test” |

In System search, select **Contents** or press **Ctrl+G**. Keep the upper field for names and filters, such as `ext:rs path:src`, and enter the text to find in the second field. Check the candidate count and byte total, then press Enter. **Aa** matches case, **Word** matches whole words, and `.*` enables regular expressions. **Caches** includes generated folders such as `.git`, `node_modules` and `target`. Press Space to preview the first matching line, even beyond the usual preview cutoff. Escape returns to the previous name search.

This reads UTF-8 files up to 8 MiB on local SSDs only. It skips binary files, symlinks and nested mounts. Narrow a scan to at most 250,000 candidates and 16 GiB. Results stream in up to 10,000 files. The background service never runs a content search or saves excerpts. New filesystem events do not trigger another read. Run the search again to use the latest snapshot or press F5 for a fresh index.

**Disk usage** also opens from a folder’s context menu. Use Left and Right to expand or collapse the tree, select a folder or a block on the space map to drill down, and press Backspace to go up. **Largest files** ranks files recursively. **Map** toggles the treemap on larger panes. **On disk** counts allocated blocks and charges hard links once. Turn it off for logical sizes. Reflinks, snapshots and filesystem compression can affect the amount of space actually freed.

**Duplicates** uses the index to group same-size files in the current folder tree on a local SSD. Adjust the minimum size and filters, review the candidate paths, then choose **Compare contents**. NewFM samples large files before computing full BLAKE3 fingerprints for possible matches. It skips hard links, empty files, very sparse images and nested mounts. Comparisons are limited to 250,000 candidates and never run automatically.

Matches are grouped by repeated logical bytes. This is an estimate, since the filesystem may already share blocks. Click a group number to select its members or filter by a single name to see the other copies. The result is a snapshot. Start a new comparison to check again. NewFM never chooses a copy to delete.

Click the path or press **Ctrl+L** in either tool to switch folders or choose a mount. Type an absolute path, a path relative to the current scope, or a Home path such as `~/Projects`. The query stays in place. Hover over a map block or row to highlight its counterpart. Ctrl-click or Shift-click map blocks to select them in the list without opening them.

System search and Disk usage share one index. Entering an indexed subfolder or switching tools reuses it. Automatic scans stay on identified internal SSDs, including eligible nested mounts. They skip symlink targets. For LUKS, LVM, supported software RAID and Btrfs layouts, every backing device must qualify.

**Settings → Remember system index** is on by default. NewFM saves names and sizes in a compressed, user-private XDG cache on your local SSD. The optional background service builds this index and records changes while the app is closed. With the service disabled, opening either tool starts or reuses the index. Settings shows the saved size. **Clear** drops the checkpoint while keeping the preference. Turning the setting off removes the saved system index. Live updates use up to one eighth of your inotify allowance or 65,536 watches, whichever is smaller. Press F5 if an unwatched folder changed.

Right-click a network share, hard disk or removable mount in Places, Storage or a folder and choose **One-time index**. The menu shows the item count, rate and progress through discovered folders. Pause keeps your place. Stop discards the unfinished pass and keeps any previous completed snapshot. You can close the menu or quit NewFM during a pass. After a restart NewFM checks the volume identity before continuing. A drive without a persistent identifier may need a new pass after remounting.

One-time indexing needs a local SSD cache. It reads metadata in a single stream and backs off as response times rise. Once complete, Search and Disk usage include the snapshot while the matching volume is mounted. Content searches and duplicate comparisons skip it. Use **Refresh** in the mount menu to update the snapshot or **Clear index** to remove it without touching the volume.

### Boot media

Right-click an ISO, IMG, RAW or DD file and choose **Create boot media**. You can also right-click an eligible Storage row and choose **Write disk image**. Choose the source in the embedded picker. Type to filter, use Alt+Up to go to the parent or Ctrl+L to enter a path. The drive list refreshes while visible. Use **Save image as…** to prepare a new `.img` file without selecting a drive. Existing files are never replaced. Gzip, XZ, Zstandard, bzip2 and single-image ZIP downloads such as system.img.xz or system.img.zip expand in-process. Drive writes first validate and expand the stream in the cache. When saving an image, expansion goes directly into a temporary file beside the destination. When you choose an image on a local SSD, NewFM looks for a matching SHA-256 file alongside it and checks the download in the background. Choose **Verify download…** to paste a checksum from a trusted download page. A matching checksum detects corruption but does not authenticate a publisher. NewFM checks the image identity before writing and reads back all written bytes, including when no download checksum was provided.

**Writing erases the entire drive, including other partitions.** Check the model, device path, capacity and mounts. A separate review requires typing the displayed confirmation. NewFM rechecks the kernel disk sequence, capacity, partition layout and mount state. A changed partition table invalidates the review. NewFM requests a normal unmount, then asks UDisks2 for exclusive access and rechecks the opened device’s identity, capacity, sector size and write protection. Keep the drive connected through flushing and full BLAKE3 readback. A cancellation during writing leaves incomplete media. Use Storage to unmount any automatically mounted partitions before removal.

Ordinary targets are removable USB media and SD cards up to 512 GB. Fixed, very large and sensitive drives, suspected USB storage bridges, devices with missing udev records and drives referenced by readable fstab or crypttab entries require a separate launch with `./newfm --allow-fixed-disks` and must already be unmounted. This flag never persists. Live system mounts, active swap, devices with dependent mappings and read-only disks remain blocked. The kernel must expose a disk sequence number. Blank write-once optical discs can take an original ISO with xorriso. Recording runs through finalization before readback.

For Windows installation ISOs with a supported EFI loader, NewFM selects **Windows installer** to prepare a bootable UEFI FAT32 partition. **Exact copy** leaves the ISO unchanged, which usually prevents booting a Windows ISO from USB. This requires 7-Zip and Bubblewrap. Install wimlib for large WIM or ESD files. Allow room in the XDG cache for the extracted tree and prepared image. Optional Windows Setup settings request offline account creation and skipping TPM eligibility checks. Support depends on the Windows build. These options do not preselect a disk, embed passwords, disable Secure Boot or modify the running system. Unsupported hardware can miss updates.

### Steam, Proton and Wine

NewFM reads native, Flatpak and Snap Steam libraries from local Steam configuration. Registered libraries appear in Places. NewFM reuses the library registry at startup, prepares the local SSD game list in the background and loads icons for visible games from Steam’s artwork cache. F5 refreshes the inventory. In **Proton & Wine**, click a column header to sort, drag it to move it, or right-click it to show, hide and resize columns. NewFM remembers the layout and uses Steam’s recorded file size, last played, updated, build and pending download data. Unreported values sort last. Select a row to manage its prefix. Sleeping and network libraries are inspected for game manifests only when you open them.

Open an EXE or MSI normally, or choose **Windows launch options** to pick a runner, prefix, arguments, frame limit and compatibility switches. **Run** uses the current choices once. **Save profile** or **Ctrl+S** associates them with this file and its identity. **Ctrl+O** opens the embedded program picker. Automatic mode prefers Steam for registered games and Wine for utilities and installers. It recognizes existing Wine prefixes and Steam compatibility data. It uses common game layouts to give standalone games separate prefixes. It can also use umu-run or an installed Proton build. Steam launches the registered title, including its configured launch options. Choose a direct runner to run a specific executable inside a game directory.

To install a mod, patch or utility into an existing game, open **Windows launch options** on its EXE or MSI. Choose **Prefixes**, search for the game and choose **Use**. **Automatic** prefers the previously used Proton version when NewFM can verify that build in the Steam client, then UMU or a trusted local Proton build. It avoids running system Wine on a Steam prefix unless explicitly selected. **Prefix** opens the game’s configuration, installed programs and files. Start a game through Steam once to initialize its Windows environment. For sleeping libraries, **Check folder** probes a single prefix on demand.

**Proton & Wine** lists saved profiles, known prefixes, Steam titles and detected runners. The header shows availability for Wine and UMU. Click a missing runner to review installing it through the system package manager on supported distributions. A first launch may also download the Steam runtime and Proton. Check progress in Places or **Downloads & activity**. The launch dialog keeps your draft while a runner installs. **Compatibility** includes GPU selection, Wine architecture, virtual desktop resolution, working folder, locale, overlays and UMU storefront. **Forget** removes only the saved options and leaves the prefix intact. Applications inherit your user permissions. A separate Wine prefix separates settings and installed components and provides no security sandbox.

### Task manager and services

**Ctrl+Shift+Escape** opens Task manager. Click a column to sort or switch to grouped apps or the process tree. Left and Right collapse and expand branches. Use `pid:123` or `parent:123` for exact matches and `service:pipewire` to find members of a service. Drag the line beside the graphs to resize the column. Double-click to reset its width or use the pulse icon to hide them. Click a resource graph to see its metrics on **Performance**. CPU per process uses 100% per logical CPU. Grouped memory is the sum of resident sizes, which can include shared pages more than once. Select a process for its activity graphs, files, connections and controls in a resizable side pane. Click a service in the table or pane to inspect the matching supervisor and scope. Process controls ask for confirmation, work only on your own processes and use Linux pidfds.

The default view groups applications, Wine prefixes, kernel threads and services. Settings lets you group workers within each service independently and choose **All**, **Core systemd** on systemd hosts, or **None** for the parent group. Rest the pointer on a row to keep it in place as counters update. Right-click a process or group to pause, resume, end or force quit eligible tasks. Review the exact targets before acting. Right-click a service to manage it. Escape returns from linked tools to the previous tab, including its filter and selection.

**Threads** opens a sortable list of up to 4,096 threads with per-thread CPU use, runtime, scheduling priority, state and last CPU core. Click a thread to copy its ID. Escape restores the previous process filter.

Right-click a file, folder, search result or mounted volume and choose **What’s using this?** to find your processes with open paths there. Press Enter to jump to the owning process. Select **Open files** in a process’s details to filter and sort its paths, see access modes, copy paths or show their locations. F5 refreshes the snapshot. This reads bounded procfs metadata on demand. It never opens the targets. This is a diagnostic aid. Other users, memory mappings, path aliases and inaccessible descriptors can also keep drives busy. Always unmount before unplugging.

GPU and VRAM columns appear automatically when the driver exposes process counters. Driver coverage varies. NVIDIA readings use NVML on active adapters. For other active cards, NewFM checks your own processes for DRM clients and samples the busiest reported engine per client. A dash means no counter was available. Group totals can exceed 100% across multiple clients and can count shared allocations more than once.

**Performance** fits CPU, memory, GPU, VRAM, disk, network and pressure graphs to the pane. Hover to see a previous sample, pause to freeze the last 90 samples, or click a graph to inspect its hardware and counters. Click the computer name for system specifications, sensors and mounted volumes. Click a value to copy it. Use the grid button to toggle the logical CPU graphs. Pressure shows the share of the past ten seconds when some tasks stalled. Full measures stalls affecting all active tasks.

The orange trace alongside CPU or GPU activity shows watts on its own scale. Hover the watt reading for the scale. NewFM uses package energy deltas or a CPU power sensor. When Linux restricts the package counters, click **CPU power** to authorize read-only access through the desktop's GVfs admin backend. This is optional and the streams close when you leave Performance. Driver-reported AMD PPT on an integrated GPU can include other parts of the package. Suspended GPUs are skipped. Device details include throughput, queue depth, IOPS and latency for disks, and traffic, drops and errors for network interfaces. Mounts link to Disk usage.

For recurring access, enable the background service and choose **Settings → CPU power access → Grant**. This option appears on systemd 253 or newer with a supported restricted CPU package counter and a standard per-user runtime directory. Administrator approval installs a socket and a service named `newfm-power-UID` for your Linux account. Systemd opens only the listed read-only package energy counters. The reader runs as your user, accepts no commands and exits after 12 seconds without samples. The reader runs from a private copy in the session directory and survives AppImage mount changes. Choose **Repair** if an earlier build left the socket stopped. NewFM checks that the reader actually returns a sample. NewFM stores no password. Other administrative actions still require their own authorization. Disabling the background service stops NewFM using the grant. Choose **Revoke** to remove both units, including while the background service is off.

**Connections** shows the kernel socket table with process attribution where permitted. It does no DNS lookups. Background sampling stops when the tab is hidden. **Startup** controls XDG desktop entries for your account. Disabling a system entry writes a private mask. Enabling it again removes the unchanged mask. Desktop-specific restrictions can still affect whether an entry starts.

**Service manager** combines systemd, runit and OpenRC in one list. User services stay at the top in blue with bold names. Identically named system and user services have separate details and controls. Filter running, enabled or failed services, see recent logs where available, jump to the main process or reveal a definition. Sort running systemd services by PID, memory, task count, restarts or uptime when those counters are available. Follow related services in the details panel and press Escape to return to the previous filter. Live polling is optional. Review each action in NewFM. The desktop may request administrator authorization. Enabling a service and starting it are separate systemd actions. OpenRC shows all detected runlevels. Highlighted runlevels include this service. Click a runlevel to review adding or removing just that membership. For runit, enabling adds a supervised link and disabling only removes a link. Where available, both show service uptime, main-process RSS and thread count. NewFM reads supervisor status without executing service scripts.

### Packages

**Packages** searches installed and available software in one list. Installed packages appear first in blue with bold names. Each row identifies its source. Use the source tabs to narrow the list without another lookup. Local AppStream and desktop catalogs provide names, categories and icons. Search includes app names, package IDs and descriptions. Typing filters the local snapshot. Choose **Search online** or press **Ctrl+Enter** to include remote sources such as AUR, Snap and Flatpak. Use at least two characters for online searches by name.

Choose **What installed this?** on a system file or search result. The command palette also offers it elsewhere. **Package** in Task manager looks up an executable. In Service manager, **Installed files** opens a file browser for the package that owns the service definition. When no owner is found, **Service files** uses only paths reported by the service manager, such as the unit, overrides and executable. NewFM checks local ownership records and shows all matching installed packages. Files created after installation, manually installed software and unsupported package databases can have no match.

On Arch, NewFM can read the version 9 local pacman database on SSD directly. It checks the transaction lock before and after reading. Other configurations use the package tools. Install, upgrade and remove actions always go through the package manager.

Select **Files** for an installed pacman, APT, RPM, XBPS, APK or Homebrew package. Use the breadcrumbs or arrow keys to browse just the paths that belong to this package. Type to search the current subtree. **Ctrl+Space** previews a file and Enter reveals it in its real folder. Escape closes the preview, clears the search or moves back one level. The list comes from package records and can contain paths that have changed or disappeared. Flatpak and Snap provide **Folder** to open their deployment instead.

In **Updates**, choose **Check all sources** for a combined list. This contacts configured repositories where supported and uses the local metadata on other backends. Up to three checks run at a time. A failed source gets a warning and the other results remain available. Select a source to narrow the list or review an update for that source. Switching between the combined results and individual sources reuses the same snapshot. System and user Flatpak installations remain separate.

Supported command-line backends include pacman, APT, DNF, XBPS, Zypper, APK, Portage, rpm-ostree, Flatpak (system and user), Snap, Homebrew, Nix profiles and Guix. AUR builds use paru or yay and should always be reviewed. The foreign package inventory can include manual installs. With checkupdates, Arch online checks use a separate package database. Nix and Guix use profile-wide upgrade previews. Available commands and metadata depend on installed tools and repositories.

You can also right-click a local Arch package, DEB, RPM, Flatpak bundle or reference. Only install files and build scripts you trust. Review the action and source before continuing. A separate worker runs the package manager and reports progress in Places and **Downloads & activity**. You can close and reopen NewFM during a transfer. This does not protect against a logout, a killed worker or power loss. Package managers handle dependency resolution and signature checks. NewFM asks for approval for supported prompts and declines unrecognized questions.

### Convert files

Right-click a file or a selection of the same kind, choose **Convert**, then pick a format in the same menu. Type a name such as JPEG or audio to filter the formats. Escape returns to the original actions. **Convert** saves beside the source by default. **Convert as…** (Ctrl+S) opens a folder and filename picker. Ctrl+F changes the format. The preview toolbar converts the specific file on display. Drag on an image or video to crop it. Scrub the timeline and mark the start and end, or type exact times. Select an audio format to extract a soundtrack, or PNG or JPEG for a still at the start time. **Ctrl+Enter** starts the export.

For a batch, choose **Number copies** to keep both versions or **Skip** to leave conflicting names alone. The preview accounts for same-name inputs from different folders. On local SSDs it checks existing names after you pause typing. Other drives and batches over 10,000 files wait until export. A failed conversion has its own error in the list, and later files can still finish. No existing file is overwritten.

The video container determines which codecs you can select. H.264, H.265, AV1 and VP9 require the corresponding host FFmpeg encoder. **Copy streams** repacks the full original video and selected soundtrack without changing their quality. The output container must support those codecs. Choose an encoder for a precise trim, crop, resize or file size target. Choose GIF or WebP for a looping animation.

Use the Track arrows to choose an audio stream. You can remove sound, mix to mono, choose a sample rate or normalize loudness to a target of −16 LUFS. Normalization is optional. NewFM strips chapters and general metadata from video exports.

Size targets apply per file. JPEG adjusts quality first, then dimensions if needed. Other image formats can reduce dimensions. Video size targets use a bitrate budget and, where supported, two passes. A result that exceeds the target is discarded. Files are staged next to their destination and published individually without overwriting anything. Cancelling a batch keeps completed files.

For a PDF, export the current page or choose **Range** or **All** for numbered images in a new folder. A range such as `1, 3–6, 9-` includes the first page, pages 3 through 6 and pages 9 to the end. The preview shows the first selected page. Crop by dragging and use **Long edge** to set the render resolution up to 4,096 pixels. A target size applies to each page separately. Cancelling before the folder is published discards the entire unfinished page set. Each export supports up to 10,000 pages per document.

Animated GIF, WebP and PNG inputs retain animation when converting between those formats, including when cropping or resizing. **Original** preserves the repeat count. Choose **Loop**, **Once** or **First frame** to override it. PNG uses APNG for animated output. GIF has a limited palette and timing precision. Still formats use the first frame.

Common still images, animations, JSON, JSON Lines, TOML, CSV and TSV conversions run in-process. Video and audio exports require a full host FFmpeg installation with the relevant encoders. Some camera formats need ImageMagick. Office exports use LibreOffice in bubblewrap. PDF page rendering is built in, and text extraction uses pdftotext.

### SQLite preview

Select a SQLite file and press Space. Click the table name to switch tables, click a column to toggle sort order, and click a cell to copy its displayed value. The arrows at the bottom page through columns and rows. Large text is shortened and binary values show their size. With the preview focused, **Ctrl+F** filters rows by literal text or numbers across up to 256 columns, including columns off screen. **Schema** shows types, keys, defaults and indexes. Click a foreign key to follow it or **Copy SQL** to copy the table definition.

**Export** opens Convert files with the current table and filter. CSV, TSV, JSON and JSON Lines exports stream all matching rows, including full text and binary values. Binary data uses hex with a 0x prefix in delimited files and a $hex object in JSON. CSV and TSV leave null values empty.

The viewer reads ordinary columns of ordinary tables with a read-only connection and a query deadline. It skips generated columns, views and virtual tables and never loads extensions. A costly sort or filter may time out. Refresh to return to the first table after an error.

## Quick setup

At the bottom of Places, switch presets, choose a theme, pick an accent, or enable the background service. Dismiss the tile with **×** and bring it back from **Settings → Quick setup → Show**.

**Doctor** appears in Quick setup only when a feature is limited or unavailable. You can always open it from Settings or the command palette. The score counts fully available features. The report groups features into **Limited**, **Unavailable** and **Available** and refreshes every two seconds while open. Search by feature, provider or status. Hover for details or click an incomplete feature to copy its missing requirements. Optional fallbacks do not lower the score. Checks cover availability only. A detected tool can still lack codecs, permissions or a working desktop session.

## Fast startup

With **Fast startup** enabled (the default), closing the main window starts a fresh renderer for up to three minutes. It prepares fonts, icons and graphics pipelines offscreen. It holds no directory listings or file monitors. The next compatible launch transfers one or two absolute paths to it over a same-user Linux socket, then the launcher exits. The renderer reads current settings and permissions and becomes the interactive window. Requests for a different display, GPU, build or configuration root launch independently.

After the first frame, NewFM prepares System search and Disk usage from the same saved index, takes one process snapshot, and prepares the local services, packages and Steam inventory. A parked renderer can prepare services, packages and Proton & Wine before activation. Opening a tool promotes pending work. Existing rows stay visible during refresh. These previews perform no remote package searches or updates, and hidden task views do not poll. First use without a checkpoint, unavailable providers and slow storage can still take time.

Choose **Settings → Background service → Enable** to prepare the first window at login. No administrator access is required. **Fast startup** stays checked and locked while the service is enabled. **Disable** stops the service, removes its login registration and restores your previous Fast startup preference. Open windows stay usable.

After seven days without opening a window the service disables itself. The next normal launch restores it. Logging in and preparing an offscreen renderer do not reset this timer. The service uses memory and can keep a discrete GPU awake.

NewFM selects a systemd user unit, OpenRC user service or private runit supervisor, with XDG desktop autostart as a fallback. OpenRC needs user-mode support. The runit and desktop options need a session that processes XDG autostart entries. NewFM keeps the subscription in `$XDG_CONFIG_HOME/newfm/prewarm.json` and writes session launch data under `$XDG_RUNTIME_DIR/newfm-prewarm`. The installed copy owns the login service. Running a local build alongside it keeps the same login command, display and GPU settings. The local build can keep a separate renderer for three minutes. Both share your preferences and file index. Without an installation, the service follows the portable build you open and records the outer AppImage path. A replacement switches the service to the new binaries while existing windows stay open.

For manual session prewarming, run `./newfm --prewarm`. Set `NEWFM_NO_STANDBY=1` for a standalone launch without renderer handoff.

A fresh process still pays for driver and display initialization. Directory scanning and sorting overlap that work. During a warm activation, the background worker gives the two scans a shared two milliseconds to finish. Slow folders continue loading asynchronously. The window never displays a previous session's directory contents.

## Appearance

Open Settings with Ctrl+, and select **Interface theme** to browse 20 palettes. Type a name such as “OLED Black” into the settings search to narrow the gallery. Graphite is the default. The first **Accent** swatch follows the theme. The other swatches keep your choice when you switch themes. Code previews and the editor use a separate **Syntax theme**. When both themes are dark or both are light, code uses the interface background. Mixed modes keep the syntax theme’s own background.

Modified settings show a reset arrow beside their name. Click it to restore the built-in default. For fonts, the arrow restores the family, style and size.

Search Settings for **fonts**. **Interface font** accepts any installed family, including monospace. **Monospace font** lists fixed-width families for the terminal, code editor and text previews. Search, hover, scroll or use the arrow keys to preview a font live. Click a family to hold it while adjusting the size slider, weight and italic style. Press Enter, double-click a family or choose **Apply** to save. The renderer uses the closest installed face for unavailable weights or styles. The monospace picker shows a simulated terminal. The syntax theme picker previews a Rust file with the same highlighter used for files. Choose **Default** to clear a family override. Use − and + beside each family to adjust its size independently in half-pixel steps. Click the size to reset it. In the terminal, Ctrl+0 restores your selected monospace size after zooming. Escape cancels the preview and returns to the previous picker with its search and scroll position intact.

The font picker also offers **Kerning**, **Ligatures**, **Slashed zero** and **Tabular digits** independently for each family. The first two preserve normal shaping by default. Turning ligatures off disables standard ligatures and contextual alternates, including common programming ligatures. Required shaping for complex scripts remains enabled. Optional alternates need support in the chosen font.

**Font smoothing** changes immediately across windows. Auto follows horizontal RGB or BGR order on Wayland and Xft.rgba on X11, assuming RGB when unknown. Wayland falls back to gray on rotated, reflected or conflicting layouts. Both backends use gray for explicitly disabled or vertical stripes and when dual-source blending is unavailable. Select **Gray** for non-stripe OLED panels, remote desktops or displays that resample text. Use **RGB** or **BGR** to override incorrect display metadata.

Drag **UI scale** for live adjustments from 75% to 175%. The minus and plus buttons change it by five percentage points. Click the percentage or double-click the track to restore 100%. This applies to all panels in the current session and persists across restarts. Folder zoom and terminal font zoom remain independent.

On Wayland, each window follows its output’s scale, including fractional values on compositors supporting the fractional scale protocol. Keep UI scale at 100% to use the desktop’s sizing. X11 uses the display scale reported by GPUI, which can be shared across monitors.

## Navigation

| Shortcut | Action |
| --- | --- |
| Ctrl+P | Search commands |
| Ctrl+L | Browse paths, Tab to expand, Ctrl+Enter for the other pane |
| Type a name, / or Ctrl+F | Fuzzy search the current folder |
| Ctrl+G | Git changes, history and worktrees |
| Ctrl+Shift+D | Search storage volumes, paths and filesystems |
| Ctrl+Shift+O | Sort and configure details columns |
| Ctrl+E | Edit the text preview or selected image |
| Alt+Enter | Properties for the selection |
| F11 | Fullscreen preview. Left and Right cycle files |
| Escape | Dismiss dialogs or exit fullscreen first. Close a temporary preview before going back. Pinned or linked previews stay open unless focused |
| Alt+Left / Alt+Right | Go back or forward and restore the scroll position |
| Ctrl+grave | Show or hide the embedded terminal |
| Ctrl+Shift+T | Open an external terminal from the file list |
| Ctrl+plus / Ctrl+minus / Ctrl+0 | Zoom in, zoom out or reset the current view |
| Ctrl+T / Ctrl+W / Ctrl+Tab | Open, close or cycle tabs |
| F3 / Tab | Toggle the default split or add a split in a custom layout / switch file panes |
| Ctrl+Shift+L | Panel layout menu |
| Ctrl+1 / Ctrl+2 | Details or thumbnails |
| Space | Preview the selection, replace a pinned preview or close the inspector |
| Shift+Space | Pin the selected file or folder while browsing |
| K / M | Play or pause / mute audio or video in the inspector |
| J / L | Seek back or forward five seconds |
| Page Up / Page Down | Previous or next page in a focused or fullscreen document |
| Ctrl+H | Toggle hidden files (visible by default) |
| Ctrl+D | Bookmark the current folder |
| Ctrl+, | Settings |
| Ctrl+N / Ctrl+Shift+N | Create a file or folder |
| F2 | Rename one or more selected items |
| Ctrl+C / Ctrl+X / Ctrl+V | Copy, cut or paste in NewFM |
| Ctrl+Shift+C | Copy paths as system clipboard text |
| Delete | Confirm moving items to trash |

Start typing, press **/** or click the folder and file counts in the toolbar to search. A compact search field opens at the top right of the active pane and shows the match count. Search ranks matches as you type. Enter opens the highlighted result immediately, including the first suggestion. Space types a space until you move the selection with the wheel or arrow keys, then it previews the selected item. Escape clears the filter.

Entering a directory with one visible item selects it automatically. Press Enter to open it or Space to preview it.

Choose **Default** or **Advanced** in Quick setup or at the top of **Settings** (Ctrl+,). Default uses double-click navigation and one list. Advanced uses compact rows, single-click folders, combined tabs and toolbar, sticky pins and automatic folder/file splitting. Advanced also disables automatic terminals and detaches running programs when you close their tabs. Both presets preserve your theme, UI scale, accent, fonts, smoothing, syntax theme, Vim mode, bookmarks, sidebar ordering, columns, sorting and saved folder views. Settings shows **Custom** when browser behavior differs from both presets.

In Settings, **Single-click to open folders** and **Single-click to open files** work independently in Details and Grid. Both are off on a fresh install. If you previously enabled single-click opening, it carries over to folders only. Double-click or press Enter to open a file.

Click the path bar to append to the current path. Ctrl+A selects the entire path. Pinch or hold Ctrl while scrolling to zoom around the pointer. Details and grid have separate zoom levels. Explicit view choices are shared across tabs and panes for the same folder. The Pictures and Videos folders in your home directory default to thumbnail grid view. Other folders default to Details.

**Settings → Pinned folders** defaults to **Scroll with list**, which puts pins first and lets them scroll out of view. **Always on top** keeps pins visible and lets long pin lists scroll independently within half the pane. **Icon only** keeps the pin beside each folder and uses the normal sort order. Mounted folders, including network shares, keep their own sorting preference. Turn off **Settings → Show mounted folders first** to sort them alongside ordinary folders. Search results keep their relevance ranking.

In Details, **Folder/file split** defaults to **None** for one scrolling list. **Auto** adapts each pane independently as you resize it, putting folders beside files in wide panes and above them in narrow or tall panes. **Split vertically** puts folders on the left and files on the right. Left and Right move between lists at the closest visible row. **Split horizontally** puts folders above files. Each side scrolls independently and stays visible even when empty. Drag the gray divider to resize it for the current tab. Double-click to restore 40/60 for columns or 50/50 for rows. Small panes fall back to one list. Searches always use a single ranked list. Existing side-by-side settings carry over to **Split vertically**.

Press F5 or click Refresh to reread the folder. The refreshed pane briefly brightens in dark themes or dims in light themes.

Drag from a filename, icon or thumbnail to transfer files. Drag across blank space or metadata to draw a selection rectangle. Hold Shift to add to the selection or Ctrl to toggle items. Pause near the top or bottom to scroll within that section.

Click the current sort in the path bar. Select a field again to reverse its order. In the same menu drag column handles, click the eye to toggle a field, or use minus and plus to adjust widths. Name uses the remaining space. Narrow windows temporarily omit fields without altering your saved arrangement.

Drag the inspector’s left edge to resize it or double-click to reset. Select a folder and press Shift+Space to keep its contents open. Click inside the preview to give it keyboard focus. Ctrl+C and Ctrl+V work in either direction, as do drag and drop and the preview footer buttons. Tab returns focus to the file list. Double-click a preview entry to inspect it.

Code and text previews use **Gruvbox Dark** by default. Open **Settings → Syntax theme** or search for **Syntax theme** in the command palette. The picker shows the same code sample in each of 29 themes. Type to filter, then click a theme or use the arrow keys and Enter. Your choice applies to open previews across windows and persists across launches.

Drag over highlighted text and press Ctrl+C to copy. In fullscreen preview, move the pointer to the bottom to reveal the thumbnail strip. In the grid, hover over a video thumbnail and move horizontally to sample frames without sound on supported local SSDs.

Click the video image to play or pause and click the timeline to seek. Playback loads libmpv.so.2 on demand and stops when you close or replace the preview. Software rendering is limited to 1280 × 1080. EXE and DLL thumbnails read embedded icons from the first 64 MiB without launching the file. Files without a usable icon show the Windows 11 application window for EXEs or the document with gears for DLLs.

### Trash

Choose **Trash** in Places to browse the freedesktop Trash for your account and mounted local drives. Select an item and choose **Restore** to move it back. If the original path is occupied or its parent is missing, the item stays in Trash.

**Delete** moves items to Trash. **Shift+Delete** requests permanent deletion. In Trash, both shortcuts request permanent deletion. **Clear Trash** includes hidden and filtered items on all listed drives. Confirm with the button or **Ctrl+Enter**, or cancel with **Esc**. These confirmations stay enabled even if you turn off general safety checks.

### Archives

**Settings → Treat archives as** defaults to **Folders**. ZIP, 7z, RAR, TAR and other general-purpose archives appear with directories and follow the folder click preference. Choose **Files** to use the normal file opener. JARs, ISOs, application packages, EPUBs and comic books always keep their file behavior. Right-click **Open as archive** to browse these containers in NewFM.

Use Back to leave an archive. Copy entries out with the usual clipboard shortcuts, or paste into a writable archive. Nested archives support browsing and copying out. Copy a nested archive out before modifying it.

**Create archive** supports ZIP, 7z, TAR and TAR compressed with gzip, Zstandard, XZ or bzip2. The dialog estimates size in the background using up to 512 KiB of input. Estimates exclude encryption overhead. ZIP and 7z support AES-256 passwords, and 7z can hide filenames. Enable verification to read back the archive before publishing it. The 7z codec is built in. Other formats use libarchive.

### Rich previews

Press Space for the inspector or F11 for fullscreen. The preview follows your selection unless pinned.

| File | Interaction and dependencies |
| --- | --- |
| Audio | Click the waveform to start at that position. Use the play, mute and timeline controls or K, M, J and L. Symphonia streams the waveform, Lofty reads tags and libmpv plays the track. FFmpeg and ffprobe cover unsupported formats. Includes FLAC, MP3, WAV, AAC, M4A, Ogg, Opus, AIFF, WavPack and WMA. |
| Markdown | Read formatted headings, lists, tables, quotes and code blocks. Choose **Edit** or press **Ctrl+E** for the source and **Done** to return to reading. |
| GIF and WebP | The grid shows a still. The active inspector plays animations unless reduced motion is enabled. Large animations may use reduced resolution or loop only their first 600 frames or 300 million source pixels, whichever comes first. |
| PDFs | Scroll continuously or use Page Up and Page Down. An isolated Hayro worker renders PDFs up to 96 MiB and keeps the current document open for 15 seconds after the last request. Poppler GLib and poppler-utils provide compatibility fallbacks. |
| Office | Word, Excel, PowerPoint, RTF and OpenDocument use a private headless LibreOffice profile under Bubblewrap with networking disabled. Sheets use their print layout. Embedded thumbnails can appear before conversion finishes. If conversion fails, DOCX, XLSX, PPTX and OpenDocument support a size-limited, selectable, read-only text preview. |
| Models | Hover a thumbnail to move the light. In the inspector, drag to orbit, move the pointer to relight, scroll or pinch to zoom and double-click to reset. Supports OBJ, STL, COLLADA, GLB, glTF and 3MF, including multipart slicer projects, repeated components and build transforms. STEP, IGES and BREP use Open CASCADE’s DRAWEXE under Bubblewrap. FreeCAD files use their embedded thumbnail. |
| Graphics and fonts | JPEG, PNG, SVG, SVGZ, BMP, TIFF, QOI, EXR, HDR, DDS, TGA, ICO, PNM, JPEG 2000 and Farbfeld have native decoders. The built-in PSD and PSB reader supports merged grayscale and RGB images with 8 or 16 bits per channel and raw or PackBits compression. Other Photoshop composites, XCF, JPEG XL, camera RAW and other fallback formats depend on installed ImageMagick codecs. Krita and OpenRaster use embedded composites. TTF, OTF and TTC show a specimen rendered in the actual font. |
| Package icons | An isolated worker reads AppImage and Snap icons directly from SquashFS without mounting or running the package. Built-in support covers gzip, XZ, LZ4 and Zstandard. Optional fallbacks include unsquashfs and 7-Zip. |
| Books and archives | CBZ, CBR, CB7 and CBT show image pages. EPUB shows the cover or first image. Select and copy paths inside archive listings, including ZIP, TAR, JAR and 7z. ZIP, TAR, TAR.GZ, CBZ, CBT and EPUB have native readers. Other formats and unusual archives use bsdtar when available. |

On Arch Linux, optional host packages include `libreoffice-fresh` or `libreoffice-still`, `bubblewrap`, `opencascade`, `libarchive` and `util-linux`. Office and CAD conversion require working unprivileged user namespaces. External helpers are optional for startup. The AppImage uses host applications for Office and CAD.

3D previews use geometry with studio lighting. Materials, textures, animations and slicer settings are omitted. NewFM reads 3MF packages directly, with an 80 MiB combined limit on decompressed model parts. Mesh imports run in a separate process with memory and CPU limits. Each input buffer is limited to 80 MiB and the mesh to 800,000 triangles. The disk cache stores a compressed normal map for each thumbnail. Hovering relights its pixels without loading geometry. The inspector keeps the current mesh and rerasterizes only when the pose or zoom changes.

Preview data, including converted PDFs, lives under `$XDG_CACHE_HOME/newfm/thumbs-v1` (normally `~/.cache/newfm/thumbs-v1`). It is pruned toward 512 MiB on startup. Clearing this directory discards cached previews. Large, encrypted or unsupported inputs may show only a file icon. Audio playback remains available when waveform generation times out.

### Arranging panels

Drag a Places, folder, terminal or preview tab to an edge to split a pane, to the middle to group tabs, or onto a tab strip to reorder them. The highlighted area shows the drop target. Places starts as a compact tab on the left and uses the same compact width when docked on the right. Drag a divider to resize the panels or double-click to reset it.

Use the chevron in a side panel to collapse its entire tab group. Click the chevron again to restore its width and active tab, or click an icon on the collapsed strip to open that tab. **Ctrl+B** toggles the Places group or brings back a closed Places tab.

Tabs and the path bar use separate rows by default. Enable **Combine tabs and toolbar** in Settings to move the path and navigation controls into the tab row in wide panes. This works independently of **Folders and files**, including in custom layouts. Click an ancestor to navigate there, or click the current folder to edit the path. Drag the folder icon to move the tab. Ctrl+Tab and Ctrl+Shift+Tab cycle the tabs in the current group.

Right-click a place, bookmark, mounted drive, breadcrumb, or folder to open it in a new tab, pane, or window. Middle-click opens a tab directly. The searchable menu also lets you start a terminal there, copy the path, or add or remove a bookmark. **Open in new pane** respects the split direction and preserves existing panes. **Open folder in other pane** reuses the opposite side of a two-pane view.

Right-click a tab or use the layers button for **Panel layout**. **Move to new window** detaches the tab. Use the same menu to transfer a tab to another open window. Closing a secondary window docks its panels back into the main window. Closing the main window exits NewFM.

There is one preview across all windows. It follows the active file tab by default. Choose **Link preview to this tab** on a folder to keep following its selection while working elsewhere. **Follow active file tab** releases that link. Pinning holds an individual file instead.

Settings remembers where new terminal and preview panels open and whether to split folders below. The live arrangement lasts for the current session. **Reset layout** brings tabs back to the main window and restores the default panel positions.

### Editing text in the preview

Open a text preview with **Space**, then choose **Edit** or press **Ctrl+E**. The preview holds that file while you work. **Ctrl+S** saves, **Ctrl+Shift+S** creates a private copy and switches to it, and **Ctrl+W** or **Done** leaves the editor. Closing with unsaved changes offers Save, Discard and Cancel. Keep the app open until you save your draft.

The editor loads the whole file, even when the preview shows only the beginning. It accepts regular files up to 8 MiB in UTF-8 or BOM-marked UTF-16 and preserves the original encoding and LF or CRLF endings. Open the target of a symbolic link directly. Mixed endings, binary data and invalid text are rejected. If the file changes on disk or has hard links or set-ID bits, save to a new name to keep both versions. Save As never overwrites an existing file.

For a permission-denied save to a local file, NewFM first requests access through GVfs and Polkit. If that fails, the editor offers a masked password field for `sudoedit` or **Save as…**. The password goes to sudo over standard input. If sudoedit fails, Save As opens with a suggested path in Home. Cancelling returns to the draft. This fallback is specific to saving an existing document.

**Settings → Vim mode** enables a subset of Vim in the editor. Use Escape for Normal mode, `i` or `a` to insert, `v` or `V` for visual selections, counts and motions with `d`, `c` or `y`, and `p` to paste. Use `ci"` to change a quoted value or `di(` to delete the contents of parentheses. Search literal text with `/` or `?` and repeat with `n` or `N`. Commands include `:w`, `:wq`, `:saveas`, `:check`, `:q` and `:q!`. The last discards changes without confirmation.

Use the footer **Check** button or **Ctrl+Enter** to check the unsaved draft. Click a diagnostic to copy it. NewFM recognizes fstab, hosts, mkinitcpio, GRUB, kernel command lines, system and user units, rEFInd, systemd-boot, shell scripts, Python, JSON, TOML, XML, INI and desktop entries. It uses Bash syntax mode, Python's AST parser and `grub-script-check` for their respective formats. Standalone units also use `systemd-analyze verify` when installed. Boot and mount checks cover common structural mistakes. They cannot guarantee a successful boot or mount. Checks never apply the configuration.

### Restricted folders

Choose **Authorize** in a locked folder or folder preview to request an administrator listing. **Retry** checks your ordinary permissions again. Use the shield in the toolbar to return to normal access. NewFM keeps administrator listings out of its directory cache. Background scans, previews and launched programs run as your user.

Administrator access requires the GVfs admin backend and a running desktop Polkit agent. The agent may show its own authentication window.

A denied local create, rename, single-item move or single regular file copy can be reviewed and retried individually. Copies use private staging files and never replace an existing destination. NewFM skips administrator retries for known network shares, batch operations, recursive copies and trash.

### Properties

Right-click a file, folder or selection and choose **Properties**, or press **Alt+Enter**. **Access** edits Linux read, write and execute permissions. Use the grid, a preset or a three-digit octal mode such as `640`. A dash indicates mixed values. Applying changes to a folder leaves its contents alone. **Reset** discards edits, **Ctrl+Enter** applies them, and **Escape** cancels. Click a row under **Details** to copy its value.

For ELF programs and scripts with a shebang, **Launch** saves arguments, the working directory and a terminal preference for NewFM. Quote arguments containing spaces. Shell variables and wildcards stay literal. Relative working directories resolve from the program folder. These preferences are tied to the path, device and inode. They are stored as private, unencrypted files in the NewFM configuration directory. Avoid putting secrets in launch arguments.

### Programs and terminals

On recognized local SSDs, NewFM identifies ambiguous files from up to 4 KiB of their contents. The Type column and inspector show compact labels such as **ELF · x86-64**. A background worker caches results until the file changes. Open **Properties → Details** for a copyable description from the optional `file` utility. Network shares, hard drives and unknown storage skip these extra reads.

For ELF programs such as AppImages, hover over the row or focus it with the keyboard to reveal **Make executable**. This grants the owner execute permission without launching the program. A check mark fades once the change succeeds. Executable entries have a subtle accent tint. To revoke permission, open **Properties → Access**. Only enable executables you trust.

Open an executable to run it in its containing folder. The terminal appears on the first output to stdout or stderr. A command that finishes quickly leaves its output and exit code in the tab. If a program is silently waiting for input, open the dock with Ctrl+grave to reveal its tab.

In **Settings → Terminal when launching programs**, **On output** is the default. **Always** opens the terminal tab immediately, even for silent programs. **Don’t open** starts programs independently, with no terminal, input or output capture. Right-click an executable for the opposite launch mode just once. **Open with terminal** shows its tab immediately, even for a silent program. Both choices are also in the command palette when an executable is selected.

The terminal icon in the navigation toolbar opens a shell in that folder. Hiding the dock keeps sessions running. With a terminal focused, Ctrl+Shift+T creates a tab, Ctrl+Tab cycles tabs, Ctrl+Shift+D toggles a side-by-side split, Ctrl+Shift+V pastes and Ctrl+Shift+W closes the active tab. Drag the top edge to change the dock height or double-click it to reset. Ctrl+plus and Ctrl+minus change the terminal text size. Ctrl+0 restores the default size. In custom layouts Ctrl+Shift+D adds a terminal to the right.

When you close a running program’s tab or quit NewFM, **Detach** keeps it running and discards further output. **Terminate** stops it. Select **Remember my choice** to skip future prompts. Change this under **Settings → Closing a program tab**. This choice applies to programs launched from the file list. Commands typed into a shell share that shell’s session.

### File operations

Drag a sidebar heading to move its entire section. Drag a row to change its position within Places, Bookmarks or Storage. Expand **More volumes** to move drives between that group and the main storage list. NewFM saves the order. A drag that starts in the sidebar can only rearrange shortcuts. To copy files, drag them from a file list onto a sidebar destination.

**Settings → Common sense** is on by default. It blocks moving, renaming or trashing Home, its ancestors, system roots and mounted volumes. It asks before changing a bookmarked folder or Place, nesting neighboring folders, writing to sensitive system locations, and moving, renaming or trashing 100 or more items. Escape cancels and preserves cut items. Click the named action or use Ctrl+Enter to confirm. Disabling the setting leaves sidebar reordering and the usual collision and recursive-copy checks in place.

Create and rename directly in the file list. The icon, type, hidden status and collision warning follow the current name. Enter commits the name and Escape cancels. Drag the split divider to resize panes or double-click it to reset. Middle-click a folder to open it in a new tab. Drag a file into another pane to copy it. Right-click to search applicable actions.

Batch rename follows the visible sort order. Use `{n}` for the sequence number and `{name}` for the original stem. File extensions are preserved. Existing destinations block the batch. Operations are not transactional, so a later I/O error can leave partially completed work. Moves across filesystems are unsupported. Copy first and verify before removing originals.

## Storage and transfers

**AppImages** shows one row for NewFM, even when several windows and the background service are running. Click it to browse the mounted files for this window. Other AppImages with matching desktop entries and the same source also share a row. Short-lived launchers disappear before the list updates.

Click Storage or press Ctrl+Shift+D. Type a label, device, mount path, filesystem or category such as USB. Use the arrow keys and Enter to open a mount or request mounting. The sidebar shows available bytes. Hover for totals, or open Storage to compare drives. Capacity bars turn amber at 80% used, orange at 90% and red at 95%. The root filesystem and mounted /boot appear first, followed by removable media, network shares and other mounts. Expand More volumes for offline internal partitions.

NewFM watches kernel mount events, device nodes, udev records and desktop mounts. It caches lsblk output across free-space checks and rechecks the device inventory every 12 seconds to recover missed events. Block device actions require UDisks2 and the permissions of your desktop session. Mounting is explicit. Network entries are existing filesystem mounts or GVfs locations. NewFM does not scan the LAN or force unmounts. Active file operations block unmount requests.

Copy progress includes preparation, bytes written, item count, recent throughput and sync. The graph measures writes accepted by the OS. NewFM requests file and directory sync before reporting success. Unsupported sync requests produce a warning. Hardware and remote servers ultimately determine durability. Wait for a successful unmount before unplugging media. Stopping a copy keeps completed items and removes the current temporary file.

## Images and Git

Ctrl+E opens the image editor for static PNG, JPEG and WebP images up to 48 megapixels. Drag to crop, draw or add a line. For text, type a caption and click its position. Use Ctrl+Z and Ctrl+Shift+Z to undo and redo. Ctrl+S replaces the original. Ctrl+Shift+S saves a new file in the same folder and uses the extension to choose the format. Edits are applied at full resolution on save. Export re-encodes the pixels and can discard metadata, color profiles and transparency in JPEG. Use Save as to preserve the source.

Git integration is read-only. Tabs share automatic status snapshots for up to three seconds. Folder and Git directory notifications invalidate them. F5 and Ctrl+G request fresh status. The footer shows the branch and latest commit. Ignored items fade and changes are marked in the list. Ctrl+G shows staged, modified, conflicted and untracked paths, recent commits and linked worktrees. Select a file before opening History to scope the log. Open a worktree in a new tab from the worktree list.

## State and performance

Hovering or pausing on a selection for 115 ms can warm a folder snapshot, highlighted text, an image preview and nearby thumbnails. Automatic Git inspection and speculative reads require a recognized local SSD. Network, rotating and unknown storage still support explicit previews and Ctrl+G. Pinch keeps the grid column count stable during a gesture and reflows when it ends.

Settings and bookmarks live in `$XDG_CONFIG_HOME/newfm/settings.json` (default `~/.config/newfm`). Thumbnail files live under `$XDG_CACHE_HOME/newfm` (default `~/.cache/newfm`). The cache is pruned toward 512 MiB at startup. Decoded previews have separate bounded caches for rows and the inspector. Directory reads run in the background, with an initial batch for large directories and cached snapshots on return. The list and grid use virtual rows.

Sidebar discovery runs alongside window startup. NewFM caches which standard folders exist and the last reported capacities under `$XDG_CACHE_HOME/newfm`. It matches capacity bars against the live mount table before displaying them. Free space can briefly reflect the previous session while fresh measurements arrive. Unmounted devices come from live discovery.

The inspector loads 228 syntax definitions on demand. For longer files it publishes the first 72 highlighted lines while it processes the rest of the preview. It checks the filename, extension and first line, then falls back to plain text. It also handles UTF-16 with a byte order mark. Preview work runs off the UI thread and the eight most recent results are cached. Previews stop at 128 KiB or 2,000 lines, clip individual lines at 2,048 bytes and limit syntax styling to approximately 16,000 spans. Run `./newfm --syntax-licenses` for syntax and theme acknowledgements.

## Desktop builds and headless tests

```sh
scripts/desktop build
scripts/desktop test
scripts/desktop smoke
scripts/desktop dist                 # Optimized release pair in target/dist/
scripts/desktop update-test          # Also build a matching older test UI in target/dist/fixture/
scripts/desktop update-smoke         # Exercise retained and replacement windows on the builder
```

The scripts sync a source snapshot to the SSH host `computer` (override with `NEWFM_BUILDER`). Each job uses its own temporary source directory and a locked Cargo target cache under `~/.cache/newfm-build`. The builder tracks source contents for the application, launcher and vendored crates so reverting to older files also invalidates affected builds. Successful builds return both the release executable and its small launcher. The builder and client need compatible Linux architectures and libraries.

The distribution build embeds the display runtime and application module in the native executable. The AppImage mounts them as separate files. An in-place switch requires an exact match for the host, display runtime, Rust toolchain, dependency lockfile and shared resources. The native bootstrap can share read-only code pages between running instances. It checks the kernel seals and compares the contents with its own executable before loading them.

The smoke suite starts an isolated Sway compositor with a temporary home and real Wayland keyboard and pointer events. It exercises the palette, path picker, inline creation and rename, transfers, batch rename, media fallback, fuzzy search, navigation history, terminal input and session restoration, touchpad momentum, zoom, syntax highlighting and divider alignment. Screenshots return to `target/`. The builder needs Sway, grim, wtype, Fish, wl-clipboard, Git, Fontconfig, wayland-scanner, a C compiler, Python with JPEG 2000 support in Pillow, poppler-glib, LibreOffice, Bubblewrap, bsdtar and the media tools above. With MinGW installed the EXE test compiles a fixture with a known icon. The smoke build enables `ui-test` to inject pinch events at GPUI’s dispatch boundary. The executable copied back to the laptop is built separately without that feature.

### Font rendering internals

GPUI uses cosmic-text and HarfRust for shaping. Swash uses Skrifa for hinting, including the TrueType instruction interpreter and automatic hinting fallback. Hinting runs at the physical pixels per em before the outline is stretched for LCD scan conversion. Fractional advances and mark offsets survive shaping. The final origin uses four horizontal phases per physical pixel and a snapped baseline.

On an LCD cache miss the renderer rasterizes one three-times-wide alpha mask. A five-tap filter combines adjacent stripes, then mixes in 3/8 neutral coverage to limit colour fringes. Filtering adds up to one pixel of padding on each side of a glyph. GPUI stores the finished mask in its atlas. The WGPU shader selects channel order and applies contrast and gamma correction during blending. Grayscale, bitmap strikes and colour emoji keep their own paths.

Run `cargo run --release --example font_raster -- "DejaVu Sans"` to measure rasterization of printable ASCII at 12.5 px across all four phases. It reports the median of 41 passes and raw mask bytes. This excludes font discovery, shaping, GPU uploads, atlas packing and presentation.

### Startup benchmark

```sh
scripts/check-startup ./newfm --gpu radeon --runs 20 --strict
scripts/check-startup ./newfm --gpu nvidia --runs 20 --strict
```

This uses isolated temporary homes and displays. It requires Python 3, dbus-run-session, Sway, Hyprland with Lua configuration, kwin_wayland for the nested Hyprland display, XWayland and the selected Vulkan driver. Use `--session sway sway-x11` to run only Sway. The X11 cases use each compositor's own XWayland server. Use `--node` to select the headless Sway renderer, `--files` to change the folder size and `--idle` for the delay in seconds between standby readiness and activation.

The timer starts before spawning the launcher. It stops once WGPU submits the first visible frame and the compositor reports the new window. This excludes physical monitor scanout. The script verifies the GPU, row count and sidebar, and reports three fresh launches separately from warm launches. Each warm sample prepares its own renderer. Add `--input` to check inline file creation after the last timed launch using wtype on Wayland or xdotool on X11. With `--strict`, a warm sample with incomplete content or a time of 16 ms or more fails the run.

The EXE and DLL fallback images in `assets/windows` are Microsoft Windows 11 shell resources 3 and 154, respectively, from [Windows11-all-icons](https://github.com/FengZhen77/Windows11-all-icons/tree/main/shell32). Microsoft retains the rights to these images.

Filled Material Design Icons from Pictogrammers, version 7.4.47, are bundled under `assets/mdi` with their license.
