//! The formatting toolbar of a rich editor, as in Gmail: undo, font, size, B/I/U,
//! color, alignment, lists, indent, links and images. The compose window and the signature
//! editor each put one next to their [`TextArea`].

use std::io::Cursor;
use std::path::{Path, PathBuf};

use gpui::{
    AnyElement, App, ClickEvent, Context, Corner, Entity, EventEmitter, Focusable, FontWeight,
    KeyDownEvent, MouseButton, PathPromptOptions, Render, Subscription, Task, Window,
};
use theme::{ActiveTheme, MAIL_TEXT_COLORS};
use ui::prelude::*;
use ui::{
    font_for_family, Align, Button, ButtonStyle, Color, ContextMenu, FontFamily, Icon, IconButton,
    IconName, IconSize, InlineImage, Label, LabelSize, ListKind, TextArea, TextAreaEvent,
    TextInput, TextSize, Tooltip, MAX_INDENT,
};

use crate::attachments::human_size;
use crate::html_import::can_link;
use crate::locale::{ActiveLanguage, Key, Language};
use crate::settings::input_box;

/// Widest an image goes in at, in CSS pixels (a mail's usual width); a wider file
/// shows scaled down, its proportions kept.
pub const MAX_IMAGE_WIDTH: u32 = 600;

/// Most pixels an image put in the text may have: a small file can hold a huge
/// picture (a decompression bomb), and showing it means decoding it.
pub const MAX_IMAGE_PIXELS: u64 = 40_000_000;

/// Width of the font menu's label, in pixels: the same whatever the font, so the toolbar
/// never grows (the longest default, Russian's "Без засечек", takes 77); a longer name
/// ends in "…".
pub(crate) const FAMILY_LABEL_WIDTH: f32 = 84.0;

/// Name of a font in the menu; the fonts' own names aren't translated.
pub(crate) fn family_label(family: FontFamily, language: Language) -> &'static str {
    match family {
        FontFamily::Sans => Key::FormatSansSerif.tr(language),
        FontFamily::Serif => Key::FormatSerif.tr(language),
        FontFamily::Mono => Key::FormatFixedWidth.tr(language),
        FontFamily::Wide => Key::FormatWide.tr(language),
        FontFamily::Narrow => Key::FormatNarrow.tr(language),
        FontFamily::ComicSans => "Comic Sans MS",
        FontFamily::Garamond => "Garamond",
        FontFamily::Georgia => "Georgia",
        FontFamily::Tahoma => "Tahoma",
        FontFamily::Trebuchet => "Trebuchet MS",
        FontFamily::Verdana => "Verdana",
    }
}

/// A dropdown of the formatting toolbar.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum FormatMenu {
    Font,
    Size,
    Color,
    Align,
    Link,
    ImageSize,
}

/// Why a picked image didn't go in the text.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ImageError {
    /// Over the bar's limit, in bytes.
    TooLarge(usize),
    /// Not PNG, JPEG or GIF.
    Unsupported,
    /// More than [`MAX_IMAGE_PIXELS`].
    TooManyPixels,
    Unreadable(String),
}

impl ImageError {
    pub fn message(&self, language: Language) -> String {
        match self {
            ImageError::TooLarge(limit) => format!(
                "{} {}",
                Key::FormatImageTooLarge.tr(language),
                human_size(*limit as u64, language)
            ),
            ImageError::Unsupported => Key::FormatImageUnsupported.tr(language).to_string(),
            ImageError::TooManyPixels => Key::FormatImageTooManyPixels.tr(language).to_string(),
            ImageError::Unreadable(detail) => Key::FormatImageUnreadable.with(language, &detail),
        }
    }
}

/// The file at `path` as an image of the text (see [`inline_image`]).
pub fn read_inline_image(path: &Path, max_bytes: usize) -> Result<InlineImage, ImageError> {
    let unreadable = |error: std::io::Error| ImageError::Unreadable(error.to_string());
    let size = std::fs::metadata(path).map_err(unreadable)?.len();
    if size > max_bytes as u64 {
        return Err(ImageError::TooLarge(max_bytes));
    }
    let data = std::fs::read(path).map_err(unreadable)?;
    let name = path
        .file_name()
        .map(|name| name.to_string_lossy().into_owned())
        .unwrap_or_default();
    inline_image(name, data, max_bytes)
}

/// `data` as an image of the text: PNG, JPEG or GIF only, which every mail client
/// shows (Outlook doesn't show WebP), at most `max_bytes` and [`MAX_IMAGE_PIXELS`],
/// at most [`MAX_IMAGE_WIDTH`] wide, sized as it shows once turned as its EXIF says
/// (a phone's portrait photo is stored on its side).
pub fn inline_image(
    name: String,
    data: Vec<u8>,
    max_bytes: usize,
) -> Result<InlineImage, ImageError> {
    if data.len() > max_bytes {
        return Err(ImageError::TooLarge(max_bytes));
    }
    let format = image::guess_format(&data).map_err(|_| ImageError::Unsupported)?;
    let mime_type = match format {
        image::ImageFormat::Png => "image/png",
        image::ImageFormat::Jpeg => "image/jpeg",
        image::ImageFormat::Gif => "image/gif",
        _ => return Err(ImageError::Unsupported),
    };
    let unreadable = |error: image::ImageError| ImageError::Unreadable(error.to_string());
    let mut decoder = image::ImageReader::with_format(Cursor::new(&data), format)
        .into_decoder()
        .map_err(unreadable)?;
    let (width, height) = image::ImageDecoder::dimensions(&decoder);
    if u64::from(width) * u64::from(height) > MAX_IMAGE_PIXELS {
        return Err(ImageError::TooManyPixels);
    }
    let orientation = image::ImageDecoder::orientation(&mut decoder)
        .unwrap_or(image::metadata::Orientation::NoTransforms);
    drop(decoder);
    let (width, height) = if turns_sideways(orientation) {
        (height, width)
    } else {
        (width, height)
    };
    let (width, height) = shown_size(width, height);
    Ok(InlineImage::new(name, mime_type, data, width, height))
}

/// Whether `orientation` shows the picture a quarter turn from how it is stored.
fn turns_sideways(orientation: image::metadata::Orientation) -> bool {
    use image::metadata::Orientation::*;
    matches!(
        orientation,
        Rotate90 | Rotate270 | Rotate90FlipH | Rotate270FlipH
    )
}

/// `width`×`height` narrowed to [`MAX_IMAGE_WIDTH`], keeping the proportions.
fn shown_size(width: u32, height: u32) -> (u32, u32) {
    if width <= MAX_IMAGE_WIDTH {
        return (width.max(1), height.max(1));
    }
    let height = (u64::from(height) * u64::from(MAX_IMAGE_WIDTH) / u64::from(width)).max(1);
    (MAX_IMAGE_WIDTH, u32::try_from(height).unwrap_or(u32::MAX))
}

