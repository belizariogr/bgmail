use anyrender::PaintScene;
use blitz_dom::node::SpecialElementData;
use blitz_dom::CopyStyleGetters;
use kurbo::{BezPath, Cap, Circle, Insets, Join, PathEl, Point, Rect, Shape as _, Stroke, Vec2};
use peniko::{Color, Fill};
use smallvec::SmallVec;
use style::{
    computed_values::border_collapse::T as BorderCollapse,
    values::computed::{BorderStyle, OutlineStyle},
};

use crate::blitz_paint::{
    color::ToColorColor as _,
    kurbo_css::Edge,
    render::{ElementCx, PhysicalTracks},
};

/// BGMail: the most dots of one border edge, whose length a message sets at will; past it
/// the edge is drawn as dashes, whose limit is the display list's.
const MAX_BORDER_DOTS: f64 = 16384.0;

/// A darker version of a colour (mirrors WebKit/Blink's `Color::Dark`): the
/// brightest channel is reduced by a fixed amount and the others scaled to match,
/// preserving hue.
fn darken(color: Color) -> Color {
    let [r, g, b, a] = color.components;
    let v = r.max(g).max(b);
    if v == 0.0 {
        // BGMail: pure black darkens to a fixed grey in Chromium (0x545454).
        return Color::new([0.33, 0.33, 0.33, a]);
    }
    let multiplier = ((v - 0.33) / v).max(0.0);
    Color::new([r * multiplier, g * multiplier, b * multiplier, a])
}

/// A lighter version of a colour (mirrors WebKit/Blink's `Color::Light`): the
/// brightest channel is increased by a fixed amount and the others scaled to
/// match, preserving hue.
fn lighten(color: Color) -> Color {
    let [r, g, b, a] = color.components;
    let v = r.max(g).max(b);
    if v == 0.0 {
        // Pure black: Chromium uses a fixed grey (0xA8A8A8).
        return Color::new([0.66, 0.66, 0.66, a]);
    }
    let multiplier = (v + 0.33).min(1.0) / v;
    Color::new([r * multiplier, g * multiplier, b * multiplier, a])
}

/// The colour of a single edge of an `inset`/`outset` border.
///
/// An `outset` border is raised: the top/left edges use the lighter shade and
/// the bottom/right edges the darker one (`inset` is the reverse). BGMail:
/// measured in Chromium, the darker edge is `darken(color)` and the lighter
/// one always `lighten(color)` (gray 128 paints 44 and 212), not the base
/// colour as upstream assumed.
fn beveled_edge_color(color: Color, edge: Edge, inset: bool) -> Color {
    let top_or_left = matches!(edge, Edge::Top | Edge::Left);
    if top_or_left == inset {
        darken(color)
    } else {
        lighten(color)
    }
}

/// The (outer half, inner half) colours of a single edge of a `groove`/`ridge`
/// border.
///
/// A `groove` looks carved into the page: its outer half is shaded like `inset`
/// and its inner half like `outset`. `ridge` is the reverse (raised).
fn grooved_edge_colors(color: Color, edge: Edge, ridge: bool) -> (Color, Color) {
    let outer = beveled_edge_color(color, edge, !ridge);
    let inner = beveled_edge_color(color, edge, ridge);
    (outer, inner)
}

/// The `(dash, gap)` lengths of a dashed border, as multiples of the border
/// thickness.
///
/// Matches Chrome: borders that are at least 3px use a 2:1 dash-to-gap ratio,
/// while thinner borders use longer dashes and gaps (3:2) so they still read as
/// dashes rather than dots or a solid line. `thickness` and `scale` are in device
/// pixels; the 3px threshold is applied in CSS pixels.
fn dashed_ratios(thickness: f64, scale: f64) -> (f64, f64) {
    if thickness >= 3.0 * scale {
        (2.0, 1.0)
    } else {
        (3.0, 2.0)
    }
}

