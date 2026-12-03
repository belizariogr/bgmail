//! Multi-line plain-text editor backed by GPUI's platform input handler.
//!
//! Sibling of [`crate::TextInput`] for long text (the compose body): soft
//! wraps to the element width, grows with its content (put it inside a
//! scrollable container) and keeps undo/redo history. The GPUI-free editing
//! core lives in [`buffer`] (text, selection, history) and [`rows`] (visual
//! row math) so it can be unit-tested without a window.
//!
//! ```ignore
//! use ui::{TextArea, TextAreaEvent};
//!
//! // At startup (once): `ui::bind_keys(cx)` registers TextInput + TextArea keys.
//! let scroll = ScrollHandle::new();
//! let body = cx.new(|cx| {
//!     let mut area = TextArea::new("Write your message…", cx).min_lines(8);
//!     area.track_scroll(&scroll); // keep the caret visible while typing
//!     area
//! });
//! cx.subscribe(&body, |this, body, _: &TextAreaEvent, cx| {
//!     this.draft_body = body.read(cx).content();
//! })
//! .detach();
//! // In render: div().id("body").overflow_y_scroll().track_scroll(&scroll).child(body.clone())
//! ```

mod buffer;
pub mod rich;
mod rows;

use std::cell::RefCell;
use std::collections::HashMap;
use std::ops::Range;
use std::rc::Rc;
use std::sync::Arc;

use gpui::{
    actions, fill, point, px, relative, size, App, AvailableSpace, Bounds, ClipboardEntry,
    ClipboardItem, Context, Corners, CursorStyle, DispatchPhase, Element, ElementId,
    ElementInputHandler, Entity, EntityInputHandler, EventEmitter, FocusHandle, Focusable, Font,
    GlobalElementId, Hsla, KeyBinding, MouseButton, MouseDownEvent, MouseMoveEvent, MouseUpEvent,
    PaintQuad, Pixels, Point, Render, RenderImage, ScrollHandle, SharedString, Size, Style,
    TextAlign, TextRun, UTF16Selection, UnderlineStyle, Window, WrappedLine,
};
use rich::{
    Align, CharStyle, FontFamily, Format, InlineImage, ListKind, ParaStyle, RichDocument, RichText,
    TextSize, IMAGE_CHAR,
};
use theme::ActiveTheme;

use crate::prelude::*;
use crate::text_input::{
    focus_next_field, focus_previous_field, next_word_start, previous_word_start,
    set_native_text_focus, FocusNext, FocusPrevious,
};

pub(crate) use buffer::word_range_at;
use buffer::{
    line_range_at, next_grapheme_boundary, offset_from_utf16, offset_to_utf16,
    previous_grapheme_boundary, EditKind, TextBuffer,
};
use rows::{
    build_rows, clamp_offset_to_row, row_caret_end, row_index_for_offset, selection_spans,
    vertical_target_row, SelectionSpan, VisualRow,
};

const KEY_CONTEXT: &str = "TextArea";

actions!(
    text_area,
    [
        Backspace,
        Delete,
        Left,
        Right,
        Up,
        Down,
        WordLeft,
        WordRight,
        Home,
        End,
        MoveToBeginning,
        MoveToEnd,
        SelectLeft,
        SelectRight,
        SelectUp,
        SelectDown,
        SelectWordLeft,
        SelectWordRight,
        SelectHome,
        SelectEnd,
        SelectToBeginning,
        SelectToEnd,
        SelectAll,
        Newline,
        Copy,
        Cut,
        Paste,
        Undo,
        Redo,
        ToggleBold,
        ToggleItalic,
        ToggleUnderline,
        InsertLink,
    ]
);

/// Width of one indent level, in pixels.
const INDENT_STEP: f32 = 28.0;
/// Room for the marker of a list item, in pixels.
const LIST_GUTTER: f32 = 24.0;
/// Narrowest a deeply indented line may wrap at, in pixels.
const MIN_WRAP_WIDTH: f32 = 40.0;
/// Steps of formatting history kept, as the text's.
const MAX_RICH_UNDO: usize = 1000;

/// Registers the key bindings consumed by [`TextArea`] (key context
/// `"TextArea"`). Called by [`crate::bind_keys`]; Tab moves focus between fields
/// and never inserts a tab character.
pub fn bind_keys(cx: &mut App) {
    const CONTEXT: Option<&str> = Some(KEY_CONTEXT);

    cx.bind_keys([
        KeyBinding::new("tab", FocusNext, CONTEXT),
        KeyBinding::new("shift-tab", FocusPrevious, CONTEXT),
        KeyBinding::new("backspace", Backspace, CONTEXT),
        KeyBinding::new("shift-backspace", Backspace, CONTEXT),
        KeyBinding::new("delete", Delete, CONTEXT),
        KeyBinding::new("left", Left, CONTEXT),
        KeyBinding::new("right", Right, CONTEXT),
        KeyBinding::new("up", Up, CONTEXT),
        KeyBinding::new("down", Down, CONTEXT),
        KeyBinding::new("shift-left", SelectLeft, CONTEXT),
        KeyBinding::new("shift-right", SelectRight, CONTEXT),
        KeyBinding::new("shift-up", SelectUp, CONTEXT),
        KeyBinding::new("shift-down", SelectDown, CONTEXT),
        KeyBinding::new("home", Home, CONTEXT),
        KeyBinding::new("end", End, CONTEXT),
        KeyBinding::new("shift-home", SelectHome, CONTEXT),
        KeyBinding::new("shift-end", SelectEnd, CONTEXT),
        KeyBinding::new("enter", Newline, CONTEXT),
        KeyBinding::new("shift-enter", Newline, CONTEXT),
        KeyBinding::new("cmd-a", SelectAll, CONTEXT),
        KeyBinding::new("cmd-v", Paste, CONTEXT),
        KeyBinding::new("ctrl-v", Paste, CONTEXT),
        KeyBinding::new("cmd-c", Copy, CONTEXT),
        KeyBinding::new("ctrl-c", Copy, CONTEXT),
        KeyBinding::new("cmd-x", Cut, CONTEXT),
        KeyBinding::new("ctrl-x", Cut, CONTEXT),
        KeyBinding::new("cmd-b", ToggleBold, CONTEXT),
        KeyBinding::new("ctrl-b", ToggleBold, CONTEXT),
        KeyBinding::new("cmd-i", ToggleItalic, CONTEXT),
        KeyBinding::new("ctrl-i", ToggleItalic, CONTEXT),
        KeyBinding::new("cmd-u", ToggleUnderline, CONTEXT),
        KeyBinding::new("ctrl-u", ToggleUnderline, CONTEXT),
        // As in Gmail; the view with the editor handles it.
        KeyBinding::new("cmd-k", InsertLink, CONTEXT),
        KeyBinding::new("ctrl-k", InsertLink, CONTEXT),
        KeyBinding::new("cmd-z", Undo, CONTEXT),
        KeyBinding::new("cmd-shift-z", Redo, CONTEXT),
    ]);

    // Windows/Linux: Ctrl for words, document edges and history (Zed default-windows).
    #[cfg(not(target_os = "macos"))]
    cx.bind_keys([
        KeyBinding::new("ctrl-a", SelectAll, CONTEXT),
        KeyBinding::new("ctrl-z", Undo, CONTEXT),
        KeyBinding::new("ctrl-y", Redo, CONTEXT),
        KeyBinding::new("ctrl-shift-z", Redo, CONTEXT),
        KeyBinding::new("ctrl-left", WordLeft, CONTEXT),
        KeyBinding::new("ctrl-right", WordRight, CONTEXT),
        KeyBinding::new("ctrl-shift-left", SelectWordLeft, CONTEXT),
        KeyBinding::new("ctrl-shift-right", SelectWordRight, CONTEXT),
        KeyBinding::new("ctrl-home", MoveToBeginning, CONTEXT),
        KeyBinding::new("ctrl-end", MoveToEnd, CONTEXT),
        KeyBinding::new("ctrl-shift-home", SelectToBeginning, CONTEXT),
        KeyBinding::new("ctrl-shift-end", SelectToEnd, CONTEXT),
    ]);

    // macOS: Option for words, Command for line/document (Zed default-macos).
    #[cfg(target_os = "macos")]
    cx.bind_keys([
        KeyBinding::new("alt-left", WordLeft, CONTEXT),
        KeyBinding::new("alt-right", WordRight, CONTEXT),
        KeyBinding::new("alt-shift-left", SelectWordLeft, CONTEXT),
        KeyBinding::new("alt-shift-right", SelectWordRight, CONTEXT),
        KeyBinding::new("cmd-left", Home, CONTEXT),
        KeyBinding::new("cmd-right", End, CONTEXT),
        KeyBinding::new("cmd-shift-left", SelectHome, CONTEXT),
        KeyBinding::new("cmd-shift-right", SelectEnd, CONTEXT),
        KeyBinding::new("ctrl-a", Home, CONTEXT),
        KeyBinding::new("ctrl-e", End, CONTEXT),
        KeyBinding::new("ctrl-shift-a", SelectHome, CONTEXT),
        KeyBinding::new("ctrl-shift-e", SelectEnd, CONTEXT),
        KeyBinding::new("cmd-up", MoveToBeginning, CONTEXT),
        KeyBinding::new("cmd-down", MoveToEnd, CONTEXT),
        KeyBinding::new("cmd-home", MoveToBeginning, CONTEXT),
        KeyBinding::new("cmd-end", MoveToEnd, CONTEXT),
        KeyBinding::new("cmd-shift-up", SelectToBeginning, CONTEXT),
        KeyBinding::new("cmd-shift-down", SelectToEnd, CONTEXT),
        KeyBinding::new("cmd-shift-home", SelectToBeginning, CONTEXT),
        KeyBinding::new("cmd-shift-end", SelectToEnd, CONTEXT),
    ]);
}

/// Splits one text run into up to three so the IME marked range is
/// underlined. Shared with [`crate::TextInput`].
pub(crate) fn marked_text_runs(
    len: usize,
    marked: Option<&Range<usize>>,
    run: TextRun,
) -> Vec<TextRun> {
    let Some(marked) = marked.filter(|marked| marked.end <= len) else {
        return vec![TextRun { len, ..run }];
    };
    let underline = UnderlineStyle {
        color: Some(run.color),
        thickness: px(1.0),
        wavy: false,
    };
    [
        TextRun {
            len: marked.start,
            ..run.clone()
        },
        TextRun {
            len: marked.end - marked.start,
            underline: Some(underline),
            ..run.clone()
        },
        TextRun {
            len: len - marked.end,
            ..run
        },
    ]
    .into_iter()
    .filter(|run| run.len > 0)
    .collect()
}

/// Events emitted by [`TextArea`].
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum TextAreaEvent {
    /// The user changed the text (typing, IME, paste, cut, delete, undo/redo).
    /// Programmatic `set_content` / `clear` do not emit it.
    Changed,
    /// The clipboard had a picture and no text: its file. The owner decides what can
    /// go in (see [`TextArea::insert_image`]).
    ImagePasted(Vec<u8>),
}

/// Everything that affects shaping. When it is unchanged the cached wrapped
/// lines are reused, so idle frames and caret moves never reshape.
#[derive(Clone, Debug, PartialEq)]
struct LayoutKey {
    revision: u64,
    /// Changes with the formatting.
    format_revision: u64,
    /// `Some` while the (empty) area shows its placeholder.
    placeholder: Option<SharedString>,
    marked: Option<Range<usize>>,
    wrap_width: Option<Pixels>,
    font: Font,
    font_size: Pixels,
    line_height: Pixels,
    color: Hsla,
    /// Of the web and e-mail addresses, which go out as links.
    link_color: Hsla,
    /// Where the lines without letters start.
    right_to_left: bool,
}

/// Where a logical line goes and how it is drawn.
#[derive(Clone, Debug)]
struct LineGeometry {
    /// Start of its text, after indent and list marker.
    left: Pixels,
    /// Width it wraps and aligns in.
    width: Option<Pixels>,
    align: TextAlign,
    font_size: Pixels,
    line_height: Pixels,
    /// Top of its first row.
    top: Pixels,
    /// Whether it is written right to left: it starts at the right, where its indent
    /// and its list marker are.
    rtl: bool,
    /// List marker, drawn before its text.
    marker: Option<SharedString>,
    /// The image an image line shows instead of text.
    image: Option<LineImage>,
}

/// The image of an image line, placed.
#[derive(Clone, Debug)]
struct LineImage {
    image: InlineImage,
    /// Offset of its character in the text.
    start: usize,
    /// Where it is drawn, relative to the element origin.
    bounds: Bounds<Pixels>,
}

/// Shaped lines + visual rows of the last layout, shared between the
/// [`TextArea`] (hit testing, vertical movement) and its element (painting).
#[derive(Default)]
struct TextLayout {
    key: Option<LayoutKey>,
    lines: Vec<WrappedLine>,
    geometry: Vec<LineGeometry>,
    rows: Vec<VisualRow>,
    /// Top of each row of `rows`.
    row_tops: Vec<Pixels>,
    height: Pixels,
    max_width: Pixels,
    /// The last measure pass had no definite width, so the height it reported
    /// may be stale; prepaint schedules one more frame.
    measured_without_width: bool,
    /// Resolved once: fonts installed don't change while the app runs.
    families: Option<Families>,
    /// Images decoded for painting, by [`InlineImage::id`].
    decoded: HashMap<u64, Decoded>,
}

/// An image of the text, decoded for painting.
#[derive(Clone)]
enum Decoded {
    /// On a background thread; a placeholder shows meanwhile.
    Pending,
    Ready(Arc<RenderImage>),
    /// Not an image it can show.
    Failed,
}

/// Longest side an image is decoded at, in device pixels: GPU textures have a
/// limit, and the editor never shows one bigger.
const MAX_DECODED_SIDE: f32 = 2048.0;

/// Memory a single image may take while being decoded.
const MAX_DECODE_ALLOC: u64 = 512 * 1024 * 1024;

/// `text` as another app gets it: without the lines that are an image's character,
/// which shows there as a box.
fn clipboard_text(text: &str) -> String {
    let image = IMAGE_CHAR.to_string();
    text.split('\n')
        .filter(|line| *line != image)
        .collect::<Vec<_>>()
        .join("\n")
        .replace(IMAGE_CHAR, "")
}

/// Size `image` shows at: its own, narrowed to `available` keeping its proportions.
fn image_size(image: &InlineImage, available: Option<Pixels>) -> Size<Pixels> {
    let (width, height) = (image.width as f32, image.height as f32);
    let scale = available.map_or(1.0, |available| {
        (f32::from(available) / width).clamp(0.0, 1.0)
    });
    size(px(width * scale), px((height * scale).max(1.0)))
}

