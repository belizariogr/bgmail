//! Single-line text field backed by GPUI's platform input handler.
//!
//! Adapted from GPUI's `examples/input.rs`, styled for BGMail and exposed as a
//! reusable component (search box, settings fields, etc.).

use std::ops::Range;

use gpui::{
    actions, fill, point, px, relative, App, Bounds, ClipboardItem, ContentMask, Context,
    CursorStyle, DispatchPhase, Element, ElementId, ElementInputHandler, Entity,
    EntityInputHandler, EventEmitter, FocusHandle, Focusable, GlobalElementId, KeyBinding,
    MouseButton, MouseDownEvent, MouseMoveEvent, MouseUpEvent, PaintQuad, Pixels, Point, Render,
    ShapedLine, SharedString, Style, TextRun, UTF16Selection, Window,
};
use theme::ActiveTheme;
use unicode_segmentation::UnicodeSegmentation;

use crate::prelude::*;
use crate::text_area::{marked_text_runs, word_range_at};

#[cfg(target_os = "windows")]
pub fn set_native_text_focus(window: &Window) {
    use raw_window_handle::{HasWindowHandle, RawWindowHandle};
    use windows::Win32::Foundation::HWND;
    use windows::Win32::UI::Input::KeyboardAndMouse::SetFocus;

    // Fully qualified to disambiguate from GPUI's inherent `Window::window_handle`.
    let Ok(handle) = HasWindowHandle::window_handle(window) else {
        return;
    };
    let RawWindowHandle::Win32(win32) = handle.as_raw() else {
        return;
    };
    let hwnd = HWND(win32.hwnd.get() as *mut core::ffi::c_void);

    // SAFETY: `hwnd` is GPUI's live native window handle and is used only during
    // the current click/focus event. `SetFocus` transfers keyboard focus to that
    // HWND without taking ownership or retaining the handle.
    unsafe {
        let _ = SetFocus(Some(hwnd));
    }
}

#[cfg(not(target_os = "windows"))]
pub fn set_native_text_focus(_window: &Window) {}

actions!(
    text_input,
    [
        Backspace,
        Delete,
        Left,
        Right,
        WordLeft,
        WordRight,
        SelectLeft,
        SelectRight,
        SelectWordLeft,
        SelectWordRight,
        SelectAll,
        Home,
        End,
        SelectHome,
        SelectEnd,
        Paste,
        Cut,
        Copy,
    ]
);

/// Byte offset of the previous word start (Windows-style Ctrl+Left).
pub(crate) fn previous_word_start(content: &str, offset: usize) -> usize {
    if offset == 0 {
        return 0;
    }
    let before = &content[..offset.min(content.len())];
    let trimmed_end = before.trim_end().len();
    if trimmed_end == 0 {
        return 0;
    }
    let before_word = &before[..trimmed_end];
    if let Some((ws_idx, ws)) = before_word
        .char_indices()
        .rev()
        .find(|(_, c)| c.is_whitespace())
    {
        let after_ws = ws_idx + ws.len_utf8();
        content[after_ws..trimmed_end]
            .char_indices()
            .find(|(_, c)| !c.is_whitespace())
            .map(|(i, _)| after_ws + i)
            .unwrap_or(after_ws)
    } else {
        0
    }
}

gpui::actions!(
    ui,
    [
        /// Moves focus to the next text field of the window (Tab).
        FocusNext,
        /// Moves focus to the previous text field of the window (Shift+Tab).
        FocusPrevious,
    ]
);

/// Tab handler shared by the text components.
pub(crate) fn focus_next_field(_: &FocusNext, window: &mut Window, _: &mut App) {
    window.focus_next();
    set_native_text_focus(window);
}

/// Shift+Tab handler shared by the text components.
pub(crate) fn focus_previous_field(_: &FocusPrevious, window: &mut Window, _: &mut App) {
    window.focus_prev();
    set_native_text_focus(window);
}

/// Byte offset of the next word start (Windows-style Ctrl+Right).
pub(crate) fn next_word_start(content: &str, offset: usize) -> usize {
    let len = content.len();
    if offset >= len {
        return len;
    }
    let after = &content[offset..];
    let skip_word = after
        .find(|c: char| c.is_whitespace())
        .unwrap_or(after.len());
    let mut pos = offset + skip_word;
    while pos < len {
        let ch = content[pos..].chars().next().unwrap();
        if !ch.is_whitespace() {
            break;
        }
        pos += ch.len_utf8();
    }
    pos
}

/// Folds `\r\n` / `\r` / `\n` into single spaces for a one-line field.
pub(crate) fn single_line(text: &str) -> String {
    text.replace("\r\n", " ").replace(['\r', '\n'], " ")
}

