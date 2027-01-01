# Working with files

[NewFM](../README.md) · [Shortcuts](#shortcuts) · [Layout](#layout) · [File operations](#file-operations) · [Archives](#archives) · [Terminals](#terminals) · [Appearance](#appearance)

## Shortcuts

| Keys in a file pane | Action |
| --- | --- |
| **Ctrl+P** · **Ctrl+,** | Find a command · Open Settings |
| **Ctrl+L** | Edit the path. Tab completes it and Ctrl+Enter opens it in the other pane. |
| **Type a name** · **/** · **Ctrl+F** | Filter this folder |
| **Ctrl+Shift+F** | [Search across folders](tools.md#system-search) |
| **Alt+Left** · **Alt+Right** | Go back · Go forward |
| **Alt+Up** · **Alt+Home** | Parent folder · Home |
| **Escape** | Step out of a menu, preview or search before going back |
| **Ctrl+T** · **Ctrl+W** · **Ctrl+Tab** | New tab · Close tab · Next tab |
| **F3** · **Tab** | Split the view · Switch file panes |
| **Ctrl+Shift+L** · **Ctrl+B** | Arrange panels · Toggle Places |
| **Ctrl+1** · **Ctrl+2** | Details · Thumbnails |
| **Ctrl+Shift+O** | Sort, choose and arrange columns |
| **Ctrl+plus** · **Ctrl+minus** · **Ctrl+0** | Zoom in · Zoom out · Reset |
| **Space** · **Shift+Space** · **F11** | [Preview](previews.md) · Pin preview · Fullscreen |
| **Ctrl+E** · **Alt+Enter** | Edit text or an image · Properties |
| **Ctrl+N** · **Ctrl+Shift+N** · **F2** | New file · New folder · Rename selection |
| **Ctrl+C** · **Ctrl+X** · **Ctrl+V** | Copy · Cut · Paste |
| **Ctrl+Shift+C** | Copy absolute paths as text |
| **Delete** · **Shift+Delete** | Move to Trash · Request permanent deletion |
| **Ctrl+D** · **Ctrl+H** · **F5** | Bookmark folder · Toggle hidden files · Refresh |
| **Ctrl+G** · **Ctrl+Shift+D** | Git · Storage |
| **Ctrl+grave** · **Ctrl+Shift+T** | Toggle the built-in terminal · Open an external terminal |
| **Ctrl+Shift+Escape** | [Task manager](tools.md#task-manager) |

When you filter a folder, **Enter** opens the highlighted result, including the first suggestion. **Space** adds a space to the query until you move the selection with the wheel or arrow keys. Then it previews the selected item. **Escape** clears the filter. A folder with just one visible item selects it for you.

## Layout

![A folder in Details view tiled beside poster thumbnails](images/panes.webp)

- **Open another view.** Middle-click a folder to open a tab. Right-click a place, mount, breadcrumb or folder for a new tab, pane or window.
- **Dock or detach.** Drag a tab to an edge to split, to the centre to group tabs, or along the strip to reorder them. Drag a folder tab by its icon. Right-click a tab for **Move to new window**. Closing a secondary window returns its panels to the main one.
- **Resize or collapse.** Drag dividers and double-click to reset them. The side chevron folds a whole group down to a strip of icons. **Reset layout** brings panels back to the main window.
- **Link a preview.** There is one preview across windows. It follows the active file tab until you choose **Link preview to this tab**. Choose **Follow active file tab** to release it. Shift+Space holds one item instead.
- **Arrange Places.** Drag section headings or row handles to reorder shortcuts. A drag starting in the sidebar only rearranges shortcuts. Drag from the file list onto a shortcut to copy files there.

### Views and sorting

Pictures and Videos start in thumbnail view. Each folder remembers your choice across panes. Pinch or Ctrl-scroll around the pointer to zoom. Details and thumbnails have separate zoom levels.

In Details, click the sort field or press **Ctrl+Shift+O**. Click a field again to reverse it. Drag the handles to reorder columns, toggle the eye to show or hide one and use minus or plus to resize it. Narrow panes temporarily hide fields.

| Setting | What it changes |
| --- | --- |
| **Folder/file split** | **None** keeps one list. **Auto** puts folders on the left in wide panes and above files in tall ones. You can also fix the orientation. Each side scrolls independently. Left and Right switch lists in a vertical split. |
| **Split when** | **Always** keeps both sides visible. **Only when needed** splits a scrolling list that contains both files and folders. |
| **Pinned folders** | **Scroll with list** puts pins first. **Always on top** keeps them visible. **Icon only** uses normal sorting. |
| **Show mounted folders first** | Places unpinned mount points ahead of other unpinned folders. Search keeps its own ranking. |
| **Combine tabs and toolbar** | Folds the editable path and controls into the tab row when there is room. Click an ancestor to visit it. |

## File operations

**Create.** Type `assets/winter/cover.jpg` after Ctrl+N. NewFM shows each existing or proposed folder as you go. Backspace retraces the path. End the name in `/` for a folder. Enter creates the missing parents and item. Escape leaves the filesystem untouched.

**Rename.** Select several files and press F2. For example, `Plate {n} - {name}` numbers the files in visible order and preserves their extensions. Review the previews before pressing Enter. Existing destination names block the batch. An I/O failure midway can leave some names changed.

**Select or drag.** Start on an icon, name or thumbnail to drag files. Start on blank space or metadata to draw a rectangle. Shift adds to the selection and Ctrl toggles items. Single-click opening is configured separately for files and folders. Under **Click on**, choose **Mouse up** (Default) or **Mouse down** (Advanced). On press, draggable names and icons select immediately and wait for release to open.

**Copy and move.** Cut and paste renames items on the same mount. Across mounts it syncs and verifies each copy before sending the original to Trash. If Trash is unavailable, both copies stay in place. Empty Trash to reclaim space. The progress graph measures writes accepted by the OS. NewFM requests file and directory sync before reporting success. Stopping keeps completed items and removes the current temporary file.

**Storage.** Press Ctrl+Shift+D to search devices, labels, mounts and filesystems. Enter opens the mount or requests mounting through UDisks2. Capacity bars change colour at 80%, 90% and 95% used. Active operations block unmounting. Wait for a successful unmount before disconnecting a drive. For a busy drive, try [What’s using this?](tools.md#task-manager).

**Trash.** Open Trash in Places to restore items from your account or mounted local drives. An occupied path or missing parent leaves the item in Trash. **Clear Trash** includes filtered and hidden items on every listed drive. In Trash, both deletion shortcuts request permanent deletion. Confirm with the named button or Ctrl+Enter.

**Common sense** is enabled by default. It protects Home, its ancestors, system roots and mounts. It asks before risky actions such as nesting neighbouring folders, changing a bookmark target or moving 100 items. Permanent deletion still requires confirmation if you turn it off.

## Archives

Press Enter on a ZIP, 7z, RAR or TAR to browse it. Use the normal copy and paste keys to take files out or add them to writable archives. Back leaves the archive. Copy a nested archive out before modifying it.

**Settings → Treat archives as** changes the default behaviour to **Files** or **Folders**. JARs, ISOs, packages, comics and EPUBs keep their file behaviour. Use **Open as archive** to look inside.

- **Extract here** unpacks entries directly. **Extract folder here** keeps a single top-level folder or creates one for loose entries. The two **to…** actions let you choose a destination and preview what will appear there.
- **Create archive** offers ZIP, 7z, TAR and TAR with gzip, Zstandard, XZ or bzip2. The size estimate samples up to 512 KiB and excludes encryption overhead. ZIP and 7z support AES-256 passwords. 7z can hide filenames. Enable verification to read the result back before publishing it.

## Permissions and programs

**Alt+Enter → Access** edits read, write and execute permissions. Enter an octal mode such as `640` or use the grid. A dash means mixed values. Changing a folder leaves its contents alone. Ctrl+Enter applies, Escape cancels. Click a value in **Details** to copy it.

On local SSDs, NewFM checks up to 4 KiB of ambiguous files for type information. **Make executable** grants the owner execute permission on recognised ELF programs such as AppImages. It leaves the program closed. Revoke the permission in **Access**. Only run software you trust.

**Launch** saves arguments, working directory and terminal preferences for an ELF executable or a script with a shebang. Quote arguments with spaces. Shell variables and wildcards stay literal. Launch settings are private, unencrypted and tied to the path, device and inode. Keep secrets out of arguments.

In a locked folder, **Authorize** requests a privileged listing via GVfs and a desktop Polkit agent. Use the shield to leave that view. NewFM keeps privileged lists out of its cache. Previews, background scans and launched programs run as your normal user. Some denied local operations can be retried individually. Network, recursive, batch and Trash operations skip this retry.

## Terminals

![Two terminal tabs split below a Git project](images/terminals.webp)

The terminal opens in the current folder. Drag files into it to insert their paths. Hiding the panel keeps sessions running. Drag the top edge to resize.

| With terminal focus | Action |
| --- | --- |
| Ctrl+Shift+T · Ctrl+Tab · Ctrl+Shift+W | New tab · Next tab · Close tab |
| Ctrl+Shift+D | Split side by side |
| Ctrl+Shift+V | Paste |
| Ctrl+plus · Ctrl+minus · Ctrl+0 | Change or reset text size |

**Terminal on launch** defaults to **On output**. Output on stdout or stderr reveals the tab. Press Ctrl+grave if a silent program is waiting for input. **Always** opens the tab immediately. **Don’t open** runs independently without capturing input or output. Right-click a program to override the choice once.

When closing a program tab, **Detach** keeps it running and discards later output. **Terminate** stops it. Change a remembered decision under **Closing a program tab**.

### Git

Ignored paths fade and changed paths carry status markers. **Ctrl+G** shows the branch, staged and unstaged changes, conflicts, untracked files, history and linked worktrees. Select a file or folder and press **Ctrl+Shift+G** to see its last change. File history follows renames. Click a commit to copy its full ID. Open a worktree in a new tab. Git inspection is read-only. Automatic checks run on recognised local SSDs. Use Ctrl+G elsewhere.

## Appearance

Press **Ctrl+,** to search settings. A reset arrow appears beside changed values. [Compare the themes](gallery.md#themes).

- **Interface theme** defaults to Graphite. The first accent follows the theme. Other swatches stay fixed. Code uses the interface background when the interface and syntax themes agree on light or dark mode.
- **Interface font** accepts any family. **Monospace font** controls code, text previews and terminals. Search, hover or scroll for a live preview. Click a family to adjust size, weight, italic, kerning, ligatures, slashed zero and tabular digits. Enter applies. Escape returns to the previous picker.
- **Font smoothing** defaults to Auto. Use RGB or BGR to correct a reported stripe order. Choose Gray on non-stripe OLEDs or resampled displays.
- **UI scale** runs from 75% to 175%. Click the percentage to reset. Wayland follows the scale of each output, including supported fractional scales. X11 may use one scale across outputs.
- **Transparency and blur** has separate sliders for files and tools, Places, tabs, previews, terminals and menus. Menu blur runs on the GPU. Desktop blur depends on the compositor. Stock Sway shows transparency alone.
