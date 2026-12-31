use gpui::{AssetSource, SharedString};
use std::borrow::Cow;

pub struct Icons;
impl AssetSource for Icons {
    fn load(&self, path: &str) -> anyhow::Result<Option<Cow<'static, [u8]>>> {
        let bytes: &'static [u8] = match path {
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

            _ => return gpui::assets::Assets.load(path),
        };
        Ok(Some(Cow::Borrowed(bytes)))
    }
    fn list(&self, path: &str) -> anyhow::Result<Vec<SharedString>> {
        gpui::assets::Assets.list(path)
    }
}
