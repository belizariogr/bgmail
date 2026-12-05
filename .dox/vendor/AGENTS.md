# vendor/ — Patched third-party crates

## Purpose

Local copies of third-party crates BGMail must patch, so fixes ship with the
repository instead of living in someone's checkout.

## Ownership

- Owns:
  - `vendor/serde_fmt/` (serde_fmt 1.1.0, MIT OR Apache-2.0), wired by
    `[patch.crates-io]` in the root `Cargo.toml`.
  - `vendor/blitz/` (DioxusLabs/blitz rev `e42ee1f`, MIT OR Apache-2.0): the
    subset `crates/html_view` uses (`blitz-dom`, `blitz-html`, `blitz-traits`,
    `stylo_taffy`, `debug_timer`), path-depended on by `html_view`.
  - `vendor/taffy/` (DioxusLabs/taffy rev `c256056`, MIT), wired by
    `[patch."https://github.com/DioxusLabs/taffy"]` in the root `Cargo.toml`
    and in `vendor/blitz/Cargo.toml`.
  - `vendor/mail_parser/` (mail-parser 0.11.9 from crates.io, Apache-2.0 OR MIT, without its tests,
    examples and resources), wired by `[patch.crates-io]` in the root `Cargo.toml`; its own
    workspace, listed in `[workspace] exclude`.
  - `vendor/gpui/` (gpui 0.2.2 from crates.io, Apache-2.0, without `examples/`,
    `tests/` and their manifest targets), wired by `[patch.crates-io]` in the root
    `Cargo.toml`; its own workspace, listed in `[workspace] exclude`.
- Does not own: code vendored inside a crate (e.g.
  `crates/html_view/src/blitz_paint/`, documented there).

## Local Contracts

- `vendor/blitz` and `vendor/taffy` are their own Cargo workspaces and are
  listed in the root `[workspace] exclude`; never make them members.
- Every change is marked with a `BGMail` comment so a re-vendor can re-apply it.
- `serde_fmt`: upstream `impl From<serde_fmt::Error> for core::fmt::Error`
  removed. GPUI 0.2.2 enables `log/kv_unstable_serde`, which pulls
  `serde_fmt`; that foreign impl makes `?` ambiguous in Stylo's `ToCss` derive.
