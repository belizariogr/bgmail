use crate::{FontId, GlyphId, Pixels, PlatformTextSystem, Point, SharedString, Size, point, px};
use collections::FxHashMap;
use parking_lot::{Mutex, RwLock, RwLockUpgradableReadGuard};
use smallvec::SmallVec;
use std::{
    borrow::Borrow,
    hash::{Hash, Hasher},
    ops::Range,
    sync::Arc,
};

use super::{LineWrapper, bidi};

/// A laid out and styled line of text
#[derive(Default, Debug)]
pub struct LineLayout {
    /// The font size for this line
    pub font_size: Pixels,
    /// The width of the line
    pub width: Pixels,
    /// The ascent of the line
    pub ascent: Pixels,
    /// The descent of the line
    pub descent: Pixels,
    /// The shaped runs that make up this line
    pub runs: Vec<ShapedRun>,
    /// The length of the line in utf-8 bytes
    pub len: usize,
    /// BGMail: whether it has right-to-left text. The glyphs are then in visual order.
    pub bidi: bool,
    /// BGMail: whether the paragraph goes right to left.
    pub rtl: bool,
}

/// A run of text that has been shaped .
#[derive(Debug, Clone)]
pub struct ShapedRun {
    /// The font id for this run
    pub font_id: FontId,
    /// The glyphs that make up this run
    pub glyphs: Vec<ShapedGlyph>,
}

/// A single glyph, ready to paint.
#[derive(Clone, Debug)]
pub struct ShapedGlyph {
    /// The ID for this glyph, as determined by the text system.
    pub id: GlyphId,

    /// The position of this glyph in its containing line.
    pub position: Point<Pixels>,

    /// BGMail: how far from there it is drawn, as the marks over Arabic and Devanagari
    /// letters are.
    pub offset: Point<Pixels>,

    /// The index of this glyph in the original text.
    pub index: usize,

    /// Whether this glyph is an emoji
    pub is_emoji: bool,
}

impl LineLayout {
    /// The index for the character at the given x coordinate
    pub fn index_for_x(&self, x: Pixels) -> Option<usize> {
        if x >= self.width {
            None
        } else if self.bidi {
            Some(bidi::index_at(&self.clusters(), x))
        } else {
            for run in self.runs.iter().rev() {
                for glyph in run.glyphs.iter().rev() {
                    if glyph.position.x <= x {
                        return Some(glyph.index);
                    }
                }
            }
            Some(0)
        }
    }

    /// closest_index_for_x returns the character boundary closest to the given x coordinate
    /// (e.g. to handle aligning up/down arrow keys)
    pub fn closest_index_for_x(&self, x: Pixels) -> usize {
        if self.bidi {
            return bidi::closest_index(&self.clusters(), x, self.len);
        }
        let mut prev_index = 0;
        let mut prev_x = px(0.);

        for run in self.runs.iter() {
            for glyph in run.glyphs.iter() {
                if glyph.position.x >= x {
                    if glyph.position.x - x < x - prev_x {
                        return glyph.index;
                    } else {
                        return prev_index;
                    }
                }
                prev_index = glyph.index;
                prev_x = glyph.position.x;
            }
        }

        if self.len == 1 {
            if x > self.width / 2. {
                return 1;
            } else {
                return 0;
            }
        }

        self.len
    }

    /// The x position of the character at the given index
    pub fn x_for_index(&self, index: usize) -> Pixels {
        if self.bidi {
            return bidi::caret_x(&self.clusters(), index);
        }
        for run in &self.runs {
            for glyph in &run.glyphs {
                if glyph.index >= index {
                    return glyph.position.x;
                }
            }
        }
        self.width
    }

    /// BGMail: where the characters of `range` are, left to right, as a selection is
    /// painted. Text that goes both ways may have them in several places.
    pub fn spans_for_range(&self, range: &Range<usize>) -> Vec<Range<Pixels>> {
        if self.bidi {
            bidi::spans(&self.clusters(), range)
        } else if range.is_empty() {
            Vec::new()
        } else {
            vec![self.x_for_index(range.start)..self.x_for_index(range.end)]
        }
    }