/// Selection made by a repeated click at `offset`: a double click takes the
/// word and a triple click the whole field. A masked field selects everything
/// on a double click too, so its word boundaries stay hidden.
fn click_selection(
    content: &str,
    offset: usize,
    click_count: usize,
    masked: bool,
) -> Option<Range<usize>> {
    match click_count {
        0 | 1 => None,
        2 if !masked => Some(word_range_at(content, offset)),
        _ => Some(0..content.len()),
    }
}

/// Glyph drawn for every character of a masked (password) field.
const MASK_CHAR: char = '\u{2022}';

/// Display text of a masked field: one [`MASK_CHAR`] per character.
pub(crate) fn masked_text(content: &str) -> String {
    content.chars().map(|_| MASK_CHAR).collect()
}

/// Maps a byte offset of `content` to the same position in [`masked_text`].
pub(crate) fn masked_offset(content: &str, offset: usize) -> usize {
    content[..offset.min(content.len())].chars().count() * MASK_CHAR.len_utf8()
}

/// Inverse of [`masked_offset`]: a byte offset of the masked text back to a
/// character boundary of `content`.
pub(crate) fn unmasked_offset(content: &str, display_offset: usize) -> usize {
    content
        .char_indices()
        .nth(display_offset / MASK_CHAR.len_utf8())
        .map_or(content.len(), |(ix, _)| ix)
}

/// Registers the key bindings consumed by [`TextInput`]. Call once at app startup.
pub fn bind_keys(cx: &mut App) {
    const CONTEXT: Option<&str> = Some("TextInput");

    cx.bind_keys([
        KeyBinding::new("tab", FocusNext, CONTEXT),
        KeyBinding::new("shift-tab", FocusPrevious, CONTEXT),
        KeyBinding::new("backspace", Backspace, CONTEXT),
        KeyBinding::new("delete", Delete, CONTEXT),
        KeyBinding::new("left", Left, CONTEXT),
        KeyBinding::new("right", Right, CONTEXT),
        KeyBinding::new("shift-left", SelectLeft, CONTEXT),
        KeyBinding::new("shift-right", SelectRight, CONTEXT),
        KeyBinding::new("home", Home, CONTEXT),
        KeyBinding::new("end", End, CONTEXT),
        KeyBinding::new("shift-home", SelectHome, CONTEXT),
        KeyBinding::new("shift-end", SelectEnd, CONTEXT),
        KeyBinding::new("cmd-a", SelectAll, CONTEXT),
        #[cfg(not(target_os = "macos"))]
        KeyBinding::new("ctrl-a", SelectAll, CONTEXT),
        KeyBinding::new("cmd-v", Paste, CONTEXT),
        KeyBinding::new("ctrl-v", Paste, CONTEXT),
        KeyBinding::new("cmd-c", Copy, CONTEXT),
        KeyBinding::new("ctrl-c", Copy, CONTEXT),
        KeyBinding::new("cmd-x", Cut, CONTEXT),
        KeyBinding::new("ctrl-x", Cut, CONTEXT),
    ]);

    // Windows/Linux: Ctrl for word and document navigation (Zed default-windows).
    #[cfg(not(target_os = "macos"))]
    cx.bind_keys([
        KeyBinding::new("ctrl-left", WordLeft, CONTEXT),
        KeyBinding::new("ctrl-right", WordRight, CONTEXT),
        KeyBinding::new("ctrl-shift-left", SelectWordLeft, CONTEXT),
        KeyBinding::new("ctrl-shift-right", SelectWordRight, CONTEXT),
        KeyBinding::new("ctrl-home", Home, CONTEXT),
        KeyBinding::new("ctrl-end", End, CONTEXT),
        KeyBinding::new("ctrl-shift-home", SelectHome, CONTEXT),
        KeyBinding::new("ctrl-shift-end", SelectEnd, CONTEXT),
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
        KeyBinding::new("cmd-up", Home, CONTEXT),
        KeyBinding::new("cmd-down", End, CONTEXT),
        KeyBinding::new("cmd-shift-up", SelectHome, CONTEXT),
        KeyBinding::new("cmd-shift-down", SelectEnd, CONTEXT),
        KeyBinding::new("cmd-home", Home, CONTEXT),
        KeyBinding::new("cmd-end", End, CONTEXT),
        KeyBinding::new("ctrl-a", Home, CONTEXT),
        KeyBinding::new("ctrl-e", End, CONTEXT),
        KeyBinding::new("ctrl-shift-a", SelectHome, CONTEXT),
        KeyBinding::new("ctrl-shift-e", SelectEnd, CONTEXT),
    ]);
}

/// Events emitted by [`TextInput`].
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum TextInputEvent {
    /// The user changed the text (typing, IME, paste, cut, delete).
    /// Programmatic `clear` does not emit it.
    Changed,
}