/// Return `count` points spaced `spacing` apart (by arc length) along `path`,
/// starting at its beginning. Used to place dots along a rounded border.
fn sample_points_along_path(path: &BezPath, spacing: f64, count: usize) -> Vec<Point> {
    // Flatten to a polyline so we can walk it by arc length.
    let mut poly: Vec<Point> = Vec::new();
    kurbo::flatten(path.iter(), 0.1, |el| match el {
        PathEl::MoveTo(p) | PathEl::LineTo(p) => poly.push(p),
        PathEl::ClosePath => {
            if let Some(&first) = poly.first() {
                poly.push(first);
            }
        }
        _ => {}
    });

    let mut points = Vec::with_capacity(count);
    if poly.len() < 2 {
        return points;
    }

    let mut seg = 0;
    let mut seg_start = 0.0;
    let mut seg_len = (poly[1] - poly[0]).hypot();
    for i in 0..count {
        let target = i as f64 * spacing;
        while seg + 2 < poly.len() && target > seg_start + seg_len {
            seg_start += seg_len;
            seg += 1;
            seg_len = (poly[seg + 1] - poly[seg]).hypot();
        }
        let t = if seg_len > 0.0 {
            ((target - seg_start) / seg_len).clamp(0.0, 1.0)
        } else {
            0.0
        };
        points.push(poly[seg].lerp(poly[seg + 1], t));
    }
    points
}

