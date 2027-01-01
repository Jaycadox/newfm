# Tools

[NewFM](../README.md) · [Search](#system-search) · [Disk usage](#disk-usage) · [Tasks](#task-manager) · [Services](#service-manager) · [Packages](#packages) · [Steam and Wine](#steam-proton-and-wine) · [Boot media](#boot-media)

Open a tool from **Places → Tools** or **Ctrl+P**. Middle-click to put it beside the current folder. Drag its tab to dock it. Escape retraces jumps between tools and Ctrl+W closes the tab.

## System search

Press **Ctrl+Shift+F**. An empty query lists indexed items. Type a name or combine fuzzy words and filters. Each term must match. Quote phrases, prefix exclusions with `!`, use `*` for any string or `?` for one character. Sizes use powers of 1024.

| Try | Find |
| --- | --- |
| `path:Pictures ext:jpg` | JPEGs under a matching path |
| `"summer concert" type:audio,video` | Recordings with that phrase in their name |
| `*.jpg path:"Field notes" !path:/cache/` | Photographs outside cache folders |
| `type:archive size:1.5g..4g !ext:iso` | Archives in an inclusive size range, excluding ISOs |
| `type:code !test ext:rs,py` | Rust or Python files whose names omit “test” |

- **Enter** reveals a file or enters a folder. **Shift+Enter** opens a file. Middle-click reveals it in a new tab.
- **Ctrl+Space** previews a result. After selecting a row, Space works too. **Shift+Space** pins it. **Ctrl+F** returns to the query.
- **Ctrl+L** changes the search folder without losing the query. **F5** refreshes the local tree.
- **Ctrl-click** toggles a row. **Shift-click** extends a selection. **Ctrl+A** selects displayed results up to 10,000. Copy files with Ctrl+C or paths with Ctrl+Shift+C.

### Search inside files

Select **Contents** or press **Ctrl+G**. Narrow the upper field, for example with `ext:rs path:src`. Enter the text in the second field, review the file count and byte total, then press Enter. Use **Aa**, **Word** or `.*` for case, word or regular expression matching. Space previews the first matching line. Escape returns to the name results.

The scan reads local SSD files on demand. It skips symlinks, nested mounts, binary files and files over 8 MiB. **Caches** includes generated folders such as `.git` and `target`. Limit a search to 250,000 candidates and 16 GiB. Up to 10,000 matching files appear as the search runs. The service saves no excerpts. Run the search again to include later edits.

### What gets indexed

System search and Disk usage share a directory index. Automatic scans cover recognised internal SSDs, including eligible nested mounts. They skip symlink targets. All backing devices must qualify for supported encrypted, logical and multi-device volumes.

**Remember system index** saves names, sizes and file metadata in a private compressed cache on a local SSD. Folder views, path suggestions, file pickers and archive estimates can reuse it. NewFM checks the directory identity and timestamps before showing indexed listings, then checks current file metadata in the background. Settings shows its size. **Clear** removes the saved snapshot. Turning off the preference removes it and prevents future saves. The [background service](install.md#fast-startup) can maintain the index with no window open. Without it, opening either tool starts or reuses the index. Live updates use up to one eighth of the inotify allowance, capped at 65,536 watches. Refresh if a change outside those watches is missing.

For a **network share, hard disk or removable drive**, right-click its mount and choose **One-time index**. This needs a local SSD cache. A single stream reads metadata and backs off as response times rise.

| Action | Effect |
| --- | --- |
| Pause | Keeps progress. You can close the menu and return later. |
| Stop | Drops the unfinished scan, keeping the previous completed snapshot. |
| Restart NewFM | Checks the drive identity before continuing. A remounted drive without a persistent ID can need a new pass. |
| Refresh or Clear index | Replace the snapshot or remove it without changing the drive. |

The tools include a completed snapshot while that volume is mounted. Content searches and duplicate comparisons skip these mounts.

## Disk usage

Right-click a folder and choose **Disk usage** to start there. Expand the tree with Right, collapse with Left and go up with Backspace. Click a map block to drill down. Ctrl-click or Shift-click selects blocks without opening them. Hover highlights the matching row.

Switch between **Tree**, **Largest files** and **Duplicates** above the list. The first two reuse prepared row orders for the current folder and filter. **Largest files** ranks files recursively. **On disk** counts allocated blocks and charges hard links once. Turn it off for logical sizes. Reflinks, compression and snapshots can change the space a deletion frees.

**Duplicates** groups same-size files on local SSDs. Adjust the minimum size, review candidates and choose **Compare contents**. NewFM samples large files first, then computes BLAKE3 fingerprints for potential matches. It skips hard links, empty files, very sparse images and nested mounts. A comparison handles up to 250,000 candidates. Click a group number to select its members. You decide which copies to keep.

## Task manager

**Ctrl+Shift+Escape** opens Task manager. Click a column to sort. Switch between a list, grouped apps and the process tree. Left and Right collapse or expand groups. Search with `pid:123`, `parent:123` or `service:pipewire`.

![Process details and system graphs side by side](images/process.webp)

| View | What to look for |
| --- | --- |
| **Processes** | Select a process for its controls, files, threads and connections. Right-click a process or group to pause, end or force quit. Confirm on the same button within five seconds. Controls apply to your own processes. Click a service to manage it. |
| **Performance** | Click a graph for counters or the computer name for specifications, sensors and volumes. Hover for an earlier sample. Pause freezes the most recent 90 samples. Drag the divider beside the process graphs to resize them. |
| **Connections** | Inspect download and upload history. Click the socket count for live TCP rates by process. Click a process or service for details. Escape goes back. |
| **Startup** | Manage XDG desktop entries for your account. Disabling a system entry creates a per-user override. On systemd, the slowest service activations appear below. Click one to inspect it. |

**What’s using this?** on a file, folder or mount finds your processes with open paths there. Enter jumps to the owner. Use **Open files** to inspect access modes and reveal paths. This check can miss other users, mappings and inaccessible file descriptors. Always unmount before disconnecting a drive.

Settings can group applications, Wine prefixes, kernel threads and processes in the same service. **Group services** adds another level for **All**, **Core systemd** on systemd hosts, or **None**.

### Reading the graphs

- Process CPU uses 100% per logical CPU. Group memory can count shared pages more than once. Pressure is time stalled over the past ten seconds.
- **Energy** estimates a task’s share of busy CPU package or discrete GPU watts from activity counters. The inspector integrates measured intervals in mWh and estimates the share of battery drain while discharging. Idle power and missing counters are excluded. With no meter, the rating reflects CPU and GPU activity.
- GPU and VRAM depend on driver counters. NewFM uses NVML on active NVIDIA adapters and DRM client statistics where available. A dash means the counter is unavailable.
- Network totals use interface counters, excluding loopback. Per-process rates sample open TCP sockets, including loopback. Short-lived sockets can disappear between samples. UDP, inaccessible owners and unavailable counters show a dash.
- The orange line reads watts on its own scale. An integrated GPU’s power reading can include other parts of the package. **CPU power** can request temporary read-only access via GVfs.

For recurring access, enable the background service and choose **Settings → CPU power access → Grant**. This needs systemd 253 or later, a supported restricted package energy counter and a standard per-user runtime directory.

Administrator approval installs a `newfm-power-UID` socket and service. Systemd opens the listed counters read-only. The reader runs as your user, accepts no commands and exits after 12 seconds without samples. NewFM stores no password. Other administrative actions require their own approval. **Repair** tests an existing grant. **Revoke** removes both units, even with the background service off.

## Service manager

The list combines systemd, runit and OpenRC. User services appear first in blue. Sort by **Impact** for measured activation time. Parallel starts can overlap. Entries without measured durations stay blank. Select one to inspect its status, definition, logs and process where available. Right-click to review supported actions. Escape returns to the previous filter.

- **systemd** keeps starting a unit separate from enabling it at login or boot.
- **OpenRC** shows the runlevels containing a service. Click one to change just that membership.
- **runit** adds or removes a supervision link when enabling or disabling a service.

**Installed files** opens a browser for the package owning the definition. When there is no owner, **Service files** lists paths reported by the supervisor, such as the executable, unit and overrides.

## Packages

Flatpak shows app names and separates user and system installations. Browse the local AppStream catalog offline. **Search online** checks each enabled repository independently. Copy the package name in details for its exact ID.

Installed packages appear first in blue. Typing filters local results. **Search online** or **Ctrl+Enter** includes configured remote sources. Use the source tabs to narrow the same results. In **Updates**, choose **Check all sources**. A source failure leaves the other results available.

- **What installed this?** on a system file and **Package** on a process look up the owning package.
- **Files** browses an installed package’s paths on pacman, APT, RPM, XBPS, APK or Homebrew. Ctrl+Space previews and Enter reveals the real location. Records can outlive a file. Flatpak and Snap offer **Folder** for the deployment.
- Right-click a local Arch package, DEB, RPM, Flatpak bundle or reference to review installation. Only install files and build scripts you trust.

The available actions depend on the system tools. Backends include pacman, paru or yay for AUR, APT, DNF, XBPS, Zypper, APK, Portage, rpm-ostree, Flatpak, Snap, Homebrew, Nix profiles and Guix. Flatpak user and system installations stay separate.

A separate worker runs the package manager. View progress and approval requests in **Downloads & activity**. You can close and reopen NewFM during an operation. Logout, power loss or terminating the worker can still interrupt it. The package manager handles dependencies and signatures.

## Steam, Proton and Wine

NewFM reads local Steam configuration for native, Flatpak and Snap installations. Registered libraries appear in Places. **Proton & Wine** lists games, saved profiles, prefixes and runners. Sort or drag headers, right-click to configure columns and press F5 to refresh. Sleeping and network libraries wait until you open them.

Open an EXE or MSI normally, or right-click for **Windows launch options**. Automatic mode favours Steam for registered titles and Wine for utilities. Choose a direct runner to launch a particular executable in a game folder. **Run** uses the choices once and **Save profile** remembers them. **Forget** leaves the prefix intact.

To install a mod into a game, start the game through Steam once. Open the mod installer’s launch options, choose **Prefixes**, find the game and choose **Use**. Compatibility options cover GPU, frame cap, Wine architecture, virtual desktop, locale and working directory.

Select a missing runner to review its installation where supported. UMU may download Proton and the Steam runtime on first use. A prefix separates settings and components. Windows programs still inherit your user permissions.

## Boot media

**Writing to a device erases the entire drive, including other partitions.** To prepare a file instead, choose **Save image as…**.

1. Right-click an eligible volume and choose **Write disk image**, or right-click an ISO, IMG, RAW or DD file and choose **Create bootable media**. The device action needs a supported target.
2. Check the source. NewFM can read matching SHA-256 files on local SSDs. Use **Verify download** to enter a trusted digest. Gzip, XZ, Zstandard, bzip2 and single-image ZIP inputs can be expanded.
3. Review the model, path, capacity and mounts before typing the displayed confirmation. NewFM rechecks device identity and layout, requests a normal unmount and uses UDisks2 for exclusive access.
4. Keep the drive connected through flushing and full readback. Cancellation can leave incomplete media. Unmount any newly mounted partitions before removal.

Usual targets are removable USB drives and SD cards up to 512 GB. Fixed, oversized and sensitive devices require a separate launch with `newfm --allow-fixed-disks` and must already be unmounted. The override lasts one launch. System mounts, active swap, dependent mappings and read-only devices stay blocked. Blank write-once optical discs can use xorriso.

For supported Windows ISOs, **Windows installer** builds a bootable UEFI FAT32 partition. **Exact copy** preserves the source layout, which usually cannot boot a Windows ISO from USB. Preparation requires 7-Zip, Bubblewrap, cache space and wimlib for large WIM or ESD files. Optional Setup preferences request a local account or skipped TPM checks. Support varies by Windows build. Unsupported hardware may miss updates.