/// Single-line editable text field.
pub struct TextInput {
    focus_handle: FocusHandle,
    content: SharedString,
    placeholder: SharedString,
    selected_range: Range<usize>,
    selection_reversed: bool,
    marked_range: Option<Range<usize>>,
    last_layout: Option<ShapedLine>,
    /// How far the text is scrolled to keep the caret in view.
    scroll_x: Pixels,
    last_bounds: Option<Bounds<Pixels>>,
    is_selecting: bool,
    /// Password field: draws bullets and refuses copy/cut.
    masked: bool,
}

impl EventEmitter<TextInputEvent> for TextInput {}

impl TextInput {
    /// Creates an empty field with the given placeholder.
    pub fn new(placeholder: impl Into<SharedString>, cx: &mut Context<Self>) -> Self {
        Self {
            focus_handle: cx.focus_handle().tab_stop(true),
            content: SharedString::default(),
            placeholder: placeholder.into(),
            selected_range: 0..0,
            selection_reversed: false,
            marked_range: None,
            last_layout: None,
            scroll_x: px(0.0),
            last_bounds: None,
            is_selecting: false,
            masked: false,
        }
    }

    /// Masks the text (password fields): each character is drawn as a
    /// bullet and copy/cut are disabled.
    pub fn set_masked(&mut self, masked: bool, cx: &mut Context<Self>) {
        self.masked = masked;
        cx.notify();
    }

    /// Offset in the drawn line for a byte offset of the content.
    fn display_offset(&self, offset: usize) -> usize {
        if self.masked {
            masked_offset(&self.content, offset)
        } else {
            offset
        }
    }

    /// Byte offset of the content for an offset in the drawn line.
    fn content_offset(&self, display_offset: usize) -> usize {
        if self.masked {
            unmasked_offset(&self.content, display_offset)
        } else {
            display_offset
        }
    }

    /// Selects all the text, for what is typed next to replace it.
    pub fn select_all_content(&mut self, cx: &mut Context<Self>) {
        self.selected_range = 0..self.content.len();
        cx.notify();
    }

    /// The selection, in bytes of the content; empty at the caret.
    pub fn selected_range(&self) -> std::ops::Range<usize> {
        self.selected_range.clone()
    }

    /// Current text content.
    pub fn content(&self) -> SharedString {
        self.content.clone()
    }

    /// Clears the field content.
    pub fn clear(&mut self, cx: &mut Context<Self>) {
        self.content = SharedString::default();
        self.selected_range = 0..0;
        self.marked_range = None;
        cx.notify();
    }

    /// Replaces the text (line breaks become spaces: the field is single-line)
    /// and puts the caret at the end. Like `clear`, does not emit
    /// [`TextInputEvent::Changed`].
    pub fn set_content(&mut self, text: impl AsRef<str>, cx: &mut Context<Self>) {
        self.content = single_line(text.as_ref()).into();
        self.selected_range = self.content.len()..self.content.len();
        self.marked_range = None;
        cx.notify();
    }

    /// The placeholder shown when the field is empty.
    pub fn placeholder(&self) -> &SharedString {
        &self.placeholder
    }

    /// Updates the placeholder shown when the field is empty.
    pub fn set_placeholder(&mut self, placeholder: impl Into<SharedString>) {
        self.placeholder = placeholder.into();
    }

    /// Whether the text goes right to left: the arrows then move the caret the other way
    /// in it, as they point.
    fn goes_right_to_left(&self) -> bool {
        gpui::is_rtl_text(&self.content)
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
        if self.selected_range.is_empty() {
            self.move_to(self.previous_boundary(self.cursor_offset()), cx);
        } else {
            self.move_to(self.selected_range.start, cx);
        }
    }

    fn go_forward(&mut self, cx: &mut Context<Self>) {
        if self.selected_range.is_empty() {
            self.move_to(self.next_boundary(self.selected_range.end), cx);
        } else {
            self.move_to(self.selected_range.end, cx);
        }
    }

    fn word_back(&mut self, cx: &mut Context<Self>) {
        if self.selected_range.is_empty() {
            self.move_to(
                previous_word_start(self.content.as_str(), self.cursor_offset()),
                cx,
            );
        } else {
            self.move_to(self.selected_range.start, cx);
        }
    }

    fn word_forward(&mut self, cx: &mut Context<Self>) {
        if self.selected_range.is_empty() {
            self.move_to(
                next_word_start(self.content.as_str(), self.cursor_offset()),
                cx,
            );
        } else {
            self.move_to(self.selected_range.end, cx);
        }
    }

    fn select_back(&mut self, cx: &mut Context<Self>) {
        self.select_to(self.previous_boundary(self.cursor_offset()), cx);
    }

    fn select_forward(&mut self, cx: &mut Context<Self>) {
        self.select_to(self.next_boundary(self.cursor_offset()), cx);
    }

