//! BGMail: right-to-left text (Arabic, Hebrew). The platforms shape it, each in its own
//! glyph order; GPUI wraps, hit tests and places the caret assuming the glyphs go in the
//! order of the text. This puts the glyphs in visual order, breaks rows by the order of
//! the text, and works out where the caret goes among them.

use super::{FontRun, LineLayout, LineWrapper, ShapedGlyph, ShapedRun};
use crate::{Pixels, px};
use smallvec::SmallVec;
use std::ops::Range;

/// Whether `c` is written right to left.
pub(crate) fn is_rtl_char(c: char) -> bool {
    matches!(c,
        // Hebrew, Arabic, Syriac, Thaana, NKo and the Arabic extensions, but not the
        // digits, written left to right.
        '\u{0590}'..='\u{065F}' | '\u{066A}'..='\u{06EF}' | '\u{06FA}'..='\u{08FF}'
        | '\u{200F}'
        | '\u{FB1D}'..='\u{FDFF}' | '\u{FE70}'..='\u{FEFC}')
}

/// Whether `text` has right-to-left characters.
pub(crate) fn has_rtl(text: &str) -> bool {
    !text.is_ascii() && text.chars().any(is_rtl_char)
}

/// Whether `text` is a right-to-left paragraph: its first letter or direction mark is, as
/// in HTML's `dir="auto"`.
pub fn is_rtl_text(text: &str) -> bool {
    text.chars()
        .find(|&c| c.is_alphabetic() || matches!(c, '\u{200E}' | '\u{200F}'))
        .is_some_and(is_rtl_char)
}

/// Glyphs the caret goes around as one, from `left` to `right`.
#[derive(Clone, Debug, PartialEq)]
pub(crate) struct Cluster {
    pub index: usize,
    left: Pixels,
    right: Pixels,
    rtl: bool,
}

impl Cluster {
    /// Where the caret before its character goes.
    fn leading(&self) -> Pixels {
        if self.rtl { self.right } else { self.left }
    }

    /// Where the caret after its character goes.
    fn trailing(&self) -> Pixels {
        if self.rtl { self.left } else { self.right }
    }
}

/// The clusters of `glyphs`, given in visual order and ending at `right`, in visual
/// order. A cluster goes the way of the neighbor that is also its neighbor in the text,
/// and one alone goes the way of the paragraph.
pub(crate) fn clusters<'a>(
    glyphs: impl Iterator<Item = &'a ShapedGlyph>,
    right: Pixels,
    rtl: bool,
) -> Vec<Cluster> {
    let mut clusters: Vec<Cluster> = Vec::new();
    for glyph in glyphs {
        if let Some(last) = clusters.last_mut() {
            if last.index == glyph.index {
                continue;
            }
            last.right = glyph.position.x;
        }
        clusters.push(Cluster {
            index: glyph.index,
            left: glyph.position.x,
            right,
            rtl,
        });
    }
    let mut order: Vec<usize> = (0..clusters.len()).collect();
    order.sort_by_key(|&ix| clusters[ix].index);
    let mut rank = vec![0; clusters.len()];
    for (place, ix) in order.into_iter().enumerate() {
        rank[ix] = place;
    }
    for ix in 0..clusters.len() {
        let before = ix.checked_sub(1).map(|before| rank[before]);
        let after = rank.get(ix + 1).copied();
        let onward = after == Some(rank[ix] + 1) || before.is_some_and(|r| r + 1 == rank[ix]);
        let backward = before == Some(rank[ix] + 1) || after.is_some_and(|r| r + 1 == rank[ix]);
        if onward != backward {
            clusters[ix].rtl = backward;
        }
    }
    clusters
}

/// Where the caret at `index` goes: before the first character from there on, or after
/// the last one.
pub(crate) fn caret_x(clusters: &[Cluster], index: usize) -> Pixels {
    let next = clusters
        .iter()
        .filter(|cluster| cluster.index >= index)
        .min_by_key(|cluster| cluster.index);
    match next {
        Some(cluster) => cluster.leading(),
        None => clusters
            .iter()
            .max_by_key(|cluster| cluster.index)
            .map_or(px(0.), Cluster::trailing),
    }
}

/// Where the characters of `range` are, left to right: text that goes both ways may have
/// them in several places.
pub(crate) fn spans(clusters: &[Cluster], range: &Range<usize>) -> Vec<Range<Pixels>> {
    let mut spans: Vec<Range<Pixels>> = Vec::new();
    for cluster in clusters.iter().filter(|c| range.contains(&c.index)) {
        match spans.last_mut() {
            Some(last) if last.end == cluster.left => last.end = cluster.right,
            _ => spans.push(cluster.left..cluster.right),
        }
    }
    spans
}

/// The cluster under `x`, or the one at the nearest end.
fn cluster_at(clusters: &[Cluster], x: Pixels) -> Option<&Cluster> {
    clusters
        .iter()
        .find(|cluster| x < cluster.right)
        .or(clusters.last())
}

