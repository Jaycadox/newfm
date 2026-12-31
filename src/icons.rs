use gpui::{AssetSource, SharedString};
use std::borrow::Cow;

pub struct Icons;
impl AssetSource for Icons {
    fn load(&self, path: &str) -> anyhow::Result<Option<Cow<'static, [u8]>>> {
        let bytes: &'static [u8] = match path {
            "icons/minus.svg" => include_bytes!("../assets/mdi/minus.svg"),
            "icons/eye-off.svg" => include_bytes!("../assets/mdi/eye-off.svg"),
            "icons/drag.svg" => include_bytes!("../assets/mdi/drag.svg"),
            "icons/arrow-up.svg" => include_bytes!("../assets/mdi/arrow-up.svg"),
            "icons/arrow-down.svg" => include_bytes!("../assets/mdi/arrow-down.svg"),
            "icons/arrow-left.svg" => include_bytes!("../assets/mdi/arrow-left.svg"),
            "icons/arrow-right.svg" => include_bytes!("../assets/mdi/arrow-right.svg"),
            "icons/chevron-left.svg" => include_bytes!("../assets/mdi/chevron-left.svg"),
            "icons/chevron-right.svg" => include_bytes!("../assets/mdi/chevron-right.svg"),
            "icons/check.svg" => include_bytes!("../assets/mdi/check.svg"),
            "icons/bookmark.svg" => include_bytes!("../assets/mdi/bookmark.svg"),
            "icons/eye.svg" => include_bytes!("../assets/mdi/eye.svg"),
            "icons/link.svg" => include_bytes!("../assets/mdi/link.svg"),
            "icons/pencil.svg" => include_bytes!("../assets/mdi/pencil.svg"),
            "icons/plus.svg" => include_bytes!("../assets/mdi/plus.svg"),
            "icons/folder.svg" => include_bytes!("../assets/mdi/folder.svg"),
            "icons/folder-open.svg" => include_bytes!("../assets/mdi/folder-open.svg"),
            "icons/folder-plus.svg" => include_bytes!("../assets/mdi/folder-plus.svg"),
            "icons/file.svg" => include_bytes!("../assets/mdi/file.svg"),
            "icons/file-plus.svg" => include_bytes!("../assets/mdi/file-plus.svg"),
            "icons/file-code.svg" => include_bytes!("../assets/mdi/file-code.svg"),
            "icons/file-image.svg" => include_bytes!("../assets/mdi/file-image.svg"),
            "icons/file-music.svg" => include_bytes!("../assets/mdi/file-music.svg"),
            "icons/play-circle.svg" => include_bytes!("../assets/mdi/play-circle.svg"),
            "icons/file-play.svg" => include_bytes!("../assets/mdi/file-video.svg"),
            "icons/download.svg" => include_bytes!("../assets/mdi/download.svg"),
            "icons/music.svg" => include_bytes!("../assets/mdi/music.svg"),
            "icons/image.svg" => include_bytes!("../assets/mdi/image.svg"),
            "icons/film.svg" => include_bytes!("../assets/mdi/film.svg"),
            "icons/monitor.svg" => include_bytes!("../assets/mdi/monitor.svg"),
            "icons/trash-2.svg" => include_bytes!("../assets/mdi/delete.svg"),
            "icons/command.svg" => include_bytes!("../assets/mdi/console-line.svg"),
            "icons/check-check.svg" => include_bytes!("../assets/mdi/check-all.svg"),
            "icons/terminal.svg" => include_bytes!("../assets/mdi/console.svg"),
            "icons/columns-2.svg" => include_bytes!("../assets/mdi/view-split-vertical.svg"),
            "icons/panel-left.svg" => include_bytes!("../assets/mdi/page-layout-sidebar-left.svg"),
            "icons/panel-right.svg" => {
                include_bytes!("../assets/mdi/page-layout-sidebar-right.svg")
            }
            "icons/panels-top-left.svg" => include_bytes!("../assets/mdi/view-dashboard.svg"),
            "icons/arrow-left-right.svg" => include_bytes!("../assets/mdi/swap-horizontal.svg"),
            "icons/hard-drive.svg" => include_bytes!("../assets/mdi/harddisk.svg"),
            "icons/list.svg" => include_bytes!("../assets/mdi/view-list.svg"),
            "icons/grid-2x2.svg" => include_bytes!("../assets/mdi/view-grid.svg"),
            "icons/clipboard-paste.svg" => include_bytes!("../assets/mdi/clipboard-text.svg"),
            "icons/copy.svg" => include_bytes!("../assets/mdi/content-copy.svg"),
            "icons/scissors.svg" => include_bytes!("../assets/mdi/content-cut.svg"),
            "icons/settings.svg" => include_bytes!("../assets/mdi/cog.svg"),
            "icons/search.svg" => include_bytes!("../assets/mdi/magnify.svg"),
            "icons/house.svg" => include_bytes!("../assets/mdi/home.svg"),
            "icons/files.svg" => include_bytes!("../assets/mdi/file-multiple.svg"),
            "icons/file-text.svg" => include_bytes!("../assets/mdi/file-document.svg"),
            "icons/file-archive.svg" => include_bytes!("../assets/mdi/zip-box.svg"),
            "icons/file-symlink.svg" => include_bytes!("../assets/mdi/file-link.svg"),
            "icons/x.svg" => include_bytes!("../assets/mdi/close.svg"),
            "icons/refresh-cw.svg" => include_bytes!("../assets/mdi/refresh.svg"),
            "icons/corner-down-right.svg" => {
                include_bytes!("../assets/mdi/subdirectory-arrow-right.svg")
            }
            "icons/folder-code.svg" => include_bytes!("../assets/mdi/code-tags.svg"),

