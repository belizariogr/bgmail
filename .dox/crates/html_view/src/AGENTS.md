# crates/html_view/src/ — Source API

## Purpose

Source of the `html_view` crate: document model, display list, text-run
extraction, GPUI replay, gradient sampling, resource policy and the GPUI
element/view. `html_view.rs` is the crate root and re-exports the public types.

## Ownership

- Owns: every module under `crates/html_view/src/` except the vendored painter
  (`blitz_paint/`, see child doc).
- Does not own: crate dependency/build policy (parent doc).

## Local Contracts

- Every function/method and top-level type here is listed in the **API
  Catalog** with purpose and behavior; update it in the same change as the code.
- Modules other than `paint.rs`/`element.rs` stay free of GPUI types so they can
  be unit-tested without a window.
- `#[cfg(test)]` tests listed when they encode contracts.

## Work Guidance

- New drawing features: record them in `display_list.rs` (document coordinates,
  no GPUI types), replay them in `paint.rs`.

## Verification

- `cargo test -p html_view`

## Child DOX Index

| Scope | Doc | Owns |
|---|---|---|
| `crates/html_view/src/blitz_paint/` | [`.dox/crates/html_view/src/blitz_paint/AGENTS.md`](blitz_paint/AGENTS.md) | Vendored `blitz-paint` and its BGMail changes |

## API Catalog

### `html_view.rs` (crate root)
- Re-exports `DisplayList`, `HtmlDocument`, `DocumentOptions`, `DocumentMode`,
  `Appearance`, `RenderError`, `MAX_NESTING_DEPTH`, `DEFAULT_SELECTION_COLOR`, `init`, `HtmlElement`, `HtmlView`,
  `HtmlViewEvent`, `HitInfo`, `warm_up`, `PointerButton`, `PointerInput`,
  `PointerModifiers`, `PointerPhase`, `Resources`; declares modules (`fonts`
  is private).

### `interaction.rs`
- `enum PointerButton { Primary, Secondary, Middle }`,
  `enum PointerPhase { Down { click_count }, Move, Up }`,
  `struct PointerModifiers { shift, control, alt, platform }`,
  `struct PointerInput { x, y, phase, button, primary_pressed, modifiers }`
  (document coordinates).
- `struct HitInfo { link, image, text }`: absolute link URL, image source (or
  its blocked remote URL), whether over text.
- `fn word_bounds(text, offset) -> Range`: word (alphanumeric/`_` run) or
  single other char around `offset`; offsets inside a char snap back.
- `fn find_all(haystack, needle) -> Vec<Range>`: non-overlapping,
  case-insensitive (per-char folding that keeps byte length) matches.
- `struct LinkCapture` (crate): `NavigationProvider` recording the last
  activated URL; `take()`.
- Tests: word bounds (ASCII, multibyte), find (case, overlap, empty),
  multibyte ranges, link capture.

### `document.rs`
- `const VIEWPORT_HEIGHT` (private): layout viewport height (800) used only for
  `vh`/`height:100%` roots.
- `const MESSAGE_BASE_URL = "bgmail://message/"`: default base URL; must be
  hierarchical (Blitz panics resolving relative URLs against `about:blank`).
- `enum DocumentMode { NoQuirks, LimitedQuirks, Quirks }`.
- `fn document_mode(html) -> DocumentMode`: mode from the doctype (skips BOM,
  `<?xml`, comments): **no doctype → standards** (mail renders inside
  standards-mode webmail pages); non-html doctype → quirks; XHTML 1.0
  Transitional/Frameset → limited; HTML 4.01 Transitional/Frameset → limited
  with system id, else quirks; legacy public ids → quirks; otherwise standards.
- `enum Appearance { Light, Dark }`: forwarded to `prefers-color-scheme`.
- `struct DocumentOptions { appearance, user_agent_css, base_url, resources,
  selection_color }`: parse options; extra UA CSS goes after Blitz's default
  sheet; `selection_color` is RGBA.
- `const MAX_NESTING_DEPTH = 256`: deepest nesting `try_parse` accepts.
- `fn has_too_many_tags(html) -> bool` (pub): linear count of what could be a tag anywhere, over `MAX_OPENING_TAGS` (500k), and of each end tag's attributes as the tokenizer reads them (`end_tag_attributes`), over `MAX_TAG_ATTRIBUTES` (1024). Each end tag is read on its own, with a budget of bytes, so nothing hides one from it; it only overstates. The sanitizer drops start tags over that limit.
- `fn remove_form_controls(doc)`: removes `input`, `textarea`, `select`, `button`, `form` after parsing.
- `fn with_render_stack(build) -> T` (pub): runs `build` on a thread with 8 MiB of stack,
  what `MAX_NESTING_DEPTH` assumes; pool threads have less (512 KB on macOS).
- `const MAX_TABLE_SPAN_AREA = 2_000_000`: most cells `colspan`/`rowspan`/`<col span>` add.
- `enum RenderError { TooDeep { depth }, TooComplex }` (+ `Display`, `Error`).
- `fn nesting_depth(doc, root)` (private): deepest node nesting, iterative.
- `const DEFAULT_SELECTION_COLOR`: RGBA used when no selection color is given.
- `fn inline_roots(doc, node_id, out)` (private): inline roots in layout order
  (the layout tree includes anonymous blocks).