/// The character under `x`.
pub(crate) fn index_at(clusters: &[Cluster], x: Pixels) -> usize {
    cluster_at(clusters, x).map_or(0, |cluster| cluster.index)
}

/// The caret position nearest to `x`, in text that ends at `end`.
pub(crate) fn closest_index(clusters: &[Cluster], x: Pixels, end: usize) -> usize {
    let Some(cluster) = cluster_at(clusters, x) else {
        return end;
    };
    if (x - cluster.leading()).abs() <= (x - cluster.trailing()).abs() {
        return cluster.index;
    }
    clusters
        .iter()
        .map(|next| next.index)
        .filter(|&next| next > cluster.index)
        .min()
        .unwrap_or(end)
}

/// Puts the glyphs of `layout` in visual order, left to right.
pub(crate) fn sort_glyphs(layout: &mut LineLayout) {
    let mut glyphs: Vec<_> = layout
        .runs
        .drain(..)
        .flat_map(|run| {
            let font_id = run.font_id;
            run.glyphs.into_iter().map(move |glyph| (font_id, glyph))
        })
        .collect();
    glyphs.sort_by(|(_, a), (_, b)| a.position.x.0.total_cmp(&b.position.x.0));
    for (font_id, glyph) in glyphs {
        match layout.runs.last_mut() {
            Some(run) if run.font_id == font_id => run.glyphs.push(glyph),
            _ => layout.runs.push(ShapedRun {
                font_id,
                glyphs: vec![glyph],
            }),
        }
    }
}

/// Where the rows of `text` start after the first, so that each fits `wrap_width`: the
/// rules of `LineLayout::compute_wrap_boundaries`, in the order of the text.
pub(crate) fn row_starts(
    text: &str,
    mut clusters: Vec<Cluster>,
    wrap_width: Pixels,
    max_rows: Option<usize>,
) -> SmallVec<[usize; 4]> {
    clusters.sort_by_key(|cluster| cluster.index);
    let mut starts = SmallVec::new();
    let mut row_width = px(0.);
    // Where the row may break, and how wide what follows it is.
    let mut candidate: Option<usize> = None;
    let mut since_candidate = px(0.);
    let mut row_start = 0;
    let mut in_text = false;
    let mut previous = '\0';
    for cluster in clusters {
        let Some(ch) = text[cluster.index..].chars().next() else {
            continue;
        };
        let width = cluster.right - cluster.left;
        if ch != ' ' && in_text && (previous == ' ' || !LineWrapper::is_word_char(ch)) {
            candidate = Some(cluster.index);
            since_candidate = px(0.);
        }
        in_text |= ch != ' ';
        previous = ch;
        row_width += width;
        since_candidate += width;
        if row_width > wrap_width && cluster.index > row_start {
            if max_rows.is_some_and(|rows| starts.len() + 1 >= rows) {
                break;
            }
            match candidate.take() {
                Some(index) => {
                    row_start = index;
                    row_width = since_candidate;
                }
                None => {
                    row_start = cluster.index;
                    row_width = width;
                }
            }
            starts.push(row_start);
        }
    }
    starts
}