            "icons/language-c.svg" => include_bytes!("../assets/mdi/language-c.svg"),
            "icons/language-cpp.svg" => include_bytes!("../assets/mdi/language-cpp.svg"),
            "icons/language-csharp.svg" => include_bytes!("../assets/mdi/language-csharp.svg"),
            "icons/language-css3.svg" => include_bytes!("../assets/mdi/language-css3.svg"),
            "icons/language-fortran.svg" => include_bytes!("../assets/mdi/language-fortran.svg"),
            "icons/language-go.svg" => include_bytes!("../assets/mdi/language-go.svg"),
            "icons/language-haskell.svg" => include_bytes!("../assets/mdi/language-haskell.svg"),
            "icons/language-html5.svg" => include_bytes!("../assets/mdi/language-html5.svg"),
            "icons/language-java.svg" => include_bytes!("../assets/mdi/language-java.svg"),
            "icons/language-javascript.svg" => {
                include_bytes!("../assets/mdi/language-javascript.svg")
            }
            "icons/language-kotlin.svg" => include_bytes!("../assets/mdi/language-kotlin.svg"),
            "icons/language-lua.svg" => include_bytes!("../assets/mdi/language-lua.svg"),
            "icons/language-markdown.svg" => include_bytes!("../assets/mdi/language-markdown.svg"),
            "icons/language-php.svg" => include_bytes!("../assets/mdi/language-php.svg"),
            "icons/language-python.svg" => include_bytes!("../assets/mdi/language-python.svg"),
            "icons/language-r.svg" => include_bytes!("../assets/mdi/language-r.svg"),
            "icons/language-ruby.svg" => include_bytes!("../assets/mdi/language-ruby.svg"),
            "icons/language-rust.svg" => include_bytes!("../assets/mdi/language-rust.svg"),
            "icons/language-swift.svg" => include_bytes!("../assets/mdi/language-swift.svg"),
            "icons/language-typescript.svg" => {
                include_bytes!("../assets/mdi/language-typescript.svg")
            }
            "icons/react.svg" => include_bytes!("../assets/mdi/react.svg"),
            "icons/vuejs.svg" => include_bytes!("../assets/mdi/vuejs.svg"),
            "icons/sass.svg" => include_bytes!("../assets/mdi/sass.svg"),
            "icons/bash.svg" => include_bytes!("../assets/mdi/bash.svg"),
            "icons/code-json.svg" => include_bytes!("../assets/mdi/code-json.svg"),
            "icons/file-cog.svg" => include_bytes!("../assets/mdi/file-cog.svg"),
            "icons/script-text.svg" => include_bytes!("../assets/mdi/script-text.svg"),
            "icons/database.svg" => include_bytes!("../assets/mdi/database.svg"),
            "icons/xml.svg" => include_bytes!("../assets/mdi/xml.svg"),
            "icons/git.svg" => include_bytes!("../assets/mdi/git.svg"),
            "icons/graphql.svg" => include_bytes!("../assets/mdi/graphql.svg"),
            "icons/file-delimited.svg" => include_bytes!("../assets/mdi/file-delimited.svg"),
            "icons/docker.svg" => include_bytes!("../assets/mdi/docker.svg"),
            "icons/file-document.svg" => include_bytes!("../assets/mdi/file-document.svg"),
            "icons/console.svg" => include_bytes!("../assets/mdi/console.svg"),
            "icons/microsoft-windows.svg" => include_bytes!("../assets/mdi/microsoft-windows.svg"),
            "icons/pin.svg" => include_bytes!("../assets/mdi/pin.svg"),
            "icons/pin-off.svg" => include_bytes!("../assets/mdi/pin-off.svg"),
            "icons/pause.svg" => include_bytes!("../assets/mdi/pause.svg"),
            "icons/play.svg" => include_bytes!("../assets/mdi/play.svg"),
            "icons/volume-high.svg" => include_bytes!("../assets/mdi/volume-high.svg"),
            "icons/volume-off.svg" => include_bytes!("../assets/mdi/volume-off.svg"),
            "icons/replay.svg" => include_bytes!("../assets/mdi/replay.svg"),
            "icons/fullscreen.svg" => include_bytes!("../assets/mdi/fullscreen.svg"),
            "icons/fullscreen-exit.svg" => include_bytes!("../assets/mdi/fullscreen-exit.svg"),
            "icons/source-branch.svg" => include_bytes!("../assets/mdi/source-branch.svg"),
            "icons/source-commit.svg" => include_bytes!("../assets/mdi/source-commit.svg"),
            "icons/source-repository.svg" => include_bytes!("../assets/mdi/source-repository.svg"),
            "icons/history.svg" => include_bytes!("../assets/mdi/history.svg"),
            "icons/crop.svg" => include_bytes!("../assets/mdi/crop.svg"),
            "icons/draw.svg" => include_bytes!("../assets/mdi/draw.svg"),
            "icons/vector-line.svg" => include_bytes!("../assets/mdi/vector-line.svg"),
            "icons/format-text.svg" => include_bytes!("../assets/mdi/format-text.svg"),
            "icons/undo.svg" => include_bytes!("../assets/mdi/undo.svg"),
            "icons/redo.svg" => include_bytes!("../assets/mdi/redo.svg"),
            "icons/content-save.svg" => include_bytes!("../assets/mdi/content-save.svg"),
            "icons/content-save-plus.svg" => include_bytes!("../assets/mdi/content-save-plus.svg"),
            _ => return gpui::assets::Assets.load(path),
        };
        Ok(Some(Cow::Borrowed(bytes)))
    }
    fn list(&self, path: &str) -> anyhow::Result<Vec<SharedString>> {
        gpui::assets::Assets.list(path)
    }
}