/// `data` pasted from the clipboard as an image of the text (see [`inline_image`]).
/// One of a kind mail clients don't show (a WebP copied from a page, a BMP) goes in as
/// PNG.
fn pasted_image(data: Vec<u8>, max_bytes: usize) -> Result<InlineImage, ImageError> {
    let name = |data: &[u8]| {
        let extension = match image::guess_format(data) {
            Ok(image::ImageFormat::Jpeg) => "jpg",
            Ok(image::ImageFormat::Gif) => "gif",
            _ => "png",
        };
        format!("image.{extension}")
    };
    match image::guess_format(&data) {
        Ok(image::ImageFormat::Png | image::ImageFormat::Jpeg | image::ImageFormat::Gif)
        | Err(_) => inline_image(name(&data), data, max_bytes),
        Ok(format) => {
            let mut reader = image::ImageReader::with_format(Cursor::new(&data), format);
            let mut limits = image::Limits::default();
            // Four bytes a pixel, as decoded.
            limits.max_alloc = Some(MAX_IMAGE_PIXELS * 4);
            reader.limits(limits);
            let decoded = reader.decode().map_err(|_| ImageError::Unsupported)?;
            let mut png = Vec::new();
            decoded
                .write_to(&mut Cursor::new(&mut png), image::ImageFormat::Png)
                .map_err(|error| ImageError::Unreadable(error.to_string()))?;
            inline_image(name(&png), png, max_bytes)
        }
    }
}

/// Whether the file at `path` is a picture the text can show, by its extension.
pub fn is_inline_image_file(path: &Path) -> bool {
    path.extension().is_some_and(|extension| {
        ["png", "jpg", "jpeg", "gif"]
            .iter()
            .any(|known| extension.eq_ignore_ascii_case(known))
    })
}

/// The size `image` shows at when `width` wide, its proportions kept and never wider
/// than it goes in at.
fn size_at_width(image: &InlineImage, width: u32) -> (u32, u32) {
    let (best_width, best_height) =
        inline_image(image.name.clone(), image.data.to_vec(), usize::MAX)
            .map_or((image.width, image.height), |best| {
                (best.width, best.height)
            });
    if width >= best_width {
        return (best_width, best_height);
    }
    let height = u64::from(best_height) * u64::from(width) / u64::from(best_width);
    (width, u32::try_from(height).unwrap_or(u32::MAX).max(1))
}

/// Where a link typed as `typed` goes: an address as it is, `mailto:` for an e-mail
/// one and `https://` for one without a scheme, as Gmail completes it. `None` when it
/// is none of them.
fn link_target(typed: &str) -> Option<String> {
    let typed = typed.trim();
    if typed.is_empty() || typed.contains(char::is_whitespace) {
        return None;
    }
    if can_link(typed) {
        return Some(typed.to_string());
    }
    if let [address] = mail_core::valid_addresses(typed).as_slice() {
        return Some(format!("mailto:{}", address.email));
    }
    let host = typed.split(['/', '?', '#']).next().unwrap_or_default();
    let (name, port) = host.split_once(':').unwrap_or((host, ""));
    let is_host = (name.contains('.') || name == "localhost")
        && !name.starts_with('.')
        && !name.ends_with('.')
        && !name.contains('@')
        && port.chars().all(|digit| digit.is_ascii_digit());
    is_host.then(|| format!("https://{typed}"))
}

/// What the bar tells its owner.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum FormatBarEvent {
    /// A picked image couldn't go in; the message is localized.
    ImageFailed(String),
}

/// The toolbar of one editor.
pub struct FormatBar {
    editor: Entity<TextArea>,
    /// Dropdown open.
    menu: Option<FormatMenu>,
    max_image_bytes: usize,
    /// The link popover's fields.
    link_text: Entity<TextInput>,
    link_address: Entity<TextInput>,
    /// The address typed isn't one.
    link_invalid: bool,
    /// Pasted and dropped images being read.
    loading_images: usize,
    _loads: Vec<Task<()>>,
    /// A file dialog is open, or the picked file being read.
    picking_image: bool,
    _image_task: Option<Task<()>>,
    _subscriptions: [Subscription; 2],
}

impl EventEmitter<FormatBarEvent> for FormatBar {}

impl FormatBar {
    /// A bar for `editor`; it follows the editor's caret to show its formatting.
    pub fn new(editor: Entity<TextArea>, max_image_bytes: usize, cx: &mut Context<Self>) -> Self {
        let subscriptions = [
            cx.observe(&editor, |_, _, cx| cx.notify()),
            cx.subscribe(&editor, |this, _, event: &TextAreaEvent, cx| {
                if let TextAreaEvent::ImagePasted(data) = event {
                    this.paste_image(data.clone(), cx);
                }
            }),
        ];
        Self {
            editor,
            menu: None,
            max_image_bytes,
            link_text: cx.new(|cx| TextInput::new("", cx)),
            link_address: cx.new(|cx| TextInput::new("", cx)),
            link_invalid: false,
            loading_images: 0,
            _loads: Vec::new(),
            picking_image: false,
            _image_task: None,
            _subscriptions: subscriptions,
        }
    }

    /// Whether a dropdown is open (its owner catches the clicks around it).
    pub fn menu_open(&self) -> bool {
        self.menu.is_some()
    }

    pub fn close_menu(&mut self, cx: &mut Context<Self>) {
        if self.menu.take().is_some() {
            cx.notify();
        }
    }

    /// Forgets an image still being picked or read: the text it was for is gone.
    pub fn cancel_image(&mut self) {
        self._image_task = None;
        self.picking_image = false;
        self._loads.clear();
        self.loading_images = 0;
    }

    /// Whether a pasted or dropped image is still being read: the text lacks it.
    pub fn images_loading(&self) -> bool {
        self.loading_images > 0
    }

    fn paste_image(&mut self, data: Vec<u8>, cx: &mut Context<Self>) {
        let max_bytes = self.max_image_bytes;
        self.load_images(move || vec![pasted_image(data, max_bytes)], cx);
    }

    /// Puts the pictures at `paths` (dropped on the text) at the caret.
    pub fn insert_image_files(&mut self, paths: Vec<PathBuf>, cx: &mut Context<Self>) {
        let max_bytes = self.max_image_bytes;
        self.load_images(
            move || {
                paths
                    .iter()
                    .map(|path| read_inline_image(path, max_bytes))
                    .collect()
            },
            cx,
        );
    }