impl ElementCx<'_, '_> {
    /// Draw all borders for a node
    pub(crate) fn draw_border(&self, scene: &mut crate::display_list::DisplayList) {
        if scene.exhausted() {
            return;
        }
        let style = &*self.style;
        let border = style.get_border();
        let current_color = style.clone_color();

        // Fast path: a uniform-width, single-color solid border whose corners are
        // all circular arcs (equal x and y radius — sharp rectangles, ordinary
        // rounded rectangles and circles all qualify) can be drawn as a single
        // stroke along its center-line instead of a fill per edge. Besides being
        // faster, this works around Vello seam artifacts at the quarter-arc joins
        // when a thin circular/elliptical border is drawn as the
        // border-box/padding-box annulus.
        //
        // A full ellipse (`border-radius: 50%` on a non-square box) has the same
        // seam problem but no rounded-rect representation, so it is stroked as an
        // ellipse.
        let all_solid = border.border_top_style == BorderStyle::Solid
            && border.border_right_style == BorderStyle::Solid
            && border.border_bottom_style == BorderStyle::Solid
            && border.border_left_style == BorderStyle::Solid;
        if all_solid {
            let color = border
                .border_top_color
                .resolve_to_absolute(&current_color)
                .as_srgb_color();
            let same_color = [
                &border.border_right_color,
                &border.border_bottom_color,
                &border.border_left_color,
            ]
            .iter()
            .all(|c| c.resolve_to_absolute(&current_color).as_srgb_color() == color);
            let bw = self.frame.border_width;
            let uniform_width = bw.x0 == bw.y0 && bw.x0 == bw.x1 && bw.x0 == bw.y1 && bw.x0 > 0.0;
            if same_color && uniform_width && color.components[3] > 0.0 {
                let bb = self.frame.border_box;
                let pb = self.frame.padding_box;
                let width = (bb.width() - pb.width()) / 2.0;
                // Miter join keeps sharp corners square. It has no effect on rounded
                // corners, whose arcs meet the straight edges tangentially.
                let stroke = Stroke::new(width).with_join(Join::Miter);

                if self.frame.is_uniform_corner_border() {
                    let radii = self.frame.border_radii;
                    // The stroke matches the CSS border shape only when each corner is
                    // sharp or its radius is at least the border width (outer radius
                    // `r`, inner radius `r - width`, concentric). For 0 < r < width CSS
                    // draws a rounded outer edge against a sharp inner corner, which a
                    // stroke can't represent — leave those to the per-edge fill.
                    let is_exact = |r: Vec2| r.x == 0.0 || r.x >= width;
                    let stroke_is_exact = is_exact(radii.top_left)
                        && is_exact(radii.top_right)
                        && is_exact(radii.bottom_right)
                        && is_exact(radii.bottom_left);
                    if stroke_is_exact {
                        let half_width = width / 2.0;
                        // Center-line rect, and corner radii shrunk to match.
                        let centerline_box = bb - Insets::uniform(half_width);
                        let centerline_radius = |r: Vec2| (r.x - half_width).max(0.0);
                        let radii = kurbo::RoundedRectRadii::new(
                            centerline_radius(radii.top_left),
                            centerline_radius(radii.top_right),
                            centerline_radius(radii.bottom_right),
                            centerline_radius(radii.bottom_left),
                        );
                        let rr = kurbo::RoundedRect::from_rect(centerline_box, radii);
                        scene.stroke(&stroke, self.transform, color, None, &rr);
                        return;
                    }
                } else if self.frame.is_elliptical_border() {
                    // Center-line radii, straight from the boxes.
                    let rx = (bb.width() + pb.width()) / 4.0;
                    let ry = (bb.height() + pb.height()) / 4.0;
                    let e = kurbo::Ellipse::new(bb.center(), (rx, ry), 0.0);
                    scene.stroke(&stroke, self.transform, color, None, &e);
                    return;
                }
            }
        }

        // (colour, path) pairs to be filled. Several entries may share a colour;
        // they are grouped before filling so that adjacent same-coloured regions
        // are drawn together, avoiding anti-aliasing seams between them.
        //
        // At most 8 entries: 4 edges, each of which can contribute 2 (the outer
        // and inner halves of a `groove`/`ridge`).
        let mut borders: SmallVec<[(Color, BezPath); 8]> = SmallVec::new();

        for &edge in &[Edge::Top, Edge::Right, Edge::Bottom, Edge::Left] {
            let (color, edge_style) = match edge {
                Edge::Top => (&border.border_top_color, border.border_top_style),
                Edge::Right => (&border.border_right_color, border.border_right_style),
                Edge::Bottom => (&border.border_bottom_color, border.border_bottom_style),
                Edge::Left => (&border.border_left_color, border.border_left_style),
            };
            let color = color.resolve_to_absolute(&current_color).as_srgb_color();

            // BGMail: a zero-width edge (a collapsed table's cell, whose borders are
            // painted in the gutters) covers nothing, and its degenerate path read as
            // a background to the dark-page contrast pass.
            if color.components[3] <= 0.0 || self.edge_width(edge) <= 0.0 {
                continue;
            }

            match edge_style {
                // `none`/`hidden` produce a zero-width border during layout, but
                // guard against drawing them anyway.
                BorderStyle::None | BorderStyle::Hidden => {}

                // Dashed and dotted edges are drawn immediately as their own
                // (clipped) shapes rather than being batched with the solid edges.
                BorderStyle::Dotted => self.draw_dotted_border_edge(scene, edge, color),
                BorderStyle::Dashed => self.draw_dashed_border_edge(scene, edge, color),

                // A double border is two solid lines separated by a gap, splitting
                // the border width into three equal parts (outer line / gap / inner
                // line). Both lines share a color, so both rings are placed into a
                // single path.
                BorderStyle::Double => {
                    // Needs at least 3px (one device pixel per line and per gap) to
                    // render as two lines; thinner borders fall back to a solid
                    // fill, matching browser behaviour.
                    let path = if self.edge_width(edge) < 3.0 * self.scale {
                        self.frame.border_edge_shape(edge)
                    } else {
                        let mut path = self
                            .frame
                            .border_slice(0.0, 1.0 / 3.0)
                            .border_edge_shape(edge);
                        path.extend(
                            &self
                                .frame
                                .border_slice(2.0 / 3.0, 1.0)
                                .border_edge_shape(edge),
                        );
                        path
                    };
                    borders.push((color, path));
                }

                // `inset`/`outset` are solid, but each edge is shaded lighter or
                // darker to give a bevelled (3D) appearance.
                BorderStyle::Inset | BorderStyle::Outset => {
                    let inset = edge_style == BorderStyle::Inset;
                    let shade = beveled_edge_color(color, edge, inset);
                    borders.push((shade, self.frame.border_edge_shape(edge)));
                }

                // `groove`/`ridge` split each edge into an outer and an inner half,
                // each shaded as if it were `inset`/`outset`, producing a carved or
                // raised ridge.
                BorderStyle::Groove | BorderStyle::Ridge => {
                    let ridge = edge_style == BorderStyle::Ridge;
                    let (outer, inner) = grooved_edge_colors(color, edge, ridge);
                    borders.push((
                        outer,
                        self.frame.border_slice(0.0, 0.5).border_edge_shape(edge),
                    ));
                    borders.push((
                        inner,
                        self.frame.border_slice(0.5, 1.0).border_edge_shape(edge),
                    ));
                }

                // Solid fills the whole edge region with the border colour.
                BorderStyle::Solid => {
                    borders.push((color, self.frame.border_edge_shape(edge)));
                }
            }
        }

        if borders.is_empty() {
            return;
        }

        // Group together identical colors by sorting, then fill each group as a
        // single path.
        borders.sort_unstable_by(|a, b| {
            a.0.components
                .partial_cmp(&b.0.components)
                .unwrap_or(std::cmp::Ordering::Equal)
        });

        let mut start = 0;
        while start < borders.len() {
            let color = borders[start].0;
            let mut path = std::mem::take(&mut borders[start].1);
            let mut next = start + 1;
            while next < borders.len() && borders[next].0 == color {
                path.extend(&borders[next].1);
                next += 1;
            }
            scene.fill(Fill::NonZero, self.transform, color, None, &path);
            start = next;
        }
    }