/// Device pixels `image` is decoded at: the size it shows at on this screen.
fn decode_fit(image: &InlineImage, scale_factor: f32) -> (u32, u32) {
    let side = |css: u32| (css as f32 * scale_factor).clamp(1.0, MAX_DECODED_SIDE) as u32;
    (side(image.width), side(image.height))
}

/// `data` as the BGRA image GPUI paints: first frame only, turned as its EXIF
/// says (as browsers show it), and no bigger than `fit` (a photo is never kept at
/// full size to be shown small).
fn decode_image(data: &[u8], fit: (u32, u32)) -> Option<RenderImage> {
    let mut reader = image::ImageReader::new(std::io::Cursor::new(data))
        .with_guessed_format()
        .ok()?;
    let mut limits = image::Limits::default();
    limits.max_alloc = Some(MAX_DECODE_ALLOC);
    reader.limits(limits);
    let mut decoder = reader.into_decoder().ok()?;
    // A damaged EXIF leaves the picture as stored, as when it went in.
    let orientation = image::ImageDecoder::orientation(&mut decoder)
        .unwrap_or(image::metadata::Orientation::NoTransforms);
    let mut decoded = image::DynamicImage::from_decoder(decoder).ok()?;
    decoded.apply_orientation(orientation);
    if decoded.width() > fit.0 || decoded.height() > fit.1 {
        decoded = decoded.thumbnail(fit.0.max(1), fit.1.max(1));
    }
    let mut pixels = decoded.into_rgba8();
    for pixel in pixels.chunks_exact_mut(4) {
        pixel.swap(0, 2);
    }
    Some(RenderImage::new(smallvec::smallvec![image::Frame::new(
        pixels
    )]))
}

/// Runs of `range` of the text: its styles over the key's font and color, with
/// the IME marked range underlined.
fn line_runs(
    key: &LayoutKey,
    rich: &RichText,
    range: Range<usize>,
    families: &Families,
) -> Vec<TextRun> {
    let mut runs = Vec::new();
    for (run, style) in rich.runs_in(range.clone()) {
        let marked = key.marked.as_ref().and_then(|marked| {
            let clipped = marked.start.max(run.start)..marked.end.min(run.end);
            (clipped.start < clipped.end)
                .then(|| clipped.start - run.start..clipped.end - run.start)
        });
        runs.extend(marked_text_runs(
            run.len(),
            marked.as_ref(),
            styled_run(key, &style, families),
        ));
    }
    runs
}

/// `runs` with the addresses at `links` (byte ranges of the line) underlined in
/// `color`, as they go out: links.
fn show_links(runs: Vec<TextRun>, links: &[(Range<usize>, String)], color: Hsla) -> Vec<TextRun> {
    if links.is_empty() {
        return runs;
    }
    let in_link = |offset: usize| links.iter().any(|(link, _)| link.contains(&offset));
    let mut cuts: Vec<usize> = links
        .iter()
        .flat_map(|(link, _)| [link.start, link.end])
        .collect();
    cuts.sort_unstable();
    let mut out = Vec::new();
    let mut start = 0;
    for run in runs {
        let end = start + run.len;
        let mut piece_start = start;
        for piece_end in cuts
            .iter()
            .copied()
            .filter(|cut| *cut > start && *cut < end)
            .chain([end])
        {
            let mut piece = TextRun {
                len: piece_end - piece_start,
                ..run.clone()
            };
            if in_link(piece_start) {
                piece.color = color;
                piece.underline = Some(UnderlineStyle {
                    color: Some(color),
                    thickness: px(1.0),
                    wavy: false,
                });
            }
            out.push(piece);
            piece_start = piece_end;
        }
        start = end;
    }
    out
}

/// Fonts used for text, by [`FontFamily`].
#[derive(Clone, Debug)]
pub(crate) struct Families(HashMap<FontFamily, SharedString>);

impl Families {
    /// A family can resolve to a fallback font without weights and styles, even
    /// while being listed as installed, which would lose bold and italic. So the
    /// default family needs a bold that is a different face, and the others just
    /// not to be that fallback, as some only come in one weight (Arial Black).
    fn resolve(inherited: &SharedString, window: &Window) -> Self {
        let system = window.text_system();
        let face = |family: &SharedString, weight: gpui::FontWeight| {
            let mut font = gpui::font(family.clone());
            font.weight = weight;
            system.resolve_font(&font)
        };
        let has_bold = |family: &SharedString| {
            face(family, gpui::FontWeight::NORMAL) != face(family, gpui::FontWeight::BOLD)
        };
        let fallback = face(
            &SharedString::from("BGMail No Such Font"),
            gpui::FontWeight::NORMAL,
        );
        let exists = |family: &SharedString| {
            has_bold(family) || face(family, gpui::FontWeight::NORMAL) != fallback
        };
        let pick = |family: FontFamily| {
            family
                .candidates()
                .iter()
                .map(|name| SharedString::from(*name))
                .find(|name| exists(name))
        };
        let sans = if has_bold(inherited) {
            inherited.clone()
        } else {
            FontFamily::Sans
                .candidates()
                .iter()
                .map(|name| SharedString::from(*name))
                .find(|name| has_bold(name))
                .unwrap_or_else(|| inherited.clone())
        };
        let mut families: HashMap<_, _> = FontFamily::ALL
            .into_iter()
            .map(|family| (family, pick(family).unwrap_or_else(|| sans.clone())))
            .collect();
        families.insert(FontFamily::Sans, sans);
        Self(families)
    }

    fn get(&self, family: FontFamily) -> SharedString {
        self.0.get(&family).cloned().unwrap_or_default()
    }
}

/// The installed font that shows `family`, for previews outside the editor.
pub fn font_for_family(
    family: FontFamily,
    inherited: &SharedString,
    window: &Window,
) -> SharedString {
    Families::resolve(inherited, window).get(family)
}

fn styled_run(key: &LayoutKey, style: &CharStyle, families: &Families) -> TextRun {
    let mut font = key.font.clone();
    font.family = families.get(style.family);
    if style.bold {
        font.weight = gpui::FontWeight::BOLD;
    }
    if style.italic {
        font.style = gpui::FontStyle::Italic;
    }
    let color = style.color.map_or(key.color, |rgb| gpui::rgb(rgb).into());
    TextRun {
        len: 0,
        font,
        color,
        background_color: None,
        underline: style.underline.then_some(UnderlineStyle {
            color: Some(color),
            thickness: px(1.0),
            wavy: false,
        }),
        strikethrough: None,
    }
}

/// Space a line's text starts at: its indent and the room for its list marker.
fn line_left(para: &ParaStyle) -> f32 {
    f32::from(para.indent) * INDENT_STEP
        + if para.list.is_some() {
            LIST_GUTTER
        } else {
            0.0
        }
}

/// Whether `line` goes right to left: as its first letter does, as in Gmail, and as the
/// window if it has none.
fn rtl_line(line: &str, right_to_left: bool) -> bool {
    if line.chars().any(char::is_alphabetic) {
        gpui::is_rtl_text(line)
    } else {
        right_to_left
    }
}

/// How a line goes: [`Align::Left`], the one not chosen, is where its text starts.
fn line_align(align: Align, rtl: bool) -> TextAlign {
    match align {
        Align::Left if rtl => TextAlign::Right,
        Align::Left => TextAlign::Left,
        Align::Center => TextAlign::Center,
        Align::Right => TextAlign::Right,
    }
}

impl TextLayout {
    /// Reshapes when `key` differs from the cached one. Lines are shaped one by
    /// one, each at its own size and width.
    fn ensure(
        &mut self,
        key: LayoutKey,
        source: impl FnOnce() -> (SharedString, RichText),
        window: &Window,
    ) {
        if self.key.as_ref() == Some(&key) {
            return;
        }
        let (text, rich) = source();
        let families = self
            .families
            .get_or_insert_with(|| Families::resolve(&key.font.family, window))
            .clone();
        let mut lines = Vec::new();
        let mut geometry = Vec::new();
        let mut row_tops = Vec::new();
        let mut rows_input = Vec::new();
        let mut top = Pixels::ZERO;
        let mut start = 0;
        for (ix, content) in text.split('\n').enumerate() {
            let para = rich.para(ix);
            let scale = para.size.scale();
            let font_size = key.font_size * scale;
            let line_height = key.line_height * scale;
            let rtl = rtl_line(content, key.right_to_left);
            let indent = px(line_left(&para));
            let left = if rtl { Pixels::ZERO } else { indent };
            let width = key
                .wrap_width
                .map(|width| (width - indent).max(px(MIN_WRAP_WIDTH)));
            let range = start..start + content.len();
            let image = rich.line_image(&text, range.clone()).cloned();
            // An image line keeps its character's length, shaped as blanks it never paints.
            let (shaped_text, runs) = match &image {
                Some(_) => (
                    SharedString::from(" ".repeat(content.len())),
                    vec![TextRun {
                        len: content.len(),
                        ..styled_run(&key, &CharStyle::default(), &families)
                    }],
                ),
                None => (
                    SharedString::from(content.to_string()),
                    show_links(
                        line_runs(&key, &rich, range.clone(), &families),
                        &rich.line_links(&text, range.clone()),
                        key.link_color,
                    ),
                ),
            };
            let line = window
                .text_system()
                .shape_text(shaped_text, font_size, &runs, width, None)
                .ok()
                .and_then(|shaped| shaped.into_iter().next());
            start += content.len() + 1;
            let Some(line) = line else {
                continue;
            };
            let wraps = line.row_starts();
            let row_count = wraps.iter().filter(|&&w| w > 0 && w < line.len()).count() + 1;
            let image = image.map(|image| {
                let shown = image_size(&image, width);
                let free = width.map_or(Pixels::ZERO, |width| {
                    (width - shown.width).max(Pixels::ZERO)
                });
                let x = left
                    + match line_align(para.align, rtl) {
                        TextAlign::Left => Pixels::ZERO,
                        TextAlign::Center => free / 2.,
                        TextAlign::Right => free,
                    };
                LineImage {
                    image,
                    start: range.start,
                    bounds: Bounds::new(point(x, top), shown),
                }
            });
            let line_height = image.as_ref().map_or(line_height, |image| {
                image.bounds.size.height.max(line_height)
            });
            for row in 0..row_count {
                row_tops.push(top + line_height * row as f32);
            }
            geometry.push(LineGeometry {
                left,
                width,
                align: line_align(para.align, rtl),
                rtl,
                font_size,
                line_height,
                top,
                marker: rich.list_marker(ix).map(SharedString::from),
                image,
            });
            rows_input.push((line.len(), wraps));
            top += line_height * row_count as f32;
            lines.push(line);
        }
        self.rows = build_rows(rows_input);
        self.row_tops = row_tops;
        self.height = top;
        self.max_width = lines
            .iter()
            .zip(&geometry)
            .map(|(line, geometry)| match &geometry.image {
                Some(image) => image.bounds.right(),
                None => line.width() + geometry.left,
            })
            .fold(Pixels::ZERO, Pixels::max);
        self.lines = lines;
        self.geometry = geometry;
        self.key = Some(key);
    }

    fn line_height(&self) -> Pixels {
        self.key.as_ref().map_or(px(16.), |key| key.line_height)
    }

    /// Line height of row `row_ix`.
    fn row_height(&self, row_ix: usize) -> Pixels {
        self.rows
            .get(row_ix)
            .and_then(|row| self.geometry.get(row.line))
            .map_or_else(|| self.line_height(), |geometry| geometry.line_height)
    }

    fn row_top(&self, row_ix: usize) -> Pixels {
        self.row_tops.get(row_ix).copied().unwrap_or(Pixels::ZERO)
    }

    fn showing_placeholder(&self) -> bool {
        self.key
            .as_ref()
            .is_none_or(|key| key.placeholder.is_some())
    }

    /// Height of the laid-out content, at least `min_lines` rows.
    fn content_height(&self, min_lines: usize) -> Pixels {
        self.height
            .max(self.line_height() * min_lines.max(1) as f32)
    }

    /// Which row of its line `row_ix` is.
    fn row_in_line(&self, row_ix: usize) -> usize {
        let line = self.rows[row_ix].line;
        self.rows[..row_ix]
            .iter()
            .rev()
            .take_while(|row| row.line == line)
            .count()
    }

    /// The left of the text of row `row_ix`: its line's indent and alignment.
    fn row_left(&self, row_ix: usize) -> Pixels {
        let Some(row) = self.rows.get(row_ix) else {
            return Pixels::ZERO;
        };
        let (Some(line), Some(geometry)) = (self.lines.get(row.line), self.geometry.get(row.line))
        else {
            return Pixels::ZERO;
        };
        if let Some(image) = &geometry.image {
            return image.bounds.left();
        }
        let row_width = line.row_width(self.row_in_line(row_ix));
        let free = geometry
            .width
            .map_or(Pixels::ZERO, |width| (width - row_width).max(Pixels::ZERO));
        geometry.left
            + match geometry.align {
                TextAlign::Left => Pixels::ZERO,
                TextAlign::Center => free / 2.,
                TextAlign::Right => free,
            }
    }

    /// X of `offset` relative to the element origin, on row `row_ix`.
    fn x_for_offset(&self, row_ix: usize, offset: usize) -> Pixels {
        if self.showing_placeholder() {
            return self
                .geometry
                .first()
                .filter(|geometry| geometry.rtl)
                .and_then(|geometry| geometry.width)
                .unwrap_or(Pixels::ZERO);
        }
        let Some(row) = self.rows.get(row_ix) else {
            return Pixels::ZERO;
        };
        let Some(line) = self.lines.get(row.line) else {
            return Pixels::ZERO;
        };
        if let Some(image) = self.line_image(row.line) {
            return if offset > row.line_start {
                image.bounds.right()
            } else {
                image.bounds.left()
            };
        }
        self.row_left(row_ix)
            + line.x_in_row(
                self.row_in_line(row_ix),
                offset.saturating_sub(row.line_start),
            )
    }

    /// Where the selection painted on a row is, from the element's left. A line that goes
    /// both ways may have it in several places.
    fn selected_spans(&self, span: &SelectionSpan, newline_width: Pixels) -> Vec<Range<Pixels>> {
        let row = &self.rows[span.row];
        let rtl = self.geometry[row.line].rtl;
        let start = self.x_for_offset(span.row, span.range.start);
        let end = self.x_for_offset(span.row, span.range.end);
        let bidi = self.lines[row.line].unwrapped_layout.bidi;
        if !bidi || self.line_image(row.line).is_some() {
            let newline = if span.includes_newline {
                newline_width
            } else {
                Pixels::ZERO
            };
            let (left, right) = (start.min(end), start.max(end));
            return if rtl {
                vec![left - newline..right]
            } else {
                vec![left..right + newline]
            };
        }
        let left = self.row_left(span.row);
        let line = &self.lines[row.line];
        let row_in_line = self.row_in_line(span.row);
        let range = span.range.start - row.line_start..span.range.end - row.line_start;
        let mut spans: Vec<_> = line
            .spans_in_row(row_in_line, &range)
            .into_iter()
            .map(|span| left + span.start..left + span.end)
            .collect();
        if span.includes_newline {
            spans.push(if rtl {
                left - newline_width..left
            } else {
                let right = left + line.row_width(row_in_line);
                right..right + newline_width
            });
        }
        spans
    }