    fn select_word_back(&mut self, cx: &mut Context<Self>) {
        self.select_to(
            previous_word_start(self.content.as_str(), self.cursor_offset()),
            cx,
        );
    }

    fn select_word_forward(&mut self, cx: &mut Context<Self>) {
        self.select_to(
            next_word_start(self.content.as_str(), self.cursor_offset()),
            cx,
        );
    }

    fn select_home(&mut self, _: &SelectHome, _: &mut Window, cx: &mut Context<Self>) {
        self.select_to(0, cx);
    }

    fn select_end(&mut self, _: &SelectEnd, _: &mut Window, cx: &mut Context<Self>) {
        self.select_to(self.content.len(), cx);
    }

    fn select_all(&mut self, _: &SelectAll, _: &mut Window, cx: &mut Context<Self>) {
        self.move_to(0, cx);
        self.select_to(self.content.len(), cx);
    }

    fn home(&mut self, _: &Home, _: &mut Window, cx: &mut Context<Self>) {
        self.move_to(0, cx);
    }

    fn end(&mut self, _: &End, _: &mut Window, cx: &mut Context<Self>) {
        self.move_to(self.content.len(), cx);
    }

    fn backspace(&mut self, _: &Backspace, window: &mut Window, cx: &mut Context<Self>) {
        if self.selected_range.is_empty() {
            self.select_to(self.previous_boundary(self.cursor_offset()), cx);
        }
        self.replace_text_in_range(None, "", window, cx);
    }

    fn delete(&mut self, _: &Delete, window: &mut Window, cx: &mut Context<Self>) {
        if self.selected_range.is_empty() {
            self.select_to(self.next_boundary(self.cursor_offset()), cx);
        }
        self.replace_text_in_range(None, "", window, cx);
    }

    fn on_mouse_down(
        &mut self,
        event: &MouseDownEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        set_native_text_focus(window);
        window.focus(&self.focus_handle);
        cx.stop_propagation();
        self.is_selecting = true;
        let offset = self.index_for_mouse_position(event.position);
        if let Some(range) = click_selection(&self.content, offset, event.click_count, self.masked)
        {
            self.selected_range = range;
            self.selection_reversed = false;
            cx.notify();
        } else if event.modifiers.shift {
            self.select_to(offset, cx);
        } else {
            self.move_to(offset, cx);
        }
    }

    fn on_mouse_up(&mut self, _: &MouseUpEvent, _window: &mut Window, _: &mut Context<Self>) {
        self.is_selecting = false;
    }

    fn on_mouse_move(&mut self, event: &MouseMoveEvent, _: &mut Window, cx: &mut Context<Self>) {
        if self.is_selecting {
            self.select_to(self.index_for_mouse_position(event.position), cx);
        }
    }

    fn paste(&mut self, _: &Paste, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(text) = cx.read_from_clipboard().and_then(|item| item.text()) {
            // In a password, a line break copied along isn't part of it.
            let text = if self.masked {
                text.replace(['\r', '\n'], "")
            } else {
                single_line(&text)
            };
            self.replace_text_in_range(None, &text, window, cx);
        }
    }

    fn copy(&mut self, _: &Copy, _: &mut Window, cx: &mut Context<Self>) {
        if !self.selected_range.is_empty() && !self.masked {
            cx.write_to_clipboard(ClipboardItem::new_string(
                self.content[self.selected_range.clone()].to_string(),
            ));
        }
    }

    fn cut(&mut self, _: &Cut, window: &mut Window, cx: &mut Context<Self>) {
        if !self.selected_range.is_empty() && !self.masked {
            cx.write_to_clipboard(ClipboardItem::new_string(
                self.content[self.selected_range.clone()].to_string(),
            ));
            self.replace_text_in_range(None, "", window, cx);
        }
    }

    fn move_to(&mut self, offset: usize, cx: &mut Context<Self>) {
        self.selected_range = offset..offset;
        cx.notify();
    }

    fn cursor_offset(&self) -> usize {
        if self.selection_reversed {
            self.selected_range.start
        } else {
            self.selected_range.end
        }
    }

    fn index_for_mouse_position(&self, position: Point<Pixels>) -> usize {
        if self.content.is_empty() {
            return 0;
        }
        let (Some(bounds), Some(line)) = (self.last_bounds.as_ref(), self.last_layout.as_ref())
        else {
            return 0;
        };
        if position.y < bounds.top() {
            return 0;
        }
        if position.y > bounds.bottom() {
            return self.content.len();
        }
        self.content_offset(line.closest_index_for_x(position.x - bounds.left() + self.scroll_x))
    }

