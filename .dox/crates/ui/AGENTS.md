# crates/ui/ — Reusable visual components

## Purpose

Small GPUI component library inspired by Zed's `ui` crate: labels, icons,
buttons, list rows, single-line inputs, a multi-line text area, scrollbar,
tooltip, and flex helpers — enough for
an e-mail client, without Zed-scale bloat.

## Ownership

- Owns: visual primitives (`Avatar`, `Label`, `Icon`, `Button`, `IconButton`, `ListItem`,
  `ContextMenu`, `Scrollbar`, `Switch`, `TextInput`, `TextArea`, `Tooltip`),
  `Color`, layout helpers
  (`h_flex` / `v_flex`), embedded SVG `Assets` / `IconName`.
- Does not own: theme palettes (`theme`), app views/windows (`bgmail`), mail
  domain (`storage` / future `mail_core`).

## Local Contracts

- Pattern: `#[derive(IntoElement)]` + `impl RenderOnce`, chainable builder
  methods (Zed style).
- Colors: use `ui::Color` semantic roles resolved against `ActiveTheme`. Never
  scatter literal theme hex in components.
- Icons: each `IconName` maps to an SVG under repo `assets/icons/`, embedded in
  `assets.rs`, rendered with `gpui::svg()` (tinted). No icon fonts.
- New icons: add SVG to `assets/icons/`, wire `IconName` + embed in `Assets`,
  keep square viewBox footprint.
- Prefer reusing existing components over one-off markup in `bgmail`.
- Colored SVG pictures (avatar logos) are drawn by `rasterize_svg` at their exact
  device size with the `resvg` GPUI already depends on (same version), never through
  `gpui::Image`'s SVG path, which swaps red and blue and lets the GPU scale them.
- Windows-only deps for text input stay behind `cfg`; do not leak OS details
  into public component APIs.
- Text components: `ui::bind_keys(cx)` (once at startup) registers both
  `TextInput` (context `"TextInput"`) and `TextArea` (context `"TextArea"`)
  bindings, with macOS `cmd`/`alt` and other-platform `ctrl` variants. Both
  emit a `Changed` event (`TextInputEvent` / `TextAreaEvent`) on user edits
  only; programmatic `set_content` / `clear` stay silent. Both own IME via
  `EntityInputHandler` and call `set_native_text_focus` on click.