    /// The images laid out that still need decoding (now marked pending), and the
    /// decoded ones no longer laid out, dropped from the cache for their textures to go.
    fn images_to_decode(&mut self) -> (Vec<InlineImage>, Vec<Arc<RenderImage>>) {
        let shown: Vec<&InlineImage> = self
            .geometry
            .iter()
            .filter_map(|geometry| geometry.image.as_ref())
            .map(|image| &image.image)
            .collect();
        let mut stale = Vec::new();
        self.decoded.retain(|id, decoded| {
            let keep = shown.iter().any(|image| image.id() == *id);
            if let (false, Decoded::Ready(image)) = (keep, &decoded) {
                stale.push(image.clone());
            }
            keep
        });
        let mut pending = Vec::new();
        for image in shown {
            if let std::collections::hash_map::Entry::Vacant(entry) = self.decoded.entry(image.id())
            {
                entry.insert(Decoded::Pending);
                pending.push(image.clone());
            }
        }
        (pending, stale)
    }

    fn line_image(&self, line: usize) -> Option<&LineImage> {
        self.geometry
            .get(line)
            .and_then(|geometry| geometry.image.as_ref())
    }

    /// Offset of the image under `position` (relative to the element origin).
    fn image_at_point(&self, position: Point<Pixels>) -> Option<usize> {
        if self.showing_placeholder() {
            return None;
        }
        self.geometry
            .iter()
            .filter_map(|geometry| geometry.image.as_ref())
            .find(|image| image.bounds.contains(&position))
            .map(|image| image.start)
    }

    /// Caret position of `offset`, relative to the element origin.
    fn position_for_offset(&self, offset: usize) -> Point<Pixels> {
        let row_ix = row_index_for_offset(&self.rows, offset);
        point(self.x_for_offset(row_ix, offset), self.row_top(row_ix))
    }

    /// Closest caret offset to `x` on row `row_ix`.
    fn offset_for_x(&self, text: &str, row_ix: usize, x: Pixels) -> usize {
        if self.showing_placeholder() {
            return 0;
        }
        let Some(row) = self.rows.get(row_ix) else {
            return text.len();
        };
        let Some(line) = self.lines.get(row.line) else {
            return text.len();
        };
        if let Some(image) = self.line_image(row.line) {
            return if x < image.bounds.left() + image.bounds.size.width / 2. {
                row.line_start
            } else {
                row.range.end
            };
        }
        let x = (x - self.row_left(row_ix)).max(Pixels::ZERO);
        let index = row.line_start + line.closest_index_in_row(self.row_in_line(row_ix), x);
        clamp_offset_to_row(text, row, index)
    }

    /// Caret offset under `position` (relative to the element origin).
    fn offset_for_point(&self, text: &str, position: Point<Pixels>) -> usize {
        if self.rows.is_empty() {
            return 0;
        }
        let row = self
            .row_tops
            .partition_point(|top| *top <= position.y)
            .saturating_sub(1);
        self.offset_for_x(text, row.min(self.rows.len() - 1), position.x)
    }
}

/// Multi-line editable text area (compose body). Grows with its content.
pub struct TextArea {
    focus_handle: FocusHandle,
    buffer: TextBuffer,
    placeholder: SharedString,
    min_lines: usize,
    layout: Rc<RefCell<TextLayout>>,
    last_bounds: Option<Bounds<Pixels>>,
    is_selecting: bool,
    /// Preferred x for consecutive Up/Down presses, so the caret returns to
    /// its column after crossing shorter lines.
    goal_x: Option<Pixels>,
    scroll_handle: Option<ScrollHandle>,
    /// Selection highlight when it isn't the theme's: the text may sit on a page
    /// of another color.
    selection_color: Option<Hsla>,
    /// Color of the addresses shown as links when it isn't the theme's, for the
    /// same reason.
    link_color: Option<Hsla>,
    /// Formatting of the text.
    rich: RichText,
    format_revision: u64,
    /// Style the next typed text takes, chosen with nothing selected.
    pending_style: Option<CharStyle>,
    /// `rich` before each undo step of the buffer, and after each undone one.
    rich_undo: Vec<RichText>,
    rich_redo: Vec<RichText>,
    /// Set by keyboard moves/edits; consumed by the next paint to scroll the
    /// tracked container so the caret stays visible.
    autoscroll_requested: bool,
}

impl EventEmitter<TextAreaEvent> for TextArea {}

impl TextArea {
    /// Creates an empty area with the given placeholder and a one-line minimum height.
    pub fn new(placeholder: impl Into<SharedString>, cx: &mut Context<Self>) -> Self {
        Self {
            focus_handle: cx.focus_handle().tab_stop(true),
            buffer: TextBuffer::default(),
            placeholder: placeholder.into(),
            min_lines: 1,
            layout: Rc::default(),
            last_bounds: None,
            is_selecting: false,
            goal_x: None,
            scroll_handle: None,
            selection_color: None,
            link_color: None,
            rich: RichText::default(),
            format_revision: 0,
            pending_style: None,
            rich_undo: Vec::new(),
            rich_redo: Vec::new(),
            autoscroll_requested: false,
        }
    }

    /// Builder: minimum height in rows, so an empty body is still a comfortable
    /// click target.
    pub fn min_lines(mut self, min_lines: usize) -> Self {
        self.min_lines = min_lines.max(1);
        self
    }

    /// Changes the minimum height in rows.
    pub fn set_min_lines(&mut self, min_lines: usize, cx: &mut Context<Self>) {
        self.min_lines = min_lines.max(1);
        cx.notify();
    }

    /// Scrolls `handle`'s container (the scrollable parent this area lives in)
    /// to keep the caret visible after keyboard moves and edits.
    pub fn track_scroll(&mut self, handle: &ScrollHandle) {
        self.scroll_handle = Some(handle.clone());
    }

    /// Sets the selection highlight; `None` follows the theme.
    pub fn set_selection_color(&mut self, color: Option<Hsla>, cx: &mut Context<Self>) {
        self.selection_color = color;
        cx.notify();
    }

    /// Sets the color addresses show in as links; `None` follows the theme.
    pub fn set_link_color(&mut self, color: Option<Hsla>, cx: &mut Context<Self>) {
        self.link_color = color;
        cx.notify();
    }

    /// Current text (always `\n` line endings).
    pub fn content(&self) -> SharedString {
        SharedString::from(self.buffer.text().to_owned())
    }

    /// Whether the text is empty.
    pub fn is_empty(&self) -> bool {
        self.buffer.text().is_empty()
    }

    /// Replaces the text (normalizing `\r\n`), moves the caret to the start and
    /// resets undo history. Does not emit [`TextAreaEvent::Changed`].
    pub fn set_content(&mut self, text: impl AsRef<str>, cx: &mut Context<Self>) {
        self.buffer.set_text(text.as_ref());
        self.rich = RichText::new(self.buffer.text());
        self.format_revision += 1;
        self.pending_style = None;
        self.rich_undo.clear();
        self.rich_redo.clear();
        self.goal_x = None;
        self.autoscroll_requested = true;
        cx.notify();
    }

    /// Clears the text and history. Does not emit [`TextAreaEvent::Changed`].
    pub fn clear(&mut self, cx: &mut Context<Self>) {
        self.set_content("", cx);
    }

    /// Moves the caret to `offset` (UTF-8 bytes, clamped to the text) and
    /// collapses the selection — e.g. to start typing above a quoted reply.
    pub fn set_cursor_offset(&mut self, offset: usize, cx: &mut Context<Self>) {
        self.move_to(offset, cx);
    }

    /// The placeholder shown while the area is empty.
    pub fn placeholder(&self) -> &SharedString {
        &self.placeholder
    }

    /// Updates the placeholder shown while the area is empty.
    pub fn set_placeholder(&mut self, placeholder: impl Into<SharedString>) {
        self.placeholder = placeholder.into();
    }

    /// Caret offset (UTF-8 bytes).
    pub fn cursor_offset(&self) -> usize {
        self.buffer.cursor()
    }

    /// Selected byte range (empty when there is only a caret).
    pub fn selected_range(&self) -> Range<usize> {
        self.buffer.selected_range()
    }

    fn display_text(&self) -> (SharedString, RichText) {
        if self.buffer.text().is_empty() {
            (self.placeholder.clone(), RichText::new(&self.placeholder))
        } else {
            (
                SharedString::from(self.buffer.text().to_owned()),
                self.rich.clone(),
            )
        }
    }

    /// Formatting at the caret, or at the start of the selection.
    pub fn format(&self) -> Format {
        let selected = self.buffer.selected_range();
        let chars = match self.pending_style {
            Some(style) => style,
            None if selected.is_empty() => self.rich.style_at(selected.start),
            // The style of the first selected character, not the one before it.
            None => self
                .rich
                .runs_in(selected.clone())
                .first()
                .map(|(_, style)| *style)
                .unwrap_or_default(),
        };
        Format {
            chars,
            para: self.rich.para(self.first_selected_line()),
        }
    }

    /// The text as e-mail HTML, when anything is formatted or an address is to be
    /// linked; images as `data:` URIs.
    pub fn formatted_html(&self) -> Option<String> {
        let text = self.buffer.text();
        (!self.rich.is_plain_text(text)).then(|| self.rich.to_html(text))
    }

    /// The text as e-mail HTML, when anything is formatted, each image's `src` from
    /// `image_src` (a `cid:` of the mail).
    pub fn formatted_html_with(
        &self,
        image_src: impl Fn(&InlineImage) -> String,
    ) -> Option<String> {
        let text = self.buffer.text();
        (!self.rich.is_plain_text(text)).then(|| self.rich.to_html_with(text, image_src))
    }

    /// The images the text shows, each once, in order.
    pub fn images(&self) -> Vec<InlineImage> {
        self.rich.images_used().into_iter().cloned().collect()
    }

    /// The text with its formatting, without the images it no longer shows.
    pub fn document(&self) -> RichDocument {
        RichDocument {
            text: self.buffer.text().to_owned(),
            rich: self.rich.compacted(),
        }
    }

    /// Replaces the text and its formatting, like [`Self::set_content`]: caret at the
    /// start, history reset, no [`TextAreaEvent::Changed`].
    pub fn set_document(&mut self, document: RichDocument, cx: &mut Context<Self>) {
        let document = document.validated();
        self.set_content(&document.text, cx);
        self.rich = document.rich;
    }

    /// Replaces `range` with `document`, formatting and images included, as one step
    /// that can be undone; the caret goes after it. With the line breaks that keep
    /// every image alone on its line, and, being programmatic, without
    /// [`TextAreaEvent::Changed`]. Returns where `document` itself went.
    pub fn replace_range_with_document(
        &mut self,
        range: Range<usize>,
        document: &RichDocument,
        cx: &mut Context<Self>,
    ) -> Range<usize> {
        let text = self.buffer.text();
        let start = buffer::clamp_to_char_boundary(text, range.start.min(range.end));
        let end = buffer::clamp_to_char_boundary(text, range.end.max(range.start));
        let document = document.clone().validated();
        if start == end && document.is_empty() {
            return start..start;
        }
        let (before, after) = self.rich.document_separators(text, start..end, &document);
        let mut whole = RichDocument::plain(before);
        for part in [&document, &RichDocument::plain(after)] {
            let at = whole.text.len();
            whole.text = whole.rich.splice(&whole.text, at..at, part);
        }
        let before_text = text.to_owned();
        let before_rich = self.rich.clone();
        self.buffer
            .replace(Some(start..end), &whole.text, EditKind::Other);
        self.buffer.take_single_edit();
        let tracked = self.rich.tracked();
        let spliced = self.rich.splice(&before_text, start..end, &whole);
        if spliced != self.buffer.text() {
            // Can't happen with a validated document; never style the wrong bytes.
            self.rich = RichText::new(self.buffer.text());
            self.rich.set_tracked(tracked);
        }
        self.push_rich_undo(before_rich);
        self.format_revision += 1;
        self.after_move(cx);
        let landed = start + before.len();
        landed..landed + document.text.len()
    }

    /// Inserts `image` on its own line at the caret, in place of the selection.
    pub fn insert_image(&mut self, image: InlineImage, cx: &mut Context<Self>) {
        let selected = self.buffer.selected_range();
        let text = self.buffer.text();
        let at_line_start = selected.start == 0 || text.as_bytes()[selected.start - 1] == b'\n';
        let before = if at_line_start { "" } else { "\n" };
        let mut document = RichDocument::plain(&format!("{before}{IMAGE_CHAR}\n"));
        let index = document.rich.add_image(image);
        let image_range = before.len()..before.len() + IMAGE_CHAR.len_utf8();
        document
            .rich
            .update_chars(image_range, move |style| style.image = Some(index));
        self.replace_range_with_document(selected, &document, cx);
        cx.emit(TextAreaEvent::Changed);
    }

    /// The image selected alone (a click selects one).
    pub fn selected_image(&self) -> Option<&InlineImage> {
        let selected = self.buffer.selected_range();
        (selected.len() == IMAGE_CHAR.len_utf8())
            .then(|| self.rich.image_at(self.buffer.text(), selected.start))
            .flatten()
    }

    /// Shows the selected image at `width`×`height`, undone as formatting is.
    pub fn resize_selected_image(&mut self, width: u32, height: u32, cx: &mut Context<Self>) {
        let Some(image) = self.selected_image() else {
            return;
        };
        if (image.width, image.height) == (width, height) {
            return;
        }
        let resized = image.resized(width, height);
        let selected = self.buffer.selected_range();
        self.record_format_step();
        let index = self.rich.add_image(resized);
        self.rich
            .update_chars(selected, move |style| style.image = Some(index));
        self.after_format(cx);
    }

    /// Puts `text` linked to `href` in place of the selection, or of the link the caret
    /// is in.
    pub fn insert_link(&mut self, text: &str, href: &str, cx: &mut Context<Self>) {
        let range = self
            .link_at_caret()
            .map_or_else(|| self.buffer.selected_range(), |(range, _)| range);
        let text = text.replace(['\n', '\r'], " ");
        let mut document = RichDocument::plain(&text);
        let mut style = self.rich.style_at(range.end);
        style.link = Some(document.rich.add_link(href));
        document
            .rich
            .update_chars(0..text.len(), move |current| *current = style);
        let landed = self.replace_range_with_document(range, &document, cx);
        self.set_cursor_offset(landed.end, cx);
        cx.emit(TextAreaEvent::Changed);
    }