    fn select_to(&mut self, offset: usize, cx: &mut Context<Self>) {
        if self.selection_reversed {
            self.selected_range.start = offset;
        } else {
            self.selected_range.end = offset;
        }
        if self.selected_range.end < self.selected_range.start {
            self.selection_reversed = !self.selection_reversed;
            self.selected_range = self.selected_range.end..self.selected_range.start;
        }
        cx.notify();
    }

    fn offset_from_utf16(&self, offset: usize) -> usize {
        let mut utf8_offset = 0;
        let mut utf16_count = 0;
        for ch in self.content.chars() {
            if utf16_count >= offset {
                break;
            }
            utf16_count += ch.len_utf16();
            utf8_offset += ch.len_utf8();
        }
        utf8_offset
    }

    fn offset_to_utf16(&self, offset: usize) -> usize {
        let mut utf16_offset = 0;
        let mut utf8_count = 0;
        for ch in self.content.chars() {
            if utf8_count >= offset {
                break;
            }
            utf8_count += ch.len_utf8();
            utf16_offset += ch.len_utf16();
        }
        utf16_offset
    }

    fn range_to_utf16(&self, range: &Range<usize>) -> Range<usize> {
        self.offset_to_utf16(range.start)..self.offset_to_utf16(range.end)
    }

    fn range_from_utf16(&self, range_utf16: &Range<usize>) -> Range<usize> {
        self.offset_from_utf16(range_utf16.start)..self.offset_from_utf16(range_utf16.end)
    }

    fn previous_boundary(&self, offset: usize) -> usize {
        self.content
            .grapheme_indices(true)
            .rev()
            .find_map(|(idx, _)| (idx < offset).then_some(idx))
            .unwrap_or(0)
    }

    fn next_boundary(&self, offset: usize) -> usize {
        self.content
            .grapheme_indices(true)
            .find_map(|(idx, _)| (idx > offset).then_some(idx))
            .unwrap_or(self.content.len())
    }
}

impl EntityInputHandler for TextInput {
    fn text_for_range(
        &mut self,
        range_utf16: Range<usize>,
        actual_range: &mut Option<Range<usize>>,
        _window: &mut Window,
        _cx: &mut Context<Self>,
    ) -> Option<String> {
        let range = self.range_from_utf16(&range_utf16);
        actual_range.replace(self.range_to_utf16(&range));
        Some(self.content[range].to_string())
    }

    fn selected_text_range(
        &mut self,
        _ignore_disabled_input: bool,
        _window: &mut Window,
        _cx: &mut Context<Self>,
    ) -> Option<UTF16Selection> {
        Some(UTF16Selection {
            range: self.range_to_utf16(&self.selected_range),
            reversed: self.selection_reversed,
        })
    }

    fn marked_text_range(
        &self,
        _window: &mut Window,
        _cx: &mut Context<Self>,
    ) -> Option<Range<usize>> {
        self.marked_range
            .as_ref()
            .map(|range| self.range_to_utf16(range))
    }

    fn unmark_text(&mut self, _window: &mut Window, _cx: &mut Context<Self>) {
        self.marked_range = None;
    }

    fn replace_text_in_range(
        &mut self,
        range_utf16: Option<Range<usize>>,
        new_text: &str,
        _: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let range = range_utf16
            .as_ref()
            .map(|range_utf16| self.range_from_utf16(range_utf16))
            .or_else(|| self.marked_range.clone())
            .unwrap_or_else(|| self.selected_range.clone());

        self.content =
            (self.content[0..range.start].to_owned() + new_text + &self.content[range.end..])
                .into();
        self.selected_range = range.start + new_text.len()..range.start + new_text.len();
        self.marked_range = None;
        if !(range.is_empty() && new_text.is_empty()) {
            cx.emit(TextInputEvent::Changed);
        }
        cx.notify();
    }

    fn replace_and_mark_text_in_range(
        &mut self,
        range_utf16: Option<Range<usize>>,
        new_text: &str,
        new_selected_range_utf16: Option<Range<usize>>,
        _window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let range = range_utf16
            .as_ref()
            .map(|range_utf16| self.range_from_utf16(range_utf16))
            .or_else(|| self.marked_range.clone())
            .unwrap_or_else(|| self.selected_range.clone());

        self.content =
            (self.content[0..range.start].to_owned() + new_text + &self.content[range.end..])
                .into();
        if !new_text.is_empty() {
            self.marked_range = Some(range.start..range.start + new_text.len());
        } else {
            self.marked_range = None;
        }
        self.selected_range = new_selected_range_utf16
            .as_ref()
            // Relative to the new text, in UTF-16 like everything from the platform.
            .map(|selected| {
                let within = |utf16: usize| {
                    new_text
                        .char_indices()
                        .scan(0, |units, (offset, c)| {
                            let at = (*units, offset);
                            *units += c.len_utf16();
                            Some(at)
                        })
                        .find(|(units, _)| *units >= utf16)
                        .map_or(new_text.len(), |(_, offset)| offset)
                };
                range.start + within(selected.start)..range.start + within(selected.end)
            })
            .unwrap_or_else(|| range.start + new_text.len()..range.start + new_text.len());
        if !(range.is_empty() && new_text.is_empty()) {
            cx.emit(TextInputEvent::Changed);
        }
        cx.notify();
    }