    /// The border width (in device pixels) of a single edge.
    fn edge_width(&self, edge: Edge) -> f64 {
        match edge {
            Edge::Top => self.frame.border_width.y0,
            Edge::Bottom => self.frame.border_width.y1,
            Edge::Left => self.frame.border_width.x0,
            Edge::Right => self.frame.border_width.x1,
        }
    }

    /// Draw a single `dashed` border edge.
    ///
    /// The dashes are produced by stroking the centre line of the border with a
    /// dash pattern (butt caps give them flat, square ends). Everything is clipped
    /// to the edge's region (the same trapezoid used by the solid path) so corners
    /// are mitred, adjacent edges of different colors don't overlap, and any
    /// border-radius is respected.
    fn draw_dashed_border_edge(
        &self,
        scene: &mut crate::display_list::DisplayList,
        edge: Edge,
        color: Color,
    ) {
        let thickness = self.edge_width(edge);
        if thickness <= 0.0 {
            return;
        }

        let (dash_ratio, gap_ratio) = dashed_ratios(thickness, self.scale);

        // Work out the centre line to stroke and the dash/gap lengths along it.
        let (centerline, dash, gap) = if self.frame.has_border_radius() {
            // Rounded corners: stroke the rounded centre line running through the
            // whole perimeter. Every edge uses the same centre line and pattern, so
            // dashes stay continuous and aligned as they wrap around each corner.
            // Dash and gap keep their ratio, sized so a whole number of periods fit
            // exactly around the perimeter (kurbo merges the dash across the seam).
            let mut centerline = self.frame.border_slice(0.0, 0.5).padding_box_path();
            centerline.close_path();
            let perimeter = centerline.perimeter(0.1);
            if perimeter <= 0.0 {
                return;
            }
            let period0 = (dash_ratio + gap_ratio) * thickness;
            let count = (perimeter / period0).round().max(1.0);
            let period = perimeter / count;
            let dash = period * dash_ratio / (dash_ratio + gap_ratio);
            (centerline, dash, period - dash)
        } else {
            // Square corners: stroke a straight line through the middle of the edge,
            // corner to corner. Dash and gap keep their ratio but are scaled so the
            // edge both starts and ends with a dash (covering the corners).
            let bb = self.frame.border_box;
            let half = thickness / 2.0;
            let (start, end, length) = match edge {
                Edge::Top => (
                    Point::new(bb.x0, bb.y0 + half),
                    Point::new(bb.x1, bb.y0 + half),
                    bb.width(),
                ),
                Edge::Bottom => (
                    Point::new(bb.x0, bb.y1 - half),
                    Point::new(bb.x1, bb.y1 - half),
                    bb.width(),
                ),
                Edge::Left => (
                    Point::new(bb.x0 + half, bb.y0),
                    Point::new(bb.x0 + half, bb.y1),
                    bb.height(),
                ),
                Edge::Right => (
                    Point::new(bb.x1 - half, bb.y0),
                    Point::new(bb.x1 - half, bb.y1),
                    bb.height(),
                ),
            };
            if length <= 0.0 {
                return;
            }
            let dash0 = dash_ratio * thickness;
            let gap0 = gap_ratio * thickness;
            // `count` dashes with `count - 1` gaps between them.
            let count = ((length + gap0) / (dash0 + gap0)).round().max(1.0);
            let r = dash_ratio / gap_ratio;
            let gap = length / (count * r + count - 1.0);

            let mut line = BezPath::new();
            line.move_to(start);
            line.line_to(end);
            (line, r * gap, gap)
        };

        let stroke = Stroke::new(thickness)
            .with_caps(Cap::Butt)
            .with_dashes(0.0, [dash, gap]);
        let clip = self.frame.border_edge_shape(edge);
        scene.push_clip_layer(Fill::NonZero, self.transform, &clip);
        scene.stroke(&stroke, self.transform, color, None, &centerline);
        scene.pop_layer();
    }