    fn clusters(&self) -> Vec<bidi::Cluster> {
        bidi::clusters(
            self.runs.iter().flat_map(|run| &run.glyphs),
            self.width,
            self.rtl,
        )
    }

    /// The corresponding Font at the given index
    pub fn font_id_for_index(&self, index: usize) -> Option<FontId> {
        for run in &self.runs {
            for glyph in &run.glyphs {
                if glyph.index >= index {
                    return Some(run.font_id);
                }
            }
        }
        None
    }

    fn compute_wrap_boundaries(
        &self,
        text: &str,
        wrap_width: Pixels,
        max_lines: Option<usize>,
    ) -> SmallVec<[WrapBoundary; 1]> {
        let mut boundaries = SmallVec::new();
        let mut first_non_whitespace_ix = None;
        let mut last_candidate_ix = None;
        let mut last_candidate_x = px(0.);
        let mut last_boundary = WrapBoundary {
            run_ix: 0,
            glyph_ix: 0,
        };
        let mut last_boundary_x = px(0.);
        let mut prev_ch = '\0';
        let mut glyphs = self
            .runs
            .iter()
            .enumerate()
            .flat_map(move |(run_ix, run)| {
                run.glyphs.iter().enumerate().map(move |(glyph_ix, glyph)| {
                    let character = text[glyph.index..].chars().next().unwrap();
                    (
                        WrapBoundary { run_ix, glyph_ix },
                        character,
                        glyph.position.x,
                    )
                })
            })
            .peekable();

        while let Some((boundary, ch, x)) = glyphs.next() {
            if ch == '\n' {
                continue;
            }

            // Here is very similar to `LineWrapper::wrap_line` to determine text wrapping,
            // but there are some differences, so we have to duplicate the code here.
            if LineWrapper::is_word_char(ch) {
                if prev_ch == ' ' && ch != ' ' && first_non_whitespace_ix.is_some() {
                    last_candidate_ix = Some(boundary);
                    last_candidate_x = x;
                }
            } else {
                if ch != ' ' && first_non_whitespace_ix.is_some() {
                    last_candidate_ix = Some(boundary);
                    last_candidate_x = x;
                }
            }

            if ch != ' ' && first_non_whitespace_ix.is_none() {
                first_non_whitespace_ix = Some(boundary);
            }

            let next_x = glyphs.peek().map_or(self.width, |(_, _, x)| *x);
            let width = next_x - last_boundary_x;

            if width > wrap_width && boundary > last_boundary {
                // When used line_clamp, we should limit the number of lines.
                if let Some(max_lines) = max_lines
                    && boundaries.len() >= max_lines - 1
                {
                    break;
                }

                if let Some(last_candidate_ix) = last_candidate_ix.take() {
                    last_boundary = last_candidate_ix;
                    last_boundary_x = last_candidate_x;
                } else {
                    last_boundary = boundary;
                    last_boundary_x = x;
                }
                boundaries.push(last_boundary);
            }
            prev_ch = ch;
        }

        boundaries
    }
}

/// A line of text that has been wrapped to fit a given width
#[derive(Default, Debug)]
pub struct WrappedLineLayout {
    /// The line layout, pre-wrapping.
    pub unwrapped_layout: Arc<LineLayout>,

    /// The boundaries at which the line was wrapped
    pub wrap_boundaries: SmallVec<[WrapBoundary; 1]>,

    /// The width of the line, if it was wrapped
    pub wrap_width: Option<Pixels>,
}

/// A boundary at which a line was wrapped
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub struct WrapBoundary {
    /// The index in the run just before the line was wrapped
    pub run_ix: usize,
    /// The index of the glyph just before the line was wrapped
    pub glyph_ix: usize,
}

impl WrappedLineLayout {
    /// The length of the underlying text, in utf8 bytes.
    #[allow(clippy::len_without_is_empty)]
    pub fn len(&self) -> usize {
        self.unwrapped_layout.len
    }

    /// The width of this line, in pixels, whether or not it was wrapped.
    pub fn width(&self) -> Pixels {
        self.wrap_width
            .unwrap_or(Pixels::MAX)
            .min(self.unwrapped_layout.width)
    }