- `fn pointer_event(input)` (private): Blitz mouse event for a `PointerInput`
  (page = client = screen coordinates, primary button state, modifiers).
- `fn overflow_right(doc, node_id, left)` (private): rightmost edge of the
  in-flow boxes under a node, skipping the inside of boxes whose `overflow-x`
  isn't visible (Blitz's `scrollWidth` misses nested-table overflow).
- `struct HtmlDocument`: Blitz document + resources + cached layout width,
  content width/height and `(height, display list)`, selection color, base
  URL, link capture and last find matches.
- `const IMAGE_FRAME` / `IMAGE_ICON` (private): CSS of the silver frame
  Chromium draws around broken images and of the 16px broken-image icon slot.
- `fn compact_style(style)` (private): an inline `style`, lower-cased without
  spaces, for the `display:block` / `float:` / pixel-size checks.
- `fn style_px(compact, property)` (private): pixel value of `width`/`height`
  in a compacted style.
- `fn without_box_size(style)` (private): an inline style without
  `width`/`height` (and min/max), `display`, `aspect-ratio`.
- `fn replace_unavailable_images(doc, resources, base, quirks)` (private):
  images whose `src` isn't available (`Resources::is_available`) take
  Chromium's broken-image rendering:
  - With alt text:
    - Inline images become a span holding the icon slot and the alt text.
      They keep `class`/`id`/`title`/`align`, the image's style without its
      box sizes (`without_box_size`: fonts, colors), the `align` float and
      `hspace`/`vspace` margins (quirks: 3px toward the text).
    - Block-level ones (`display:block`, floated, `align=left/right`) keep
      their width, with the height from the attributes' ratio.
    - In quirks mode, any declared size wins: a box (square from one
      dimension) clipping the alt text, framed with the icon only from 18px
      each way.
  - Without alt (or with `alt=""`):
    - Both dimensions declared: a box of that size, framed only from 18px
      each way (smaller spacer GIFs show nothing).
    - Only a width on a `display:block` image (no `alt`): that width, 16px
      tall.
    - Otherwise, without `alt`: an unframed 16×16 box.
- `const CHROMIUM_UA_CSS` (private), always applied: Chromium UA rules Blitz
  lacks:
  - plain `<hr>` (no `noshade`/`color`) painted as a #9a9a9a/#eeeeee bevel;
  - 13.33px `sans-serif` control font;
  - text inputs with 1px border + 2px/3px padding;
  - `<select>` `inline-block`, border-box, padded for the ▾;
  - 13px check boxes and radios with Chromium's margins.
- `const QUIRKS_UA_CSS` (private), quirks mode only: Chromium's quirks.css:
  - tables don't inherit font, alignment or white-space;
  - 3px beside `img[align]`;
  - `form` bottom margin;
  - border-box text inputs;
  - `[data-bgmail-quirky-start|end]` margins dropped.
- `fn mark_quirky_margins(doc)` (private), quirks mode only: marks the blocks
  whose default ("quirky") margin Chromium ignores, so the UA sheet can drop
  it:
  - the first p/list/heading/blockquote/pre/dl of the body or a cell
    (`data-bgmail-quirky-start`);
  - the last p/pre of a cell (`data-bgmail-quirky-end`).
  The walk looks through div/center/font/form/span wrappers and skips
  comments, collapsible whitespace and `align=left/right` img/table floats.
  Text beside the block keeps its margin.
- `fn resolve_auto_direction(doc)` (private): sets `dir="rtl"` on each `dir="auto"` element
  whose first letter is right-to-left, in one walk (Gmail's mobile apps write every message
  with it). Markers of right-to-left list items are drawn at their right (`draw_marker`).
- `HtmlDocument::parse(html, options)`:
  - Parses `repair_c1_controls(html)` via `force_html_parse(…, mode)`.
  - Wires the `ResourceProvider`, base URL, the shared browser-like font
    context (`fonts::font_context`) and the `LinkCapture` navigation provider.
  - UA sheets: Blitz default + `CHROMIUM_UA_CSS` (+ `QUIRKS_UA_CSS` in
    quirks) + `user_agent_css`.
  - Then runs `replace_unavailable_images` (and `mark_quirky_margins` in
    quirks) and `resolve_auto_direction`, and enables Blitz's line height quirk unless
    `document_mode(html)` is `NoQuirks`.
- `with_depth()` (private): records the tree's nesting depth after parsing.
- `HtmlDocument::prepare_within(width, limit) -> bool`: `prepare` that gives up on a layout past
  `limit`, or a recording past `MAX_RECORDING_TIME` (2 s), returning `false` with the document
  incomplete, for hosts to show text instead. Hangs can't be stopped from outside, and a partial
  message would hide its end.
- `HtmlDocument::try_parse(html, options) -> Result<Self, RenderError>`:
  `parse`, then `TooDeep` above `MAX_NESTING_DEPTH`, `TooComplex` if parsing stopped at a budget
  (`parse_refused`), and `TooComplex` above `MAX_TABLE_SPAN_AREA` (`table_span_area`,
  any element, as a cell's display isn't known yet).