    /// Takes away the link at the caret, keeping its text.
    pub fn remove_link(&mut self, cx: &mut Context<Self>) {
        if let Some((range, _)) = self.link_at_caret() {
            self.record_format_step();
            self.rich.update_chars(range, |style| style.link = None);
            self.after_format(cx);
        }
    }

    /// The link the user made at the caret or around the selection.
    pub fn link_at_caret(&self) -> Option<(Range<usize>, String)> {
        let selected = self.buffer.selected_range();
        self.rich
            .link_at(self.buffer.text(), selected.start)
            .filter(|(range, _)| range.end >= selected.end)
    }

    /// The selected text.
    pub fn selected_text(&self) -> String {
        self.buffer.text()[self.buffer.selected_range()].to_string()
    }

    /// Decodes `images` off the UI thread, each at its size on this screen; the
    /// element shows a placeholder until one is ready.
    fn decode_in_background(
        &mut self,
        images: Vec<InlineImage>,
        scale_factor: f32,
        cx: &mut Context<Self>,
    ) {
        for image in images {
            let id = image.id();
            let fit = decode_fit(&image, scale_factor);
            let decode = cx.background_spawn(async move { decode_image(&image.data, fit) });
            cx.spawn(async move |this, cx| {
                let decoded = decode.await;
                let _ = this.update(cx, |area, cx| {
                    // Unless the image left the text meanwhile, or another decode of it
                    // finished first (its texture may already be drawn).
                    if let Some(state @ Decoded::Pending) =
                        area.layout.borrow_mut().decoded.get_mut(&id)
                    {
                        *state = decoded
                            .map_or(Decoded::Failed, |image| Decoded::Ready(Arc::new(image)));
                    }
                    cx.notify();
                });
            })
            .detach();
        }
    }

    /// The range set with [`Self::set_tracked_range`], as the edits since left it.
    pub fn tracked_range(&self) -> Option<Range<usize>> {
        self.rich.tracked()
    }

    /// Follows `range` through the edits to come (see [`RichText::set_tracked`]).
    pub fn set_tracked_range(&mut self, range: Option<Range<usize>>) {
        self.rich.set_tracked(range);
    }

    /// What the owner noted it put in the tracked range; undo brings it back with it.
    pub fn tracked_tag(&self) -> Option<i64> {
        self.rich.tracked_tag()
    }

    /// See [`RichText::set_tracked_tag`].
    pub fn set_tracked_tag(&mut self, tag: Option<i64>) {
        self.rich.set_tracked_tag(tag);
    }

    /// The text for the plain-text version of an e-mail: lists and indents
    /// written out.
    pub fn plain_export(&self) -> String {
        self.rich.to_plain(self.buffer.text())
    }

    pub fn can_undo(&self) -> bool {
        self.buffer.can_undo()
    }

    pub fn can_redo(&self) -> bool {
        self.buffer.can_redo()
    }

    pub fn toggle_bold(&mut self, cx: &mut Context<Self>) {
        self.toggle_chars(|style| style.bold, |style, on| style.bold = on, cx);
    }

    pub fn toggle_italic(&mut self, cx: &mut Context<Self>) {
        self.toggle_chars(|style| style.italic, |style, on| style.italic = on, cx);
    }

    pub fn toggle_underline(&mut self, cx: &mut Context<Self>) {
        self.toggle_chars(
            |style| style.underline,
            |style, on| style.underline = on,
            cx,
        );
    }

    pub fn set_font_family(&mut self, family: FontFamily, cx: &mut Context<Self>) {
        self.update_chars(move |style| style.family = family, cx);
    }

    /// Sets the text color (`0xRRGGBB`; `None`: the page's).
    pub fn set_text_color(&mut self, color: Option<u32>, cx: &mut Context<Self>) {
        self.update_chars(move |style| style.color = color, cx);
    }

    pub fn set_text_size(&mut self, size: TextSize, cx: &mut Context<Self>) {
        self.update_paras(move |para| para.size = size, cx);
    }

    pub fn set_align(&mut self, align: Align, cx: &mut Context<Self>) {
        self.update_paras(move |para| para.align = align, cx);
    }

    /// Makes the selected lines items of `kind`, or plain lines when they are.
    pub fn toggle_list(&mut self, kind: ListKind, cx: &mut Context<Self>) {
        let list = (self.format().para.list != Some(kind)).then_some(kind);
        self.update_paras(move |para| para.list = list, cx);
    }

    /// Indents the selected lines one more (`1`) or one less (`-1`) level.
    pub fn indent(&mut self, delta: i8, cx: &mut Context<Self>) {
        self.update_paras(
            move |para| {
                para.indent = para
                    .indent
                    .saturating_add_signed(delta)
                    .min(rich::MAX_INDENT);
            },
            cx,
        );
    }

    /// Reverts the last step, of the text or its formatting.
    pub fn undo_step(&mut self, cx: &mut Context<Self>) {
        if self.buffer.undo() {
            let previous = self.rich_undo.pop();
            self.restore_rich(previous, true);
            self.after_format(cx);
        }
    }

    /// Reapplies the last undone step.
    pub fn redo_step(&mut self, cx: &mut Context<Self>) {
        if self.buffer.redo() {
            let next = self.rich_redo.pop();
            self.restore_rich(next, false);
            self.after_format(cx);
        }
    }

    /// Makes `state` the formatting, keeping the current one for the other
    /// direction. A missing or stale state falls back to no formatting rather
    /// than styling the wrong bytes.
    fn restore_rich(&mut self, state: Option<RichText>, undoing: bool) {
        let state = state
            .filter(|state| state.matches(self.buffer.text()))
            .unwrap_or_else(|| RichText::new(self.buffer.text()));
        let current = std::mem::replace(&mut self.rich, state);
        if undoing {
            self.rich_redo.push(current);
        } else {
            self.rich_undo.push(current);
        }
        self.pending_style = None;
    }

    fn first_selected_line(&self) -> usize {
        let start = self.buffer.selected_range().start;
        self.buffer.text()[..start].matches('\n').count()
    }

    /// Lines the selection touches (the caret's, without a selection).
    fn selected_lines(&self) -> Range<usize> {
        let selected = self.buffer.selected_range();
        let text = self.buffer.text();
        let first = text[..selected.start].matches('\n').count();
        first..first + text[selected].matches('\n').count() + 1
    }

    fn toggle_chars(
        &mut self,
        get: fn(&CharStyle) -> bool,
        set: fn(&mut CharStyle, bool),
        cx: &mut Context<Self>,
    ) {
        let selected = self.buffer.selected_range();
        let on = if selected.is_empty() {
            !get(&self.format().chars)
        } else {
            !self.rich.all_chars(selected, get)
        };
        self.update_chars(move |style| set(style, on), cx);
    }

    /// With a selection, changes it; with only a caret, what is typed next.
    fn update_chars(&mut self, update: impl Fn(&mut CharStyle), cx: &mut Context<Self>) {
        let selected = self.buffer.selected_range();
        if selected.is_empty() {
            let mut style = self.format().chars;
            update(&mut style);
            self.pending_style = Some(style);
            cx.notify();
            return;
        }
        self.record_format_step();
        self.rich.update_chars(selected, update);
        self.after_format(cx);
    }

    fn update_paras(&mut self, update: impl Fn(&mut ParaStyle), cx: &mut Context<Self>) {
        self.record_format_step();
        self.rich.update_paras(self.selected_lines(), update);
        self.after_format(cx);
    }

    fn record_format_step(&mut self) {
        self.buffer.add_undo_step();
        self.push_rich_undo(self.rich.clone());
    }

    fn push_rich_undo(&mut self, state: RichText) {
        self.rich_undo.push(state);
        if self.rich_undo.len() > MAX_RICH_UNDO {
            self.rich_undo.remove(0);
        }
        self.rich_redo.clear();
    }

    fn after_format(&mut self, cx: &mut Context<Self>) {
        self.format_revision += 1;
        self.autoscroll_requested = true;
        cx.notify();
        cx.emit(TextAreaEvent::Changed);
    }

    /// An empty list item: Enter there ends the list instead of adding one.
    fn ends_list_on_newline(&self) -> bool {
        let selected = self.buffer.selected_range();
        let line = self.first_selected_line();
        selected.is_empty()
            && self.rich.para(line).list.is_some()
            && line_range_at(self.buffer.text(), selected.start).is_empty()
    }

    /// Re-shapes with the last frame's style and width when the text changed
    /// since, so keyboard navigation never works on stale rows.
    fn sync_layout(&self, window: &Window) {
        let mut layout = self.layout.borrow_mut();
        let Some(mut key) = layout.key.clone() else {
            return;
        };
        key.revision = self.buffer.revision();
        key.format_revision = self.format_revision;
        key.marked = self.buffer.marked_range();
        if self.buffer.text().is_empty() {
            key.placeholder
                .get_or_insert_with(|| self.placeholder.clone());
        } else {
            key.placeholder = None;
        }
        layout.ensure(key, || self.display_text(), window);
    }

    fn move_to(&mut self, offset: usize, cx: &mut Context<Self>) {
        self.buffer.move_to(offset);
        self.after_move(cx);
    }

    fn select_to(&mut self, offset: usize, cx: &mut Context<Self>) {
        self.buffer.select_to(offset);
        self.after_move(cx);
    }

    fn after_move(&mut self, cx: &mut Context<Self>) {
        self.pending_style = None;
        self.goal_x = None;
        self.autoscroll_requested = true;
        cx.notify();
    }

    /// Runs a buffer mutation and, when the text changed, emits
    /// [`TextAreaEvent::Changed`].
    fn edit(&mut self, cx: &mut Context<Self>, f: impl FnOnce(&mut TextBuffer)) {
        let revision = self.buffer.revision();
        let steps = self.buffer.undo_steps();
        let before_text = self.buffer.text().to_owned();
        let before_rich = self.rich.clone();
        let mut typed = self
            .pending_style
            .unwrap_or_else(|| self.rich.style_at(self.buffer.selected_range().start));
        typed.image = None;
        self.buffer.take_single_edit();
        f(&mut self.buffer);
        if self.buffer.revision() != revision {
            match self.buffer.take_single_edit() {
                Some((removed, len)) => {
                    let inserted = &self.buffer.text()[removed.start..removed.start + len];
                    self.rich
                        .apply_edit_at(&before_text, removed, inserted, typed);
                }
                None => self
                    .rich
                    .apply_edit(&before_text, self.buffer.text(), typed),
            }
            if self.buffer.undo_steps() != steps {
                self.push_rich_undo(before_rich);
            }
            self.format_revision += 1;
        }
        self.after_move(cx);
        if self.buffer.revision() != revision {
            cx.emit(TextAreaEvent::Changed);
        }
    }

    /// Replaces `range` (the marked text or the selection when `None`) with `text`,
    /// keeping every image alone on its line. Returns how many bytes went before `text`.
    fn replace_keeping_images(
        &mut self,
        range: Option<Range<usize>>,
        text: &str,
        kind: EditKind,
        cx: &mut Context<Self>,
    ) -> usize {
        let range = self.buffer.resolve_range(range);
        let text = buffer::normalize_newlines(text);
        let (before, after) = self
            .rich
            .image_separators(self.buffer.text(), range.clone(), &text);
        let guarded = format!("{before}{text}{after}");
        self.edit(cx, |buffer| {
            buffer.replace(Some(range.clone()), &guarded, kind);
            // Typing in front of an image goes on before it, not after the break
            // that keeps it apart.
            if !after.is_empty() {
                buffer.place_caret(range.start + before.len() + text.len());
            }
        });
        before.len()
    }

    /// Backspace (`forward == false`) or Delete: the selection, or the grapheme next
    /// to the caret with the image whose line it would join.
    fn delete_toward(&mut self, forward: bool, cx: &mut Context<Self>) {
        let Some((range, kind)) = self.buffer.deletion(forward) else {
            return;
        };
        let deleted = match kind {
            EditKind::Typing => {
                self.rich
                    .deletion_range(self.buffer.text(), range.clone(), forward)
            }
            EditKind::Other => Some(range.clone()),
        };
        match deleted {
            Some(deleted) => {
                self.replace_keeping_images(Some(deleted), "", kind, cx);
            }
            // Joining would put the image on a line with text: the key only crosses
            // the break.
            None => self.move_to(if forward { range.end } else { range.start }, cx),
        }
    }

    /// Target of a horizontal move: with a selection, its edge; otherwise
    /// `step` applied to the caret.
    fn collapse_or(&self, to_start: bool, step: impl FnOnce(&str, usize) -> usize) -> usize {
        let selected = self.buffer.selected_range();
        if selected.is_empty() {
            step(self.buffer.text(), self.buffer.cursor())
        } else if to_start {
            selected.start
        } else {
            selected.end
        }
    }

    /// Whether the caret's line goes right to left: the arrows then move the caret the
    /// other way in it, as they point.
    fn goes_right_to_left(&self) -> bool {
        let text = self.buffer.text();
        let cursor = self.buffer.cursor();
        let start = text[..cursor].rfind('\n').map_or(0, |ix| ix + 1);
        let end = text[cursor..]
            .find('\n')
            .map_or(text.len(), |ix| cursor + ix);
        gpui::is_rtl_text(&text[start..end])
    }

    fn left(&mut self, _: &Left, _: &mut Window, cx: &mut Context<Self>) {
        if self.goes_right_to_left() {
            self.go_forward(cx);
        } else {
            self.go_back(cx);
        }
    }

    fn right(&mut self, _: &Right, _: &mut Window, cx: &mut Context<Self>) {
        if self.goes_right_to_left() {
            self.go_back(cx);
        } else {
            self.go_forward(cx);
        }
    }

    fn word_left(&mut self, _: &WordLeft, _: &mut Window, cx: &mut Context<Self>) {
        if self.goes_right_to_left() {
            self.word_forward(cx);
        } else {
            self.word_back(cx);
        }
    }

    fn word_right(&mut self, _: &WordRight, _: &mut Window, cx: &mut Context<Self>) {
        if self.goes_right_to_left() {
            self.word_back(cx);
        } else {
            self.word_forward(cx);
        }
    }

    fn select_left(&mut self, _: &SelectLeft, _: &mut Window, cx: &mut Context<Self>) {
        if self.goes_right_to_left() {
            self.select_forward(cx);
        } else {
            self.select_back(cx);
        }
    }

    fn select_right(&mut self, _: &SelectRight, _: &mut Window, cx: &mut Context<Self>) {
        if self.goes_right_to_left() {
            self.select_back(cx);
        } else {
            self.select_forward(cx);
        }
    }

    fn select_word_left(&mut self, _: &SelectWordLeft, _: &mut Window, cx: &mut Context<Self>) {
        if self.goes_right_to_left() {
            self.select_word_forward(cx);
        } else {
            self.select_word_back(cx);
        }
    }