    /// The size of the whole wrapped text, for the given line_height.
    /// can span multiple lines if there are multiple wrap boundaries.
    pub fn size(&self, line_height: Pixels) -> Size<Pixels> {
        Size {
            width: self.width(),
            height: line_height * (self.wrap_boundaries.len() + 1),
        }
    }

    /// The ascent of a line in this layout
    pub fn ascent(&self) -> Pixels {
        self.unwrapped_layout.ascent
    }

    /// The descent of a line in this layout
    pub fn descent(&self) -> Pixels {
        self.unwrapped_layout.descent
    }

    /// The wrap boundaries in this layout
    pub fn wrap_boundaries(&self) -> &[WrapBoundary] {
        &self.wrap_boundaries
    }

    /// The font size of this layout
    pub fn font_size(&self) -> Pixels {
        self.unwrapped_layout.font_size
    }

    /// The runs in this layout, sans wrapping
    pub fn runs(&self) -> &[ShapedRun] {
        &self.unwrapped_layout.runs
    }

    /// BGMail: the glyphs of `row` and where they start and end in the unwrapped layout.
    fn row_glyphs(&self, row: usize) -> (impl Iterator<Item = &ShapedGlyph>, Pixels, Pixels) {
        let layout = &self.unwrapped_layout;
        let x = |boundary: &WrapBoundary| {
            layout.runs[boundary.run_ix].glyphs[boundary.glyph_ix]
                .position
                .x
        };
        let start = row
            .checked_sub(1)
            .and_then(|ix| self.wrap_boundaries.get(ix))
            .copied();
        let end = self.wrap_boundaries.get(row).copied();
        let glyphs = layout
            .runs
            .iter()
            .enumerate()
            .flat_map(move |(run_ix, run)| {
                run.glyphs
                    .iter()
                    .enumerate()
                    .filter(move |&(glyph_ix, _)| {
                        let at = WrapBoundary { run_ix, glyph_ix };
                        start.is_none_or(|start| at >= start) && end.is_none_or(|end| at < end)
                    })
                    .map(|(_, glyph)| glyph)
            });
        (
            glyphs,
            start.as_ref().map_or(Pixels::ZERO, x),
            end.as_ref().map_or(layout.width, x),
        )
    }

    /// BGMail: where each row starts in the text, after the first. The glyph at the
    /// boundary doesn't say it: a right-to-left row ends there.
    pub fn row_starts(&self) -> Vec<usize> {
        self.wrap_boundaries
            .iter()
            .enumerate()
            .map(|(ix, boundary)| {
                if self.unwrapped_layout.bidi {
                    let (glyphs, ..) = self.row_glyphs(ix + 1);
                    glyphs.map(|glyph| glyph.index).min().unwrap_or(0)
                } else {
                    let run = &self.unwrapped_layout.runs[boundary.run_ix];
                    run.glyphs[boundary.glyph_ix].index
                }
            })
            .collect()
    }

    /// BGMail: the width of `row`.
    pub fn row_width(&self, row: usize) -> Pixels {
        let (_, start, end) = self.row_glyphs(row);
        end - start
    }

    /// BGMail: where the caret at `index` goes on `row`, from the row's left.
    pub fn x_in_row(&self, row: usize, index: usize) -> Pixels {
        let (glyphs, start, end) = self.row_glyphs(row);
        if self.unwrapped_layout.bidi {
            let clusters = bidi::clusters(glyphs, end, self.unwrapped_layout.rtl);
            bidi::caret_x(&clusters, index).max(start) - start
        } else {
            self.unwrapped_layout.x_for_index(index) - start
        }
    }

    /// BGMail: where the characters of `range` are on `row`, from the row's left. See
    /// [`LineLayout::spans_for_range`].
    pub fn spans_in_row(&self, row: usize, range: &Range<usize>) -> Vec<Range<Pixels>> {
        let (glyphs, start, end) = self.row_glyphs(row);
        let spans = if self.unwrapped_layout.bidi {
            let clusters = bidi::clusters(glyphs, end, self.unwrapped_layout.rtl);
            bidi::spans(&clusters, range)
        } else {
            self.unwrapped_layout.spans_for_range(range)
        };
        spans
            .into_iter()
            .map(|span| span.start - start..span.end - start)
            .collect()
    }

