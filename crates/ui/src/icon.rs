use crate::prelude::*;
use gpui::{size, svg, Transformation};

/// Sizes available for [`Icon`].
#[derive(Debug, Clone, Copy, PartialEq, Default)]
pub enum IconSize {
    /// 10px.
    XXSmall,
    /// 12px.
    XSmall,
    /// 14px.
    #[default]
    Small,
    /// 16px.
    Medium,
}

impl IconSize {
    /// Square footprint of the rendered icon.
    pub(crate) fn px(self) -> Pixels {
        match self {
            IconSize::XXSmall => px(10.0),
            IconSize::XSmall => px(12.0),
            IconSize::Small => px(14.0),
            IconSize::Medium => px(16.0),
        }
    }
}

/// Set of icons used by BGMail.
///
/// Each icon is an SVG embedded in the binary (see [`crate::Assets`]) and
/// rendered with [`gpui::svg`], which tints it with the icon's color. SVGs are
/// used instead of a glyph font so rendering never depends on a platform font
/// being matched correctly. The enum abstracts the concrete asset path, so the
/// call sites stay stable if an icon's artwork is swapped in the future.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum IconName {
    FormatUndo,
    FormatRedo,
    FormatAlignLeft,
    FormatAlignCenter,
    FormatAlignRight,
    FormatListBullet,
    FormatListNumbered,
    FormatIndentMore,
    FormatIndentLess,
    DragHand,
    Inbox,
    Sent,
    Drafts,
    Trash,
    Junk,
    Archive,
    Star,
    StarFilled,
    Palette,
    Flag,
    Reply,
    ReplyAll,
    Forward,
    /// Print a message.
    Print,
    /// Bring a message back from the Trash.
    Restore,
    Compose,
    /// Send action (compose toolbar). Shares the paper-plane artwork with
    /// [`IconName::Sent`] but names the action distinctly from the Sent mailbox.
    Send,
    Search,
    Settings,
    Refresh,
    ChevronRight,
    ChevronDown,
    ChevronUp,
    /// Small solid triangle saying a button opens a menu.
    CaretDown,
    /// The same triangle, saying a menu entry opens a submenu.
    CaretRight,
    Account,
    Attachment,
    Mail,
    Sidebar,
    Filter,
    More,
    Folder,
    Shield,
    ShieldSolid,
    Plus,
    Minus,
    /// A page shown larger than its actual size.
    ZoomIn,
    /// A page shown smaller than its actual size.
    ZoomOut,
    Check,
    /// Dismiss / clear (search field, etc.).
    Clear,
    /// Window caption: minimize.
    WindowMinimize,
    /// Window caption: maximize.
    WindowMaximize,
    /// Window caption: restore (un-maximize).
    WindowRestore,
    /// Attachment of an unknown type.
    File,
    /// Image attachment.
    FileImage,
    /// PDF attachment.
    FilePdf,
    /// Archive attachment (zip, tar, …).
    FileArchive,
    /// Audio attachment.
    FileAudio,
    /// Video attachment.
    FileVideo,
    /// Text / document attachment.
    FileText,
    /// Image put in the text.
    Image,
    /// Signature of a message.
    Signature,
    /// Link in the text.
    Link,
    /// Brands of the mail services, when adding an account.
    Google,
    Microsoft,
    Apple,
    Yahoo,
}

impl IconName {
    /// Whether it points along the text, and is mirrored where that goes right to left.
    fn follows_text(self) -> bool {
        matches!(
            self,
            IconName::FormatUndo
                | IconName::FormatRedo
                | IconName::FormatListBullet
                | IconName::FormatIndentMore
                | IconName::FormatIndentLess
                | IconName::Reply
                | IconName::ReplyAll
                | IconName::Forward
                | IconName::Send
                | IconName::Sent
                | IconName::ChevronRight
                | IconName::CaretRight
                | IconName::Sidebar
        )
    }