- Only the focused text field paints its selection. `TextArea::set_selection_color` overrides the highlight for text on a page of another color.
- `prompt::init` (once at startup): confirmation dialogs in the theme where the
  platform has no native ones (Linux; GPUI's fallback is always white). Enter
  answers with the first non-cancel action, Escape with the cancel one or the last.
  Deleting mail for good asks at `prompt::DESTRUCTIVE`: the themed dialog draws a
  `Critical` question's action red (`ButtonStyle::Danger`); native dialogs keep
  their own buttons. Pass the cancel button as `PromptButton::cancel`.
- Selection drags are followed from a window-level listener, so they continue
  outside the field. `TextArea::press_outside` lets a host place the caret from
  clicks around the text.
- Repeated clicks: double click selects the word (a masked `TextInput` selects
  everything), triple click the field (`TextInput`) or line (`TextArea`).
- `IconButton::hover_color`: hover feedback through the icon color and no
  background, for buttons over surfaces of varying color.
- `ContextMenu` entries fill the menu's width (minus its padding) wherever the
  host places it, including content-sized anchored boxes.
- What a button opens (menus, popovers, suggestions) is hung with `hung_from_button`, never
  placed with `absolute()` alone: by the edge of a window it would be cut.
- `ContextMenu` works from the keyboard with no help from the host, whatever holds the
  focus; give it `on_close` (Escape) and, as a submenu, `nested`.
- `IconButton::compact`: the button is exactly its icon's size.
- A page that can be taller than its window gets `Scrollbar::page`: not everyone scrolls
  by a wheel.
- `Scrollbar::always_visible` / `thumb_colors`: for content that doesn't follow
  the theme (the reader's page).
- `TextArea` (compose body): text with `\n` line endings only (`\r\n`
  normalized on load/paste/input), soft-wraps to its width and grows to its
  content height (`min_lines` floor) — the caller provides the scroll
  container and may pass its `ScrollHandle` via `track_scroll` for caret
  autoscroll. Tab and Shift+Tab move focus to the next/previous field. Its actions are
  namespaced under `ui::text_area::*`; only `TextArea` / `TextAreaEvent` are
  re-exported at the crate root.
- `TextArea` formatting (`text_area/rich.rs`, GPUI-free): character styles (bold,
  italic, underline, family, color) and paragraph styles (align, list, indent,
  size) over the buffer's text, followed by diffing each edit; undo keeps a
  `RichText` per buffer step. Size is per paragraph because GPUI shapes a line at
  one font size, so lines are shaped one by one, each with its own height and left
  edge. The default family needs a bold that is a different face, the others not to
  be GPUI's fallback, which has no weights, even for families it lists as
  installed. `FontFamily` is Gmail's set; the editor shows the closest installed
  font and the sent mail names the font itself with a CSS fallback. Export:
  `formatted_html` / `formatted_html_with` (`None` when plain) and `plain_export`.
- `TextArea` images: an image is `IMAGE_CHAR` alone on its line, styled with the
  `InlineImage` it shows; the line is drawn as the image (narrowed to the width,
  aligned like its paragraph) and its row is the image's height. Every edit keeps
  it alone (`RichText::image_separators`); Backspace/Delete that would join its
  line with text take the image; a click selects it; pasted text drops the
  character. Exported as `<img>` with the `src` the caller gives (`cid:` in a
  mail, `data:` by default), left out of the plain text. Images decode on the
  background executor (never the UI thread), first frame only, turned as their EXIF
  says and only as big as they show; the ones that leave the text are evicted with
  their textures.
- `RichDocument` (text + `RichText`, serde with base64 images) is what an editor
  saves and inserts: `set_document`, `document` (without the images kept only for
  undo), `replace_range_with_document` (one undoable step that keeps images alone
  on their lines; programmatic, so no `Changed`). A tracked range (`set_tracked_range`) follows the edits so
  its owner can replace that part later; text typed at its edges stays out.
- Web and e-mail addresses in the text (`rich::link_ranges`) go out as links (so a
  text with one goes out as HTML) and show underlined in the theme's `text_accent`,
  or the host's `set_link_color`, as Gmail's composer does. Backspace/Delete next to
  an image take it only when it is on the side they delete toward.
- `TextArea` keeps GPUI-free editing logic (text/selection/undo in
  `text_area/buffer.rs`, soft-wrap row math in `text_area/rows.rs`) separate
  from the element so it is unit-tested without a window; reshaping happens
  only when the `LayoutKey` (text revision, width, font, size, color, IME mark,
  placeholder, link color) changes, and painting skips rows outside the content mask.

## Work Guidance

- Before adding a component, check Zed (`~/dev/zed`) for the equivalent and
  mirror names/API shape where practical.
- Keep the public surface small; extract only when `bgmail` repeats the same UI.
- User-facing copy does not live here — callers pass strings (localized in
  `bgmail::locale`).

## Verification

- Component/unit tests in each module where logic exists (e.g. scrollbar
  geometry, `text_area` buffer/rows core). Focus navigation runs on
  GPUI's `test-support` (dev-dependency); other element code is covered through
  its pure helpers.
- `cargo test -p ui`
- Workspace clippy/fmt as in parent.

## Child DOX Index

| Scope | Doc | Owns |
|---|---|---|
| `crates/ui/src/` | [`.dox/crates/ui/src/AGENTS.md`](src/AGENTS.md) | Full API catalog (every fn/method) |