    /// BGMail: the caret position of `row` nearest to `x`, from the row's left.
    pub fn closest_index_in_row(&self, row: usize, x: Pixels) -> usize {
        let (glyphs, start, end) = self.row_glyphs(row);
        if self.unwrapped_layout.bidi {
            let clusters = bidi::clusters(glyphs, end, self.unwrapped_layout.rtl);
            let row_end = self.row_starts().get(row).copied();
            bidi::closest_index(&clusters, start + x, row_end.unwrap_or(self.len()))
        } else {
            self.unwrapped_layout.closest_index_for_x(start + x)
        }
    }

    /// The index corresponding to a given position in this layout for the given line height.
    ///
    /// See also [`Self::closest_index_for_position`].
    pub fn index_for_position(
        &self,
        position: Point<Pixels>,
        line_height: Pixels,
    ) -> Result<usize, usize> {
        self._index_for_position(position, line_height, false)
    }

    /// The closest index to a given position in this layout for the given line height.
    ///
    /// Closest means the character boundary closest to the given position.
    ///
    /// See also [`LineLayout::closest_index_for_x`].
    pub fn closest_index_for_position(
        &self,
        position: Point<Pixels>,
        line_height: Pixels,
    ) -> Result<usize, usize> {
        self._index_for_position(position, line_height, true)
    }

    fn _index_for_position(
        &self,
        mut position: Point<Pixels>,
        line_height: Pixels,
        closest: bool,
    ) -> Result<usize, usize> {
        let wrapped_line_ix = (position.y / line_height) as usize;

        // BGMail: the ends of a right-to-left row are the other way around.
        if self.unwrapped_layout.bidi {
            if wrapped_line_ix > self.wrap_boundaries.len() {
                return Err(0);
            }
            let (glyphs, start, end) = self.row_glyphs(wrapped_line_ix);
            let clusters = bidi::clusters(glyphs, end, self.unwrapped_layout.rtl);
            let x = start + position.x;
            let index = if closest || x < start || x >= end {
                self.closest_index_in_row(wrapped_line_ix, position.x)
            } else {
                bidi::index_at(&clusters, x)
            };
            return if x < start || x >= end {
                Err(index)
            } else {
                Ok(index)
            };
        }

        let wrapped_line_start_index;
        let wrapped_line_start_x;
        if wrapped_line_ix > 0 {
            let Some(line_start_boundary) = self.wrap_boundaries.get(wrapped_line_ix - 1) else {
                return Err(0);
            };
            let run = &self.unwrapped_layout.runs[line_start_boundary.run_ix];
            let glyph = &run.glyphs[line_start_boundary.glyph_ix];
            wrapped_line_start_index = glyph.index;
            wrapped_line_start_x = glyph.position.x;
        } else {
            wrapped_line_start_index = 0;
            wrapped_line_start_x = Pixels::ZERO;
        };

        let wrapped_line_end_index;
        let wrapped_line_end_x;
        if wrapped_line_ix < self.wrap_boundaries.len() {
            let next_wrap_boundary_ix = wrapped_line_ix;
            let next_wrap_boundary = self.wrap_boundaries[next_wrap_boundary_ix];
            let run = &self.unwrapped_layout.runs[next_wrap_boundary.run_ix];
            let glyph = &run.glyphs[next_wrap_boundary.glyph_ix];
            wrapped_line_end_index = glyph.index;
            wrapped_line_end_x = glyph.position.x;
        } else {
            wrapped_line_end_index = self.unwrapped_layout.len;
            wrapped_line_end_x = self.unwrapped_layout.width;
        };

        let mut position_in_unwrapped_line = position;
        position_in_unwrapped_line.x += wrapped_line_start_x;
        if position_in_unwrapped_line.x < wrapped_line_start_x {
            Err(wrapped_line_start_index)
        } else if position_in_unwrapped_line.x >= wrapped_line_end_x {
            Err(wrapped_line_end_index)
        } else {
            if closest {
                Ok(self
                    .unwrapped_layout
                    .closest_index_for_x(position_in_unwrapped_line.x))
            } else {
                Ok(self
                    .unwrapped_layout
                    .index_for_x(position_in_unwrapped_line.x)
                    .unwrap())
            }
        }
    }