    /// Runs `read` off the UI thread and puts what it gives at the caret.
    fn load_images(
        &mut self,
        read: impl FnOnce() -> Vec<Result<InlineImage, ImageError>> + Send + 'static,
        cx: &mut Context<Self>,
    ) {
        if self.loading_images == 0 {
            self._loads.clear();
        }
        self.loading_images += 1;
        cx.notify();
        let read = cx.background_spawn(async move { read() });
        self._loads.push(cx.spawn(async move |this, cx| {
            let images = read.await;
            let _ = this.update(cx, |this, cx| {
                this.loading_images -= 1;
                for image in images {
                    this.put_image(image, cx);
                }
                cx.notify();
            });
        }));
    }

    /// Opens the link popover on the link at the caret or the selected text, as
    /// Gmail's Ctrl+K.
    pub fn open_link(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let area = self.editor.read(cx);
        let (text, address) = match area.link_at_caret() {
            Some((range, href)) => (area.content()[range].to_string(), href),
            None => (
                area.selected_text().replace(ui::IMAGE_CHAR, ""),
                String::new(),
            ),
        };
        // A selected address links to itself.
        let address = if address.is_empty() && link_target(&text).is_some() {
            text.trim().to_string()
        } else {
            address
        };
        let language = cx.language();
        let first = if text.is_empty() {
            self.link_text.clone()
        } else {
            self.link_address.clone()
        };
        for (input, placeholder, content) in [
            (&self.link_text, Key::FormatLinkText, text),
            (&self.link_address, Key::FormatLinkAddress, address),
        ] {
            input.update(cx, |input, cx| {
                input.set_placeholder(placeholder.tr(language));
                input.set_content(content, cx);
            });
        }
        self.link_invalid = false;
        self.menu = Some(FormatMenu::Link);
        window.focus(&first.focus_handle(cx));
        cx.notify();
    }

    /// Puts the popover's link in the text; an address without a text shows itself.
    fn apply_link(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let address = self.link_address.read(cx).content().trim().to_string();
        let Some(href) = link_target(&address) else {
            self.link_invalid = true;
            window.focus(&self.link_address.focus_handle(cx));
            cx.notify();
            return;
        };
        let text = self.link_text.read(cx).content().trim().to_string();
        let text = if text.is_empty() { address } else { text };
        self.format_body(window, cx, |area, cx| area.insert_link(&text, &href, cx));
    }

    /// Whether an image is still being picked or read.
    #[cfg(test)]
    pub fn image_pending(&self) -> bool {
        self.picking_image
    }

    #[cfg(test)]
    pub fn start_image_for_tests(&mut self) {
        self._image_task = Some(Task::ready(()));
        self.picking_image = true;
    }

    /// Picks an image file and puts it at the caret, read off the UI thread.
    fn pick_image(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.menu = None;
        // A dialog is already open (or its file being read): a second would drop it.
        if self.picking_image {
            return;
        }
        self.picking_image = true;
        let paths = cx.prompt_for_paths(PathPromptOptions {
            files: true,
            directories: false,
            multiple: false,
            prompt: None,
        });
        let max_bytes = self.max_image_bytes;
        self._image_task = Some(cx.spawn_in(window, async move |this, cx| {
            let path = match paths.await {
                Ok(Ok(Some(paths))) => paths.into_iter().next(),
                _ => None,
            };
            let read = match path {
                Some(path) => Some(
                    cx.background_executor()
                        .spawn(async move { read_inline_image(&path, max_bytes) })
                        .await,
                ),
                None => None,
            };
            let _ = this.update_in(cx, |this, window, cx| {
                // Picked, failed or cancelled: the button works again.
                this.picking_image = false;
                if let Some(read) = read {
                    this.finish_image(read, window, cx);
                }
            });
        }));
    }

    fn finish_image(
        &mut self,
        read: Result<InlineImage, ImageError>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let inserted = read.is_ok();
        self.put_image(read, cx);
        if inserted {
            window.focus(&self.editor.focus_handle(cx));
        }
    }

    fn put_image(&mut self, read: Result<InlineImage, ImageError>, cx: &mut Context<Self>) {
        match read {
            Ok(image) => self
                .editor
                .update(cx, |area, cx| area.insert_image(image, cx)),
            Err(error) => cx.emit(FormatBarEvent::ImageFailed(error.message(cx.language()))),
        }
    }

    /// Runs `apply` on the editor and keeps typing there: the toolbar's clicks must
    /// not take the caret away.
    fn format_body(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
        apply: impl FnOnce(&mut TextArea, &mut Context<TextArea>),
    ) {
        self.menu = None;
        self.editor.update(cx, apply);
        window.focus(&self.editor.focus_handle(cx));
        cx.notify();
    }

    fn toggle_format_menu(&mut self, menu: FormatMenu, cx: &mut Context<Self>) {
        self.menu = (self.menu != Some(menu)).then_some(menu);
        cx.notify();
    }