    /// Asset path of the icon's SVG, resolvable by [`crate::Assets`].
    pub fn path(self) -> &'static str {
        match self {
            IconName::FormatUndo => crate::FORMAT_UNDO,
            IconName::FormatRedo => crate::FORMAT_REDO,
            IconName::FormatAlignLeft => crate::FORMAT_ALIGN_LEFT,
            IconName::FormatAlignCenter => crate::FORMAT_ALIGN_CENTER,
            IconName::FormatAlignRight => crate::FORMAT_ALIGN_RIGHT,
            IconName::FormatListBullet => crate::FORMAT_LIST_BULLET,
            IconName::FormatListNumbered => crate::FORMAT_LIST_NUMBERED,
            IconName::FormatIndentMore => crate::FORMAT_INDENT_MORE,
            IconName::FormatIndentLess => crate::FORMAT_INDENT_LESS,
            IconName::DragHand => crate::DRAG_HAND,
            IconName::Inbox => crate::INBOX,
            IconName::Sent => crate::SEND,
            IconName::Drafts => crate::FILE_PEN,
            IconName::Trash => crate::TRASH,
            IconName::Junk => crate::TRIANGLE_EXCLAMATION,
            IconName::Archive => crate::ARCHIVE,
            IconName::Star => crate::STAR,
            IconName::StarFilled => crate::STAR_FILLED,
            IconName::Palette => crate::PALETTE,
            IconName::Flag => crate::FLAG,
            IconName::Reply => crate::REPLY,
            IconName::ReplyAll => crate::REPLY_ALL,
            IconName::Forward => crate::FORWARD,
            IconName::CaretDown => crate::CARET_DOWN,
            IconName::CaretRight => crate::CARET_RIGHT,
            IconName::Print => crate::PRINT,
            IconName::Restore => crate::ROTATE_LEFT,
            IconName::Compose => crate::PEN_TO_SQUARE,
            IconName::Send => crate::SEND,
            IconName::Search => crate::SEARCH,
            IconName::Settings => crate::SETTINGS,
            IconName::Refresh => crate::REFRESH,
            IconName::ChevronRight => crate::CHEVRON_RIGHT,
            IconName::ChevronDown => crate::CHEVRON_DOWN,
            IconName::ChevronUp => crate::CHEVRON_UP,
            IconName::Account => crate::CIRCLE_USER,
            IconName::Attachment => crate::PAPERCLIP,
            IconName::Mail => crate::ENVELOPE,
            IconName::Sidebar => crate::SIDEBAR,
            IconName::Filter => crate::FILTER,
            IconName::More => crate::ELLIPSIS,
            IconName::Folder => crate::FOLDER,
            IconName::Shield => crate::SHIELD_HALVED,
            IconName::ShieldSolid => crate::SHIELD,
            IconName::Check => crate::CHECK,
            IconName::Clear => crate::XMARK,
            IconName::Plus => crate::PLUS,
            IconName::Minus => crate::MINUS,
            IconName::ZoomIn => crate::MAGNIFYING_GLASS_PLUS,
            IconName::ZoomOut => crate::MAGNIFYING_GLASS_MINUS,
            IconName::WindowMinimize => crate::WINDOW_MINIMIZE,
            IconName::WindowMaximize => crate::WINDOW_MAXIMIZE,
            IconName::WindowRestore => crate::WINDOW_RESTORE,
            IconName::File => crate::FILE,
            IconName::FileImage => crate::FILE_IMAGE,
            IconName::Image => crate::IMAGE,
            IconName::Link => crate::LINK,
            IconName::Google => crate::GOOGLE,
            IconName::Microsoft => crate::MICROSOFT,
            IconName::Apple => crate::APPLE,
            IconName::Yahoo => crate::YAHOO,
            IconName::Signature => crate::SIGNATURE,
            IconName::FilePdf => crate::FILE_PDF,
            IconName::FileArchive => crate::FILE_ZIPPER,
            IconName::FileAudio => crate::FILE_AUDIO,
            IconName::FileVideo => crate::FILE_VIDEO,
            IconName::FileText => crate::FILE_LINES,
        }
    }
}

/// A themed icon.
#[derive(IntoElement)]
pub struct Icon {
    name: IconName,
    size: IconSize,
    color: Color,
    group_hover: Option<(SharedString, Color)>,
}

impl Icon {
    /// Creates a new icon.
    pub fn new(name: IconName) -> Self {
        Self {
            name,
            size: IconSize::default(),
            color: Color::default(),
            group_hover: None,
        }
    }

    /// Sets the icon size.
    pub fn size(mut self, size: IconSize) -> Self {
        self.size = size;
        self
    }

    /// Sets the icon's semantic color.
    pub fn color(mut self, color: Color) -> Self {
        self.color = color;
        self
    }

    /// Color of the icon while the element with group `group` is hovered.
    pub fn group_hover_color(mut self, group: impl Into<SharedString>, color: Color) -> Self {
        self.group_hover = Some((group.into(), color));
        self
    }
}