- `HtmlDocument::depth()`: element nesting depth.
- `HtmlDocument::layout(width) -> f32`: returns 0 without resolving a tree
  deeper than the limit; otherwise sets the viewport when the width changes
  (dropping the cached display list), resolves styles/layout (again while critical
  resources are pending or resources just arrived, which also drops the cached list, max 4
  passes), records content width =
  max(width, `overflow_right`) and returns content height =
  max(root height, root scrollHeight). Memoized: while `settled` (nothing touched the
  document since the last layout at this width) it only checks for arrived resources
  and returns the kept height, since GPUI measures the element several times per frame
  and repaints it on every scroll step; `pointer` (a hover or selection change, or a
  primary press or release, which Blitz handles), `set_zoom`, a width change,
  selection/find and `invalidate_paint` clear `settled`. `resolves` (private) counts
  real passes for tests.
- `HtmlDocument::laid_out_width() -> Option<f32>`: the width of the last layout.
- `fn warm_up()` (pub): parses and lays out a tiny document on the calling thread
  under `with_render_stack`, loading Blitz's global caches (system fonts, UA stylesheet:
  ~70–100 ms once per process). Blocking: `bgmail` calls it on the background executor
  at startup so the first message builds in < 1 ms.
- `HtmlDocument::set_zoom(zoom)` / `zoom()`: page zoom (clamped 25%–500%,
  non-finite → 100%), applied as Blitz's scale factor at the next `layout`; the
  laid-out width stays known (`laid_out_width`), so content-size probes don't lay
  out at the fallback width after a zoom.
  Layout, paint and text shaping run at that scale; every coordinate the
  type takes or returns (layout width, content size, display list, pointer
  input, `hit_info`, `select_match`) is in zoomed pixels.
- `HtmlDocument::content_width()`: width from the last layout (wider than the
  layout width when the mail overflows).
- `HtmlDocument::content_height()`: height from the last layout.
- `HtmlDocument::display_list()`: `display_list_for_height(content_height)`.
- `HtmlDocument::display_list_for_height(min_height) -> Arc<DisplayList>`:
  paints nothing for a too-deep tree; otherwise paints (scale 1) over the content width and max(content, `min_height`) so
  the root background covers the viewport; cached per height until
  invalidated.
- `HtmlDocument::invalidate_paint()`: drops the cached display list and the layout memo (arrived remote resources restyle the document).
- `HtmlDocument::pointer(input) -> bool`: primary double/triple clicks select
  word/paragraph (`select_at`); other primary events go through Blitz's
  `EventDriver` (hover, drag selection, clicks); secondary/middle presses are
  ignored (host menus). Resets Blitz's viewport scroll (fragment links).
  Returns (and invalidates the paint) when hover or selection changed.
- `select_at(x, y, paragraph)` / `root_text(root)` (private): word or
  paragraph selection at a point; text of an inline root.
- `HtmlDocument::take_activated_link()`: last clicked link, cleared.
- `HtmlDocument::hit_info(x, y) -> HitInfo`: text flag from the hit; walks
  ancestors for `<img>` (src, else `data-rm-blocked-src`) and `<a href>`
  (resolved against the base URL).
- `has_selection()`, `selected_text()`, `select_all()` (first to last inline
  root), `clear_selection()`.
- `HtmlDocument::find(query) -> usize`: matches over every inline root's text.
- `HtmlDocument::select_match(index) -> Option<(top, bottom)>`: selects the
  match and returns its line span in document y (parley cursor geometry).
- `HtmlDocument::remote_loads()`: the document's remote loads (hosts
  re-lay out while they arrive).
- `HtmlDocument::blocked_remote_urls()`: remote URLs requested and blocked.
- `HtmlDocument::blitz()` / `blitz_mut()`: underlying `BaseDocument`; mutable
  access invalidates the display list.
- `fn viewport(width, appearance, zoom)` (private): Blitz viewport `width`
  px wide at scale `zoom` (layout gets `width / zoom` CSS px).
- `const WINDOWS_1252_C1` (private): windows-1252 characters for U+0080–U+009F.
- `fn repair_c1_controls(html) -> Cow<str>` (private): maps C1 controls (from
  Windows-1252 mail decoded as strict ISO-8859-1) to their windows-1252
  characters before parsing, as browsers decode that label; borrowed when
  there are none.