- `mail_parser` (`parsers/fields/content_type.rs`): RFC 2231 continuations merge by a map and append
  in place, and `-language` names are a set. Quadratic before, on parts the parser decodes too, so
  no scan of the raw message could bound it; this runs during sync. `parsers/message.rs`: past 8
  failed searches for a part's boundary, or with a boundary over 256 bytes, multiparts read as
  text (in the body if the message's own), as each failure read to the end of the message.
- `taffy` (`compute/block.rs`): a float is only measured when only a size is wanted, as a full
  layout has one cache entry and nested tables in floats doubled per level.
- `taffy` (`compute/grid/track_sizing.rs`): `distribute_space_up_to_limits` only takes tracks with room
  past rounding, and stops when nothing moved.
- `gpui` (`bounds_tree.rs`): inserting balances on the way up by rotation past a height difference of
  16 (at every level, rotating ignores area and makes grids slow), as boxes that stack or
  shrink made a list as deep as they are many (85000: 16 s per frame), walked recursively. Orders
  come from the search, exact to an ulp, so what draws over what doesn't change. Its own tests don't
  run in this workspace: check with a copy of the module (order against brute force).
- `gpui`: per-window content scale, for the zoom of the whole app (no public API
  can scale a window's rendering and input together). `Window::set_content_scale`
  multiplies the scale factor and divides the viewport and event positions
  (`scale_event_positions`); what goes back to the platform (IME position, window
  menu position, client inset) is multiplied again. `Window::content_scale`,
  `Window::platform_viewport_size` expose it. `window_bounds`/`bounds` stay in
  platform coordinates.
  `text_system.rs`: `TextSystem::glyph_ink_bounds(font_id, char, font_size, scale_factor)` (public)
  returns a glyph and the bounds of its pixels from the pen position, through the crate-private
  `raster_bounds`, so `ui::Avatar` can center a letter by its ink (Linux's `typographic_bounds` is
  a stub returning the advance).
  `platform/test/window.rs`: `TestWindow`'s window handle is an error instead of a
  panic, which took down any test reaching native code on Windows
  (`set_native_text_focus`).
- `gpui`: macOS frame pacing by `CAMetalDisplayLink`, backported from Zed #65472
  (`gpui_apple::display_link`, `gpui_macos` `MetalFrames`). From macOS 26 on,
  `-[CAMetalLayer nextDrawable]` called from a `CVDisplayLink` tick blocked the main
  thread about one refresh. The app ran at 60 fps on 120 Hz displays, and input
  (trackpad scrolling) was delayed. Measured on an M5 Max running macOS 27: frames
  went from 16.7 ms to 8.3 ms, and an idle window uses 0% CPU.
  - `platform/mac/metal_display_link.rs`: `MetalFrameSource` (link + objc2 delegate,
    main run loop, `None` before macOS 14) and `MetalFrames` (pauses the link after an
    update that neither drew nor presented nor asked again; `wake` resumes it).
  - `platform/mac/metal_renderer.rs` (`DisplayLinkMode`, `set_frame_drawable`,
    `set_display_link_attached`): while a link is attached the renderer draws only
    into the drawable the link hands out, sized from that drawable (the path
    intermediate textures follow a drawable whose size differs from theirs).
    Detached, it calls `nextDrawable` as before. A draw with no drawable while
    attached (the link restarted mid-frame) is skipped, never taken from the layer;
    `take_skipped_frame` makes the next `metal_frame` call GPUI with
    `force_render` + `require_presentation` (`metal_frame_options`), as GPUI took the
    skipped frame as drawn.
  - `platform/mac/window.rs`: `FrameSource` is either `Metal` or `DisplayLink`
    (`CVDisplayLink`, before macOS 14). `metal_frame` runs GPUI's frame callback
    with the link's drawable (with no callback installed it ends the frame unused, pausing the link). Synchronous draws (`display_layer`, activation)
    detach the link and start it again. `frame_waker` resumes it.
  - `platform.rs` `PlatformWindow::frame_waker` (default `None`) and `window.rs`
    `WindowInvalidator::{set_platform_waker, wake_platform}`: the window wakes its
    platform when it becomes dirty, on `on_next_frame`, on input (frames keep
    presenting for a second after it) and after a frame that left demand.
  - `unsafe` in this patch is the same FFI that Zed's #65472 uses: the layer cast to
    `CAMetalLayer`, `MetalDrawable::from_ptr` on the link's drawable (handing over
    its +1 retain), and `addToRunLoop_forMode`. Each has a SAFETY comment. Unit tests
    can't reach them: they need a real display, a GPU and a running AppKit app.
    Unit tests cover the pure pause/wake logic (`MetalFrames`), the renderer's
    drawable hand-over and skipped frames on the real Metal device with drawables
    from the layer (`metal_renderer.rs` tests: detached, a frame's unused drawable
    handed back, a draw without one skipped once, detaching drops it), and the
    options a skipped frame's next update asks for (`window.rs`
    `metal_frame_options`). The FFI was verified
    by running the app on macOS 27: an 8.3 ms frame at 120 Hz and 0% CPU when idle.
  - The `macos-blade` feature keeps the `CVDisplayLink` path only. The Metal link
    needs the `objc2`, `objc2-foundation` and `objc2-quartz-core` dependencies, which
    are not optional (`objc2` was, and left the `macos-blade` feature list), so blade
    builds pull them too.
  - Re-vendoring: once crates.io's `gpui` has #65472 (it still lacked it at 0.2.2;
    the `zed-industries/gpui` repository had no release yet), drop this patch. The
    `gpui-ce` fork (0.3.0) doesn't have the fix either.