    fn bounds_for_range(
        &mut self,
        range_utf16: Range<usize>,
        bounds: Bounds<Pixels>,
        _window: &mut Window,
        _cx: &mut Context<Self>,
    ) -> Option<Bounds<Pixels>> {
        let last_layout = self.last_layout.as_ref()?;
        let range = self.range_from_utf16(&range_utf16);
        let start = last_layout.x_for_index(self.display_offset(range.start));
        let end = last_layout.x_for_index(self.display_offset(range.end));
        let left = bounds.left() - self.scroll_x;
        Some(Bounds::from_corners(
            point(left + start.min(end), bounds.top()),
            point(left + start.max(end), bounds.bottom()),
        ))
    }

    fn character_index_for_point(
        &mut self,
        point: Point<Pixels>,
        _window: &mut Window,
        _cx: &mut Context<Self>,
    ) -> Option<usize> {
        let line_point = self.last_bounds?.localize(&point)?;
        let last_layout = self.last_layout.as_ref()?;
        let utf8_index =
            self.content_offset(last_layout.index_for_x(point.x - line_point.x + self.scroll_x)?);
        Some(self.offset_to_utf16(utf8_index))
    }
}

struct TextInputElement {
    input: Entity<TextInput>,
}

struct PrepaintState {
    line: Option<ShapedLine>,
    cursor: Option<PaintQuad>,
    selections: Vec<PaintQuad>,
}

impl IntoElement for TextInputElement {
    type Element = Self;

    fn into_element(self) -> Self::Element {
        self
    }
}

impl Element for TextInputElement {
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
        let mut style = Style::default();
        style.size.width = relative(1.).into();
        style.size.height = window.line_height().into();
        (window.request_layout(style, [], cx), ())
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
        let input = self.input.read(cx);
        let content = input.content.clone();
        let selected_range = input.selected_range.clone();
        let cursor = input.cursor_offset();
        let style = window.text_style();
        let colors = cx.theme().colors();

        let (display_text, text_color) = if content.is_empty() {
            (input.placeholder.clone(), colors.text_muted)
        } else {
            (
                if input.masked {
                    masked_text(&content).into()
                } else {
                    content
                },
                style.color,
            )
        };

        let run = TextRun {
            len: display_text.len(),
            font: style.font(),
            color: text_color,
            background_color: None,
            underline: None,
            strikethrough: None,
        };
        let marked_range = input
            .marked_range
            .as_ref()
            .map(|range| input.display_offset(range.start)..input.display_offset(range.end));
        let runs = marked_text_runs(display_text.len(), marked_range.as_ref(), run);

        let font_size = style.font_size.to_pixels(window.rem_size());
        let line = window
            .text_system()
            .shape_line(display_text, font_size, &runs, None);

        let caret_x = line.x_for_index(input.display_offset(cursor));
        let from_right = window.right_to_left() || line.rtl;
        let scroll = scrolled_to_caret(
            input.scroll_x,
            caret_x,
            line.width,
            bounds.size.width,
            from_right,
        );
        let cursor_pos = caret_x - scroll;
        let (selections, cursor) = if selected_range.is_empty() {
            let caret_top = bounds.top() + px(4.0);
            let caret_bottom = bounds.bottom() - px(4.0);
            (
                Vec::new(),
                Some(fill(
                    Bounds::from_corners(
                        point(bounds.left() + cursor_pos, caret_top),
                        point(bounds.left() + cursor_pos + px(2.0), caret_bottom),
                    ),
                    colors.accent,
                )),
            )
        } else {
            let selected = input.display_offset(selected_range.start)
                ..input.display_offset(selected_range.end);
            let left = bounds.left() - scroll;
            let quads = line.spans_for_range(&selected).into_iter().map(|x| {
                fill(
                    Bounds::from_corners(
                        point(left + x.start, bounds.top()),
                        point(left + x.end, bounds.bottom()),
                    ),
                    colors.element_selected,
                )
            });
            (quads.collect(), None)
        };
        self.input.update(cx, |input, _| input.scroll_x = scroll);
        PrepaintState {
            line: Some(line),
            cursor,
            selections,
        }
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
        let focus_handle = self.input.read(cx).focus_handle.clone();
        window.handle_input(
            &focus_handle,
            ElementInputHandler::new(bounds, self.input.clone()),
            cx,
        );
        // Anywhere in the window: a selection drag may leave the field.
        let dragged = self.input.clone();
        window.on_mouse_event(move |event: &MouseMoveEvent, phase, window, cx| {
            if phase == DispatchPhase::Bubble {
                dragged.update(cx, |input, cx| input.on_mouse_move(event, window, cx));
            }
        });
        let scroll = self.input.read(cx).scroll_x;
        let line = prepaint.line.take().unwrap();
        window.with_content_mask(Some(ContentMask { bounds }), |window| {
            // Only the focused field shows its selection, as there is one at a time.
            if focus_handle.is_focused(window) {
                for selection in prepaint.selections.drain(..) {
                    window.paint_quad(selection);
                }
            }
            let origin = point(bounds.origin.x - scroll, bounds.origin.y);
            line.paint(origin, window.line_height(), window, cx)
                .unwrap();

            if focus_handle.is_focused(window) {
                if let Some(cursor) = prepaint.cursor.take() {
                    window.paint_quad(cursor);
                }
            }
        });