    /// The tools, on one row that wraps in a narrow window.
    fn render_bar(
        &self,
        language: Language,
        window: &Window,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let colors = cx.theme().colors();
        let border = colors.border;
        let area = self.editor.read(cx);
        let format = area.format();
        let (can_undo, can_redo) = (area.can_undo(), area.can_redo());
        let icon = |id: &'static str,
                    label: Key,
                    shortcut: Option<(&str, &str)>,
                    icon: IconName,
                    active: bool,
                    enabled: bool,
                    cx: &mut Context<Self>,
                    apply: fn(&mut TextArea, &mut Context<TextArea>)| {
            let holder = div().id(id);
            let holder = match shortcut {
                Some((mac, other)) => holder.tooltip(Tooltip::with_shortcut(
                    label.tr(language),
                    crate::shortcuts::format_binding(crate::shortcuts::primary_binding(mac, other)),
                )),
                None => holder.tooltip(Tooltip::text(label.tr(language))),
            };
            holder.child(
                IconButton::new(id, icon)
                    .size(IconSize::Small)
                    .selected(active)
                    .disabled(!enabled)
                    .on_click(cx.listener(move |this, _, window, cx| {
                        this.format_body(window, cx, apply);
                    })),
            )
        };
        let separator = || div().w(px(1.0)).h(px(18.0)).mx_1().bg(border);
        let chars = format.chars;
        let para = format.para;
        // Takes the room left of the send button, and wraps in a narrow window.
        h_flex()
            .flex_1()
            .min_w_0()
            .flex_wrap()
            .child(icon(
                "format-undo",
                Key::FormatUndo,
                Some(("cmd-z", "ctrl-z")),
                IconName::FormatUndo,
                false,
                can_undo,
                cx,
                TextArea::undo_step,
            ))
            .child(icon(
                "format-redo",
                Key::FormatRedo,
                Some(("cmd-shift-z", "ctrl-y")),
                IconName::FormatRedo,
                false,
                can_redo,
                cx,
                TextArea::redo_step,
            ))
            .child(separator())
            .child(self.render_font_picker(chars.family, language, window, cx))
            .child(separator())
            .child(self.render_size_picker(para.size, language, cx))
            .child(separator())
            .child(self.render_style_button(
                "format-bold",
                Key::FormatBold,
                ("cmd-b", "ctrl-b"),
                chars.bold,
                language,
                cx,
                TextArea::toggle_bold,
            ))
            .child(self.render_style_button(
                "format-italic",
                Key::FormatItalic,
                ("cmd-i", "ctrl-i"),
                chars.italic,
                language,
                cx,
                TextArea::toggle_italic,
            ))
            .child(self.render_style_button(
                "format-underline",
                Key::FormatUnderline,
                ("cmd-u", "ctrl-u"),
                chars.underline,
                language,
                cx,
                TextArea::toggle_underline,
            ))
            .child(self.render_color_picker(chars.color, language, cx))
            .child(separator())
            .child(self.render_align_picker(para.align, language, cx))
            .child(icon(
                "format-numbered",
                Key::FormatNumbered,
                None,
                IconName::FormatListNumbered,
                para.list == Some(ListKind::Numbered),
                true,
                cx,
                |area, cx| area.toggle_list(ListKind::Numbered, cx),
            ))
            .child(icon(
                "format-bullets",
                Key::FormatBullets,
                None,
                IconName::FormatListBullet,
                para.list == Some(ListKind::Bullet),
                true,
                cx,
                |area, cx| area.toggle_list(ListKind::Bullet, cx),
            ))
            .child(icon(
                "format-indent-less",
                Key::FormatIndentLess,
                None,
                IconName::FormatIndentLess,
                false,
                para.indent > 0,
                cx,
                |area, cx| area.indent(-1, cx),
            ))
            .child(icon(
                "format-indent-more",
                Key::FormatIndentMore,
                None,
                IconName::FormatIndentMore,
                false,
                para.indent < MAX_INDENT,
                cx,
                |area, cx| area.indent(1, cx),
            ))
            .child(separator())
            .child(self.render_link_button(language, window, cx))
            .children(self.render_image_size(language, cx))
            .child(
                div()
                    .id("format-image")
                    .tooltip(Tooltip::text(Key::FormatImage.tr(language)))
                    .child(
                        IconButton::new("format-image", IconName::Image)
                            .size(IconSize::Small)
                            .on_click(cx.listener(|this, _, window, cx| {
                                this.pick_image(window, cx);
                            })),
                    ),
            )
            .into_any_element()
    }

    /// B, I or U: a letter showing the style it applies.
    #[allow(clippy::too_many_arguments)]
    fn render_style_button(
        &self,
        id: &'static str,
        label: Key,
        shortcut: (&str, &str),
        active: bool,
        language: Language,
        cx: &mut Context<Self>,
        apply: fn(&mut TextArea, &mut Context<TextArea>),
    ) -> impl IntoElement {
        let colors = cx.theme().colors();
        let (hover, selected, accent, text) = (
            colors.element_hover,
            colors.element_active,
            colors.text_accent,
            colors.text,
        );
        let (letter, weight, italic, underline) = match id {
            "format-bold" => ("B", FontWeight::BOLD, false, false),
            "format-italic" => ("I", FontWeight::NORMAL, true, false),
            _ => ("U", FontWeight::NORMAL, false, true),
        };
        let binding = crate::shortcuts::format_binding(crate::shortcuts::primary_binding(
            shortcut.0, shortcut.1,
        ));
        h_flex()
            .id(id)
            .size(px(28.0))
            .justify_center()
            .rounded_md()
            .cursor_pointer()
            .when(active, |el| el.bg(selected))
            .hover(move |el| el.bg(hover))
            .tooltip(Tooltip::with_shortcut(label.tr(language), binding))
            .text_color(if active { accent } else { text })
            .font_weight(weight)
            .when(italic, |el| el.italic())
            .when(underline, |el| el.underline())
            .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
            .on_click(cx.listener(move |this, _, window, cx| {
                this.format_body(window, cx, apply);
            }))
            .child(letter)
    }

    /// A button with text that opens one of the formatting dropdowns above it.
    #[allow(clippy::too_many_arguments)]
    fn render_menu_button(
        &self,
        id: &'static str,
        menu: FormatMenu,
        tooltip: Key,
        content: impl IntoElement,
        dropdown: Option<AnyElement>,
        language: Language,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        let hover = cx.theme().colors().element_hover;
        h_flex()
            .id(id)
            .debug_selector(move || id.to_string())
            .relative()
            .h(px(28.0))
            .px_1p5()
            .gap_1()
            .rounded_md()
            .cursor_pointer()
            .hover(move |el| el.bg(hover))
            .tooltip(Tooltip::text(tooltip.tr(language)))
            .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
            .on_click(cx.listener(move |this, _, _, cx| this.toggle_format_menu(menu, cx)))
            .child(content)
            .child(
                Icon::new(IconName::CaretDown)
                    .size(IconSize::XXSmall)
                    .color(Color::Muted),
            )
            .children(dropdown.filter(|_| self.menu == Some(menu)))
    }

    /// Right above its button, which is its positioning parent: the toolbar is at
    /// the bottom of the window.
    fn format_dropdown(content: impl IntoElement, cx: &App) -> AnyElement {
        ui::hung_from_button(Corner::BottomLeft, content, cx).into_any_element()
    }