    fn select_word_right(&mut self, _: &SelectWordRight, _: &mut Window, cx: &mut Context<Self>) {
        if self.goes_right_to_left() {
            self.select_word_back(cx);
        } else {
            self.select_word_forward(cx);
        }
    }

    fn go_back(&mut self, cx: &mut Context<Self>) {
        let offset = self.collapse_or(true, previous_grapheme_boundary);
        self.move_to(offset, cx);
    }

    fn go_forward(&mut self, cx: &mut Context<Self>) {
        let offset = self.collapse_or(false, next_grapheme_boundary);
        self.move_to(offset, cx);
    }

    fn word_back(&mut self, cx: &mut Context<Self>) {
        let offset = self.collapse_or(true, previous_word_start);
        self.move_to(offset, cx);
    }

    fn word_forward(&mut self, cx: &mut Context<Self>) {
        let offset = self.collapse_or(false, next_word_start);
        self.move_to(offset, cx);
    }

    fn select_back(&mut self, cx: &mut Context<Self>) {
        let offset = previous_grapheme_boundary(self.buffer.text(), self.buffer.cursor());
        self.select_to(offset, cx);
    }

    fn select_forward(&mut self, cx: &mut Context<Self>) {
        let offset = next_grapheme_boundary(self.buffer.text(), self.buffer.cursor());
        self.select_to(offset, cx);
    }

    fn select_word_back(&mut self, cx: &mut Context<Self>) {
        let offset = previous_word_start(self.buffer.text(), self.buffer.cursor());
        self.select_to(offset, cx);
    }

    fn select_word_forward(&mut self, cx: &mut Context<Self>) {
        let offset = next_word_start(self.buffer.text(), self.buffer.cursor());
        self.select_to(offset, cx);
    }

    /// Start (`end == false`) or caret end of the visual row holding the caret.
    fn row_edge(&self, end: bool, window: &Window) -> usize {
        self.sync_layout(window);
        let layout = self.layout.borrow();
        let text = self.buffer.text();
        let cursor = self.buffer.cursor();
        if layout.showing_placeholder() || layout.rows.is_empty() {
            // No layout yet: fall back to the logical line.
            let line = line_range_at(text, cursor);
            return if end { line.end } else { line.start };
        }
        let row = &layout.rows[row_index_for_offset(&layout.rows, cursor)];
        if end {
            row_caret_end(text, row)
        } else {
            row.range.start
        }
    }

    fn home(&mut self, _: &Home, window: &mut Window, cx: &mut Context<Self>) {
        let offset = self.row_edge(false, window);
        self.move_to(offset, cx);
    }

    fn end(&mut self, _: &End, window: &mut Window, cx: &mut Context<Self>) {
        let offset = self.row_edge(true, window);
        self.move_to(offset, cx);
    }

    fn select_home(&mut self, _: &SelectHome, window: &mut Window, cx: &mut Context<Self>) {
        let offset = self.row_edge(false, window);
        self.select_to(offset, cx);
    }

    fn select_end(&mut self, _: &SelectEnd, window: &mut Window, cx: &mut Context<Self>) {
        let offset = self.row_edge(true, window);
        self.select_to(offset, cx);
    }

    fn move_to_beginning(&mut self, _: &MoveToBeginning, _: &mut Window, cx: &mut Context<Self>) {
        self.move_to(0, cx);
    }

    fn move_to_end(&mut self, _: &MoveToEnd, _: &mut Window, cx: &mut Context<Self>) {
        self.move_to(self.buffer.text().len(), cx);
    }

    fn select_to_beginning(
        &mut self,
        _: &SelectToBeginning,
        _: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.select_to(0, cx);
    }

    fn select_to_end(&mut self, _: &SelectToEnd, _: &mut Window, cx: &mut Context<Self>) {
        self.select_to(self.buffer.text().len(), cx);
    }

    fn select_all(&mut self, _: &SelectAll, _: &mut Window, cx: &mut Context<Self>) {
        self.buffer.select_all();
        self.after_move(cx);
    }

    /// Moves the caret `delta` visual rows, keeping the preferred column.
    fn move_vertically(
        &mut self,
        delta: isize,
        select: bool,
        window: &Window,
        cx: &mut Context<Self>,
    ) {
        self.sync_layout(window);
        let selected = self.buffer.selected_range();
        let origin = match (select || selected.is_empty(), delta < 0) {
            (true, _) => self.buffer.cursor(),
            (false, true) => selected.start,
            (false, false) => selected.end,
        };
        let (target, goal_x) = {
            let layout = self.layout.borrow();
            let text = self.buffer.text();
            let row = row_index_for_offset(&layout.rows, origin);
            let goal_x = self
                .goal_x
                .unwrap_or_else(|| layout.x_for_offset(row, origin));
            let target = match vertical_target_row(layout.rows.len(), row, delta) {
                Some(target_row) => layout.offset_for_x(text, target_row, goal_x),
                None if delta < 0 => 0,
                None => text.len(),
            };
            (target, goal_x)
        };
        if select {
            self.select_to(target, cx);
        } else {
            self.move_to(target, cx);
        }
        self.goal_x = Some(goal_x);
    }

    fn up(&mut self, _: &Up, window: &mut Window, cx: &mut Context<Self>) {
        self.move_vertically(-1, false, window, cx);
    }

    fn down(&mut self, _: &Down, window: &mut Window, cx: &mut Context<Self>) {
        self.move_vertically(1, false, window, cx);
    }

    fn select_up(&mut self, _: &SelectUp, window: &mut Window, cx: &mut Context<Self>) {
        self.move_vertically(-1, true, window, cx);
    }

    fn select_down(&mut self, _: &SelectDown, window: &mut Window, cx: &mut Context<Self>) {
        self.move_vertically(1, true, window, cx);
    }

    fn backspace(&mut self, _: &Backspace, _: &mut Window, cx: &mut Context<Self>) {
        self.delete_toward(false, cx);
    }

    fn delete(&mut self, _: &Delete, _: &mut Window, cx: &mut Context<Self>) {
        self.delete_toward(true, cx);
    }

    fn newline(&mut self, _: &Newline, _: &mut Window, cx: &mut Context<Self>) {
        if self.ends_list_on_newline() {
            self.update_paras(|para| para.list = None, cx);
            return;
        }
        self.replace_keeping_images(None, "\n", EditKind::Typing, cx);
    }

    fn undo(&mut self, _: &Undo, _: &mut Window, cx: &mut Context<Self>) {
        self.undo_step(cx);
    }

    fn redo(&mut self, _: &Redo, _: &mut Window, cx: &mut Context<Self>) {
        self.redo_step(cx);
    }

    fn bold_action(&mut self, _: &ToggleBold, _: &mut Window, cx: &mut Context<Self>) {
        self.toggle_bold(cx);
    }

    fn italic_action(&mut self, _: &ToggleItalic, _: &mut Window, cx: &mut Context<Self>) {
        self.toggle_italic(cx);
    }

    fn underline_action(&mut self, _: &ToggleUnderline, _: &mut Window, cx: &mut Context<Self>) {
        self.toggle_underline(cx);
    }

    fn paste(&mut self, _: &Paste, _: &mut Window, cx: &mut Context<Self>) {
        let Some(item) = cx.read_from_clipboard() else {
            return;
        };
        // The clipboard has the character of a copied image, not the image.
        let text = item.text().unwrap_or_default().replace(IMAGE_CHAR, "");
        if !text.is_empty() {
            self.replace_keeping_images(None, &text, EditKind::Other, cx);
            return;
        }
        // Nothing left to paste: the selection stays.
        let image = item.into_entries().find_map(|entry| match entry {
            ClipboardEntry::Image(image) => Some(image.bytes),
            ClipboardEntry::String(_) => None,
        });
        if let Some(bytes) = image {
            cx.emit(TextAreaEvent::ImagePasted(bytes));
        }
    }

    fn copy(&mut self, _: &Copy, _: &mut Window, cx: &mut Context<Self>) {
        let copied = clipboard_text(self.buffer.selected_text());
        // An image alone has no text: the clipboard keeps what it had.
        if !copied.is_empty() {
            cx.write_to_clipboard(ClipboardItem::new_string(copied));
        }
    }

    fn cut(&mut self, _: &Cut, _: &mut Window, cx: &mut Context<Self>) {
        let selected = self.buffer.selected_range();
        let copied = clipboard_text(self.buffer.selected_text());
        if !copied.is_empty() {
            cx.write_to_clipboard(ClipboardItem::new_string(copied));
        }
        // Pasting couldn't bring an image back: with one in the selection, Cut only
        // copies (Delete removes it).
        let holds_image = self.buffer.text()[selected.clone()]
            .match_indices(IMAGE_CHAR)
            .any(|(at, _)| {
                self.rich
                    .image_at(self.buffer.text(), selected.start + at)
                    .is_some()
            });
        if !selected.is_empty() && !holds_image {
            self.replace_keeping_images(None, "", EditKind::Other, cx);
        }
    }

    fn offset_for_mouse(&self, position: Point<Pixels>) -> usize {
        let Some(bounds) = self.last_bounds else {
            return 0;
        };
        self.layout
            .borrow()
            .offset_for_point(self.buffer.text(), position - bounds.origin)
    }

    /// A press outside the text but on its page (e.g. below it): the caret goes
    /// to the nearest position and a selection can start from there.
    pub fn press_outside(
        &mut self,
        event: &MouseDownEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.on_mouse_down(event, window, cx);
    }

    fn on_mouse_down(
        &mut self,
        event: &MouseDownEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        set_native_text_focus(window);
        // What was toggled for the caret's old place, as moving it by keyboard does.
        self.pending_style = None;
        window.focus(&self.focus_handle);
        cx.stop_propagation();
        self.is_selecting = true;
        let offset = self.offset_for_mouse(event.position);
        let image = self.last_bounds.and_then(|bounds| {
            self.layout
                .borrow()
                .image_at_point(event.position - bounds.origin)
        });
        let text = self.buffer.text();
        match event.click_count {
            // A click on an image selects it, as in Gmail: Delete then removes it.
            1 if image.is_some() && !event.modifiers.shift => {
                let start = image.unwrap_or_default();
                self.buffer
                    .select_range(start, start + IMAGE_CHAR.len_utf8());
            }
            2 => {
                let word = word_range_at(text, offset);
                self.buffer.select_range(word.start, word.end);
            }
            count if count >= 3 => {
                let line = line_range_at(text, offset);
                // Include the newline so deleting a triple-clicked line removes it.
                let end = (line.end + 1).min(text.len());
                self.buffer.select_range(line.start, end);
            }
            _ if event.modifiers.shift => self.buffer.select_to(offset),
            _ => self.buffer.move_to(offset),
        }
        self.goal_x = None;
        cx.notify();
    }

    fn on_mouse_up(&mut self, _: &MouseUpEvent, _: &mut Window, _: &mut Context<Self>) {
        self.is_selecting = false;
    }

    fn on_mouse_move(&mut self, event: &MouseMoveEvent, _: &mut Window, cx: &mut Context<Self>) {
        if self.is_selecting && event.dragging() {
            let offset = self.offset_for_mouse(event.position);
            self.buffer.select_to(offset);
            self.goal_x = None;
            // Past the visible part, the container follows the selection.
            self.autoscroll_requested = true;
            cx.notify();
        }
    }

    fn range_to_utf16(&self, range: &Range<usize>) -> Range<usize> {
        let text = self.buffer.text();
        offset_to_utf16(text, range.start)..offset_to_utf16(text, range.end)
    }

    fn range_from_utf16(&self, range: &Range<usize>) -> Range<usize> {
        let text = self.buffer.text();
        offset_from_utf16(text, range.start)..offset_from_utf16(text, range.end)
    }
}

impl EntityInputHandler for TextArea {
    fn text_for_range(
        &mut self,
        range_utf16: Range<usize>,
        actual_range: &mut Option<Range<usize>>,
        _window: &mut Window,
        _cx: &mut Context<Self>,
    ) -> Option<String> {
        let range = self.range_from_utf16(&range_utf16);
        actual_range.replace(self.range_to_utf16(&range));
        Some(self.buffer.text()[range].to_owned())
    }

    fn selected_text_range(
        &mut self,
        _ignore_disabled_input: bool,
        _window: &mut Window,
        _cx: &mut Context<Self>,
    ) -> Option<UTF16Selection> {
        Some(UTF16Selection {
            range: self.range_to_utf16(&self.buffer.selected_range()),
            reversed: self.buffer.selection_reversed(),
        })
    }

    fn marked_text_range(
        &self,
        _window: &mut Window,
        _cx: &mut Context<Self>,
    ) -> Option<Range<usize>> {
        self.buffer
            .marked_range()
            .map(|range| self.range_to_utf16(&range))
    }

    fn unmark_text(&mut self, _window: &mut Window, cx: &mut Context<Self>) {
        self.buffer.unmark();
        cx.notify();
    }

    fn replace_text_in_range(
        &mut self,
        range_utf16: Option<Range<usize>>,
        new_text: &str,
        _window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        // Tab is bound to focus navigation; a platform may still deliver it as
        // text input (e.g. through an IME).
        if new_text == "\t" {
            return;
        }
        let range = range_utf16.map(|range| self.range_from_utf16(&range));
        self.replace_keeping_images(range, new_text, EditKind::Typing, cx);
    }

    fn replace_and_mark_text_in_range(
        &mut self,
        range_utf16: Option<Range<usize>>,
        new_text: &str,
        new_selected_range_utf16: Option<Range<usize>>,
        _window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let range = self
            .buffer
            .resolve_range(range_utf16.map(|range| self.range_from_utf16(&range)));
        // The selection is relative to `new_text`, so convert within it, past the
        // line break that keeps an image apart.
        let new_text = buffer::normalize_newlines(new_text);
        let (before, after) =
            self.rich
                .image_separators(self.buffer.text(), range.clone(), &new_text);
        // Without one, the caret ends the composition: before the break that keeps
        // an image after it apart.
        let selected = Some(new_selected_range_utf16.map_or(
            before.len() + new_text.len()..before.len() + new_text.len(),
            |sel| {
                before.len() + offset_from_utf16(&new_text, sel.start)
                    ..before.len() + offset_from_utf16(&new_text, sel.end)
            },
        ));
        let guarded = format!("{before}{new_text}{after}");
        self.edit(cx, |buffer| {
            buffer.replace_and_mark(Some(range), &guarded, selected)
        });
    }

