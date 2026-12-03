//! Embedded SVG assets bundled with the UI crate.
//!
//! GPUI's [`gpui::svg`] element loads its shape from the app's [`AssetSource`] by
//! path, then tints it with the element's `text_color` (the colors declared
//! inside the SVG are ignored — only the alpha coverage matters). Every UI icon
//! ships as an SVG here instead of a font glyph, so rendering never depends on a
//! platform font being matched correctly (which broke on some platforms).

use std::borrow::Cow;

use gpui::{AssetSource, Result, SharedString};

/// Declares the embedded icon SVGs.
///
/// For each entry it emits a `pub const` holding the asset path (so call sites
/// and [`crate::IconName`] can reference icons by name) and embeds the file
/// bytes at compile time. The generated `ICON_ASSETS` table backs
/// [`Assets::load`]/[`Assets::list`], so adding an icon is a single line here
/// plus the matching file under `assets/icons/`.
macro_rules! icon_assets {
    ($(($name:ident, $path:literal)),* $(,)?) => {
        $(
            #[doc = concat!("Asset path of `", $path, "`.")]
            pub const $name: &str = $path;
        )*

        const ICON_ASSETS: &[(&str, &[u8])] = &[
            $(($path, include_bytes!(concat!("../../../assets/", $path))),)*
        ];
    };
}

icon_assets! {
    (CHEVRON_RIGHT, "icons/chevron-right.svg"),
    (CHEVRON_DOWN, "icons/chevron-down.svg"),
    (CHEVRON_UP, "icons/chevron-up.svg"),
    (DRAG_HAND, "icons/drag-hand.svg"),
    (FORMAT_UNDO, "icons/format-undo.svg"),
    (FORMAT_REDO, "icons/format-redo.svg"),
    (FORMAT_ALIGN_LEFT, "icons/format-align-left.svg"),
    (FORMAT_ALIGN_CENTER, "icons/format-align-center.svg"),
    (FORMAT_ALIGN_RIGHT, "icons/format-align-right.svg"),
    (FORMAT_LIST_BULLET, "icons/format-list-bullet.svg"),
    (FORMAT_LIST_NUMBERED, "icons/format-list-numbered.svg"),
    (FORMAT_INDENT_MORE, "icons/format-indent-more.svg"),
    (FORMAT_INDENT_LESS, "icons/format-indent-less.svg"),
    (INBOX, "icons/inbox.svg"),
    (SEND, "icons/send.svg"),
    (FILE_PEN, "icons/file-pen.svg"),
    (TRASH, "icons/trash.svg"),
    (TRIANGLE_EXCLAMATION, "icons/triangle-exclamation.svg"),
    (ARCHIVE, "icons/archive.svg"),
    (STAR, "icons/star.svg"),
    (STAR_FILLED, "icons/star-filled.svg"),
    (PALETTE, "icons/palette.svg"),
    (FLAG, "icons/flag.svg"),
    (REPLY, "icons/reply.svg"),
    (REPLY_ALL, "icons/reply-all.svg"),
    (FORWARD, "icons/forward.svg"),
    (CARET_DOWN, "icons/caret-down.svg"),
    (CARET_RIGHT, "icons/caret-right.svg"),
    (PRINT, "icons/print.svg"),
    (ROTATE_LEFT, "icons/rotate-left.svg"),
    (PEN_TO_SQUARE, "icons/pen-to-square.svg"),
    (SEARCH, "icons/search.svg"),
    (SETTINGS, "icons/settings.svg"),
    (REFRESH, "icons/refresh.svg"),
    (CIRCLE_USER, "icons/circle-user.svg"),
    (PAPERCLIP, "icons/paperclip.svg"),
    (ENVELOPE, "icons/envelope.svg"),
    (SIDEBAR, "icons/sidebar.svg"),
    (FILTER, "icons/filter.svg"),
    (ELLIPSIS, "icons/ellipsis.svg"),
    (FOLDER, "icons/folder.svg"),
    (SHIELD_HALVED, "icons/shield-halved.svg"),
    (SHIELD, "icons/shield.svg"),
    (CHECK, "icons/check.svg"),
    (XMARK, "icons/xmark.svg"),
    (PLUS, "icons/plus.svg"),
    (MINUS, "icons/minus.svg"),
    (MAGNIFYING_GLASS_PLUS, "icons/magnifying-glass-plus.svg"),
    (MAGNIFYING_GLASS_MINUS, "icons/magnifying-glass-minus.svg"),
    (WINDOW_MINIMIZE, "icons/window-minimize.svg"),
    (WINDOW_MAXIMIZE, "icons/window-maximize.svg"),
    (WINDOW_RESTORE, "icons/window-restore.svg"),
    (FILE, "icons/file.svg"),
    (FILE_IMAGE, "icons/file-image.svg"),
    (FILE_PDF, "icons/file-pdf.svg"),
    (FILE_ZIPPER, "icons/file-zipper.svg"),
    (FILE_AUDIO, "icons/file-audio.svg"),
    (FILE_VIDEO, "icons/file-video.svg"),
    (FILE_LINES, "icons/file-lines.svg"),
    (IMAGE, "icons/image.svg"),
    (SIGNATURE, "icons/signature.svg"),
    (LINK, "icons/link.svg"),
    (GOOGLE, "icons/google.svg"),
    (MICROSOFT, "icons/microsoft.svg"),
    (APPLE, "icons/apple.svg"),
    (YAHOO, "icons/yahoo.svg"),
}

/// Asset source that serves the UI crate's embedded SVGs. Register it once with
/// `gpui::Application::new().with_assets(ui::Assets)` before opening windows.
pub struct Assets;

impl AssetSource for Assets {
    fn load(&self, path: &str) -> Result<Option<Cow<'static, [u8]>>> {
        Ok(ICON_ASSETS
            .iter()
            .find(|(asset_path, _)| *asset_path == path)
            .map(|(_, bytes)| Cow::Borrowed(*bytes)))
    }

    fn list(&self, _path: &str) -> Result<Vec<SharedString>> {
        Ok(ICON_ASSETS
            .iter()
            .map(|(asset_path, _)| SharedString::from(*asset_path))
            .collect())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn loads_every_embedded_icon() {
        for (path, _) in ICON_ASSETS {
            let bytes = Assets
                .load(path)
                .expect("load must not error")
                .unwrap_or_else(|| panic!("missing asset bytes for {path}"));
            assert!(!bytes.is_empty(), "{path} is empty");
            assert!(bytes.starts_with(b"<svg"), "{path} is not an SVG document");
        }
    }

    #[test]
    fn unknown_path_is_none() {
        assert!(Assets.load("icons/does-not-exist.svg").unwrap().is_none());
    }

    #[test]
    fn list_reports_every_icon() {
        let listed = Assets.list("").unwrap();
        assert_eq!(listed.len(), ICON_ASSETS.len());
    }
}