    /// Returns the pixel position for the given byte index.
    pub fn position_for_index(&self, index: usize, line_height: Pixels) -> Option<Point<Pixels>> {
        let mut line_start_ix = 0;
        let mut line_end_indices = self
            .row_starts()
            .into_iter()
            .chain([self.len()])
            .enumerate();
        for (ix, line_end_ix) in line_end_indices {
            let line_y = ix as f32 * line_height;
            if index < line_start_ix {
                break;
            } else if index > line_end_ix {
                line_start_ix = line_end_ix;
                continue;
            } else {
                return Some(point(self.x_in_row(ix, index), line_y));
            }
        }

        None
    }
}

pub(crate) struct LineLayoutCache {
    previous_frame: Mutex<FrameCache>,
    current_frame: RwLock<FrameCache>,
    platform_text_system: Arc<dyn PlatformTextSystem>,
}

#[derive(Default)]
struct FrameCache {
    lines: FxHashMap<Arc<CacheKey>, Arc<LineLayout>>,
    wrapped_lines: FxHashMap<Arc<CacheKey>, Arc<WrappedLineLayout>>,
    used_lines: Vec<Arc<CacheKey>>,
    used_wrapped_lines: Vec<Arc<CacheKey>>,
}

#[derive(Clone, Default)]
pub(crate) struct LineLayoutIndex {
    lines_index: usize,
    wrapped_lines_index: usize,
}

impl LineLayoutCache {
    pub fn new(platform_text_system: Arc<dyn PlatformTextSystem>) -> Self {
        Self {
            previous_frame: Mutex::default(),
            current_frame: RwLock::default(),
            platform_text_system,
        }
    }

    pub fn layout_index(&self) -> LineLayoutIndex {
        let frame = self.current_frame.read();
        LineLayoutIndex {
            lines_index: frame.used_lines.len(),
            wrapped_lines_index: frame.used_wrapped_lines.len(),
        }
    }

    pub fn reuse_layouts(&self, range: Range<LineLayoutIndex>) {
        let mut previous_frame = &mut *self.previous_frame.lock();
        let mut current_frame = &mut *self.current_frame.write();

        for key in &previous_frame.used_lines[range.start.lines_index..range.end.lines_index] {
            if let Some((key, line)) = previous_frame.lines.remove_entry(key) {
                current_frame.lines.insert(key, line);
            }
            current_frame.used_lines.push(key.clone());
        }

        for key in &previous_frame.used_wrapped_lines
            [range.start.wrapped_lines_index..range.end.wrapped_lines_index]
        {
            if let Some((key, line)) = previous_frame.wrapped_lines.remove_entry(key) {
                current_frame.wrapped_lines.insert(key, line);
            }
            current_frame.used_wrapped_lines.push(key.clone());
        }
    }

    pub fn truncate_layouts(&self, index: LineLayoutIndex) {
        let mut current_frame = &mut *self.current_frame.write();
        current_frame.used_lines.truncate(index.lines_index);
        current_frame
            .used_wrapped_lines
            .truncate(index.wrapped_lines_index);
    }

    pub fn finish_frame(&self) {
        let mut prev_frame = self.previous_frame.lock();
        let mut curr_frame = self.current_frame.write();
        std::mem::swap(&mut *prev_frame, &mut *curr_frame);
        curr_frame.lines.clear();
        curr_frame.wrapped_lines.clear();
        curr_frame.used_lines.clear();
        curr_frame.used_wrapped_lines.clear();
    }