impl RenderOnce for Icon {
    fn render(self, window: &mut Window, cx: &mut App) -> impl IntoElement {
        let color = self.color.hsla(cx);
        let side = self.size.px();
        let mirrored = window.right_to_left() && self.name.follows_text();
        svg()
            .flex_none()
            .w(side)
            .h(side)
            .path(self.name.path())
            .text_color(color)
            .when(mirrored, |el| {
                el.with_transformation(Transformation::scale(size(-1.0, 1.0)))
            })
            .when_some(self.group_hover, |el, (group, color)| {
                let color = color.hsla(cx);
                el.group_hover(group, move |style| style.text_color(color))
            })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::Assets;
    use gpui::AssetSource;

    /// Every icon variant, so coverage tests can iterate over the full set.
    const ALL: [IconName; 67] = [
        IconName::CaretRight,
        IconName::CaretDown,
        IconName::Print,
        IconName::Restore,
        IconName::DragHand,
        IconName::FormatUndo,
        IconName::FormatRedo,
        IconName::FormatAlignLeft,
        IconName::FormatAlignCenter,
        IconName::FormatAlignRight,
        IconName::FormatListBullet,
        IconName::FormatListNumbered,
        IconName::FormatIndentMore,
        IconName::FormatIndentLess,
        IconName::Inbox,
        IconName::Sent,
        IconName::Drafts,
        IconName::Trash,
        IconName::Junk,
        IconName::Archive,
        IconName::Star,
        IconName::StarFilled,
        IconName::Palette,
        IconName::Flag,
        IconName::Reply,
        IconName::ReplyAll,
        IconName::Forward,
        IconName::Compose,
        IconName::Send,
        IconName::Search,
        IconName::Settings,
        IconName::Refresh,
        IconName::ChevronRight,
        IconName::ChevronDown,
        IconName::ChevronUp,
        IconName::Account,
        IconName::Attachment,
        IconName::Mail,
        IconName::Sidebar,
        IconName::Filter,
        IconName::More,
        IconName::Folder,
        IconName::Shield,
        IconName::Plus,
        IconName::Minus,
        IconName::ZoomIn,
        IconName::ZoomOut,
        IconName::ShieldSolid,
        IconName::Check,
        IconName::Clear,
        IconName::WindowMinimize,
        IconName::WindowMaximize,
        IconName::WindowRestore,
        IconName::File,
        IconName::FileImage,
        IconName::FilePdf,
        IconName::FileArchive,
        IconName::FileAudio,
        IconName::FileVideo,
        IconName::FileText,
        IconName::Image,
        IconName::Signature,
        IconName::Link,
        IconName::Google,
        IconName::Microsoft,
        IconName::Apple,
        IconName::Yahoo,
    ];

    #[test]
    fn every_icon_points_to_an_svg_asset() {
        for name in ALL {
            let path = name.path();
            assert!(
                path.ends_with(".svg"),
                "{name:?} path is not an SVG: {path}"
            );
        }
    }

    /// The asset source must be able to resolve every icon's SVG. This is what
    /// keeps the font-free icons from regressing into the "tofu"/blank state the
    /// glyph font used to cause when it failed to match on a platform.
    #[test]
    fn every_icon_resolves_to_embedded_bytes() {
        for name in ALL {
            let bytes = Assets
                .load(name.path())
                .expect("load must not error")
                .unwrap_or_else(|| panic!("{name:?} has no embedded SVG at {}", name.path()));
            assert!(
                bytes.starts_with(b"<svg"),
                "{name:?} asset is not an SVG document"
            );
        }
    }

    #[test]
    fn only_what_points_along_the_text_is_mirrored() {
        assert!(IconName::Reply.follows_text());
        assert!(IconName::ChevronRight.follows_text());
        assert!(!IconName::Search.follows_text());
        assert!(!IconName::FormatAlignLeft.follows_text());
    }

    #[test]
    fn star_variants_use_distinct_assets() {
        assert_ne!(IconName::Star.path(), IconName::StarFilled.path());
    }

    #[test]
    fn shield_variants_use_distinct_assets() {
        assert_ne!(IconName::Shield.path(), IconName::ShieldSolid.path());
    }

    #[test]
    fn sizes_are_distinct_and_ascending() {
        assert!(IconSize::XXSmall.px() < IconSize::XSmall.px());
        assert!(IconSize::XSmall.px() < IconSize::Small.px());
        assert!(IconSize::Small.px() < IconSize::Medium.px());
    }
}