- `fn force_html_parse(html, mode) -> String`: strips BOM, `<?xml` and doctype
  prologs (any case) and prefixes a doctype Blitz never takes for XML:
  `<!DOCTYPE html>`, or for `Quirks` a legacy HTML 4.0 one so html5ever keeps
  the quirks tree building (`<table>` doesn't close an open `<p>`).
- `fn box_of(html, id)` (test helper): border box of `#id` at 400px.
- Tests: `layout_is_reused_until_the_document_changes`, `warming_up_on_another_thread_serves_documents_here`, document modes, line height quirk (quirks vs standards cell height),
  RTL box-only lines reversed, keyword max widths (`min-content`,
  `max-content`), anonymous-cell margin collapsing, consecutive block cells
  stacking in one anonymous cell (hidden cells between), missing families
  falling back to `serif`, clamped images keeping a definite height (ratio
  with `height:auto`), content width of overflowing mail, nested-table rows
  fitting inline-block buttons, inline-block tables sitting on their bottom
  edge, collapsed borders counted once per row, markers aligned with a block
  item's first line, link clicks reported (not followed), hit info (links,
  relative links, blocked images, text), double/triple click selection, drag
  selection and select-all across paragraphs into anonymous blocks, find and
  match selection, selection painted with the given color, hostile nesting
  refused and never laid out,
  symbol list markers drawn as 5px discs (not "•" glyphs),
  prolog replacement, fragments, lowercase doctype, layout height + caching,
  unavailable images (standards, quirks, tiny, floated with hspace/vspace),
  quirks tables resetting fonts, image `align`/`hspace`, `valign`, cell and
  table sizes as minimums, legacy link/`hr` attributes, line height quirk
  (text-free boxes, nested spans, `&nbsp;`, breaks alone on a line), quirky
  margins at cell edges, quirks parsing of `<p><table>`, capped padded
  percentage columns, spanning cells widening fixed columns first, short
  fixed columns sharing the whole table, inline width ignored around blocks,
  cell `vertical-align` not growing lines, empty-inline blocks collapsing
  margins, form control sizes, selects painting their option and ▾,
  unavailable images framed only from 18px, width-only block images,
  inline alt text keeping the image's font, collapsed borders per cell, C1
  controls repaired, collapsed tables without padding, alt text in links
  underlined, plain `<hr>` bevel, `align=justify`, "Arial Black" drawn at
  900 when filed under Arial, rowspan heights and overlapping colspans,
  small quirks alt boxes showing only text, zoom scaling layout/paint/input,
  animated GIFs recorded for replay,
  root background filling a requested height, relative URLs neither panicking
  nor counted as remote, XHTML mail keeps block `<p>`, blocked remote image
  recording, text runs carry ordered words + face.

### `fonts.rs`
- `const SINGLE_FONT_GENERICS` (private): generics resolved to one font (all
  but `Emoji`, which Parley appends for emoji clusters).
- `const EXTRA_FALLBACK_SCRIPTS` (private): `Zyyy`/`Zinh`/`Zzzz`, keyed
  besides fontique's sampled scripts.