    /// Draw a single `dotted` border edge.
    ///
    /// Dots are filled circles (diameter == border thickness). Unlike dashes they
    /// can't be produced by stroking, because kurbo doesn't emit zero-length dashes
    /// (so a round-capped dash pattern would render nothing); drawing them
    /// explicitly also lets us anchor a dot in each square corner. Everything is
    /// clipped to the edge's region, as for the other styles.
    fn draw_dotted_border_edge(
        &self,
        scene: &mut crate::display_list::DisplayList,
        edge: Edge,
        color: Color,
    ) {
        let thickness = self.edge_width(edge);
        if thickness <= 0.0 {
            return;
        }
        let radius = thickness / 2.0;

        let mut centers = Vec::new();
        if self.frame.has_border_radius() {
            // Rounded corners: dots spaced evenly around the rounded centre line so
            // the ring wraps seamlessly around the corners.
            let mut centerline = self.frame.border_slice(0.0, 0.5).padding_box_path();
            centerline.close_path();
            let perimeter = centerline.perimeter(0.1);
            if perimeter <= 0.0 {
                return;
            }
            let count = (perimeter / (2.0 * thickness)).round().max(1.0);
            if count > MAX_BORDER_DOTS {
                return self.draw_dashed_border_edge(scene, edge, color);
            }
            let spacing = perimeter / count;
            for center in sample_points_along_path(&centerline, spacing, count as usize) {
                centers.push(center);
            }
        } else {
            // Square corners: a dot is anchored in each corner (both ends of the
            // edge, inset by the radius so it sits snugly in the corner) and the
            // rest are spread evenly between them.
            let bb = self.frame.border_box;
            let length = match edge {
                Edge::Top | Edge::Bottom => bb.width(),
                Edge::Left | Edge::Right => bb.height(),
            };
            if length <= 0.0 {
                return;
            }
            let dot_center = |along: f64| -> Point {
                match edge {
                    Edge::Top => Point::new(bb.x0 + along, bb.y0 + radius),
                    Edge::Bottom => Point::new(bb.x0 + along, bb.y1 - radius),
                    Edge::Left => Point::new(bb.x0 + radius, bb.y0 + along),
                    Edge::Right => Point::new(bb.x1 - radius, bb.y0 + along),
                }
            };

            let span = length - thickness;
            if span <= 0.0 {
                // Edge too short to fit two dots; place a single centred dot.
                let center = dot_center(length / 2.0);
                centers.push(center);
            } else {
                // Aim for a centre-to-centre spacing of about two dot diameters,
                // then adjust it so the first and last dots land in the corners.
                let gaps = (span / (2.0 * thickness)).round().max(1.0);
                if gaps > MAX_BORDER_DOTS {
                    return self.draw_dashed_border_edge(scene, edge, color);
                }
                let gaps = gaps as usize;
                let spacing = span / gaps as f64;
                for i in 0..=gaps {
                    let center = dot_center(radius + i as f64 * spacing);
                    centers.push(center);
                }
            }
        }

        let clip = self.frame.border_edge_shape(edge);
        scene.push_clip_layer(Fill::NonZero, self.transform, &clip);
        scene.push_dots(self.transform, color, radius, &centers);
        scene.pop_layer();
    }