        self.input.update(cx, |input, _cx| {
            input.last_layout = Some(line);
            input.last_bounds = Some(bounds);
        });
    }
}

/// The scroll that shows the caret, moving as little as possible from `scroll`, and with no
/// empty room after the text once it fits or shrinks.
fn scrolled_to_caret(
    scroll: Pixels,
    caret: Pixels,
    line: Pixels,
    width: Pixels,
    from_right: bool,
) -> Pixels {
    const CARET_WIDTH: Pixels = px(2.0);
    let fits = line + CARET_WIDTH <= width;
    if from_right && fits {
        return line + CARET_WIDTH - width;
    }
    let furthest = (line + CARET_WIDTH - width).max(px(0.0));
    let shown = if caret < scroll {
        caret
    } else if caret + CARET_WIDTH > scroll + width {
        caret + CARET_WIDTH - width
    } else {
        scroll
    };
    shown.min(furthest).max(px(0.0))
}

impl Render for TextInput {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        div()
            .flex()
            .flex_1()
            .min_w_0()
            .key_context("TextInput")
            .track_focus(&self.focus_handle(cx))
            .cursor(CursorStyle::IBeam)
            .on_action(focus_next_field)
            .on_action(focus_previous_field)
            .on_action(cx.listener(Self::backspace))
            .on_action(cx.listener(Self::delete))
            .on_action(cx.listener(Self::left))
            .on_action(cx.listener(Self::right))
            .on_action(cx.listener(Self::word_left))
            .on_action(cx.listener(Self::word_right))
            .on_action(cx.listener(Self::select_left))
            .on_action(cx.listener(Self::select_right))
            .on_action(cx.listener(Self::select_word_left))
            .on_action(cx.listener(Self::select_word_right))
            .on_action(cx.listener(Self::select_home))
            .on_action(cx.listener(Self::select_end))
            .on_action(cx.listener(Self::select_all))
            .on_action(cx.listener(Self::home))
            .on_action(cx.listener(Self::end))
            .on_action(cx.listener(Self::paste))
            .on_action(cx.listener(Self::cut))
            .on_action(cx.listener(Self::copy))
            .on_mouse_down(MouseButton::Left, cx.listener(Self::on_mouse_down))
            .on_mouse_up(MouseButton::Left, cx.listener(Self::on_mouse_up))
            .on_mouse_up_out(MouseButton::Left, cx.listener(Self::on_mouse_up))
            .child(TextInputElement { input: cx.entity() })
    }
}

impl Focusable for TextInput {
    fn focus_handle(&self, _: &App) -> FocusHandle {
        self.focus_handle.clone()
    }
}

#[cfg(test)]
mod focus_tests {
    use gpui::{Entity, TestAppContext, VisualTestContext};

    use super::*;
    use crate::text_area::TextArea;

    struct Form {
        first: Entity<TextInput>,
        second: Entity<TextInput>,
        body: Entity<TextArea>,
    }