- `fn font_context() -> FontContext` (crate): process-wide shared collection
  (system fonts scanned once, Blitz's bullet font registered); on first use
  installs the generic names in Blitz and the fallback order.
- `fn generic_family_names(collection, preferred) -> Vec<(GenericFamily,
  String)>` (crate): per generic, the platform's preferred family when the
  collection has it, else the first of fontique's expanded list.
- `fn set_fallback_order(collection, fallback)` (crate): makes the (deduped,
  installed) family order the default fallback of every script; an empty order
  keeps fontique's per-script fallback.
- `fn has_black_face(weights) -> bool` (private): any weight ≥ `BLACK_FACE_MIN_WEIGHT` (850); guards `weight_aliases`, since aliasing to a family that stops at Bold (macOS "Arial") would render lighter than the real family.
- `fn weight_aliases(collection) -> Vec<(name, family, 900.0)>` (crate):
  installed family names "<Family> Black" whose prefix is exactly an
  installed family ("Arial Black" → "Arial"), from a scan of family names
  only (≈0.4 ms, no font files read); `font_context` hands them to
  `blitz_dom::set_family_aliases`.
- `mod platform` (Linux/FreeBSD): `generic_families()` = fontconfig matches of
  Chromium's defaults (Times New Roman, Arial, monospace, Comic Sans MS,
  Impact, system-ui); `fallback_order()` = family-less `FcFontSort` (trimmed).
  Other platforms: both empty (fontique's native behaviour).
- Tests: generic names prefer the platform choice then the first family (no
  emoji, no uninstalled names), weight aliases need the base family, fallback order on every script (deduped),
  empty order keeps the platform fallback.

### `display_list.rs`
- `const PATH_TOLERANCE` (private): 0.1 px flattening tolerance.
- `enum Geometry { Rect, RoundedRect(Rect, RoundedRectRadii), Path(BezPath) }`;
  `Geometry::bounds()` returns the bounding box.
- `enum Brush { Solid(Color), Gradient { gradient, transform }, Image { image,
  transform } }`: brush transforms map brush space to document space.
- `struct Word { text, x, width, clusters: Vec<(start, end, x)> }`: a word with
  Blitz's width and per-cluster byte ranges/positions.
- `struct FaceSpec { family, weight, italic, font }`,
  `struct TextRun { face, font_size, color, baseline, words }`,
  `struct GlyphRun { font, font_size, color, transform, glyphs }`,
  `struct ColorGlyphRun { font, font_size, glyphs: Vec<(id, x, baseline)> }`.
- `enum Command { PushLayer { clip, radii, alpha, grayscale }, Pop, Fill, Stroke,
  BoxShadow, Text, Glyphs, ColorGlyphs }`: document-coordinate commands.
- `struct DisplayList { commands, animations }`; `new()`; `push_text(run)` and
  `push_color_glyphs(run)` record non-empty runs;
  `register_animation(first_frame_id, frames)`: images drawing that data
  animate through `frames` (the painter calls it for animated `<img>` and
  backgrounds).
- `fn is_axis_aligned(transform)`: no rotation/skew.
- `fn transform_geometry(shape, transform) -> Geometry`: keeps rects and rounded
  rects (radii scaled by the smaller axis factor) under axis-aligned transforms;
  other shapes become transformed paths, re-recognised as boxes when possible.
- `fn rounded_box_from_path(path) -> Option<Geometry>`: single-subpath paths
  whose points all lie on the bbox edges and whose (closed) area matches a
  rounded box become `Rect`/`RoundedRect` (radii from segment end points).
- `fn filter_effects(filter) -> (grayscale, alpha)`: grayscale (≥50%
  desaturation) and `opacity()` from a CSS filter's colour matrices.
- `fn layer_radii(geometry)` (private): radii of a rounded clip.
- `fn convert_paint(paint, transform, brush_transform)` (private): owned
  `Brush`, folding transforms; resource/custom paints become transparent.
- `DisplayList::charge(elements)`: takes a command from `MAX_PATH_ELEMENTS` (2 M: path elements
  and gradient stops, each command counting at least 4). Once one doesn't fit nothing does;
  refused layers are counted (`refused_layers`) so their `Pop`s and contents stay out.
- `DisplayList::push_dots(transform, color, radius, centers)`: dotted borders as `Command::Dots`, drawn
  as a quad per visible dot, since in one path they took seconds to tessellate; a path under a
  rotation, skew or a different scale per axis, as quads are round. Costs 4 per dot.
- `DisplayList::exhausted()`: the budget ran out; painters that build a lot check it first.
- `fn gradient_stops(brush)`: what a brush adds to a command's cost.
- `fn path_cost(path)`: elements, plus for each curve the segments flattening takes (`sqrt(extent /
  tolerance)`), as triangles, not elements, are what fills memory.
- `fn should_dash(path, stroke)`: dashes only up to `MAX_DASHES` (16384) per path, finite
  lengths only (`kurbo::dash` wouldn't return); otherwise the stroke is solid.
- `fn curve_fits(points)`: a curve within `MAX_CURVE_EXTENT` (16384 px) on each axis, as its
  segments grow with its size whatever shows; `is_finite_path` refuses paths with larger ones.
- `fn is_finite_geometry(geometry)`, `fn is_finite_path(path)`: no NaN/∞
  (GPUI's tessellator rejects them).
- `fn is_polygonal(path)`: only straight segments.
- `fn translation(transform)`: translation component.
- `impl PaintScene for DisplayList`: `reset`; `push_layer` (clip bounds + radii,
  alpha × filter opacity, grayscale; blend ignored); `push_clip_layer`;
  `pop_layer`; `stroke` (dash patterns split with `kurbo::dash`, width scaled
  by the transform, non-finite dropped); `fill` (transparent and non-finite
  dropped); `draw_glyphs` (fallback `Glyphs`); `draw_box_shadow`.
- Tests: geometry conversions (rects, rounded rects, rotated, circles as fully
  rounded boxes, curved non-boxes), rounded-box recognition (incl. Blitz's
  unclosed path), non-box paths, dashes, rounded clip radii, filter effects,
  non-finite and transparent fills dropped, layer bounds/alpha, stroke width,
  shadow transform, empty text runs, translation.

### `text.rs`
- `struct FaceInfo { family, weight, italic, weight_axis }`.
- `struct FaceCache`; `face(font)`: memoised `read_face_info`;
  `is_color_bitmap_font(font)`: memoised `has_color_bitmaps`.
- `fn has_color_bitmaps(font)`: CBDT or sbix strikes (colour emoji fonts).
- `fn read_face_info(font)`: typographic (else legacy) family, OS/2 weight,
  italic flag and `wght` axis range via `skrifa`.
- `fn denormalize_weight(coord, (min, default, max))`: F2Dot14 `wght` → CSS
  weight (no `avar`).
- `fn effective_face(info, font, wght_coord, synthetic_bold, synthetic_italic)`:
  `FaceSpec` with variable weight, synthetic bold (≥700) and italic.
- `struct ClusterSpan { text_range, x, advance, is_space }`.
- `fn is_blank(source, range)`: whitespace/control text (or out of range).
- `fn shaped_clusters(run, source, run_start_x)`: a shaped run's clusters in visual order, once per
  run, not per glyph run.
- `fn clusters_in_span(clusters, from, offset, advance)`: continuing at `from`, and returning the
  next index, so a run of many styles stays linear; clusters of one glyph run
  (Parley splits shaped runs by style without exposing cluster ranges).
- `fn group_words(source, clusters) -> Vec<Word>`: words (x of first visual
  cluster, width, per-cluster ranges); whitespace splits; line breaks → spaces.
- `fn color_glyph_run(glyph_run, transform)`: glyph ids + document positions.
- `fn text_run_from_glyph_run(glyph_run, run_clusters, next_cluster, source, transform, color,
  faces) -> Option<TextRun>`: GPUI-facing run (face, CSS-px size, document
  baseline, words in document x with widths/clusters).
- Tests: word grouping (+widths/clusters), RTL logical words, blank detection,
  no line breaks in words, whitespace-only runs, out-of-range clusters,
  glyph-run cluster isolation, weight denormalisation, synthetic bold/italic,
  variable weight, invalid font.

### `resources.rs`
- `enum Resolution { Served(Vec<u8>), Blocked, Missing }`.
- `struct Resources`; `new()`; `with_attachment(content_id, bytes)` (angle
  brackets stripped); `allow_file_urls(bool)`; `blocked_urls()`;
  `resolve(url)`: `data:` decoded, `cid:` (percent-decoded) from attachments,
  `file:` only when allowed, `bgmail:` (message-relative) missing, everything
  else blocked and recorded. Protocol-relative references (`//host/…`, which
  the message base turns into `bgmail://host/…`) are treated as their
  `https:` URL first.
- `Resources::is_available(url)`: whether `resolve` would serve the URL
  (decodable `data:`, known `cid:`, allowed `file:`, `http(s):` when remote
  is allowed), without recording it.
- `Resources::allow_remote(bool)`: fetch `http:`/`https:` (`Resolution::Remote`)
  instead of blocking; `remote_loads()`: the document's in-flight/arrived
  loads.
- `fn protocol_relative_web_url(url)` (private): the `https:` URL of a
  `bgmail://<host other than message>/…` URL (a resolved `//host/…`
  reference), else `None`.
- `fn percent_decode(input)` (private): `%XX` decoding, invalid sequences kept.
- `struct ResourceProvider(Arc<Resources>)` (crate): `NetProvider` that answers
  Blitz synchronously (`bytes` or `error`).
- Tests: data URLs, cid with/without brackets, percent-encoded cid, remote
  blocking + recording, message-relative URLs, file opt-in, percent decoding,
  availability without recording, remote URLs fetched only when allowed,
  protocol-relative URLs following the remote policy as `https:`.
- `ResourceProvider::fetch`: maps protocol-relative URLs to `https:`, then
  serves, fails, or hands `Remote` URLs to `remote::fetch`.

### `remote.rs`
- Consts (private): `WORKERS` (4), `TIMEOUT` (15s), `MAX_BODY` (15 MB),
  `CACHE_BYTES` (64 MB).
- `struct RemoteLoads`: `pending()` (in flight), `take_arrived()` (a load
  finished since the last call; cleared); private `start`/`finish`.
- `fn fetch(url, handler, loads)` (crate): serves from the body cache, else
  queues the job (failing it if the pool is gone).
- `queue()` (private): the job channel, starting `WORKERS` threads on first
  use; `worker(rx)`: a `ureq` agent (timeout, generic user agent, HTTP
  errors as errors) fetching jobs, caching bodies, answering the handler and
  finishing the load; `get(agent, url)`: body capped at `MAX_BODY`.
- `is_reachable_from_mail` (private): refuses loopback, `0.0.0.0/8`, `::`, link-local (IPv6-mapped too); private ranges pass (user decision). `struct OffThisMachine` (private `ureq` resolver, used for every request and redirect): filters resolved addresses with it, `HostNotFound` when none is left; a configured proxy is exempt.
- `struct BodyCache` (private): `get`, `insert`/`insert_capped` (oldest
  evicted past the cap; bodies over the cap or already cached skipped);
  `cache()`.
- Tests: cache eviction and cap, load flight/arrival.

### `gradient.rs`
- `fn gradient_t(kind, point)`: position along linear (projection), radial
  (concentric approximation) or sweep (angle) gradients.
- `fn extend_t(t, extend)`: pad/repeat/reflect.
- `fn sample_stops(stops, t)`: premultiplied-sRGB interpolation, straight RGBA.
- `fn rasterize(gradient, transform, area, width, height)`: BGRA samples.
- `fn is_native(gradient)`: two-stop linear (drawn by GPUI directly).
- Tests: linear/radial/sweep `t`, extend modes, premultiplied interpolation,
  BGRA output, native detection.

### `paint.rs`
- `struct PaintCache`: per-view caches (images, sampled gradients, colour
  glyph bitmaps, known font families, fonts registered with GPUI), plus the
  replayed list's animations, when each started and the next frame delay;
  `next_animation_frame()`: time until an animated image painted by the last
  replay changes frame (`None` when nothing animates); `forget_document()`:
  drops the previous document's images, gradients, colour glyphs and
  animations (font registrations stay).
- `fn animated_frame(cache, brush, now)` (private): for an animated image,
  a brush showing the frame due `now` (each animation's clock starts when
  first painted), recording the next frame delay.
- `struct ColorGlyphImage` (private): decoded glyph bitmap + strike metrics.
- `fn color_glyph_rect(x, baseline, font_size, ppem, bearing_x, bearing_y,
  width, height, bottom_origin)`: document rect of a colour glyph bitmap.
- `fn decode_color_glyph(font, glyph, pixel_size)` (private): PNG/BGRA strike
  bitmap → straight BGRA `RenderImage`.
- `fn paint_color_glyphs(run, origin, layer, cache, window)` (private): culls,
  decodes (cached) and draws emoji bitmaps with `paint_image`.
- `fn to_hsla(color, alpha)`: peniko color × layer alpha → GPUI `Hsla`.
- `struct LayerState { alpha, rounded_clip, grayscale }` (+ `Default`): state
  inherited from enclosing layers during replay.
- `fn corners(radii)` (private): kurbo radii → GPUI corners.
- `fn clip_corners(rect, clip, radii)`: a rounded clip's radius on each corner
  of `rect` that sits on the clip's matching corner (GPUI masks are
  rectangular).
- `fn same_box(a, b)`: equal within half a pixel.
- `fn needs_cluster_placement(shaped_width, blitz_width)`: > max(0.75px, 2%).
- `fn to_bounds(rect, origin)` (private): document rect → window bounds.
- `fn css_angle(start, end)`: CSS gradient angle (0° up, clockwise).
- `fn to_bgra_straight(brush)`: RGBA/BGRA, premultiplied or straight → straight
  BGRA (GPUI's image format).
- `PaintCache::make_room(bytes) -> bool`: accounts for new pixels a frame needs. `false` if the
  frame alone passes `MAX_CACHED_PIXEL_BYTES` (512 MiB), and what doesn't fit isn't drawn, instead
  of remaking the same textures on every repaint; otherwise clears images and gradients when the
  cache would pass it. Hits count toward the frame too (`frame_pixel_bytes`).
- `PaintCache::evict_pixels()`: empties images and gradients. The atlas keeps their textures (⬜ in `TODO.md`): `window.drop_image` aborts on one with uploads pending.
- `fn stretched_tile(repeat, tile, source_pixels, area, scale, horizontal)`: a tile under a device pixel on an axis, or whose source is a pixel across there, stops repeating and takes the area's length.
- `fn paint_image_fill`: leaves out images outside the content mask before decoding or counting, and tiles only what shows (`tile_starts` starts where the window is), up to `MAX_FRAME_TILES` (64000) per frame.
- `fn paint_sampled_gradient`: samples only boxes that intersect the content mask, keyed relative
  to the box so equal boxes share one texture.
- `fn downscaled_size(source, target) -> Option<(u32, u32)>`: sizes are the source's halved (few
  per image), at most `MAX_UPLOAD_SIDE` (8192) even if not shrunk; upload size when
  an image is drawn at less than half its size on either side (never above
  the source size).
- `fn resize_straight(buffer, width, height)`: area (triangle) resize in
  premultiplied alpha, returned straight.
- `fn render_image(cache, brush, target)` (private): cached `RenderImage` per
  image and upload size (pre-downscaled when `downscaled_size` says so).
- `HtmlDocument::follow_selection_drag` / `text_boxes` / `nearest_text_position`, `nearest_box`, `drag_scroll_delta` (private): selection by dragging from and to anywhere.
- `HtmlView::set_display_scale` (pub): scales the page on top of the user's zoom.
- `contrast`: `DarkPage` (pub), `adapt_text_contrast`, `behind`, `closed_subpaths` (a path with each subpath closed, as filling it does, so `Painted::covers` tests only what the fill paints), `is_line`, `adapt` (leaves transparent text alone), `readable_color` (keeps the alpha), `luminance`, `contrast`, `rgb_to_hsl`, `hsl_to_rgb` (private).
- `struct DetachedDocument` (`new`, `into_inner`) / `HtmlDocument::prepare(width)` / `HtmlView::content_height()` (pub): moving a document between threads, doing its first layout and recording up front, and the laid out height.
- `fn with_family_name(font, family)` (`fonts`, pub(crate)): the sfnt rewritten with a `name` table for `family` (checksums redone); `None` when not a single-face sfnt. Refuses more than 256 tables or copying more than the file (a hostile font could multiply itself).
- `fn register_web_font(face, window)` (private): hands a web font file to GPUI under a family of its own; returns the family to request.
- `fn gpui_font(face, cache, window)` (private): GPUI `Font` for a `FaceSpec`,
  registering the font bytes when the family is not installed.
- `fn path_builder(path, origin, builder)` (private): kurbo path → GPUI path.
- `fn paint_text(run, origin, alpha, cache, window, cx)` (private): culls runs
  outside the mask; shapes each word with `shape_line` on Blitz's baseline, or
  each cluster at its own x when widths disagree.
- `fn paint_fill(geometry, brush, origin, layer, cache, window)` (private):
  quads for (rounded) rects, paths otherwise; corners from the geometry or
  from the rounded clip corners the fill touches; native/sampled gradients;
  image fills.
- `fn gradient_background(gradient, transform, alpha)` (private): two-stop
  linear GPUI background.
- `const MAX_GRADIENT_TEXTURE` (private), `fn gradient_texture_size(area,
  scale_factor)`: device-size texture capped at 512 px per side.
- `fn paint_sampled_gradient(...)` (private): cached sampled gradient image.
- `fn paint_image_fill(area, corner_radii, brush, transform, origin, layer,
  cache, window)` (private): the current frame of animated images;
  repeat-aware tiles clipped to the fill area,
  uploaded at device size when much smaller than the image, rounded when
  covering the box or on the rounded clip's corners, grayscale per layer.
- `fn tile_starts(start, len, from, to, repeat)`: tile origins covering a span.
- `fn paint_commands(...)` (private): recursive replay; layers become content
  masks with multiplied alpha, inherited rounded clip and grayscale.
- `fn paint_display_list(list, origin, cache, window, cx)`: takes the list's
  animations, replays the whole list (tolerates stray `Pop`).
- Tests: colour glyph placement, cluster placement threshold, `same_box`,
  `clip_corners`, CSS angles, color alpha, gradient texture cap, tiles,
  RGBA→BGRA, unpremultiply, downscale sizes, premultiplied resizing, animated
  frames by time, `forget_document` dropping document images but not fonts.

### `element.rs`
- `actions!(html_view, [Copy, SelectAll, ScrollUp, ScrollDown, PageUp,
  PageDown, ScrollToTop, ScrollToBottom])`;
  `const KEY_CONTEXT = "HtmlView"`; `const LINE_SCROLL` (40px, private).
- `const ZOOM_LEVELS`: Chromium's zoom levels, 25%–500%.
- `fn clamp_zoom(zoom)` (private): `zoom` within the range of `ZOOM_LEVELS`.
- `fn zoom_step(zoom, steps)`: the level `steps` away (from between two
  levels, the next one in the step's direction), clamped to the range.
- `fn init(cx)`: binds `secondary-c`/`secondary-a`, arrows, page keys,
  space/shift-space, home/end in the `HtmlView` context. Page zoom has no keys: they
  zoom the whole app (`bgmail`); it is Ctrl/Cmd + wheel.
- `enum HtmlViewEvent { ZoomChanged(f32), LinkHovered(Option<String>),
  LinkActivated(String), ContextMenu { position, hit }, Rendered }`. `Rendered`
  goes out once per document, after a paint with no remote load pending or
  arrived: its render finished (the host's crash guard leaves the disk then).
- `const FALLBACK_WIDTH` (private), `fn layout_width(known, available, last)`: known
  width, else definite available width, else `last` (the document's
  `laid_out_width`: min/max-content probes keep the current width instead of laying a
  long message out again at another width and back), else 800.
- `fn canvas_height(element_height, element_top, visible_bottom)`.
- `fn content_width_changed(rendered, current)`: ≥ 0.5px apart.
- `fn cursor_for(hit)`: hand over links, I-beam over text, else arrow.
- `fn reveal_scroll(scrolled, height, top, bottom)`: keeps a visible span,
  else puts it a third of the way down (≥ 0).
- `fn modifiers(&Modifiers)` (private): GPUI → `PointerModifiers`.
- `struct HtmlElement { document, cache, rendered_content_width, view }`;
  `new(document, cache)`; `interactive(view)` routes input to an `HtmlView`.
  `impl Element`: measured layout (pane width, content height); `prepaint`
  refreshes on content width change and inserts the hitbox (content width);
  `paint` replays the display list (`canvas_height`, content width), asks
  for a repaint when an animated image's next frame is due or remote loads
  are in flight (`REMOTE_POLL`, 100ms) (the view's
  `schedule_frame`, else `request_animation_frame`), with nothing loading and
  `rendered` not yet set tells the view (`mark_rendered`; animated images repaint
  every frame, so it's skipped after) and, when interactive, `paint_input_listeners`.
- `fn paint_input_listeners(view, origin, hitbox, window, cx)` (private): sets
  the view's cursor on the hitbox; window-level mouse down (over the hitbox),
  move and up listeners converting to document coordinates; a capture-phase
  wheel listener that, with Ctrl/Cmd held over the hitbox, zooms one step
  per event instead of scrolling.
- `struct HtmlView { document, cache, scroll, focus, cursor, hovered_link,
  dragging, zoom, frame_timer, rendered }` (`EventEmitter<HtmlViewEvent>`,
  `Focusable`); private `schedule_frame(delay, cx)` (one pending repaint
  for animated images or remote loads, the earliest wins; on firing,
  arrived remote resources invalidate the cached paint); private
  `mark_rendered(cx)` (emits `Rendered` the first time per document);
  `new(document, cx)`; `set_document` (`set_document_at_zoom` at the view's
  zoom); `set_document_at_zoom(document, zoom, cx)` (applies `zoom`, clamped,
  without `ZoomChanged`; forgets the paint cache's document images; resets
  scroll, drag, cursor, hovered link and `rendered`); `zoom()`; `set_zoom(zoom, cx)`
  (clamped; scales the scroll offset to keep the same content at the top,
  emits `ZoomChanged`); `zoom_by(steps, cx)`;
  `document()`; `scroll_handle()`; `has_selection()`; `copy_selection(cx)`;
  `select_all(cx)`; `find(query, cx)` (clears selection without matches);
  `select_match(index, cx)` (scrolls with `reveal_scroll`).
  Private: `set_hovered_link` (emits on change), `mouse_down` (focus;
  secondary → `ContextMenu`; primary starts a drag), `mouse_move` (hover-only
  updates when outside and not dragging; cursor and link hover),
  `mouse_up` (ends the drag, emits `LinkActivated`), `scroll_by` (clamped),
  `page` (viewport − one line).
  `impl Render`: focusable `div` in the `HtmlView` key context scrolling on
  both axes, action handlers, the interactive element and the overflow spacer
  (absolutely positioned: in flow, some layout passes measured the document at the
  spacer's width, laying it out twice per frame).
- Tests: width selection, canvas height, content width change threshold,
  cursor choice, reveal scroll; `Rendered` once per document (not on repaints, again
  after `set_document`). Dev-dependency `gpui` with `test-support` for the window test.

### `examples/`
- `viewer.rs`: calls `html_view::init`; window (app id `html_view_viewer`) showing HTML files in an
  800 px (or `--width <px>`, first argument) column (`file:` allowed, base URL
  = file); Left/Right switch files;
  `--capture <dir>` scrolls each file, grabs every viewport with `grim`
  (window found via `hyprctl clients`) and stitches full-page PNGs.
- `layout_dump.rs`: element border boxes in document order (TSV).
- `dump_text.rs`: text runs (face, size, baseline, words), optional filter.
- `dump_cmds.rs`: display-list summary (`DUMP_PATHS=1` prints path elements).
- `measure.rs`: heights of `#t`/`#p` and faces used (font metric checks).
- `content_size.rs`: `<width> <files>`: content width and height per file
  (overflow vs Chromium's full-page width).