    pub fn layout_wrapped_line<Text>(
        &self,
        text: Text,
        font_size: Pixels,
        runs: &[FontRun],
        wrap_width: Option<Pixels>,
        max_lines: Option<usize>,
    ) -> Arc<WrappedLineLayout>
    where
        Text: AsRef<str>,
        SharedString: From<Text>,
    {
        let key = &CacheKeyRef {
            text: text.as_ref(),
            font_size,
            runs,
            wrap_width,
            force_width: None,
        } as &dyn AsCacheKeyRef;

        let current_frame = self.current_frame.upgradable_read();
        if let Some(layout) = current_frame.wrapped_lines.get(key) {
            return layout.clone();
        }

        let previous_frame_entry = self.previous_frame.lock().wrapped_lines.remove_entry(key);
        if let Some((key, layout)) = previous_frame_entry {
            let mut current_frame = RwLockUpgradableReadGuard::upgrade(current_frame);
            current_frame
                .wrapped_lines
                .insert(key.clone(), layout.clone());
            current_frame.used_wrapped_lines.push(key);
            layout
        } else {
            drop(current_frame);
            let text = SharedString::from(text);
            let unwrapped_layout = self.layout_line::<&SharedString>(&text, font_size, runs, None);
            let (unwrapped_layout, wrap_boundaries) = match wrap_width {
                Some(wrap_width) if unwrapped_layout.bidi => {
                    self.layout_bidi_rows(&text, runs, unwrapped_layout, wrap_width, max_lines)
                }
                Some(wrap_width) => {
                    let boundaries = unwrapped_layout.compute_wrap_boundaries(
                        text.as_ref(),
                        wrap_width,
                        max_lines,
                    );
                    (unwrapped_layout, boundaries)
                }
                None => (unwrapped_layout, SmallVec::new()),
            };
            let layout = Arc::new(WrappedLineLayout {
                unwrapped_layout,
                wrap_boundaries,
                wrap_width,
            });
            let key = Arc::new(CacheKey {
                text,
                font_size,
                runs: SmallVec::from(runs),
                wrap_width,
                force_width: None,
            });

            let mut current_frame = self.current_frame.write();
            current_frame
                .wrapped_lines
                .insert(key.clone(), layout.clone());
            current_frame.used_wrapped_lines.push(key);

            layout
        }
    }

    /// BGMail: breaks a line with right-to-left text in rows and shapes each on its own:
    /// in the line shaped as a whole the first words are the last glyphs, so rows cut from
    /// it would read from the bottom up. The rows go side by side in the layout returned,
    /// as the painting of wrapped lines expects them.
    fn layout_bidi_rows(
        &self,
        text: &SharedString,
        runs: &[FontRun],
        layout: Arc<LineLayout>,
        wrap_width: Pixels,
        max_lines: Option<usize>,
    ) -> (Arc<LineLayout>, SmallVec<[WrapBoundary; 1]>) {
        let starts = bidi::row_starts(text, layout.clusters(), wrap_width, max_lines);
        let mut boundaries = SmallVec::new();
        if starts.is_empty() {
            return (layout, boundaries);
        }
        let mut whole = LineLayout {
            font_size: layout.font_size,
            len: layout.len,
            bidi: true,
            rtl: layout.rtl,
            ..Default::default()
        };
        let mut start = 0;
        for end in starts.into_iter().chain([text.len()]) {
            let mut row_runs = bidi::slice_runs(runs, &(start..end));
            // A row goes the way of its paragraph, whatever its first letter.
            let mark = match layout.rtl {
                true if !bidi::is_rtl_text(&text[start..end]) => "\u{200F}",
                false if bidi::is_rtl_text(&text[start..end]) => "\u{200E}",
                _ => "",
            };
            if let Some(run) = row_runs.first_mut() {
                run.len += mark.len();
            }
            let row_text = SharedString::from(format!("{mark}{}", &text[start..end]));
            let row =
                self.layout_line::<&SharedString>(&row_text, layout.font_size, &row_runs, None);
            let mut first = !whole.runs.is_empty();
            for run in &row.runs {
                let glyphs: Vec<_> = run
                    .glyphs
                    .iter()
                    .filter(|glyph| glyph.index >= mark.len())
                    .map(|glyph| {
                        let mut glyph = glyph.clone();
                        glyph.index += start;
                        glyph.index -= mark.len();
                        glyph.position.x += whole.width;
                        glyph
                    })
                    .collect();
                if glyphs.is_empty() {
                    continue;
                }
                if std::mem::take(&mut first) {
                    boundaries.push(WrapBoundary {
                        run_ix: whole.runs.len(),
                        glyph_ix: 0,
                    });
                }
                whole.runs.push(ShapedRun {
                    font_id: run.font_id,
                    glyphs,
                });
            }
            whole.width += row.width;
            whole.ascent = whole.ascent.max(row.ascent);
            whole.descent = whole.descent.max(row.descent);
            start = end;
        }
        (Arc::new(whole), boundaries)
    }