    /// A menu whose entries run `apply` on the body with their value, the
    /// current one checked.
    fn format_menu_of<T: Copy + PartialEq + 'static>(
        &self,
        options: &[(T, Key)],
        current: T,
        language: Language,
        cx: &mut Context<Self>,
        apply: fn(&mut TextArea, T, &mut Context<TextArea>),
    ) -> AnyElement {
        let view = cx.weak_entity();
        let mut menu = ContextMenu::new();
        for (value, key) in options.iter().copied() {
            let view = view.clone();
            let handler = move |_: &ClickEvent, window: &mut Window, cx: &mut App| {
                let _ = view.update(cx, |this, cx| {
                    this.format_body(window, cx, |area, cx| apply(area, value, cx));
                });
            };
            menu = if value == current {
                menu.entry_with_key_hint(key.tr(language), "✓", handler)
            } else {
                menu.entry(key.tr(language), handler)
            };
        }
        let close = cx.weak_entity();
        Self::format_dropdown(
            menu.on_close(move |_, cx| {
                let _ = close.update(cx, |this, cx| this.close_menu(cx));
            }),
            cx,
        )
    }

    fn render_font_picker(
        &self,
        current: FontFamily,
        language: Language,
        window: &Window,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        let dropdown = (self.menu == Some(FormatMenu::Font)).then(|| {
            let inherited = window.text_style().font().family;
            let view = cx.weak_entity();
            let mut menu = ContextMenu::new();
            for family in FontFamily::ALL {
                let view = view.clone();
                let handler = move |_: &ClickEvent, window: &mut Window, cx: &mut App| {
                    let _ = view.update(cx, |this, cx| {
                        this.format_body(window, cx, |area, cx| area.set_font_family(family, cx));
                    });
                };
                let label = family_label(family, language);
                menu = if family == current {
                    menu.entry_with_key_hint(label, "✓", handler)
                } else {
                    menu.entry(label, handler)
                }
                .in_font(font_for_family(family, &inherited, window));
            }
            Self::format_dropdown(
                menu.on_close(move |_, cx| {
                    let _ = view.update(cx, |this, cx| this.close_menu(cx));
                }),
                cx,
            )
        });
        self.render_menu_button(
            "format-font",
            FormatMenu::Font,
            Key::FormatFont,
            div().w(px(FAMILY_LABEL_WIDTH)).child(
                Label::new(family_label(current, language))
                    .size(LabelSize::Small)
                    .single_line(),
            ),
            dropdown,
            language,
            cx,
        )
    }

    fn render_size_picker(
        &self,
        current: TextSize,
        language: Language,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        const OPTIONS: [(TextSize, Key); 4] = [
            (TextSize::Small, Key::FormatSmall),
            (TextSize::Normal, Key::FormatNormal),
            (TextSize::Large, Key::FormatLarge),
            (TextSize::Huge, Key::FormatHuge),
        ];
        let dropdown =
            self.format_menu_of(&OPTIONS, current, language, cx, TextArea::set_text_size);
        self.render_menu_button(
            "format-size",
            FormatMenu::Size,
            Key::FormatSize,
            div().font_weight(FontWeight::BOLD).child("TT"),
            Some(dropdown),
            language,
            cx,
        )
    }

    fn render_align_picker(
        &self,
        current: Align,
        language: Language,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        const OPTIONS: [(Align, Key); 3] = [
            (Align::Left, Key::FormatAlignLeft),
            (Align::Center, Key::FormatAlignCenter),
            (Align::Right, Key::FormatAlignRight),
        ];
        let dropdown = self.format_menu_of(&OPTIONS, current, language, cx, TextArea::set_align);
        let icon = match current {
            Align::Left => IconName::FormatAlignLeft,
            Align::Center => IconName::FormatAlignCenter,
            Align::Right => IconName::FormatAlignRight,
        };
        self.render_menu_button(
            "format-align",
            FormatMenu::Align,
            Key::FormatAlign,
            Icon::new(icon).size(IconSize::Small),
            Some(dropdown),
            language,
            cx,
        )
    }

    /// The chain, and its popover: what the link shows and where it goes.
    fn render_link_button(
        &self,
        language: Language,
        window: &Window,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        let linked = self.editor.read(cx).link_at_caret().is_some();
        let popover = (self.menu == Some(FormatMenu::Link)).then(|| {
            let colors = cx.theme().colors();
            let content = v_flex()
                .id("format-link-popover")
                .occlude()
                .w(px(300.0))
                .p_2()
                .gap_2()
                .bg(colors.elevated_surface_background)
                .border_1()
                .border_color(colors.border)
                .rounded_md()
                .shadow_lg()
                .on_key_down(cx.listener(|this, event: &KeyDownEvent, window, cx| {
                    match event.keystroke.key.as_str() {
                        "enter" => this.apply_link(window, cx),
                        "escape" => this.format_body(window, cx, |_, _| {}),
                        _ => return,
                    }
                    cx.stop_propagation();
                }))
                .child(input_box(&self.link_text, window, cx))
                .child(input_box(&self.link_address, window, cx))
                .when(self.link_invalid, |el| {
                    el.child(
                        Label::new(Key::FormatLinkInvalid.tr(language))
                            .size(LabelSize::Small)
                            .color(Color::Error),
                    )
                })
                .child(
                    h_flex()
                        .gap_2()
                        .justify_end()
                        .when(linked, |el| {
                            el.child(
                                Button::new(
                                    "format-link-remove",
                                    Key::FormatLinkRemove.tr(language),
                                )
                                .style(ButtonStyle::Subtle)
                                .on_click(cx.listener(
                                    |this, _, window, cx| {
                                        this.format_body(window, cx, TextArea::remove_link);
                                    },
                                )),
                            )
                        })
                        .child(
                            Button::new("format-link-apply", Key::FormatLinkApply.tr(language))
                                .style(ButtonStyle::Filled)
                                .on_click(
                                    cx.listener(|this, _, window, cx| this.apply_link(window, cx)),
                                ),
                        ),
                );
            Self::format_dropdown(content, cx)
        });
        let binding =
            crate::shortcuts::format_binding(crate::shortcuts::primary_binding("cmd-k", "ctrl-k"));
        div()
            .id("format-link")
            .relative()
            .tooltip(Tooltip::with_shortcut(
                Key::FormatLink.tr(language),
                binding,
            ))
            .child(
                IconButton::new("format-link", IconName::Link)
                    .size(IconSize::Small)
                    .selected(linked)
                    .on_click(cx.listener(|this, _, window, cx| this.open_link(window, cx))),
            )
            .children(popover)
    }

    /// With an image selected, its size (Gmail's Small and Best fit, and one between).
    fn render_image_size(&self, language: Language, cx: &mut Context<Self>) -> Option<AnyElement> {
        const OPTIONS: [(u32, Key); 3] = [
            (200, Key::FormatImageSmall),
            (400, Key::FormatImageMedium),
            (MAX_IMAGE_WIDTH, Key::FormatImageBest),
        ];
        let width = self.editor.read(cx).selected_image()?.width;
        let dropdown = self.format_menu_of(&OPTIONS, width, language, cx, |area, width, cx| {
            if let Some((width, height)) = area
                .selected_image()
                .map(|image| size_at_width(image, width))
            {
                area.resize_selected_image(width, height, cx);
            }
        });
        Some(
            self.render_menu_button(
                "format-image-size",
                FormatMenu::ImageSize,
                Key::FormatImageSize,
                Label::new(Key::FormatImageSize.tr(language)).size(LabelSize::Small),
                Some(dropdown),
                language,
                cx,
            )
            .into_any_element(),
        )
    }

    /// "A" underlined with the current color, and a grid of colors.
    fn render_color_picker(
        &self,
        current: Option<u32>,
        language: Language,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        let colors = cx.theme().colors();
        let (surface, border, accent, text) = (
            colors.elevated_surface_background,
            colors.border,
            colors.accent,
            colors.text,
        );
        let swatch = |id: usize, color: Option<u32>, cx: &mut Context<Self>| {
            h_flex()
                .id(("format-color", id))
                .size(px(22.0))
                .justify_center()
                .rounded_sm()
                .cursor_pointer()
                .border_1()
                .border_color(if color == current { accent } else { border })
                .when_some(color, |el, rgb_value| el.bg(gpui::rgb(rgb_value)))
                .when(color.is_none(), |el| {
                    el.child(Icon::new(IconName::Clear).size(IconSize::XSmall))
                })
                .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                .on_click(cx.listener(move |this, _, window, cx| {
                    this.format_body(window, cx, |area, cx| area.set_text_color(color, cx));
                }))
        };
        let mut grid = div()
            .occlude()
            .w(px(166.0))
            .p_1()
            .flex()
            .flex_wrap()
            .gap_1()
            .bg(surface)
            .border_1()
            .border_color(border)
            .rounded_md()
            .shadow_lg()
            .child(swatch(0, None, cx));
        for (ix, color) in MAIL_TEXT_COLORS.into_iter().enumerate() {
            grid = grid.child(swatch(ix + 1, Some(color), cx));
        }
        self.render_menu_button(
            "format-color-menu",
            FormatMenu::Color,
            Key::FormatColor,
            v_flex()
                .items_center()
                .child(
                    div()
                        .font_weight(FontWeight::SEMIBOLD)
                        .line_height(px(16.0))
                        .child("A"),
                )
                .child(
                    div()
                        .w(px(12.0))
                        .h(px(2.0))
                        .bg(current.map_or(text, |rgb_value| gpui::rgb(rgb_value).into())),
                ),
            Some(Self::format_dropdown(grid, cx)),
            language,
            cx,
        )
    }
}