    /// BGMail: collapsed table borders, painted per cell. Layout reserves
    /// the gutters between tracks (and around them) for the borders; each
    /// cell paints its own sides (style, color) into the gutters around its
    /// grid area, and the table its own outer sides. Upstream drew every
    /// gutter with the first cell's top border, so cells bordered only on
    /// some sides (`border-left/right` cards) got no borders at all.
    pub(crate) fn draw_table_borders(&self, scene: &mut crate::display_list::DisplayList) {
        let SpecialElementData::TableRoot(table) = &self.element.special_data else {
            return;
        };
        if table.border_collapse != BorderCollapse::Collapse {
            return;
        }
        let Some(grid_info) = &*table.computed_grid_info.borrow() else {
            return;
        };
        let cols: Vec<(f64, f64)> = grid_info
            .columns
            .positions
            .iter()
            .map(|line| (line.start as f64, line.end as f64))
            .collect();
        let rows: Vec<(f64, f64)> = grid_info
            .rows
            .positions
            .iter()
            .map(|line| (line.start as f64, line.end as f64))
            .collect();
        if cols.is_empty() || rows.is_empty() {
            return;
        }
        let gap = table.style.gap.map(|gap| gap.into_raw().value() as f64);
        let all_cols = gutters(&cols, 0, cols.len(), gap.width);
        let all_rows = gutters(&rows, 0, rows.len(), gap.height);

        let mut fill = |color: Color, x0: f64, y0: f64, x1: f64, y1: f64| {
            if x1 > x0 && y1 > y0 && color != Color::TRANSPARENT {
                let shape = Rect::new(x0, y0, x1, y1).scale_from_origin(self.scale);
                scene.fill(Fill::NonZero, self.transform, color, None, &shape);
            }
        };
        // Paints the visible sides of `border` around the area whose gutters
        // are `(before, after)` horizontally and vertically.
        let mut paint_sides =
            |border: &style::properties::style_structs::Border,
             current_color: &style::color::AbsoluteColor,
             (left, right): ((f64, f64), (f64, f64)),
             (top, bottom): ((f64, f64), (f64, f64))| {
                let visible =
                    |style: BorderStyle, width: f32| !style.none_or_hidden() && width > 0.0;
                let color = |c: &style::values::computed::Color| {
                    c.resolve_to_absolute(current_color).as_srgb_color()
                };
                if visible(
                    border.border_top_style,
                    border.border_top_width.0.to_f32_px(),
                ) {
                    fill(
                        color(&border.border_top_color),
                        left.0,
                        top.0,
                        right.1,
                        top.1,
                    );
                }
                if visible(
                    border.border_bottom_style,
                    border.border_bottom_width.0.to_f32_px(),
                ) {
                    fill(
                        color(&border.border_bottom_color),
                        left.0,
                        bottom.0,
                        right.1,
                        bottom.1,
                    );
                }
                if visible(
                    border.border_left_style,
                    border.border_left_width.0.to_f32_px(),
                ) {
                    fill(
                        color(&border.border_left_color),
                        left.0,
                        top.0,
                        left.1,
                        bottom.1,
                    );
                }
                if visible(
                    border.border_right_style,
                    border.border_right_width.0.to_f32_px(),
                ) {
                    fill(
                        color(&border.border_right_color),
                        right.0,
                        top.0,
                        right.1,
                        bottom.1,
                    );
                }
            };

        // The table's own border goes around the whole grid.
        paint_sides(
            self.style.get_border(),
            &self.style.clone_color(),
            all_cols,
            all_rows,
        );
        for cell in &table.cells {
            let Some(styles) = self
                .context
                .dom
                .get_node(cell.node_id)
                .and_then(|node| node.primary_styles())
            else {
                continue;
            };
            let (colspan, rowspan) = cell.span;
            paint_sides(
                styles.get_border(),
                &styles.clone_color(),
                gutters(&cols, cell.column as usize, colspan as usize, gap.width),
                gutters(&rows, cell.row as usize, rowspan as usize, gap.height),
            );
        }
    }