- `gpui`: right-to-left layout and text.
  - `App::set_right_to_left` mirrors every window: `taffy.rs` `child_x` mirrors each child
    in its parent (one wider than the parent keeps its place, unless it is right-to-left
    text: `Window::overflow_left`), `style.rs` swaps left and right borders and corners,
    `elements/text.rs` `line_align` the alignment. Coordinates stay measured from the left.
    `Window::right_to_left` is the value of the frame.
  - `text_system/bidi.rs`: lines with right-to-left text (`LineLayout::bidi`, `rtl`) have
    their glyphs sorted in visual order, and the caret and hit testing go by clusters.
    `layout_bidi_rows` breaks them in the order of the text and shapes row by row.
    `WrappedLineLayout::{row_starts, row_width, x_in_row, closest_index_in_row}` are the
    way to walk rows: a boundary's glyph isn't its row's start there. `gpui::is_rtl_text`.
  - `line.rs`: the color of a glyph is looked up again when the text goes back.
  - `ShapedGlyph::offset`: where the marks over Arabic and Devanagari letters are drawn
    (GPUI dropped it). `is_word_char` has the scripts of India and the Middle East, which
    otherwise broke inside words.
  - `LineLayout::spans_for_range`, `WrappedLineLayout::spans_in_row`: where a selection is
    painted, in several places when the text goes both ways. Never between two carets.
  - `direct_write.rs`: DirectWrite goes left to right unless told: a right-to-left line
    (`is_rtl_text`) gets its reading direction and a box as wide as its text; its runs are
    placed from their right end. Its tests run on Windows only.