impl Render for FormatBar {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        self.render_bar(cx.language(), window, cx)
    }
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;

    pub(crate) fn png(width: u32, height: u32) -> Vec<u8> {
        let mut bytes = Vec::new();
        image::DynamicImage::ImageRgba8(image::RgbaImage::new(width, height))
            .write_to(&mut Cursor::new(&mut bytes), image::ImageFormat::Png)
            .unwrap();
        bytes
    }

    #[test]
    fn every_font_has_a_distinct_label() {
        let labels: std::collections::HashSet<_> = FontFamily::ALL
            .into_iter()
            .map(|family| family_label(family, Language::Portuguese))
            .collect();
        assert_eq!(labels.len(), FontFamily::ALL.len());
    }

    #[test]
    fn an_image_goes_in_at_its_size_up_to_a_mail_width() {
        let image = inline_image("logo.png".into(), png(120, 40), 1 << 20).unwrap();
        assert_eq!((image.width, image.height), (120, 40));
        assert_eq!(image.mime_type, "image/png");
        let wide = inline_image("wide.png".into(), png(1200, 300), 1 << 20).unwrap();
        assert_eq!((wide.width, wide.height), (600, 150));
        assert_eq!(shown_size(5000, 1), (600, 1));
    }

    #[test]
    fn an_image_mail_clients_cant_show_or_too_big_is_refused() {
        let bytes = png(10, 10);
        assert_eq!(
            inline_image("a.png".into(), bytes.clone(), bytes.len() - 1).unwrap_err(),
            ImageError::TooLarge(bytes.len() - 1)
        );
        assert_eq!(
            inline_image("a.txt".into(), b"hello".to_vec(), 1 << 20).unwrap_err(),
            ImageError::Unsupported
        );
        let mut webp = b"RIFF\0\0\0\0WEBPVP8 ".to_vec();
        webp.extend([0; 16]);
        assert_eq!(
            inline_image("a.webp".into(), webp, 1 << 20).unwrap_err(),
            ImageError::Unsupported
        );
        let truncated = bytes[..20].to_vec();
        assert!(matches!(
            inline_image("a.png".into(), truncated, 1 << 20),
            Err(ImageError::Unreadable(_))
        ));
    }

    /// A JPEG of `width`×`height` whose EXIF says to turn it a quarter clockwise
    /// (Orientation 6, as phones store portrait photos).
    fn turned_jpeg(width: u32, height: u32) -> Vec<u8> {
        let mut jpeg = Vec::new();
        image::DynamicImage::ImageRgb8(image::RgbImage::new(width, height))
            .write_to(&mut Cursor::new(&mut jpeg), image::ImageFormat::Jpeg)
            .unwrap();
        let tiff: Vec<u8> = [
            b"II*\0".as_slice(),
            &8u32.to_le_bytes(),
            &1u16.to_le_bytes(),
            &0x0112u16.to_le_bytes(),
            &3u16.to_le_bytes(),
            &1u32.to_le_bytes(),
            &6u16.to_le_bytes(),
            &[0, 0],
            &0u32.to_le_bytes(),
        ]
        .concat();
        let mut app1 = b"Exif\0\0".to_vec();
        app1.extend(tiff);
        let length = u16::try_from(app1.len() + 2).unwrap();
        let mut out = jpeg[..2].to_vec();
        out.extend([0xFF, 0xE1]);
        out.extend(length.to_be_bytes());
        out.extend(app1);
        out.extend(&jpeg[2..]);
        out
    }

    #[test]
    fn a_phone_photo_goes_in_the_way_it_shows() {
        let image = inline_image("photo.jpg".into(), turned_jpeg(80, 60), 1 << 20).unwrap();
        assert_eq!((image.width, image.height), (60, 80));
        assert_eq!(image.mime_type, "image/jpeg");
    }

    #[test]
    fn a_small_file_with_a_huge_picture_is_refused() {
        // A PNG whose header claims 10000×10000 pixels, its checksum fixed.
        let crc32 = |bytes: &[u8]| {
            let mut crc = 0xFFFF_FFFFu32;
            for byte in bytes {
                crc ^= u32::from(*byte);
                for _ in 0..8 {
                    crc = if crc & 1 == 1 {
                        (crc >> 1) ^ 0xEDB8_8320
                    } else {
                        crc >> 1
                    };
                }
            }
            !crc
        };
        let mut header = png(1, 1);
        header[16..20].copy_from_slice(&10_000u32.to_be_bytes());
        header[20..24].copy_from_slice(&10_000u32.to_be_bytes());
        let crc = crc32(&header[12..29]);
        header[29..33].copy_from_slice(&crc.to_be_bytes());
        assert_eq!(
            inline_image("bomb.png".into(), header, 1 << 20).unwrap_err(),
            ImageError::TooManyPixels
        );
    }

    #[test]
    fn a_picked_file_is_read_with_its_name() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("logo.png");
        std::fs::write(&path, png(8, 4)).unwrap();
        let image = read_inline_image(&path, 1 << 20).unwrap();
        assert_eq!(image.name, "logo.png");
        assert_eq!(
            read_inline_image(&path, 10).unwrap_err(),
            ImageError::TooLarge(10)
        );
        assert!(matches!(
            read_inline_image(&dir.path().join("missing.png"), 1 << 20),
            Err(ImageError::Unreadable(_))
        ));
    }

    #[gpui::test]
    fn a_read_image_goes_in_and_a_refused_one_is_reported(cx: &mut gpui::TestAppContext) {
        cx.update(|cx| {
            theme::init(theme::Appearance::Dark, cx);
            crate::locale::init(Language::default(), cx);
        });
        let (bar, cx) = cx.add_window_view(|_, cx| {
            let editor = cx.new(|cx| TextArea::new("", cx));
            FormatBar::new(editor, 1 << 20, cx)
        });
        let events = std::rc::Rc::new(std::cell::RefCell::new(Vec::new()));
        let seen = events.clone();
        cx.update(|_, cx| {
            cx.subscribe(&bar, move |_, event: &FormatBarEvent, _| {
                seen.borrow_mut().push(event.clone());
            })
            .detach();
        });
        let image = inline_image("logo.png".into(), png(4, 2), 1 << 20).unwrap();
        bar.update_in(cx, |bar, window, cx| {
            bar.finish_image(Ok(image), window, cx);
            bar.finish_image(Err(ImageError::Unsupported), window, cx);
        });
        cx.run_until_parked();
        bar.read_with(cx, |bar, cx| {
            assert_eq!(bar.editor.read(cx).images().len(), 1);
        });
        let unsupported = ImageError::Unsupported.message(Language::English);
        assert_eq!(*events.borrow(), [FormatBarEvent::ImageFailed(unsupported)]);
    }

    #[gpui::test]
    fn one_dropdown_at_a_time_and_its_owner_can_close_it(cx: &mut gpui::TestAppContext) {
        let editor = cx.new(|cx| TextArea::new("", cx));
        let bar = cx.new(|cx| FormatBar::new(editor, 1 << 20, cx));
        bar.update(cx, |bar, cx| {
            assert!(!bar.menu_open());
            bar.toggle_format_menu(FormatMenu::Font, cx);
            assert_eq!(bar.menu, Some(FormatMenu::Font));
            bar.toggle_format_menu(FormatMenu::Color, cx);
            assert_eq!(bar.menu, Some(FormatMenu::Color));
            bar.toggle_format_menu(FormatMenu::Color, cx);
            assert!(!bar.menu_open());
            bar.toggle_format_menu(FormatMenu::Size, cx);
            bar.close_menu(cx);
            assert!(!bar.menu_open());
            bar.start_image_for_tests();
            bar.cancel_image();
            assert!(bar._image_task.is_none() && !bar.image_pending());
        });
        // A second click while a dialog is open leaves that one be.
        cx.update(|cx| {
            theme::init(theme::Appearance::Dark, cx);
            crate::locale::init(Language::default(), cx);
        });
        let (bar, cx) = cx.add_window_view(|_, cx| {
            let editor = cx.new(|cx| TextArea::new("", cx));
            FormatBar::new(editor, 1 << 20, cx)
        });
        bar.update_in(cx, |bar, window, cx| {
            bar.start_image_for_tests();
            bar.pick_image(window, cx);
            assert!(bar.image_pending());
        });
    }

    /// A bar on an editor holding `text`, in a window.
    fn bar_on<'a>(
        text: &str,
        cx: &'a mut gpui::TestAppContext,
    ) -> (Entity<FormatBar>, &'a mut gpui::VisualTestContext) {
        cx.update(|cx| {
            theme::init(theme::Appearance::Dark, cx);
            crate::locale::init(Language::default(), cx);
            ui::bind_keys(cx);
        });
        let (host, cx) = cx.add_window_view(|_, cx| {
            let editor = cx.new(|cx| {
                let mut area = TextArea::new("", cx);
                area.set_content(text, cx);
                area
            });
            Host(cx.new(|cx| FormatBar::new(editor, 1 << 20, cx)))
        });
        (host.read_with(cx, |host, _| host.0.clone()), cx)
    }

    /// The editor beside its bar, as its owners show them.
    struct Host(Entity<FormatBar>);

    impl Render for Host {
        fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
            let editor = self.0.read(cx).editor.clone();
            div().size_full().child(editor).child(self.0.clone())
        }
    }

    /// Presses `keys` in the editor with the caret at `from`.
    fn select(bar: &Entity<FormatBar>, from: usize, keys: &str, cx: &mut gpui::VisualTestContext) {
        bar.update_in(cx, |bar, window, cx| {
            bar.editor
                .update(cx, |area, cx| area.set_cursor_offset(from, cx));
            window.focus(&bar.editor.focus_handle(cx));
        });
        cx.run_until_parked();
        cx.simulate_keystrokes(keys);
    }

    #[test]
    fn a_typed_address_becomes_a_link_target() {
        for (typed, target) in [
            (" https://acme.com/a ", Some("https://acme.com/a")),
            ("acme.com/a?b#c", Some("https://acme.com/a?b#c")),
            ("localhost:8080", Some("https://localhost:8080")),
            ("ana@acme.com", Some("mailto:ana@acme.com")),
            ("mailto:ana@acme.com", Some("mailto:ana@acme.com")),
            ("javascript:alert(1)", None),
            ("file:///etc/passwd", None),
            ("data:text/html,x.y", None),
            ("acme", None),
            ("two words.com", None),
            (".com", None),
            ("", None),
        ] {
            assert_eq!(link_target(typed).as_deref(), target, "{typed}");
        }
    }

    #[gpui::test]
    fn the_popover_links_the_selection_edits_the_link_and_removes_it(
        cx: &mut gpui::TestAppContext,
    ) {
        let (bar, cx) = bar_on("see this", cx);
        select(&bar, 0, "secondary-a", cx);
        bar.update_in(cx, |bar, window, cx| {
            bar.open_link(window, cx);
            assert!(bar.menu_open());
            assert_eq!(bar.link_text.read(cx).content().as_ref(), "see this");
            // Not an address: the popover stays and says so.
            bar.link_address
                .update(cx, |input, cx| input.set_content("nope", cx));
            bar.apply_link(window, cx);
            assert!(bar.link_invalid && bar.menu_open());
            bar.link_address
                .update(cx, |input, cx| input.set_content("acme.com", cx));
            bar.apply_link(window, cx);
            assert!(!bar.menu_open());
            let area = bar.editor.read(cx);
            assert_eq!(area.content(), "see this");
            assert_eq!(area.link_at_caret().unwrap().1, "https://acme.com");
            // Again on it: its text and address, without one it shows the address.
            bar.open_link(window, cx);
            assert_eq!(
                bar.link_address.read(cx).content().as_ref(),
                "https://acme.com"
            );
            bar.link_text
                .update(cx, |input, cx| input.set_content("", cx));
            bar.apply_link(window, cx);
            assert_eq!(bar.editor.read(cx).content(), "https://acme.com");
            bar.editor.update(cx, TextArea::remove_link);
            assert!(bar.editor.read(cx).link_at_caret().is_none());
        });
    }

    #[gpui::test]
    fn the_font_menu_is_as_wide_for_every_font(cx: &mut gpui::TestAppContext) {
        let (bar, cx) = bar_on("", cx);
        cx.run_until_parked();
        let sans = cx.debug_bounds("format-font").unwrap().size.width;
        bar.update(cx, |bar, cx| {
            bar.editor.update(cx, |area, cx| {
                area.set_font_family(FontFamily::Trebuchet, cx)
            });
        });
        cx.run_until_parked();
        bar.read_with(cx, |bar, cx| {
            assert_eq!(
                bar.editor.read(cx).format().chars.family,
                FontFamily::Trebuchet
            );
        });
        // Another name, another length: the button stays as wide (a longer one ends in "…").
        assert_eq!(cx.debug_bounds("format-font").unwrap().size.width, sans);
    }

    #[gpui::test]
    fn the_link_popover_draws_and_takes_enter_and_escape(cx: &mut gpui::TestAppContext) {
        let (bar, cx) = bar_on("", cx);
        bar.update_in(cx, |bar, window, cx| bar.open_link(window, cx));
        cx.run_until_parked();
        cx.simulate_input("Acme");
        bar.update_in(cx, |bar, window, cx| {
            window.focus(&bar.link_address.focus_handle(cx));
        });
        cx.run_until_parked();
        cx.simulate_input("acme.com");
        cx.simulate_keystrokes("enter");
        bar.update_in(cx, |bar, window, cx| {
            assert!(!bar.menu_open());
            assert_eq!(bar.editor.read(cx).content(), "Acme");
            bar.open_link(window, cx);
        });
        cx.run_until_parked();
        cx.simulate_keystrokes("escape");
        bar.read_with(cx, |bar, cx| {
            assert!(!bar.menu_open());
            assert_eq!(bar.editor.read(cx).content(), "Acme");
        });
    }

    #[gpui::test]
    fn pasted_and_dropped_pictures_go_in_the_text(cx: &mut gpui::TestAppContext) {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("logo.png");
        std::fs::write(&path, png(8, 4)).unwrap();
        let (bar, cx) = bar_on("", cx);
        bar.update(cx, |bar, cx| {
            bar.editor.update(cx, |_, cx| {
                cx.emit(TextAreaEvent::ImagePasted(png(4, 2)));
            });
        });
        bar.update(cx, |bar, cx| {
            bar.insert_image_files(vec![path], cx);
            assert!(bar.images_loading());
        });
        cx.run_until_parked();
        bar.update(cx, |bar, cx| {
            assert!(!bar.images_loading());
            let mut names: Vec<_> = bar
                .editor
                .read(cx)
                .images()
                .into_iter()
                .map(|image| image.name)
                .collect();
            names.sort();
            assert_eq!(names, ["image.png", "logo.png"]);
            // The message is going away: what is still read doesn't land on the next.
            bar.paste_image(png(4, 2), cx);
            bar.cancel_image();
            assert!(!bar.images_loading());
        });
        cx.run_until_parked();
        bar.read_with(cx, |bar, cx| {
            assert_eq!(bar.editor.read(cx).images().len(), 2);
        });
    }

    #[test]
    fn a_pasted_picture_mail_clients_dont_show_goes_in_as_png() {
        let mut bmp = Vec::new();
        image::DynamicImage::ImageRgb8(image::RgbImage::new(6, 3))
            .write_to(&mut Cursor::new(&mut bmp), image::ImageFormat::Bmp)
            .unwrap();
        let image = pasted_image(bmp, 1 << 20).unwrap();
        assert_eq!(
            (image.name.as_str(), image.mime_type.as_str(), image.width),
            ("image.png", "image/png", 6)
        );
        let photo = pasted_image(turned_jpeg(8, 6), 1 << 20).unwrap();
        assert_eq!(photo.name, "image.jpg");
        assert_eq!(
            pasted_image(b"nothing".to_vec(), 1 << 20).unwrap_err(),
            ImageError::Unsupported
        );
    }

    #[test]
    fn pictures_are_told_by_their_extension() {
        assert!(is_inline_image_file(Path::new("/a/b.PNG")));
        assert!(is_inline_image_file(Path::new("b.jpeg")));
        assert!(!is_inline_image_file(Path::new("b.webp")));
        assert!(!is_inline_image_file(Path::new("png")));
    }

    #[test]
    fn an_image_resizes_with_its_proportions_up_to_its_own_size() {
        let image = inline_image("wide.png".into(), png(1200, 300), 1 << 20).unwrap();
        assert_eq!(size_at_width(&image, 200), (200, 50));
        // Back from a smaller size to the one it came in at.
        let small = image.resized(200, 50);
        assert_eq!(size_at_width(&small, MAX_IMAGE_WIDTH), (600, 150));
        let icon = inline_image("icon.png".into(), png(40, 20), 1 << 20).unwrap();
        assert_eq!(size_at_width(&icon, 200), (40, 20));
    }

    #[gpui::test]
    fn the_size_menu_shows_only_on_a_selected_image(cx: &mut gpui::TestAppContext) {
        let (bar, cx) = bar_on("", cx);
        bar.update_in(cx, |bar, window, cx| {
            let image = inline_image("wide.png".into(), png(600, 300), 1 << 20).unwrap();
            bar.finish_image(Ok(image), window, cx);
            assert!(bar.render_image_size(Language::English, cx).is_none());
        });
        select(&bar, 0, "shift-right", cx);
        bar.update(cx, |bar, cx| {
            assert!(bar.render_image_size(Language::English, cx).is_some());
        });
    }

    #[test]
    fn image_errors_read_as_sentences() {
        let language = Language::English;
        assert!(ImageError::TooLarge(1 << 20)
            .message(language)
            .contains("1.0 MB"));
        assert!(!ImageError::Unsupported.message(language).is_empty());
        assert!(!ImageError::TooManyPixels.message(language).is_empty());
        assert!(ImageError::Unreadable("boom".into())
            .message(language)
            .ends_with("boom"));
    }
}