    /// ❌ dotted - Defines a dotted border
    /// ❌ dashed - Defines a dashed border
    /// ✅ solid - Defines a solid border
    /// ❌ double - Defines a double border
    /// ❌ groove - Defines a 3D grooved border. The effect depends on the border-color value
    /// ❌ ridge - Defines a 3D ridged border. The effect depends on the border-color value
    /// ❌ inset - Defines a 3D inset border. The effect depends on the border-color value
    /// ❌ outset - Defines a 3D outset border. The effect depends on the border-color value
    /// ✅ none - Defines no border
    /// ✅ hidden - Defines a hidden border
    pub(crate) fn draw_outline(&self, scene: &mut crate::display_list::DisplayList) {
        if scene.exhausted() {
            return;
        }
        let outline = self.style.get_outline();

        let current_color = self.style.clone_color();
        let color = outline
            .outline_color
            .resolve_to_absolute(&current_color)
            .as_srgb_color();

        let style = match outline.outline_style {
            OutlineStyle::Auto => return,
            OutlineStyle::BorderStyle(style) => style,
        };

        let path = match style {
            BorderStyle::None | BorderStyle::Hidden => return,
            BorderStyle::Solid => self.frame.outline(),

            // TODO: Implement other border styles
            BorderStyle::Inset
            | BorderStyle::Groove
            | BorderStyle::Outset
            | BorderStyle::Ridge
            | BorderStyle::Dotted
            | BorderStyle::Dashed
            | BorderStyle::Double => self.frame.outline(),
        };

        scene.fill(Fill::NonZero, self.transform, color, None, &path);
    }
}