    fn bounds_for_range(
        &mut self,
        range_utf16: Range<usize>,
        element_bounds: Bounds<Pixels>,
        window: &mut Window,
        _cx: &mut Context<Self>,
    ) -> Option<Bounds<Pixels>> {
        self.sync_layout(window);
        let range = self.range_from_utf16(&range_utf16);
        let layout = self.layout.borrow();
        let start = layout.position_for_offset(range.start);
        let end = layout.position_for_offset(range.end);
        let end_x = if end.y == start.y { end.x } else { start.x };
        Some(Bounds::from_corners(
            element_bounds.origin + start,
            element_bounds.origin
                + point(
                    end_x.max(start.x),
                    start.y + layout.row_height(row_index_for_offset(&layout.rows, range.start)),
                ),
        ))
    }

    fn character_index_for_point(
        &mut self,
        point: Point<Pixels>,
        window: &mut Window,
        _cx: &mut Context<Self>,
    ) -> Option<usize> {
        self.sync_layout(window);
        let offset = self.offset_for_mouse(point);
        Some(offset_to_utf16(self.buffer.text(), offset))
    }
}

struct TextAreaElement {
    area: Entity<TextArea>,
}

struct PrepaintState {
    selections: Vec<PaintQuad>,
    cursor: Option<PaintQuad>,
}

impl TextAreaElement {
    /// Layout key for the current state and inherited text style.
    fn layout_key(&self, wrap_width: Option<Pixels>, window: &Window, cx: &App) -> LayoutKey {
        let area = self.area.read(cx);
        let style = window.text_style();
        let empty = area.buffer.text().is_empty();
        LayoutKey {
            revision: area.buffer.revision(),
            format_revision: area.format_revision,
            placeholder: empty.then(|| area.placeholder.clone()),
            marked: area.buffer.marked_range(),
            wrap_width,
            font: style.font(),
            font_size: style.font_size.to_pixels(window.rem_size()),
            line_height: window.line_height(),
            color: if empty {
                cx.theme().colors().text_muted
            } else {
                style.color
            },
            link_color: area.link_color.unwrap_or(cx.theme().colors().text_accent),
            right_to_left: window.right_to_left(),
        }
    }
}

impl IntoElement for TextAreaElement {
    type Element = Self;

    fn into_element(self) -> Self::Element {
        self
    }
}

impl Element for TextAreaElement {
    type RequestLayoutState = ();
    type PrepaintState = PrepaintState;

    fn id(&self) -> Option<ElementId> {
        None
    }

    fn source_location(&self) -> Option<&'static core::panic::Location<'static>> {
        None
    }

    fn request_layout(
        &mut self,
        _id: Option<&GlobalElementId>,
        _inspector_id: Option<&gpui::InspectorElementId>,
        window: &mut Window,
        cx: &mut App,
    ) -> (gpui::LayoutId, Self::RequestLayoutState) {
        let base_key = self.layout_key(None, window, cx);
        let area = self.area.clone();
        let (layout, min_lines) = {
            let area = area.read(cx);
            (area.layout.clone(), area.min_lines)
        };
        let mut style = Style::default();
        style.size.width = relative(1.).into();
        let layout_id =
            window.request_measured_layout(style, move |known, available, window, cx| {
                let wrap_width = known.width.or(match available.width {
                    AvailableSpace::Definite(width) => Some(width),
                    _ => None,
                });
                let mut layout = layout.borrow_mut();
                // Only shape for a real width: min/max-content probes would
                // otherwise reshape the whole document with a different key.
                layout.measured_without_width = wrap_width.is_none();
                if let Some(width) = wrap_width {
                    let key = LayoutKey {
                        wrap_width: Some(width),
                        ..base_key.clone()
                    };
                    layout.ensure(key, || area.read(cx).display_text(), window);
                }
                let width = wrap_width.unwrap_or(match available.width {
                    AvailableSpace::MaxContent => layout.max_width,
                    _ => Pixels::ZERO,
                });
                size(width, layout.content_height(min_lines))
            });
        (layout_id, ())
    }

    fn prepaint(
        &mut self,
        _id: Option<&GlobalElementId>,
        _inspector_id: Option<&gpui::InspectorElementId>,
        bounds: Bounds<Pixels>,
        _request_layout: &mut Self::RequestLayoutState,
        window: &mut Window,
        cx: &mut App,
    ) -> Self::PrepaintState {
        let key = self.layout_key(Some(bounds.size.width), window, cx);
        let (pending, stale) = {
            let area = self.area.read(cx);
            let mut layout = area.layout.borrow_mut();
            layout.ensure(key.clone(), || area.display_text(), window);
            layout.images_to_decode()
        };
        for image in stale {
            window.drop_image(image).ok();
        }
        if !pending.is_empty() {
            let scale_factor = window.scale_factor();
            self.area.update(cx, |area, cx| {
                area.decode_in_background(pending, scale_factor, cx);
            });
        }
        let area = self.area.read(cx);
        let mut layout = area.layout.borrow_mut();
        layout.ensure(key, || area.display_text(), window);

        if std::mem::take(&mut layout.measured_without_width) {
            // The height was guessed without a width; lay out again now that
            // the real wrap width is known.
            let entity = self.area.entity_id();
            window.on_next_frame(move |_, cx| cx.notify(entity));
        }

        let colors = cx.theme().colors();
        let selected = area.buffer.selected_range();
        let row_origin = |row: usize| bounds.origin + point(Pixels::ZERO, layout.row_top(row));
        // A selected newline shows as a sliver past the line end.
        let newline_width = key_font_size(&layout) * 0.4;
        // Off-screen rows of a large selection (select-all on a long reply)
        // are skipped; the scroll container clips them anyway.
        let visible = window.content_mask().bounds;
        let selections = selection_spans(&layout.rows, &selected)
            .into_iter()
            .filter(|span| {
                let top = row_origin(span.row).y;
                top + layout.row_height(span.row) >= visible.top() && top <= visible.bottom()
            })
            .flat_map(|span| {
                let origin = row_origin(span.row);
                let height = layout.row_height(span.row);
                let color = area.selection_color.unwrap_or(colors.element_selected);
                layout
                    .selected_spans(&span, newline_width)
                    .into_iter()
                    .map(move |x| {
                        let corner = origin + point(x.end, height);
                        fill(
                            Bounds::from_corners(origin + point(x.start, Pixels::ZERO), corner),
                            color,
                        )
                    })
            })
            .collect();

        let caret_row = row_index_for_offset(&layout.rows, area.buffer.cursor());
        let line_height = layout.row_height(caret_row);
        let caret_size = layout
            .rows
            .get(caret_row)
            .and_then(|row| layout.geometry.get(row.line))
            .map_or_else(|| key_font_size(&layout), |geometry| geometry.font_size);
        let caret_height = (caret_size * 1.3).min(line_height);
        let caret_origin = bounds.origin
            + layout.position_for_offset(area.buffer.cursor())
            + point(Pixels::ZERO, (line_height - caret_height) / 2.);
        let caret_bounds = Bounds::new(caret_origin, size(px(2.), caret_height));
        let cursor = selected
            .is_empty()
            .then(|| fill(caret_bounds, colors.accent));

        if area.autoscroll_requested {
            if let Some(handle) = area.scroll_handle.as_ref() {
                scroll_into_view(handle, caret_bounds, line_height, window);
            }
        }

        PrepaintState { selections, cursor }
    }

    fn paint(
        &mut self,
        _id: Option<&GlobalElementId>,
        _inspector_id: Option<&gpui::InspectorElementId>,
        bounds: Bounds<Pixels>,
        _request_layout: &mut Self::RequestLayoutState,
        prepaint: &mut Self::PrepaintState,
        window: &mut Window,
        cx: &mut App,
    ) {
        let (focus_handle, layout, selected) = {
            let area = self.area.read(cx);
            (
                area.focus_handle.clone(),
                area.layout.clone(),
                area.buffer.selected_range(),
            )
        };
        let focused = focus_handle.is_focused(window);
        let image_selection = cx.theme().colors().accent.opacity(0.35);
        let image_pending = cx.theme().colors().element_hover;
        window.handle_input(
            &focus_handle,
            ElementInputHandler::new(bounds, self.area.clone()),
            cx,
        );
        // Anywhere in the window: a selection drag may leave the text.
        let dragged = self.area.clone();
        window.on_mouse_event(move |event: &MouseMoveEvent, phase, window, cx| {
            if phase == DispatchPhase::Bubble {
                dragged.update(cx, |area, cx| area.on_mouse_move(event, window, cx));
            }
        });
        // Only the focused field shows its selection, as there is one at a time.
        if focus_handle.is_focused(window) {
            for selection in prepaint.selections.drain(..) {
                window.paint_quad(selection);
            }
        }

        // Only paint lines inside the visible clip: long quoted replies can
        // have thousands of rows of which a screenful is on screen.
        {
            let layout = layout.borrow();
            let visible = window.content_mask().bounds;
            let marker_color = layout
                .key
                .as_ref()
                .map_or_else(|| window.text_style().color, |key| key.color);
            for (line, geometry) in layout.lines.iter().zip(&layout.geometry) {
                let y = bounds.top() + geometry.top;
                let height = geometry.line_height * (line.wrap_boundaries().len() + 1) as f32;
                if y > visible.bottom() {
                    break;
                }
                if y + height < visible.top() {
                    continue;
                }
                let origin = point(bounds.left() + geometry.left, y);
                if let Some(image) = &geometry.image {
                    let shown = Bounds::new(bounds.origin + image.bounds.origin, image.bounds.size);
                    match layout.decoded.get(&image.image.id()) {
                        Some(Decoded::Ready(decoded)) => {
                            window
                                .paint_image(shown, Corners::default(), decoded.clone(), 0, false)
                                .ok();
                        }
                        Some(Decoded::Pending) | None => {
                            window.paint_quad(fill(shown, image_pending))
                        }
                        // What can't be decoded still shows where it is, and can be selected.
                        Some(Decoded::Failed) => window.paint_quad(gpui::outline(
                            shown,
                            marker_color.opacity(0.4),
                            gpui::BorderStyle::Dashed,
                        )),
                    }
                    let image_range = image.start..image.start + IMAGE_CHAR.len_utf8();
                    if focused
                        && selected.start <= image_range.start
                        && selected.end >= image_range.end
                    {
                        window.paint_quad(fill(shown, image_selection));
                    }
                } else {
                    let align_bounds = geometry
                        .width
                        .map(|width| Bounds::new(origin, size(width, height)));
                    line.paint(
                        origin,
                        geometry.line_height,
                        geometry.align,
                        align_bounds,
                        window,
                        cx,
                    )
                    .ok();
                }
                if let Some(marker) = &geometry.marker {
                    let run = TextRun {
                        len: marker.len(),
                        font: window.text_style().font(),
                        color: marker_color,
                        background_color: None,
                        underline: None,
                        strikethrough: None,
                    };
                    let shaped = window.text_system().shape_line(
                        marker.clone(),
                        geometry.font_size,
                        &[run],
                        None,
                    );
                    let marker_x = match geometry.width {
                        Some(width) if geometry.rtl => origin.x + width + px(6.0),
                        _ => origin.x - shaped.width - px(6.0),
                    };
                    shaped
                        .paint(point(marker_x, y), geometry.line_height, window, cx)
                        .ok();
                }
            }
        }

        if focus_handle.is_focused(window) {
            if let Some(cursor) = prepaint.cursor.take() {
                window.paint_quad(cursor);
            }
        }

        self.area.update(cx, |area, _cx| {
            area.last_bounds = Some(bounds);
            area.autoscroll_requested = false;
        });
    }
}

fn key_font_size(layout: &TextLayout) -> Pixels {
    layout.key.as_ref().map_or(px(14.), |key| key.font_size)
}

/// Adjusts `handle`'s offset so `target` (window coordinates) is inside its
/// viewport, with one line of breathing room, and schedules a redraw.
fn scroll_into_view(
    handle: &ScrollHandle,
    target: Bounds<Pixels>,
    margin: Pixels,
    window: &Window,
) {
    let viewport = handle.bounds();
    if viewport.size.height <= Pixels::ZERO {
        return;
    }
    let delta = scroll_delta(
        (viewport.top(), viewport.bottom()),
        (target.top(), target.bottom()),
        margin,
    );
    if delta != Pixels::ZERO {
        let mut offset = handle.offset();
        let max = handle.max_offset().height;
        offset.y = (offset.y + delta).min(Pixels::ZERO).max(-max);
        handle.set_offset(offset);
        window.request_animation_frame();
    }
}

/// Signed offset change (GPUI scroll offsets are <= 0) that brings the
/// vertical span `target` inside `viewport`, keeping `margin` where possible.
fn scroll_delta(viewport: (Pixels, Pixels), target: (Pixels, Pixels), margin: Pixels) -> Pixels {
    let (top, bottom) = viewport;
    let margin = margin.min((bottom - top - (target.1 - target.0)).max(Pixels::ZERO) / 2.);
    if target.0 - margin < top {
        top - (target.0 - margin)
    } else if target.1 + margin > bottom {
        bottom - (target.1 + margin)
    } else {
        Pixels::ZERO
    }
}

impl Render for TextArea {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        div()
            .flex()
            .flex_col()
            .w_full()
            .min_w_0()
            .key_context(KEY_CONTEXT)
            .track_focus(&self.focus_handle(cx))
            .cursor(CursorStyle::IBeam)
            .on_action(focus_next_field)
            .on_action(focus_previous_field)
            .on_action(cx.listener(Self::backspace))
            .on_action(cx.listener(Self::delete))
            .on_action(cx.listener(Self::left))
            .on_action(cx.listener(Self::right))
            .on_action(cx.listener(Self::up))
            .on_action(cx.listener(Self::down))
            .on_action(cx.listener(Self::word_left))
            .on_action(cx.listener(Self::word_right))
            .on_action(cx.listener(Self::home))
            .on_action(cx.listener(Self::end))
            .on_action(cx.listener(Self::move_to_beginning))
            .on_action(cx.listener(Self::move_to_end))
            .on_action(cx.listener(Self::select_left))
            .on_action(cx.listener(Self::select_right))
            .on_action(cx.listener(Self::select_up))
            .on_action(cx.listener(Self::select_down))
            .on_action(cx.listener(Self::select_word_left))
            .on_action(cx.listener(Self::select_word_right))
            .on_action(cx.listener(Self::select_home))
            .on_action(cx.listener(Self::select_end))
            .on_action(cx.listener(Self::select_to_beginning))
            .on_action(cx.listener(Self::select_to_end))
            .on_action(cx.listener(Self::select_all))
            .on_action(cx.listener(Self::newline))
            .on_action(cx.listener(Self::copy))
            .on_action(cx.listener(Self::cut))
            .on_action(cx.listener(Self::paste))
            .on_action(cx.listener(Self::undo))
            .on_action(cx.listener(Self::redo))
            .on_action(cx.listener(Self::bold_action))
            .on_action(cx.listener(Self::italic_action))
            .on_action(cx.listener(Self::underline_action))
            .on_mouse_down(MouseButton::Left, cx.listener(Self::on_mouse_down))
            .on_mouse_up(MouseButton::Left, cx.listener(Self::on_mouse_up))
            .on_mouse_up_out(MouseButton::Left, cx.listener(Self::on_mouse_up))
            .child(TextAreaElement { area: cx.entity() })
    }
}

