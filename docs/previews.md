# Previews, editing and conversion

[NewFM](../README.md) · [Gallery](gallery.md#previews) · [Text editor](#text-editor) · [Images](#images) · [SQLite](#sqlite) · [Convert](#convert)

Press **Space** on a selection, or hover an item and press Space when nothing is selected. Drag the edge to resize the preview. **Shift+Space** pins the item while you browse. **F11** fills the window. Move the pointer to the bottom to show the filmstrip and use Left and Right to cycle through files.

For a folder, click inside the preview to give it focus. **Ctrl+C**, **Ctrl+V** and drag and drop work in either direction. Tab returns to the file list. A preview can also [follow a particular tab](files.md#layout) from another window.

## What you can preview

| Format | Controls and requirements |
| --- | --- |
| Video | Click to play, drag on the timeline to seek. On supported local SSDs, move across a thumbnail to sample frames silently. Playback uses libmpv. |
| Audio | Click the waveform to seek. **K** pauses, **M** mutes, **J** and **L** seek five seconds. These keys work for video too. Symphonia and Lofty handle waveforms and tags, with FFmpeg and ffprobe as fallbacks. |
| PDF | Scroll across pages. Page Up and Page Down work in a focused or fullscreen preview. The built-in Hayro worker handles files up to 96 MiB, with Poppler fallbacks. |
| Office | Word, Excel, PowerPoint, RTF and OpenDocument use headless LibreOffice in Bubblewrap with networking disabled. Sheets use print layout. For many modern formats a selectable text fallback is available. |
| Markdown | Read headings, tables, lists, quotes and code blocks. Ctrl+E switches to source. |
| 3D | Drag to orbit, move to relight, scroll or pinch to zoom and double-click to reset. Hover over a thumbnail to move the light. Supports OBJ, STL, COLLADA, GLB, glTF and 3MF. |
| CAD | STEP, IGES and BREP use Open CASCADE’s DRAWEXE with Bubblewrap. FreeCAD previews use the embedded thumbnail. |
| Graphics | Common raster formats, SVG, SVGZ, EXR, HDR, DDS, JPEG 2000 and many merged PSD or PSB images decode directly. Krita and OpenRaster use embedded composites. RAW, XCF and other formats can use ImageMagick codecs. |
| Animation | The grid uses a still. GIF and animated WebP play in the active preview unless reduced motion is enabled. Large animations may be downscaled or shortened. |
| Fonts | TTF, OTF and TTC show a specimen rendered in the selected font. |
| Books and archives | CBZ, CBR, CB7 and CBT show pages. EPUB shows a cover or first image. Browse [archive contents](files.md#archives) or copy paths from the listing. |
| Applications | NewFM can read AppImage and Snap icons without mounting or launching them. EXE and DLL files use embedded icons where available. |

Office and CAD helpers need working unprivileged user namespaces, including with the AppImage. Open **Doctor** in the command palette to check providers.

The model preview shows geometry under studio lighting. It reads 3MF components and transforms but omits textures, materials, animation and slicer settings. Imports run in an isolated worker with limits of 80 MiB per input buffer, 80 MiB of decompressed 3MF parts and 800,000 triangles. Cached thumbnail normals let the light move without reopening the model.

## Text editor

Press **Ctrl+E** on a selected file to start editing directly. Select text in a preview and press **Ctrl+C** to copy it. Syntax detection uses the filename, extension and first line. **Settings → Syntax theme** previews the available palettes. The default is Gruvbox Dark.

| Keys | Action |
| --- | --- |
| Ctrl+E | Open the whole file in the editor |
| Ctrl+S | Save |
| Ctrl+Shift+S | Save to a new file and switch to it |
| Ctrl+Enter | Check the draft, where supported |
| Ctrl+W | Leave the editor, with a prompt for unsaved changes |

In **Save as**, type a path or press **Ctrl+O** to browse. **Use name** fills the field. Press Enter to save. Escape backs out without losing your draft.

Previews stop at 128 KiB or 2,000 lines. The editor accepts regular UTF-8 and BOM-marked UTF-16 files up to 8 MiB. It preserves encoding and LF or CRLF endings. Open a symlink’s target directly. Mixed line endings, invalid text and binary files are rejected.

If the file changed on disk, has hard links or carries set-ID bits, use **Save as**. It refuses to overwrite another file. If a local save is denied, NewFM tries GVfs and Polkit, then offers a masked password prompt for `sudoedit`. If that fails, Save as suggests a location under Home. Cancel to return to the draft.

### Vim and diagnostics

**Settings → Vim mode** enables a subset of Vim. Escape enters Normal mode. Use `i` or `a` to insert, `v` or `V` for visual selection and `d`, `c`, `y` and `p` to edit. Try `ci"` for a quoted value or `di(` inside parentheses. Search with `/` or `?` and repeat with `n` or `N`. Commands include `:w`, `:wq`, `:saveas`, `:check`, `:q` and `:q!`. The last discards unsaved changes.

The **Check** button reads the draft without applying it. It recognises fstab, hosts, mkinitcpio, GRUB, kernel arguments, systemd units, rEFInd, systemd-boot, shell, Python, JSON, TOML, XML, INI and desktop entries. Some checks use Bash, Python’s AST parser, `grub-script-check` or `systemd-analyze verify`. Click a diagnostic to copy it. Structural checks cannot guarantee a successful boot or mount.

## Images

![Cropping a mountain landscape in NewFM](images/crop.webp)

**Ctrl+E** edits static PNG, JPEG and WebP images up to 48 megapixels. Drag to crop, draw or add a line. Type a caption and click to position it. Use **Ctrl+Z** and **Ctrl+Shift+Z** to undo or redo.

**Ctrl+S** replaces the original. **Ctrl+Shift+S** creates a copy. Enter a name or path, or press **Ctrl+O** to browse to another folder. The new extension selects PNG, JPEG or WebP. NewFM applies edits at full resolution. Re-encoding can discard metadata and colour profiles. JPEG also discards transparency.

## SQLite

Press Space, choose a table and click a column to sort. Click a cell to copy its displayed value. **Ctrl+F** filters rows, including up to 256 columns off screen. **Schema** shows keys, defaults, indexes and links to referenced tables. **Copy SQL** copies the definition.

**Export** sends the table and filter to Convert. CSV, TSV, JSON and JSON Lines include complete values from all matching rows. Binary data uses a `0x` prefix in delimited files and a `$hex` object in JSON.

The reader opens ordinary tables read-only, skips views, virtual tables and generated columns, and disables extensions. Expensive queries can time out. Refresh to return to the first table.

## Convert

Right-click a file or a group of the same kind, choose **Convert**, then pick a format. The preview toolbar targets the displayed file. **Ctrl+F** changes the format. **Convert as…** or **Ctrl+S** chooses a new destination. **Ctrl+Enter** starts the export.

| Goal | How |
| --- | --- |
| Trim or crop video | Set start and end on the timeline or type exact times. Drag on the preview to crop. Select an encoder for these changes. |
| Change containers | **Copy streams** repacks the full video and selected soundtrack if the new container supports both codecs. |
| Extract audio or a frame | Choose an audio format for the soundtrack, or PNG or JPEG for a still at the start time. Choose a track, remove sound, mix to mono or normalise to −16 LUFS. |
| Meet a size limit | Sizes apply per output. JPEG adjusts quality before dimensions. Video uses a bitrate budget and two passes where supported. Oversized results are discarded. |
| Export pages | Choose one PDF page, **All** or a range such as `1, 3–6, 9-`. A set produces numbered images in a new folder. Long edge goes up to 4,096 pixels. |
| Keep animation | GIF, WebP and APNG can preserve the repeat count through cropping or resizing. Choose **Loop**, **Once** or **First frame** to override it. |
| Convert data | JSON, JSON Lines, TOML, CSV and TSV conversions run locally in NewFM. |

Outputs are staged beside the destination. **Number copies** keeps conflicting names separate. **Skip** leaves them alone. Cancelling a batch keeps completed files. Video and audio export require a host FFmpeg with the chosen encoders, even if the AppImage can play the source. Office export uses LibreOffice in Bubblewrap. PDF text extraction uses pdftotext.