/// BGMail: the gutters (before, after) around tracks `first..first + count`
/// of a collapsed-border table: the space up to the neighbouring tracks, or
/// a `width`-wide outer edge at the table's sides. Direction-agnostic (RTL
/// tracks run right to left).
fn gutters(
    tracks: &[(f64, f64)],
    first: usize,
    count: usize,
    width: f64,
) -> ((f64, f64), (f64, f64)) {
    let last = (first + count.max(1)).min(tracks.len());
    let first = first.min(last.saturating_sub(1));
    let span = &tracks[first..last];
    let lo = span
        .iter()
        .map(|t| t.0.min(t.1))
        .fold(f64::INFINITY, f64::min);
    let hi = span
        .iter()
        .map(|t| t.0.max(t.1))
        .fold(f64::NEG_INFINITY, f64::max);
    let before = tracks
        .iter()
        .map(|t| t.0.max(t.1))
        .filter(|end| *end <= lo + 0.01)
        .fold(None, |best: Option<f64>, end| {
            Some(best.map_or(end, |b| b.max(end)))
        })
        .unwrap_or(lo - width);
    let after = tracks
        .iter()
        .map(|t| t.0.min(t.1))
        .filter(|start| *start >= hi - 0.01)
        .fold(None, |best: Option<f64>, start| {
            Some(best.map_or(start, |b| b.min(start)))
        })
        .unwrap_or(hi + width);
    ((before, lo), (hi, after))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn rgb(color: Color) -> [u8; 3] {
        let [r, g, b, _] = color.to_rgba8().to_u8_array();
        [r, g, b]
    }

    #[test]
    fn inset_edges_match_chromium() {
        // Measured in Chromium: (top/left, bottom/right) of `1px inset`.
        let cases = [
            ([128, 128, 128], [44, 44, 44], [212, 212, 212]),
            ([200, 200, 200], [116, 116, 116], [255, 255, 255]),
            ([0, 0, 255], [0, 0, 171], [0, 0, 255]),
            ([160, 0, 0], [76, 0, 0], [245, 0, 0]),
            ([0, 0, 0], [84, 84, 84], [168, 168, 168]),
        ];
        // Chromium converts to 8 bits by ×256 truncation: allow 1 unit.
        let near = |a: [u8; 3], b: [u8; 3]| a.iter().zip(b).all(|(x, y)| x.abs_diff(y) <= 1);
        for (base, dark, light) in cases {
            let color = Color::from_rgb8(base[0], base[1], base[2]);
            let edge = |edge, inset| rgb(beveled_edge_color(color, edge, inset));
            assert!(near(edge(Edge::Top, true), dark), "{base:?}");
            assert!(near(edge(Edge::Bottom, true), light), "{base:?}");
            // Outset is the reverse.
            assert!(near(edge(Edge::Left, false), light), "{base:?}");
        }
    }

    #[test]
    fn collapsed_cells_paint_no_zero_width_edges() {
        use crate::display_list::Command;
        let mut document = crate::HtmlDocument::parse(
            "<!DOCTYPE html><table style=\"border-collapse:collapse\"><tr>\
             <td style=\"border:1px solid #5b5b5b\">Cell</td></tr></table>",
            Default::default(),
        );
        document.prepare(600.0);
        let border = Color::from_rgb8(0x5b, 0x5b, 0x5b);
        let edges: Vec<_> = document
            .display_list()
            .commands
            .iter()
            .filter_map(|command| match command {
                Command::Fill {
                    geometry,
                    brush: crate::display_list::Brush::Solid(color),
                } if *color == border => Some(geometry.bounds()),
                _ => None,
            })
            .collect();
        // The four gutter edges, nothing for the cell's own zero-width sides.
        assert_eq!(edges.len(), 4, "{edges:?}");
        for bounds in edges {
            assert!(bounds.width() > 0.0 && bounds.height() > 0.0, "{bounds:?}");
        }
    }

    #[test]
    fn collapsed_gutters_surround_spans() {
        let tracks = [(1.0, 10.0), (11.0, 20.0), (21.0, 30.0)];
        assert_eq!(gutters(&tracks, 0, 1, 1.0), ((0.0, 1.0), (10.0, 11.0)));
        assert_eq!(gutters(&tracks, 1, 2, 1.0), ((10.0, 11.0), (30.0, 31.0)));
        // Right-to-left tracks.
        let rtl = [(21.0, 30.0), (11.0, 20.0), (1.0, 10.0)];
        assert_eq!(gutters(&rtl, 0, 1, 1.0), ((20.0, 21.0), (30.0, 31.0)));
    }
}