impl Focusable for TextArea {
    fn focus_handle(&self, _: &App) -> FocusHandle {
        self.focus_handle.clone()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use gpui::{font, hsla};

    fn base_run() -> TextRun {
        TextRun {
            len: 0,
            font: font("Test"),
            color: hsla(0., 0., 0., 1.),
            background_color: None,
            underline: None,
            strikethrough: None,
        }
    }

    fn area(cx: &mut gpui::TestAppContext, text: &str) -> Entity<TextArea> {
        let area = cx.new(|cx| TextArea::new("", cx));
        area.update(cx, |area, cx| area.set_content(text, cx));
        area
    }

    struct DragHost(Entity<TextArea>);

    impl Render for DragHost {
        fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
            div().size_full().child(self.0.clone())
        }
    }

    fn png(width: u32, height: u32) -> Vec<u8> {
        let mut bytes = Vec::new();
        image::DynamicImage::ImageRgba8(image::RgbaImage::new(width, height))
            .write_to(
                &mut std::io::Cursor::new(&mut bytes),
                image::ImageFormat::Png,
            )
            .unwrap();
        bytes
    }

    fn logo(width: u32, height: u32) -> InlineImage {
        InlineImage::new("logo.png", "image/png", png(width, height), width, height)
    }

    #[gpui::test]
    fn an_image_goes_on_its_own_line_and_out_as_a_cid(cx: &mut gpui::TestAppContext) {
        let area = area(cx, "ab");
        area.update(cx, |area, cx| {
            area.buffer.move_to(1);
            area.insert_image(logo(4, 2), cx);
            assert_eq!(area.buffer.text(), format!("a\n{IMAGE_CHAR}\nb"));
            assert_eq!(area.cursor_offset(), area.buffer.text().len() - 1);
            let html = area
                .formatted_html_with(|image| format!("cid:{}", image.name))
                .unwrap();
            assert!(
                html.contains("<img src=\"cid:logo.png\" width=\"4\" height=\"2\""),
                "{html}"
            );
            assert_eq!(area.plain_export(), "a\nb");
            assert_eq!(area.images().len(), 1);
            area.undo_step(cx);
            assert_eq!(area.buffer.text(), "ab");
            assert_eq!(area.formatted_html(), None);
            area.redo_step(cx);
            assert_eq!(area.images().len(), 1);
        });
    }

    #[gpui::test]
    fn typing_or_deleting_next_to_an_image_keeps_it_alone(cx: &mut gpui::TestAppContext) {
        let area = area(cx, "");
        area.update(cx, |area, cx| {
            area.insert_image(logo(4, 2), cx);
            assert_eq!(area.buffer.text(), format!("{IMAGE_CHAR}\n"));
            area.buffer.move_to(IMAGE_CHAR.len_utf8());
            area.replace_keeping_images(None, "x", EditKind::Typing, cx);
            assert_eq!(area.buffer.text(), format!("{IMAGE_CHAR}\nx\n"));
            assert_eq!(area.formatted_html().unwrap().matches("<img").count(), 1);
            // Backspace at the start of "x" takes the image, not just the break.
            area.buffer.move_to(IMAGE_CHAR.len_utf8() + 1);
            area.delete_toward(false, cx);
            assert_eq!(area.buffer.text(), "x\n");
            assert!(area.images().is_empty());
            // Pasted text never carries the character of an image.
            area.insert_image(logo(4, 2), cx);
            area.buffer.move_to(0);
            area.replace_keeping_images(None, "y", EditKind::Other, cx);
            assert!(area.buffer.text().starts_with(&format!("y\n{IMAGE_CHAR}")));
        });
    }

    #[gpui::test]
    fn documents_round_trip_and_replace_what_is_tracked(cx: &mut gpui::TestAppContext) {
        let area = area(cx, "");
        let signature = area.update(cx, |area, cx| {
            area.insert_image(logo(4, 2), cx);
            area.buffer.select_all();
            area.toggle_bold(cx);
            area.document()
        });
        let other = area.update(cx, |area, cx| {
            area.set_content("Hi\n\nBob", cx);
            area.toggle_italic(cx);
            area.document()
        });
        area.update(cx, |area, cx| {
            area.set_document(signature.clone(), cx);
            assert_eq!(area.document(), signature);
            assert!(!area.can_undo());

            area.set_content("Hi\n\nBob", cx);
            area.set_tracked_range(Some(4..7));
            area.buffer.move_to(0);
            area.replace_keeping_images(None, "Oh ", EditKind::Typing, cx);
            assert_eq!(area.tracked_range(), Some(7..10));
            area.replace_range_with_document(7..10, &signature, cx);
            assert_eq!(area.buffer.text(), format!("Oh Hi\n\n{IMAGE_CHAR}\n"));
            assert_eq!(area.images().len(), 1);
            area.undo_step(cx);
            assert_eq!(area.buffer.text(), "Oh Hi\n\nBob");
            assert_eq!(area.tracked_range(), Some(7..10));
            assert_eq!(other.text, "Hi\n\nBob");
        });
    }

    #[gpui::test]
    fn a_document_put_beside_text_keeps_its_image_apart_and_is_not_an_edit(
        cx: &mut gpui::TestAppContext,
    ) {
        let area = area(cx, "HiAnn");
        let edits = Rc::new(RefCell::new(0));
        let counted = edits.clone();
        cx.update(|cx| {
            cx.subscribe(&area, move |_, _: &TextAreaEvent, _| {
                *counted.borrow_mut() += 1
            })
            .detach();
        });
        let mut signature = RichDocument::plain(&format!("{IMAGE_CHAR}\nThanks"));
        let index = signature.rich.add_image(logo(4, 2));
        signature
            .rich
            .update_chars(0..IMAGE_CHAR.len_utf8(), move |style| {
                style.image = Some(index)
            });
        area.update(cx, |area, cx| {
            let landed = area.replace_range_with_document(2..5, &signature, cx);
            assert_eq!(area.buffer.text(), format!("Hi\n{IMAGE_CHAR}\nThanks"));
            assert_eq!(landed, 3..area.buffer.text().len());
            assert!(area.formatted_html().unwrap().contains("<img"));
            area.insert_image(logo(4, 2), cx);
        });
        cx.run_until_parked();
        assert_eq!(
            *edits.borrow(),
            1,
            "only the image the user put in is an edit"
        );
    }

    #[gpui::test]
    fn next_to_an_image_a_key_toward_the_other_side_only_crosses_the_break(
        cx: &mut gpui::TestAppContext,
    ) {
        let area = area(cx, "ab");
        area.update(cx, |area, cx| {
            area.buffer.move_to(2);
            area.insert_image(logo(4, 2), cx);
            let text = area.buffer.text().to_owned();
            // Backspace right before the image, Delete right after it.
            area.buffer.move_to(3);
            area.delete_toward(false, cx);
            assert_eq!(
                (area.buffer.text(), area.cursor_offset()),
                (text.as_str(), 2)
            );
            area.buffer.move_to(2);
            area.delete_toward(true, cx);
            assert_eq!(area.buffer.text(), "ab\n", "Delete takes the image ahead");
        });
    }

    #[gpui::test]
    fn typing_in_front_of_an_image_stays_on_one_line(cx: &mut gpui::TestAppContext) {
        let area = area(cx, "");
        area.update(cx, |area, cx| {
            area.insert_image(logo(4, 2), cx);
            area.buffer.move_to(0);
            for typed in ["h", "i"] {
                area.replace_keeping_images(None, typed, EditKind::Typing, cx);
            }
            assert_eq!(area.buffer.text(), format!("hi\n{IMAGE_CHAR}\n"));
            assert_eq!(area.cursor_offset(), 2);
        });
    }

    #[gpui::test]
    fn an_image_alone_is_neither_copied_nor_cut(cx: &mut gpui::TestAppContext) {
        cx.update(|cx| theme::init(theme::Appearance::Dark, cx));
        let area = area(cx, "");
        area.update(cx, |area, cx| {
            area.insert_image(logo(4, 2), cx);
            area.buffer.select_range(0, IMAGE_CHAR.len_utf8());
        });
        let (_, cx) = cx.add_window_view(|_, _| DragHost(area.clone()));
        cx.update(|_, cx| cx.write_to_clipboard(ClipboardItem::new_string("kept".into())));
        area.update_in(cx, |area, window, cx| {
            area.copy(&Copy, window, cx);
            area.cut(&Cut, window, cx);
        });
        let clipboard = cx.update(|_, cx| cx.read_from_clipboard().and_then(|item| item.text()));
        assert_eq!(clipboard.as_deref(), Some("kept"));
        area.read_with(cx, |area, _| assert_eq!(area.images().len(), 1));
        // With text around it, Cut copies the text and keeps everything.
        area.update_in(cx, |area, window, cx| {
            area.buffer.move_to(0);
            area.replace_keeping_images(None, "Bob", EditKind::Typing, cx);
            area.buffer.select_all();
            area.cut(&Cut, window, cx);
            assert_eq!(area.images().len(), 1);
            assert!(area.buffer.text().starts_with("Bob"));
        });
        let clipboard = cx.update(|_, cx| cx.read_from_clipboard().and_then(|item| item.text()));
        assert_eq!(clipboard.as_deref(), Some("Bob\n"));
        // Pasting only an object's character leaves the selection alone.
        let object = IMAGE_CHAR.to_string();
        cx.update(|_, cx| cx.write_to_clipboard(ClipboardItem::new_string(object)));
        area.update_in(cx, |area, window, cx| {
            area.buffer.select_range(0, 3);
            area.paste(&Paste, window, cx);
            assert!(area.buffer.text().starts_with("Bob"));
        });
    }

    #[gpui::test]
    fn a_pasted_picture_is_handed_to_the_owner_and_text_goes_in(cx: &mut gpui::TestAppContext) {
        cx.update(|cx| theme::init(theme::Appearance::Dark, cx));
        let area = area(cx, "");
        let pasted = std::rc::Rc::new(std::cell::RefCell::new(Vec::new()));
        let seen = pasted.clone();
        cx.update(|cx| {
            cx.subscribe(&area, move |_, event: &TextAreaEvent, _| {
                seen.borrow_mut().push(event.clone());
            })
            .detach();
        });
        let picture = png(4, 2);
        let image = gpui::Image::from_bytes(gpui::ImageFormat::Png, picture.clone());
        let (_, cx) = cx.add_window_view(|_, _| DragHost(area.clone()));
        cx.update(|_, cx| cx.write_to_clipboard(ClipboardItem::new_image(&image)));
        area.update_in(cx, |area, window, cx| area.paste(&Paste, window, cx));
        assert_eq!(*pasted.borrow(), [TextAreaEvent::ImagePasted(picture)]);
        area.read_with(cx, |area, _| assert_eq!(area.content(), ""));
        cx.update(|_, cx| cx.write_to_clipboard(ClipboardItem::new_string("text".into())));
        area.update_in(cx, |area, window, cx| area.paste(&Paste, window, cx));
        assert_eq!(pasted.borrow().last(), Some(&TextAreaEvent::Changed));
        area.read_with(cx, |area, _| assert_eq!(area.content(), "text"));
    }

    #[gpui::test]
    fn the_selected_image_takes_another_size_and_undo_gives_it_back(cx: &mut gpui::TestAppContext) {
        let area = area(cx, "");
        area.update(cx, |area, cx| {
            area.insert_image(logo(40, 20), cx);
            area.resize_selected_image(20, 10, cx);
            assert_eq!(area.images()[0].width, 40, "the caret is after it");
            assert!(area.selected_image().is_none());
            area.buffer.select_range(0, IMAGE_CHAR.len_utf8());
            let id = area.selected_image().unwrap().id();
            area.resize_selected_image(20, 10, cx);
            let resized = area.selected_image().unwrap();
            assert_eq!((resized.width, resized.height), (20, 10));
            assert_ne!(resized.id(), id, "decoded again for its size");
            assert_eq!(area.images().len(), 1);
            area.undo_step(cx);
            assert_eq!(area.images()[0].width, 40);
        });
    }

    #[gpui::test]
    fn a_host_can_set_the_link_color_for_its_page(cx: &mut gpui::TestAppContext) {
        cx.update(|cx| theme::init(theme::Appearance::Dark, cx));
        let area = area(cx, "www.acme.com");
        let link = hsla(0.6, 1., 0.3, 1.);
        area.update(cx, |area, cx| area.set_link_color(Some(link), cx));
        let (_, cx) = cx.add_window_view(|_, _| DragHost(area.clone()));
        cx.run_until_parked();
        area.read_with(cx, |area, _| {
            let layout = area.layout.borrow();
            assert_eq!(layout.key.as_ref().map(|key| key.link_color), Some(link));
            assert!(area
                .formatted_html()
                .unwrap()
                .contains("<a href=\"http://www.acme.com\">"));
        });
    }

    #[gpui::test]
    fn an_image_paints_and_a_click_selects_it(cx: &mut gpui::TestAppContext) {
        cx.update(|cx| theme::init(theme::Appearance::Dark, cx));
        let area = area(cx, "");
        area.update(cx, |area, cx| {
            area.insert_image(logo(40, 30), cx);
            area.buffer.move_to(area.buffer.text().len());
        });
        let (_, cx) = cx.add_window_view(|_, _| DragHost(area.clone()));
        cx.run_until_parked();
        area.read_with(cx, |area, _| {
            let layout = area.layout.borrow();
            let image = layout.line_image(0).expect("an image line");
            assert_eq!(image.bounds.size, size(px(40.), px(30.)));
            assert!(layout.row_height(0) >= px(30.));
            assert!(matches!(
                layout.decoded.values().next(),
                Some(Decoded::Ready(_))
            ));
        });
        cx.simulate_mouse_down(
            point(px(10.0), px(10.0)),
            MouseButton::Left,
            Default::default(),
        );
        cx.run_until_parked();
        area.read_with(cx, |area, _| {
            assert_eq!(area.selected_range(), 0..IMAGE_CHAR.len_utf8());
        });
    }

    #[test]
    fn addresses_show_underlined_in_the_link_color() {
        let link = hsla(0.6, 1., 0.5, 1.);
        let runs = vec![
            TextRun {
                len: 5,
                ..base_run()
            },
            TextRun {
                len: 10,
                ..base_run()
            },
        ];
        let shown = show_links(runs.clone(), &[(3..8, String::new())], link);
        let lens: Vec<_> = shown.iter().map(|run| run.len).collect();
        assert_eq!(lens, [3, 2, 3, 7]);
        let linked: Vec<_> = shown.iter().map(|run| run.underline.is_some()).collect();
        assert_eq!(linked, [false, true, true, false]);
        assert_eq!(shown[1].color, link);
        assert_eq!(show_links(runs.clone(), &[], link), runs);
    }