    impl Render for Form {
        fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
            div()
                .child(self.first.clone())
                .child(self.second.clone())
                .child(self.body.clone())
        }
    }

    fn form(cx: &mut TestAppContext) -> (Entity<Form>, &mut VisualTestContext) {
        cx.update(|cx| {
            theme::init(theme::Appearance::Dark, cx);
            crate::bind_keys(cx);
        });
        let (view, cx) = cx.add_window_view(|_, cx| Form {
            first: cx.new(|cx| TextInput::new("", cx)),
            second: cx.new(|cx| TextInput::new("", cx)),
            body: cx.new(|cx| TextArea::new("", cx)),
        });
        cx.run_until_parked();
        (view, cx)
    }

    #[gpui::test]
    fn tab_walks_the_text_fields_and_wraps(cx: &mut TestAppContext) {
        let (view, cx) = form(cx);
        let (first, second, body) = view.read_with(cx, |form, cx| {
            (
                form.first.focus_handle(cx),
                form.second.focus_handle(cx),
                form.body.focus_handle(cx),
            )
        });
        cx.update(|window, _| window.focus(&first));
        cx.run_until_parked();

        for expected in [&second, &body, &first] {
            cx.simulate_keystrokes("tab");
            cx.update(|window, _| assert!(expected.is_focused(window)));
        }
        for expected in [&body, &second, &first] {
            cx.simulate_keystrokes("shift-tab");
            cx.update(|window, _| assert!(expected.is_focused(window)));
        }
    }

    #[gpui::test]
    fn tab_does_not_change_the_text(cx: &mut TestAppContext) {
        let (view, cx) = form(cx);
        let body = view.read_with(cx, |form, cx| form.body.focus_handle(cx));
        cx.update(|window, _| window.focus(&body));
        cx.run_until_parked();
        cx.simulate_keystrokes("tab");
        view.read_with(cx, |form, cx| {
            assert_eq!(form.body.read(cx).content(), "");
            assert_eq!(form.first.read(cx).content(), "");
        });
    }
}

#[cfg(test)]
mod tests {
    use super::scrolled_to_caret;
    use gpui::px;

    #[test]
    fn the_caret_stays_in_view() {
        let (width, line) = (px(100.0), px(300.0));
        // Fits: no scroll, wherever it comes from.
        assert_eq!(
            scrolled_to_caret(px(50.0), px(10.0), px(40.0), width, false),
            px(0.0)
        );
        // Past the right edge, then within view: it doesn't move again.
        assert_eq!(
            scrolled_to_caret(px(0.0), px(300.0), line, width, false),
            px(202.0)
        );
        assert_eq!(
            scrolled_to_caret(px(202.0), px(250.0), line, width, false),
            px(202.0)
        );
        // Back past the left edge.
        assert_eq!(
            scrolled_to_caret(px(202.0), px(50.0), line, width, false),
            px(50.0)
        );
    }

    #[test]
    fn right_to_left_text_sits_at_the_right_of_the_field() {
        let width = px(100.0);
        assert_eq!(
            scrolled_to_caret(px(0.0), px(40.0), px(40.0), width, true),
            px(-58.0)
        );
        assert_eq!(
            scrolled_to_caret(px(0.0), px(300.0), px(300.0), width, true),
            px(202.0),
            "a text that doesn't fit follows the caret"
        );
    }
    use super::{
        click_selection, masked_offset, masked_text, next_word_start, previous_word_start,
        single_line, unmasked_offset,
    };

    #[test]
    fn masking_draws_one_bullet_per_character_and_maps_offsets() {
        let content = "pá\u{e9}s";
        assert_eq!(masked_text(content), "\u{2022}".repeat(4));
        assert_eq!(masked_text(""), "");
        // "p" is 1 byte, "á" and "é" are 2: byte 3 is after the second char.
        assert_eq!(masked_offset(content, 3), 6);
        assert_eq!(masked_offset(content, content.len()), 12);
        assert_eq!(unmasked_offset(content, 6), 3);
        assert_eq!(unmasked_offset(content, 12), content.len());
        // Offsets inside a bullet round down to the character boundary.
        assert_eq!(unmasked_offset(content, 4), 1);
        for (ix, _) in content.char_indices() {
            assert_eq!(unmasked_offset(content, masked_offset(content, ix)), ix);
        }
    }

    #[test]
    fn single_line_folds_line_breaks_into_spaces() {
        assert_eq!(single_line("a\r\nb\nc\rd"), "a b c d");
        assert_eq!(single_line("plain"), "plain");
    }

    #[test]
    fn repeated_clicks_select_the_word_then_the_field() {
        let text = "Re: hello world";
        assert_eq!(click_selection(text, 6, 1, false), None);
        assert_eq!(click_selection(text, 6, 2, false), Some(4..9));
        assert_eq!(click_selection(text, 6, 3, false), Some(0..text.len()));
        assert_eq!(click_selection(text, 6, 4, false), Some(0..text.len()));
    }

    #[test]
    fn double_click_on_a_masked_field_selects_everything() {
        assert_eq!(click_selection("my secret", 1, 2, true), Some(0..9));
    }

    #[test]
    fn previous_word_start_moves_to_prior_word() {
        let text = "hello world";
        assert_eq!(previous_word_start(text, text.len()), 6);
        assert_eq!(previous_word_start(text, 6), 0);
        assert_eq!(previous_word_start(text, 3), 0);
    }

    #[test]
    fn next_word_start_moves_to_following_word() {
        let text = "hello world";
        assert_eq!(next_word_start(text, 0), 6);
        assert_eq!(next_word_start(text, 3), 6);
        assert_eq!(next_word_start(text, 6), text.len());
    }
}