    /// Shapes a line of text, without wrapping it.
    pub fn layout_line<Text>(
        &self,
        text: Text,
        font_size: Pixels,
        runs: &[FontRun],
        force_width: Option<Pixels>,
    ) -> Arc<LineLayout>
    where
        Text: AsRef<str>,
        SharedString: From<Text>,
    {
        let key = &CacheKeyRef {
            text: text.as_ref(),
            font_size,
            runs,
            wrap_width: None,
            force_width,
        } as &dyn AsCacheKeyRef;

        let current_frame = self.current_frame.upgradable_read();
        if let Some(layout) = current_frame.lines.get(key) {
            return layout.clone();
        }

        let mut current_frame = RwLockUpgradableReadGuard::upgrade(current_frame);
        if let Some((key, layout)) = self.previous_frame.lock().lines.remove_entry(key) {
            current_frame.lines.insert(key.clone(), layout.clone());
            current_frame.used_lines.push(key);
            layout
        } else {
            let text = SharedString::from(text);
            let mut layout = self
                .platform_text_system
                .layout_line(&text, font_size, runs);

            if let Some(force_width) = force_width {
                let mut glyph_pos = 0;
                for run in layout.runs.iter_mut() {
                    for glyph in run.glyphs.iter_mut() {
                        if (glyph.position.x - glyph_pos * force_width).abs() > px(1.) {
                            glyph.position.x = glyph_pos * force_width;
                        }
                        glyph_pos += 1;
                    }
                }
            }

            if bidi::has_rtl(&text) {
                layout.bidi = true;
                layout.rtl = bidi::is_rtl_text(&text);
                bidi::sort_glyphs(&mut layout);
            }

            let key = Arc::new(CacheKey {
                text,
                font_size,
                runs: SmallVec::from(runs),
                wrap_width: None,
                force_width,
            });
            let layout = Arc::new(layout);
            current_frame.lines.insert(key.clone(), layout.clone());
            current_frame.used_lines.push(key);
            layout
        }
    }
}

/// A run of text with a single font.
#[derive(Copy, Clone, Debug, Eq, PartialEq, Hash)]
pub struct FontRun {
    pub(crate) len: usize,
    pub(crate) font_id: FontId,
}

trait AsCacheKeyRef {
    fn as_cache_key_ref(&self) -> CacheKeyRef<'_>;
}

#[derive(Clone, Debug, Eq)]
struct CacheKey {
    text: SharedString,
    font_size: Pixels,
    runs: SmallVec<[FontRun; 1]>,
    wrap_width: Option<Pixels>,
    force_width: Option<Pixels>,
}

#[derive(Copy, Clone, PartialEq, Eq, Hash)]
struct CacheKeyRef<'a> {
    text: &'a str,
    font_size: Pixels,
    runs: &'a [FontRun],
    wrap_width: Option<Pixels>,
    force_width: Option<Pixels>,
}

impl PartialEq for dyn AsCacheKeyRef + '_ {
    fn eq(&self, other: &dyn AsCacheKeyRef) -> bool {
        self.as_cache_key_ref() == other.as_cache_key_ref()
    }
}

impl Eq for dyn AsCacheKeyRef + '_ {}

impl Hash for dyn AsCacheKeyRef + '_ {
    fn hash<H: Hasher>(&self, state: &mut H) {
        self.as_cache_key_ref().hash(state)
    }
}

impl AsCacheKeyRef for CacheKey {
    fn as_cache_key_ref(&self) -> CacheKeyRef<'_> {
        CacheKeyRef {
            text: &self.text,
            font_size: self.font_size,
            runs: self.runs.as_slice(),
            wrap_width: self.wrap_width,
            force_width: self.force_width,
        }
    }
}

impl PartialEq for CacheKey {
    fn eq(&self, other: &Self) -> bool {
        self.as_cache_key_ref().eq(&other.as_cache_key_ref())
    }
}

impl Hash for CacheKey {
    fn hash<H: Hasher>(&self, state: &mut H) {
        self.as_cache_key_ref().hash(state);
    }
}

impl<'a> Borrow<dyn AsCacheKeyRef + 'a> for Arc<CacheKey> {
    fn borrow(&self) -> &(dyn AsCacheKeyRef + 'a) {
        self.as_ref() as &dyn AsCacheKeyRef
    }
}