- `blitz` (HTML e-mail fidelity, measured in `spikes/html_render`):
  - `layout/table.rs`: non-cell children of a row become anonymous cells
    (`<td style="display:block">`); browser automatic table layout
    (`distribute_auto_columns`, `TableTreeWrapper::auto_layout_column_style`:
    min/max content per column, colspans, percent → fixed → auto priority,
    table min/max-width); cell widths from every row; min/max-height ignored on
    cells. A table without a width takes what its percentages ask for
    (`preferred_columns_width`); a cell's `min-width` and `max-width` bound what it asks of its
    column, not the cell (`TableCell::width_limits`); a caption wraps to the table, comes first
    among the laid out, and asks only to fit (`is_caption`); text directly in a table or row gets
    an anonymous cell (`wrap_table_text_runs`, `group_anonymous_cell_runs`).
  - `stylo.rs`: `<table align>` → auto margins/float; case-insensitive `align`;
    legacy attributes as CSS (`legacy_presentational_css`, colors by the standard's rules in
    `legacy_color`, and only ever as `#rrggbb` we wrote): `bgcolor` and `background` on `body`,
    `table` and table parts only (`MAX_BACKGROUND_ATTRIBUTE`), `bordercolor`, `cellspacing`,
    `cellpadding`, table/cell `border` (incl. `border="0"`), `<font
    color/size/face>`, `<body text>`.
  - `html.rs` + `font_metrics.rs`: `HtmlParserProvider: Send + Sync` and a
    compile-time assertion that `BlitzFontMetricsProvider` is `Send`, so documents
    can be built off the UI thread (`html_view::DetachedDocument`).
  - `assets/default.css`: `td, th { padding: 1px }`, cell min/max-height
    neutralised (`!important`).
  - `net.rs`/`mutator.rs`: nothing in a message's CSS or HTML can abort: an `@import`
    or `<img src>` that doesn't resolve is refused (`resolve_url` removed), and
    `MAX_IMPORTS` limits the total imports of a stylesheet.
  - `net.rs` (`keep_only_paint_in_state_rules`, also called by `make_stylesheet`): author rules
    matching on `:hover`, `:active`, `:focus*`, `:checked`, `:target` keep only paint properties,
    never custom ones, so moving the pointer never creates or frees a box. Reconstruction still
    happens when a width crosses `@media`, so stale-id tolerance stays (`hoisted_child_count` in
    `layout/mod.rs` drops freed boxes from a cached list).
  - `blitz-html/src/html_sink.rs`: fed in 4 KiB pieces, stops at `MAX_DOM_NODES` (500k, comments and
    foster-parented text included), `MAX_PARSE_DEPTH` (1024, measured on append, as the tree
    builder pops without telling the sink), `MAX_TEXT_BYTES` (4 MiB) or `MAX_MARKUP_BYTES` (64 MiB
    of attributes and comments; past it elements are created without attributes, as a piece can
    copy one thousands of times). `finish` sets `BaseDocument::parse_refused`; hosts refuse it.
  - `net.rs` + `document.rs`: WOFF1 tables sum at most 128 MiB (`woff1_table_bytes`), a
    document's fonts 512 MiB (`font_bytes`).
  - `layout/table.rs`: `TableContext` and `TableCell` keep the `ComputedValues` their `calc()`
    pointers point into (`computed_style`).
  - `layout/inline/build.rs`: at most `MAX_INLINE_SPANS` (64k) styles per inline context,
    as Parley asserts on more than `u16::MAX`: a `<br>` takes one, any other span two, as a `nowrap`
    one can; past it text takes the open style and `<br>` doesn't break.
  - `layout/inline/layout.rs`: full layouts for baselines stop after `MAX_LAYOUT_VISITS_FOR_BASELINES`
    (4 M, `layout_visits`) node visits and bytes of inline text per pass, as nested inline tables were exponential.
  - `node/node.rs`: `containing_block` and the walks up skip freed boxes.
  - `node/node.rs` (`record_out_of_flow`): a box back in flow forgets its containing block.
  - `taffy/src/compute/oof.rs`: a box that became a leaf clears its hoisted list.
  - `events/pointer.rs`: a label passes a click on once (`in_label_click`), as its control's own
    click bubbles back to it.
  - `layout/table.rs`: `display:contents` on a row group keeps its children in the table, and a
    cell outside a row opens an anonymous one, shared with its sibling cells; a group clears its own construction damage, not its children's, so
    a cell rebuilds after being a block; an anonymous row has no node (`TableRow::node_id: None`), so
    a cell's color stays in the cell; what isn't a row or cell directly in a table or row group gets an anonymous row and cell, captions
    included (first column), rebuilding its subtree.
  - `document.rs` + `resolve.rs` (`rebuild_boxes_once`): a media query changing result rebuilds every
    box in the next pass, about 190 ms at 1 MB, once per crossing. `layout/damage.rs`: a table
    rebuilds when a part changes display, and `vertical-align` rebuilds its inline layout.
  - `layout/construct.rs`: `flush_inline_pseudos_recursive` reads the child's display, so nested
    inlines keep their pseudo-elements.
  - `layout/mod.rs` (`compute_block_child_layout`): a result that placed floats in the formatting
    context it was given isn't cached, as a hit wouldn't place them. The scrollable overflow of a
    table root is capped across only, so text past a cell's height can be reached.
  - `layout/table.rs`: captions are collected last, span the table and move to the top.
  - `net.rs` (`TRUSTED_FONT_HOST`): `@font-face` only loads from `fonts.gstatic.com`, as no font
    engine here survives a hostile font (user-visible: other web fonts use the declared stack).
  - `stylo_to_parley.rs`: at most 64 families per style.
  - `stylo.rs`: sibling walks use `Node::sibling_index`, a remembered position checked on use, and
    a pass takes at most `MAX_SIBLING_STEPS` (2^26) of them: past it selectors don't match, and a
    first layout gives up.
  - `document.rs` (`generated_text_left`): `content` and list markers share 256 KB per pass;
    `layout_deadline`/`layout_timed_out`: layout compares the deadline every 256 visits and then
    returns empty boxes, so hosts can discard the document.
  - `net.rs`: GIF animations decode under `Limits` (2 × `MAX_ANIMATION_BYTES`), still images
    under `MAX_IMAGE_BYTES` (256 MiB), and a document's images share
    `MAX_DOCUMENT_IMAGE_BYTES` (2 GiB, `BaseDocument::image_budget`): past it they stay
    placeholders.
  - `layout/table.rs`: `colspan` and `<col span>` count at most `MAX_COLSPAN` (1000, as in
    HTML), a table has at most `MAX_TABLE_COLUMNS` (8192; cells past it overlap the last
    column) and `MAX_TABLE_ROW` grid rows (`i16`).
  - `stylo_taffy/src/convert.rs` (`saturate_px`, `MAX_LENGTH_PX`) and `stylo_to_parley.rs`:
    lengths, `calc()` and letter/word spacing saturate at `nscoord_MAX`, without NaN.
  - `layout/inline/layout.rs`: a line's max advance never passes the layout's, which Parley
    asserts in release too.
  - `layout/construct.rs` + `layout/mod.rs`: `display:contents` pseudos of tables and text
    nodes without a wrap context aren't layout children; replaced elements never become
    tables.
  - `document.rs` + `layout/paint_tree.rs` + `layout/damage.rs`: freeing a node
    (`paint_tree_stale`) rebuilds the whole paint tree next frame; stale ids are skipped.
    `get_selected_text` tolerates offsets older than the text.
  - `resolve.rs` (`assert_layout_parents_consistent`, debug only): walks the box tree, as a
    box that became inline keeps its old, unread list.
  - `util.rs` (`parse_svg_image`): an SVG can't read local files; only `data:` images
    resolve, since a device or a UNC path in a message's `<image href>` would block
    the UI or reach the network.
  - `stylo_to_parley.rs`: `-apple-system`/`BlinkMacSystemFont` map to
    `system-ui` on every platform (as Chromium does).
  - `document.rs` + `layout/inline/layout.rs`: `set_line_height_quirk` (lines
    with only atomic inline boxes get no strut, as in (limited-)quirks
    browsers); line-fit tolerance of 1/32 px.
  - `layout/inline/build.rs`: zero-height spacer inline boxes (`SPACER_BIT`
    ids) reserve inline elements' horizontal margin+border+padding; every
    inline-box id lookup skips spacers.
  - `layout/inline/layout.rs`: in RTL containers, lines made only of inline
    boxes are mirrored (Parley leaves boxes in source order).
  - `layout/table.rs`: anonymous cells lay their block out with collapsible
    margins (own + children's) and size the cell to box + collapsed margins
    (`TableCell::anonymous`/`own_margins`, `TableTreeWrapper::anonymous_margins`).
  - `stylo_taffy/src/convert.rs` (`size_with_keyword_max`, used by the style
    wrapper's `size()`): `auto` size + `max-*: min-content` → `min-content`;
    `max-content`/`fit-content` → `fit-content` (Taffy has no keyword max sizes).
  - `layout/table.rs` + `layout/construct.rs`: consecutive non-cell children
    of a row (`<td style="display:block">`, `display:none` ones skipped) are
    wrapped in **one** anonymous block (`group_anonymous_cell_runs`,
    `create_anonymous_block_node`) that becomes the anonymous cell, so
    responsive columns stack; the wrappers are owned by the table's
    `anonymous_blocks`. Collapsed-border cells get
    `NodeFlags::IS_COLLAPSED_BORDER_CELL` → `StyleFlags::NO_BORDER` (no
    double-counted borders). Column distribution has 0.5px slack (percentages
    summing to 100%).
  - `layout/mod.rs`: tables export no baseline except `inline-table`;
    `layout/inline/layout.rs`: inline boxes that export a baseline are laid
    out with `PerformLayout` even when the line is only measured, and a
    `<table>` made `inline-block` exports none (Chromium).
  - `layout/replaced.rs`: a definite preferred size in one axis wins over the
    ratio when the other axis is clamped/known (CSS2 §10.4's table only for
    `auto`×`auto`).
  - `traversal.rs` (`collect_inline_roots_in_range`): walks the layout tree
    (which has the anonymous blocks) so multi-root text selections are in
    order and complete; the DOM-order helpers it used are removed.
  - `stylo_to_parley.rs`: `set_generic_family_names` (embedder resolves CSS
    generics to single family names); font lists without a generic end in
    `serif`; `set_family_aliases` (embedder maps a family name to another
    family at a minimum weight, applied when it's the first family listed).
  - Real-mail round (2002-era quirks mail + modern templates, measured
    against Chromium):
    - `layout/table.rs`:
      - `ColumnCursor` keeps rowspan columns occupied through every spanned
        row. It used to free them one row early, which misplaced declared
        widths.
      - A cell's `height` is a minimum (`NodeFlags::IS_TABLE_CELL` →
        `StyleFlags::TABLE_CELL`). So is a table's own `height`.
      - Automatic layout gives the table `min-width` = its columns' min-content.
      - Spanning cells widen columns through `distribute_span_excess`:
        - minimums: fixed columns first, then auto columns, else all columns
          by width;
        - maximums: auto columns first.
      - Short of space, fixed columns grow in proportion to their distance
        from their minimum, so no space is lost.
      - Fixed layout caps `percent + padding` columns at 100%.
      - Only single-column cells set column widths in automatic layout. A
        spanning cell's width is its min/max contribution to the spanned
        columns (`TableCell::span_width`).
      - `TableCell::span` = (colspan, rowspan), so paint can draw collapsed
        borders per cell.
      - Collapsed-border tables have no padding.
      - Cells are placed at the column the HTML table model gives them
        (`ColumnCursor`), not by Taffy's auto-placement. A colspan
        overlapping a rowspan cell stays put instead of jumping past the
        table.
      - In automatic layout, tables with rowspan cells get their row heights
        from `rowspan_row_heights`:
        - cells are measured at their column widths;
        - rowspan cells, narrowest spans first, spread what they lack with
          `distribute_rowspan_height`, measured in Chromium:
          1. rows where another rowspan cell starts, equally;
          2. else unconstrained non-empty rows, by height;
          3. else non-empty rows, by height;
          4. else all rows.
        - The results become the row tracks' minimums. Taffy alone spread
          the excess over every spanned track.
    - `layout/inline/build.rs` (`LineHeightQuirk`): under the line height
      quirk:
      - an inline box, or the root strut, with no direct text and no vertical
        padding or border gets `line-height: 0`;
      - a `<br>` alone on its line gets its own span with the parent's line
        height;
      - only ASCII whitespace counts as no text (`&nbsp;` is text).
    - `layout/inline/build.rs`:
      - The root's `vertical-align` is reset. A cell's `middle` used to shift
        `<br>` spans.
      - Anonymous blocks inside inlines take the enclosing block as their strut
        and push the inline ancestors as spans.
    - `layout/inline/layout.rs`: a block holding only empty inlines keeps its
      given width and lets margins collapse through.
    - `stylo_taffy/src/wrapper.rs` (`ignores_size`): non-replaced
      `display: inline` boxes ignore width, height and min/max sizes.
    - `layout/construct.rs` (`select_options`, `create_select_display`) +
      `layout/mod.rs`:
      - `<select>` is a read-only one-line text control showing its selected
        option, as wide as its widest option (`TextInputData::select_width`).
      - Text inputs are `size` characters wide (`text_control_width`, default
        20).
    - `stylo.rs`:
      - `valign` on table parts;
      - image `align`, `hspace`, `vspace` (`legacy_image_align_css`, exported);
      - `<body link>`;
      - `align=justify` → `text-align: justify`;
    - `net.rs` (`decode_gif_animation`) + `node/element.rs`
      (`AnimationFrames`, `RasterImageData::animation`) + `document.rs`:
      - animated GIFs keep every composited frame with its delay (under 20ms
        plays at 100ms);
      - capped at 400 frames / 64 MiB;
      - `Resource::Image` carries them;
      - `AnimationFrames::frame_at` picks the frame for a time (looping).
      - `<hr color/noshade/size/width/align>`.
- `taffy`:
  - `compute/block.rs`: compressible replaced items with percentage
    `width`/`max-width` contribute 0 to min-content width; block-level replaced
    items avoid floats; BFC roots keep bottom padding/border below floats.
- Remove a vendored copy as soon as upstream makes the patch unnecessary;
  prefer upstreaming each Blitz/Taffy fix.

## Work Guidance

- Re-vendoring: copy the upstream revision, re-apply the `BGMail` changes,
  then run `cargo +1.95.0 test -p blitz-dom` inside `vendor/blitz` and the
  `spikes/html_render` capture loop (`tools/capture_iter.sh`).

## Verification

- `cargo build --workspace`
- `cd vendor/blitz && cargo test -p blitz-dom`
- GPUI's tests: in `vendor/gpui`, with the root's `Cargo.lock` copied there (delete it
  after), `CARGO_TARGET_DIR=../../target/vendor-gpui cargo test --lib --features
  test-support --config 'patch.crates-io.serde_fmt.path="../serde_fmt"'`
- Windows binaries from Linux, without Microsoft's SDK: `cargo-zigbuild zigbuild --target
  x86_64-pc-windows-gnu` (or `test --no-run`), debug only (release needs `fxc.exe`). Put
  `gpui/resources/windows/gpui.manifest.xml` beside each program as `<name>.exe.manifest`,
  and on Windows run it where the compiled-in source path exists (`subst` and a junction).

## Child DOX Index

_(none)_