/// The part of `runs` over `range`.
pub(crate) fn slice_runs(runs: &[FontRun], range: &Range<usize>) -> SmallVec<[FontRun; 4]> {
    let mut start = 0;
    let mut slice = SmallVec::new();
    for run in runs {
        let end = start + run.len;
        let len = end.min(range.end).saturating_sub(start.max(range.start));
        if len > 0 {
            slice.push(FontRun {
                len,
                font_id: run.font_id,
            });
        }
        start = end;
    }
    slice
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{FontId, GlyphId, point};

    /// Glyphs 10 px wide for the characters at `indices`, in visual order.
    fn glyphs(indices: &[usize]) -> Vec<ShapedGlyph> {
        indices
            .iter()
            .enumerate()
            .map(|(ix, &index)| ShapedGlyph {
                id: GlyphId(1),
                position: point(px(ix as f32 * 10.), px(0.)),
                offset: Default::default(),
                index,
                is_emoji: false,
            })
            .collect()
    }

    fn clusters_of(indices: &[usize], rtl: bool) -> Vec<Cluster> {
        let glyphs = glyphs(indices);
        clusters(glyphs.iter(), px(indices.len() as f32 * 10.), rtl)
    }

    #[test]
    fn the_first_letter_gives_the_direction() {
        assert!(is_rtl_text("مرحبا"));
        assert!(is_rtl_text("12, «שלום» hello"));
        assert!(!is_rtl_text("hello مرحبا"));
        assert!(!is_rtl_text("123"));
        assert!(!is_rtl_text("हिन्दी"));
        assert!(!is_rtl_text("\u{200E}مرحبا"), "a mark decides");
        assert!(is_rtl_text("\u{200F}hello"));
        assert!(has_rtl("hello مرحبا"));
        assert!(!has_rtl("olá"));
        assert!(!is_rtl_char('٣'));
    }

    #[test]
    fn the_caret_of_rtl_text_starts_at_the_right() {
        let clusters = clusters_of(&[4, 2, 0], true);
        assert_eq!(caret_x(&clusters, 0), px(30.));
        assert_eq!(caret_x(&clusters, 2), px(20.));
        assert_eq!(caret_x(&clusters, 6), px(0.));
        assert_eq!(closest_index(&clusters, px(29.), 6), 0);
        assert_eq!(closest_index(&clusters, px(21.), 6), 2);
        assert_eq!(closest_index(&clusters, px(-5.), 6), 6);
        assert_eq!(closest_index(&clusters, px(99.), 6), 0);
        assert_eq!(index_at(&clusters, px(15.)), 2);
    }

    #[test]
    fn latin_inside_arabic_keeps_its_direction() {
        // Two Arabic letters (0, 2), then "ab" (4, 5), then two more letters (6, 8).
        let clusters = clusters_of(&[8, 6, 4, 5, 2, 0], true);
        assert_eq!(caret_x(&clusters, 4), px(20.), "a, from its left");
        assert_eq!(caret_x(&clusters, 5), px(30.));
        assert_eq!(
            caret_x(&clusters, 6),
            px(20.),
            "the letter after it, from its right"
        );
        assert_eq!(caret_x(&clusters, 10), px(0.));
    }

    #[test]
    fn a_range_both_ways_is_in_several_places() {
        // Two Arabic letters (0, 2), then "ab" (4, 5), then two more letters (6, 8).
        let clusters = clusters_of(&[8, 6, 4, 5, 2, 0], true);
        assert_eq!(
            spans(&clusters, &(0..5)),
            [px(20.)..px(30.), px(40.)..px(60.)]
        );
        assert_eq!(spans(&clusters, &(0..10)), [px(0.)..px(60.)]);
        assert_eq!(spans(&clusters, &(4..6)), [px(20.)..px(40.)]);
        assert!(spans(&clusters, &(4..4)).is_empty());
    }

    #[test]
    fn a_letter_alone_goes_the_way_of_the_paragraph() {
        assert_eq!(caret_x(&clusters_of(&[0], true), 0), px(10.));
        assert_eq!(caret_x(&clusters_of(&[0], false), 0), px(0.));
        assert_eq!(caret_x(&[], 0), px(0.));
        assert_eq!(closest_index(&[], px(3.), 0), 0);
    }

    #[test]
    fn glyphs_sharing_a_character_are_one_cluster() {
        let clusters = clusters_of(&[2, 2, 0], true);
        assert_eq!(clusters.len(), 2);
        assert_eq!(caret_x(&clusters, 2), px(20.));
        assert_eq!(caret_x(&clusters, 4), px(0.));
    }

    #[test]
    fn rows_break_between_words_in_the_order_of_the_text() {
        // "اب جد هو": letters of 2 bytes, spaces at 4 and 9.
        let text = "اب جد هو";
        let all = clusters_of(&[12, 10, 9, 7, 5, 4, 2, 0], true);
        assert_eq!(
            row_starts(text, all.clone(), px(35.), None).as_slice(),
            [5, 10]
        );
        assert_eq!(
            row_starts(text, all.clone(), px(65.), None).as_slice(),
            [10]
        );
        assert_eq!(
            row_starts(text, all.clone(), px(35.), Some(2)).as_slice(),
            [5]
        );
        assert!(row_starts(text, all, px(80.), None).is_empty());
        // A word that doesn't fit breaks inside.
        assert_eq!(
            row_starts("ابجد", clusters_of(&[6, 4, 2, 0], true), px(25.), None).as_slice(),
            [4]
        );
    }

    #[test]
    fn glyphs_are_put_in_visual_order() {
        let mut shaped = glyphs(&[0, 2, 4]);
        for (ix, glyph) in shaped.iter_mut().enumerate() {
            glyph.position.x = px(20. - ix as f32 * 10.);
        }
        let mut layout = LineLayout {
            runs: vec![ShapedRun {
                font_id: FontId(0),
                glyphs: shaped,
            }],
            ..Default::default()
        };
        sort_glyphs(&mut layout);
        let order: Vec<usize> = layout.runs[0].glyphs.iter().map(|g| g.index).collect();
        assert_eq!(order, [4, 2, 0]);
    }

    #[test]
    fn runs_are_cut_to_the_row() {
        let run = |len, id| FontRun {
            len,
            font_id: FontId(id),
        };
        let runs = [run(4, 0), run(6, 1)];
        assert_eq!(
            slice_runs(&runs, &(2..7)).as_slice(),
            [run(2, 0), run(3, 1)]
        );
        assert_eq!(slice_runs(&runs, &(4..10)).as_slice(), [run(6, 1)]);
        assert!(slice_runs(&runs, &(3..3)).is_empty());
    }
}