impl AsCacheKeyRef for CacheKeyRef<'_> {
    fn as_cache_key_ref(&self) -> CacheKeyRef<'_> {
        *self
    }
}

// BGMail: with the text system that shapes right-to-left text as the app's does. Whatever
// the fonts of the machine, the order of the glyphs is the same.
#[cfg(all(test, target_os = "linux"))]
mod tests {
    use super::*;
    use crate::{CosmicTextSystem, font};

    const TEXT: &str = "مرحبا بك في بريدك الجديد";

    fn shape(text: &'static str, width: Option<Pixels>) -> Option<Arc<WrappedLineLayout>> {
        let system = Arc::new(CosmicTextSystem::new());
        let family = system.all_font_names().into_iter().next()?;
        let font_id = system.font_id(&font(family)).ok()?;
        let runs = [FontRun {
            len: text.len(),
            font_id,
        }];
        let cache = LineLayoutCache::new(system);
        Some(cache.layout_wrapped_line(text, px(16.), &runs, width, None))
    }

    #[test]
    fn right_to_left_rows_read_from_the_top() {
        let Some(whole) = shape(TEXT, None) else {
            return;
        };
        assert!(whole.unwrapped_layout.bidi && whole.unwrapped_layout.rtl);
        let Some(wrapped) = shape(TEXT, Some(whole.width() / 2.)) else {
            return;
        };
        let starts = wrapped.row_starts();
        assert!(!starts.is_empty());
        for (ix, start) in starts.iter().enumerate() {
            assert!(TEXT[..*start].ends_with(' '), "rows break between words");
            assert!(*start > ix.checked_sub(1).map_or(0, |ix| starts[ix]));
        }
        // Each row starts at its right and ends at its left.
        let ends = starts.iter().copied().chain([TEXT.len()]);
        for (row, (start, end)) in [0].into_iter().chain(starts.clone()).zip(ends).enumerate() {
            let width = wrapped.row_width(row);
            assert!(width <= whole.width() / 2. + px(0.1));
            assert!((wrapped.x_in_row(row, start) - width).abs() < px(0.1));
            assert!(wrapped.x_in_row(row, end).abs() < px(0.1));
            assert_eq!(wrapped.closest_index_in_row(row, width), start);
            assert_eq!(wrapped.closest_index_in_row(row, px(-1.)), end);
            let spans = wrapped.spans_in_row(row, &(start..end));
            assert_eq!(spans.len(), 1, "a whole row is selected in one piece");
            assert!(spans[0].start.abs() < px(0.1) && (spans[0].end - width).abs() < px(0.1));
        }
        let line_height = px(20.);
        let second = wrapped.position_for_index(starts[0] + 2, line_height);
        assert_eq!(second.map(|position| position.y), Some(line_height));
        assert_eq!(
            wrapped.index_for_position(point(px(-1.), px(0.)), line_height),
            Err(starts[0])
        );
        assert_eq!(
            wrapped.closest_index_for_position(
                point(wrapped.row_width(1) - px(0.5), px(25.)),
                line_height
            ),
            Ok(starts[0])
        );
    }

    #[test]
    fn left_to_right_rows_are_measured_the_same_way() {
        let text = "one two three four five";
        let Some(whole) = shape(text, None) else {
            return;
        };
        let Some(wrapped) = shape(text, Some(whole.width() / 2.)) else {
            return;
        };
        assert!(!wrapped.unwrapped_layout.bidi);
        let starts = wrapped.row_starts();
        assert_eq!(wrapped.x_in_row(1, starts[0]), px(0.));
        assert!(wrapped.x_in_row(1, starts[0] + 1) > px(0.));
        assert!((wrapped.x_in_row(0, starts[0]) - wrapped.row_width(0)).abs() < px(0.1));
        assert_eq!(wrapped.closest_index_in_row(1, px(0.)), starts[0]);
        let range = starts[0]..starts[0] + 2;
        assert_eq!(
            wrapped.spans_in_row(1, &range),
            [px(0.)..wrapped.x_in_row(1, range.end)]
        );
        assert!(whole.unwrapped_layout.spans_for_range(&(3..3)).is_empty());
    }
}