    #[test]
    fn copied_text_leaves_the_images_out() {
        assert_eq!(
            clipboard_text(&format!("Bob\n{IMAGE_CHAR}\nCEO")),
            "Bob\nCEO"
        );
        assert_eq!(clipboard_text(&format!("a{IMAGE_CHAR}b")), "ab");
        assert_eq!(clipboard_text("plain"), "plain");
    }

    #[test]
    fn a_wide_image_narrows_to_the_line() {
        let image = InlineImage::new("a", "image/png", vec![0], 600, 200);
        assert_eq!(image_size(&image, Some(px(300.))), size(px(300.), px(100.)));
        assert_eq!(image_size(&image, Some(px(900.))), size(px(600.), px(200.)));
        assert_eq!(image_size(&image, None), size(px(600.), px(200.)));
        assert!(decode_image(b"not an image", (10, 10)).is_none());
    }

    /// A JPEG of `width`×`height` whose EXIF says to turn it a quarter clockwise
    /// (Orientation 6, as phones store portrait photos).
    fn turned_jpeg(width: u32, height: u32) -> Vec<u8> {
        let mut jpeg = Vec::new();
        image::DynamicImage::ImageRgb8(image::RgbImage::new(width, height))
            .write_to(
                &mut std::io::Cursor::new(&mut jpeg),
                image::ImageFormat::Jpeg,
            )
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
    fn an_image_decodes_turned_as_its_exif_says_and_only_as_big_as_it_shows() {
        let size_of = |image: RenderImage| {
            let size = image.size(0);
            (size.width.0, size.height.0)
        };
        let turned = decode_image(&turned_jpeg(40, 20), (1000, 1000)).unwrap();
        assert_eq!(size_of(turned), (20, 40));
        let big = decode_image(&png(1000, 500), (100, 100)).unwrap();
        assert_eq!(size_of(big), (100, 50));
        let image = InlineImage::new("a", "image/png", vec![0], 300, 100);
        assert_eq!(decode_fit(&image, 2.0), (600, 200));
        let huge = InlineImage::new("a", "image/png", vec![0], 9000, 10);
        assert_eq!(decode_fit(&huge, 1.0), (2048, 10));
    }

    #[gpui::test]
    fn clicking_elsewhere_forgets_what_was_toggled_for_the_caret(cx: &mut gpui::TestAppContext) {
        cx.update(|cx| theme::init(theme::Appearance::Dark, cx));
        let area = area(cx, "one\ntwo");
        let (_, cx) = cx.add_window_view(|_, _| DragHost(area.clone()));
        cx.run_until_parked();
        area.update(cx, |area, cx| area.toggle_bold(cx));
        area.read_with(cx, |area, _| assert!(area.pending_style.is_some()));
        cx.simulate_mouse_down(
            point(px(1.0), px(1.0)),
            MouseButton::Left,
            Default::default(),
        );
        cx.run_until_parked();
        area.read_with(cx, |area, _| assert!(area.pending_style.is_none()));
    }

    #[gpui::test]
    fn a_drag_keeps_selecting_outside_the_text(cx: &mut gpui::TestAppContext) {
        cx.update(|cx| theme::init(theme::Appearance::Dark, cx));
        let area = area(cx, "one\ntwo");
        let (_, cx) = cx.add_window_view(|_, _| DragHost(area.clone()));
        cx.run_until_parked();
        cx.simulate_mouse_down(
            point(px(1.0), px(1.0)),
            MouseButton::Left,
            Default::default(),
        );
        cx.simulate_mouse_move(
            point(px(5000.0), px(5000.0)),
            Some(MouseButton::Left),
            Default::default(),
        );
        cx.run_until_parked();
        area.read_with(cx, |area, _| assert_eq!(area.selected_range(), 0..7));
        cx.simulate_mouse_up(
            point(px(5000.0), px(5000.0)),
            MouseButton::Left,
            Default::default(),
        );
        cx.simulate_mouse_move(point(px(1.0), px(1.0)), None, Default::default());
        cx.run_until_parked();
        area.read_with(cx, |area, _| assert_eq!(area.selected_range(), 0..7));
    }

    #[gpui::test]
    fn formatting_a_selection_toggles_and_undoes(cx: &mut gpui::TestAppContext) {
        let area = area(cx, "hello world");
        area.update(cx, |area, cx| {
            area.buffer.select_range(0, 5);
            area.toggle_bold(cx);
            assert!(area.format().chars.bold);
            assert!(area.formatted_html().unwrap().contains("<b>hello</b>"));

            area.toggle_bold(cx);
            assert!(!area.format().chars.bold);
            assert_eq!(area.formatted_html(), None);

            area.undo_step(cx);
            assert!(area.format().chars.bold);
            area.undo_step(cx);
            assert_eq!(area.formatted_html(), None);
            assert!(!area.can_undo());
            area.redo_step(cx);
            assert!(area.formatted_html().is_some());
            assert_eq!(area.buffer.text(), "hello world");
        });
    }

    #[gpui::test]
    fn with_only_a_caret_the_style_applies_to_what_is_typed(cx: &mut gpui::TestAppContext) {
        let area = area(cx, "a");
        area.update(cx, |area, cx| {
            area.buffer.move_to(1);
            area.toggle_italic(cx);
            assert!(area.format().chars.italic);
            assert_eq!(area.formatted_html(), None);
            area.edit(cx, |buffer| buffer.replace(None, "b", EditKind::Typing));
            assert!(area.formatted_html().unwrap().contains("<i>b</i>"));
            // Moving the caret forgets a style nothing was typed with.
            area.toggle_underline(cx);
            area.move_to(0, cx);
            assert!(!area.format().chars.underline);
        });
    }

    #[gpui::test]
    fn undo_restores_the_formatting_of_deleted_text(cx: &mut gpui::TestAppContext) {
        let area = area(cx, "hello");
        area.update(cx, |area, cx| {
            area.buffer.select_range(0, 5);
            area.set_text_color(Some(0xff0000), cx);
            area.buffer.select_range(0, 5);
            area.edit(cx, |buffer| buffer.replace(None, "", EditKind::Other));
            assert_eq!(area.buffer.text(), "");
            assert!(area.rich.matches(""));
            area.undo_step(cx);
            assert_eq!(area.buffer.text(), "hello");
            assert!(area.formatted_html().unwrap().contains("#ff0000"));
        });
    }

    #[gpui::test]
    fn paragraph_styles_cover_the_selected_lines(cx: &mut gpui::TestAppContext) {
        let area = area(cx, "one\ntwo\nthree");
        area.update(cx, |area, cx| {
            area.buffer.select_range(1, 5);
            area.set_align(Align::Center, cx);
            assert_eq!(area.rich.para(0).align, Align::Center);
            assert_eq!(area.rich.para(1).align, Align::Center);
            assert_eq!(area.rich.para(2).align, Align::Left);
            area.indent(1, cx);
            area.indent(-1, cx);
            area.indent(-1, cx);
            assert_eq!(area.rich.para(0).indent, 0);
            area.set_text_size(TextSize::Huge, cx);
            assert_eq!(area.format().para.size, TextSize::Huge);
        });
    }

    #[gpui::test]
    fn lists_toggle_and_enter_on_an_empty_item_ends_them(cx: &mut gpui::TestAppContext) {
        let area = area(cx, "a");
        area.update(cx, |area, cx| {
            area.toggle_list(ListKind::Bullet, cx);
            assert_eq!(area.format().para.list, Some(ListKind::Bullet));
            area.toggle_list(ListKind::Numbered, cx);
            assert_eq!(area.format().para.list, Some(ListKind::Numbered));
            area.buffer.move_to(1);
            assert_eq!(area.plain_export(), "1. a");
            area.edit(cx, |buffer| buffer.replace(None, "\n", EditKind::Typing));
            assert_eq!(area.format().para.list, Some(ListKind::Numbered));
            assert!(area.ends_list_on_newline());
            assert_eq!(area.plain_export(), "1. a\n2. ");
        });
    }

    #[gpui::test]
    fn set_content_forgets_the_formatting(cx: &mut gpui::TestAppContext) {
        let area = area(cx, "a");
        area.update(cx, |area, cx| {
            area.buffer.select_range(0, 1);
            area.toggle_bold(cx);
            area.set_content("b", cx);
            assert_eq!(area.formatted_html(), None);
            assert!(!area.can_undo());
        });
    }

    #[test]
    fn marked_text_runs_underlines_only_marked_range() {
        let runs = marked_text_runs(10, Some(&(2..5)), base_run());
        let lens: Vec<_> = runs.iter().map(|run| run.len).collect();
        assert_eq!(lens, vec![2, 3, 5]);
        assert!(runs[1].underline.is_some() && runs[0].underline.is_none());

        let runs = marked_text_runs(4, Some(&(0..4)), base_run());
        assert_eq!(runs.len(), 1);
        assert!(runs[0].underline.is_some());

        let runs = marked_text_runs(4, None, base_run());
        assert_eq!((runs.len(), runs[0].len), (1, 4));
        // A stale mark past the end is ignored instead of producing bad runs.
        assert_eq!(marked_text_runs(4, Some(&(2..9)), base_run()).len(), 1);
    }

    #[test]
    fn scroll_delta_keeps_target_in_viewport() {
        let viewport = (px(100.), px(300.));
        let margin = px(20.);
        assert_eq!(scroll_delta(viewport, (px(150.), px(170.)), margin), px(0.));
        // Below: scroll content up (negative delta).
        assert_eq!(
            scroll_delta(viewport, (px(290.), px(310.)), margin),
            px(-30.)
        );
        // Above: scroll content down (positive delta).
        assert_eq!(scroll_delta(viewport, (px(90.), px(110.)), margin), px(30.));
        // A viewport too small for the margin still shows the target.
        assert_eq!(
            scroll_delta((px(0.), px(20.)), (px(30.), px(50.)), margin),
            px(-30.)
        );
    }

    #[test]
    fn a_line_goes_the_way_of_its_first_letter() {
        assert!(rtl_line("مرحبا hello", false));
        assert!(!rtl_line("hello مرحبا", true));
        assert!(rtl_line("12 -", true), "no letters: as the window");
        assert!(!rtl_line("", false));
        assert_eq!(line_align(Align::Left, true), TextAlign::Right);
        assert_eq!(line_align(Align::Left, false), TextAlign::Left);
        assert_eq!(line_align(Align::Center, true), TextAlign::Center);
        assert_eq!(line_align(Align::Right, true), TextAlign::Right);
    }

    #[gpui::test]
    fn an_empty_body_starts_at_the_right_in_a_right_to_left_window(cx: &mut gpui::TestAppContext) {
        cx.update(|cx| theme::init(theme::Appearance::Dark, cx));
        let area = area(cx, "");
        let (_, cx) = cx.add_window_view(|_, _| DragHost(area.clone()));
        let caret = |cx: &mut gpui::VisualTestContext| {
            cx.run_until_parked();
            area.read_with(cx, |area, _| {
                let width = area.last_bounds.expect("drawn").size.width;
                (area.layout.borrow().x_for_offset(0, 0), width)
            })
        };
        assert_eq!(caret(cx).0, px(0.0));
        cx.update(|_, cx| cx.set_right_to_left(true));
        let (x, width) = caret(cx);
        assert_eq!(x, width);
        // A line of text in a list: its room for the marker is at the right.
        area.update(cx, |area, cx| {
            area.set_content("مرحبا", cx);
            area.toggle_list(ListKind::Bullet, cx);
        });
        let (_, width) = caret(cx);
        area.read_with(cx, |area, _| {
            let layout = area.layout.borrow();
            let right = layout.row_left(0) + layout.lines[0].row_width(0);
            assert_eq!(right, width - px(LIST_GUTTER));
        });
    }

    #[gpui::test]
    fn rows_are_counted_within_their_line(cx: &mut gpui::TestAppContext) {
        cx.update(|cx| theme::init(theme::Appearance::Dark, cx));
        let area = area(cx, &format!("a\n{}", "word ".repeat(400)));
        let (_, cx) = cx.add_window_view(|_, _| DragHost(area.clone()));
        cx.run_until_parked();
        area.read_with(cx, |area, _| {
            let layout = area.layout.borrow();
            assert!(layout.rows.len() > 3);
            let rows: Vec<usize> = (0..4).map(|row| layout.row_in_line(row)).collect();
            assert_eq!(rows, [0, 0, 1, 2]);
        });
    }

    #[gpui::test]
    fn a_selection_covers_its_text_and_the_line_end(cx: &mut gpui::TestAppContext) {
        cx.update(|cx| theme::init(theme::Appearance::Dark, cx));
        let text = "abc\nسلام\n\nx";
        let area = area(cx, text);
        let (_, cx) = cx.add_window_view(|_, _| DragHost(area.clone()));
        cx.run_until_parked();
        area.read_with(cx, |area, _| {
            let layout = area.layout.borrow();
            let spans = selection_spans(&layout.rows, &(1..text.len() - 1));
            let x: Vec<_> = spans
                .iter()
                .map(|span| layout.selected_spans(span, px(5.0)))
                .collect();
            let width = |line: usize| layout.lines[line].row_width(0);
            let left = layout.row_left(1);
            assert!(left > px(0.0), "the Arabic line is at the right");
            assert_eq!(x[0], [layout.x_for_offset(0, 1)..width(0) + px(5.0)]);
            assert_eq!(x[1], [left..left + width(1), left - px(5.0)..left]);
            assert_eq!(x[2], [px(0.0)..px(5.0)], "an empty line shows its end");
            let part = selection_spans(&layout.rows, &(4..6));
            let part = layout.selected_spans(&part[0], px(5.0));
            assert_eq!(part.len(), 1);
            assert!(part[0].end - part[0].start < width(1));
        });
    }

    #[gpui::test]
    fn the_arrows_go_where_they_point(cx: &mut gpui::TestAppContext) {
        cx.update(|cx| theme::init(theme::Appearance::Dark, cx));
        let area = area(cx, "ab\nسلام");
        let (_, cx) = cx.add_window_view(|_, _| DragHost(area.clone()));
        area.update_in(cx, |area, window, cx| {
            area.buffer.move_to(3);
            area.left(&Left, window, cx);
            assert_eq!(area.cursor_offset(), 5, "onward in the Arabic line");
            area.right(&Right, window, cx);
            assert_eq!(area.cursor_offset(), 3);
            area.select_word_left(&SelectWordLeft, window, cx);
            assert_eq!(area.buffer.selected_range(), 3..area.buffer.text().len());
            area.buffer.move_to(1);
            area.right(&Right, window, cx);
            assert_eq!(area.cursor_offset(), 2);
        });
    }
}
