//! A compact, draggable scrollbar (vertical or horizontal).
//!
//! This mirrors the core idea of Zed's `Scrollbar` (a custom [`Element`] that
//! reads a [`ScrollHandle`] and paints a thumb), trimmed to what the mock needs:
//! a single axis, revealed while hovering/scrolling, with thumb dragging and
//! track clicking.
//!
//! Usage: place it as a child of a `relative` container that also holds the
//! scrollable content tracking the same [`ScrollHandle`]. The element overlays
//! the container and draws the thumb on the right edge (vertical) or the bottom
//! edge (horizontal). A horizontal and a vertical bar can share one handle.

use std::panic::Location;
use std::time::{Duration, Instant};

use gpui::{
    point, px, quad, relative, size, App, Axis, BorderStyle, Bounds, Corners, CursorStyle,
    DispatchPhase, Edges, Element, ElementId, Entity, GlobalElementId, Hitbox, HitboxBehavior,
    Hsla, InspectorElementId, IntoElement, LayoutId, MouseButton, MouseDownEvent, MouseMoveEvent,
    MouseUpEvent, Pixels, Point, Position, ScrollHandle, Style, Window,
};
use theme::ActiveTheme;

/// Visual width of the thumb (and the track strip it lives in).
const WIDTH: Pixels = px(6.0);
/// Right-edge padding between the thumb and the container border.
const PADDING: Pixels = px(3.0);
/// Width of the hover-sensitive strip that reveals the scrollbar.
const HOVER_WIDTH: Pixels = px(14.0);
/// Minimum thumb height so it stays grabbable on long lists.
const MIN_THUMB: f32 = 24.0;

/// How long the scrollbar stays visible after scrolling stops.
pub const AUTO_HIDE: Duration = Duration::from_millis(250);

/// Persistent scrollbar state, kept across frames in an [`Entity`].
#[derive(Default)]
pub struct ScrollbarState {
    /// While dragging, the pointer's vertical offset within the thumb.
    drag_grab: Option<f32>,
    /// When scrolling last happened (used for the auto-hide timeout).
    last_scroll: Option<Instant>,
    /// Whether the pointer is currently over the (wider) scrollbar strip.
    hovered: bool,
}

impl ScrollbarState {
    /// Creates a fresh state (not dragging).
    pub fn new() -> Self {
        Self::default()
    }

    /// Records that scrolling just happened, keeping the bar briefly visible.
    pub fn note_scroll(&mut self) {
        self.last_scroll = Some(Instant::now());
    }

    /// Whether scrolling happened within the last [`AUTO_HIDE`] window.
    fn recently_scrolled(&self) -> bool {
        self.last_scroll.is_some_and(|t| t.elapsed() < AUTO_HIDE)
    }
}

/// A scrollbar overlay (vertical or horizontal) bound to a [`ScrollHandle`].
pub struct Scrollbar {
    state: Entity<ScrollbarState>,
    handle: ScrollHandle,
    axis: Axis,
    always_visible: bool,
    thumb_colors: Option<(Hsla, Hsla)>,
}

impl Scrollbar {
    /// Creates a vertical scrollbar for the given scroll handle and state.
    pub fn vertical(state: Entity<ScrollbarState>, handle: ScrollHandle) -> Self {
        Self {
            state,
            handle,
            axis: Axis::Vertical,
            always_visible: false,
            thumb_colors: None,
        }
    }

    /// Creates a horizontal scrollbar for the given scroll handle and state.
    pub fn horizontal(state: Entity<ScrollbarState>, handle: ScrollHandle) -> Self {
        Self {
            state,
            handle,
            axis: Axis::Horizontal,
            always_visible: false,
            thumb_colors: None,
        }
    }

    /// The always-visible vertical scrollbar of a page that tracks `handle`, its state
    /// kept by the window under `id`. Call it while rendering.
    pub fn page(
        id: impl Into<ElementId>,
        handle: &ScrollHandle,
        window: &mut Window,
        cx: &mut App,
    ) -> Self {
        let state = window.use_keyed_state(id, cx, |_, _| ScrollbarState::new());
        Self::vertical(state, handle.clone()).always_visible()
    }

    /// The always-visible horizontal scrollbar of a page that tracks `handle` (sharing it
    /// with [`Self::page`]), its state kept by the window under `id`.
    pub fn page_horizontal(
        id: impl Into<ElementId>,
        handle: &ScrollHandle,
        window: &mut Window,
        cx: &mut App,
    ) -> Self {
        let state = window.use_keyed_state(id, cx, |_, _| ScrollbarState::new());
        Self::horizontal(state, handle.clone()).always_visible()
    }

    /// Keeps the thumb on screen whenever the content overflows, instead of
    /// revealing it on hover or scroll.
    pub fn always_visible(mut self) -> Self {
        self.always_visible = true;
        self
    }

    /// Thumb colors (resting, dragged) for content that doesn't follow the
    /// theme, e.g. a white message page in the dark theme.
    pub fn thumb_colors(mut self, resting: Hsla, dragged: Hsla) -> Self {
        self.thumb_colors = Some((resting, dragged));
        self
    }
}

/// Reads the position component along the scrollbar's axis.
fn main_axis(horizontal: bool, p: Point<Pixels>) -> f32 {
    if horizontal {
        f32::from(p.x)
    } else {
        f32::from(p.y)
    }
}

/// Reads the origin component of `bounds` along the scrollbar's axis.
fn origin_main(horizontal: bool, bounds: &Bounds<Pixels>) -> f32 {
    if horizontal {
        f32::from(bounds.origin.x)
    } else {
        f32::from(bounds.origin.y)
    }
}

/// Reads the size component of `bounds` along the scrollbar's axis.
fn size_main(horizontal: bool, bounds: &Bounds<Pixels>) -> f32 {
    if horizontal {
        f32::from(bounds.size.width)
    } else {
        f32::from(bounds.size.height)
    }
}

/// Where a vertical strip `width` wide that starts `inset` before the right of `bounds`
/// goes: on the left, as far from it, where the window is laid out from right to left.
fn side_x(bounds: &Bounds<Pixels>, inset: Pixels, width: Pixels, right_to_left: bool) -> Pixels {
    if right_to_left {
        bounds.left() + inset - width
    } else {
        bounds.right() - inset
    }
}

/// Applies a scroll offset along the scrollbar's axis, preserving the other.
fn apply_offset(handle: &ScrollHandle, horizontal: bool, offset: f32) {
    let current = handle.offset();
    if horizontal {
        handle.set_offset(point(px(offset), current.y));
    } else {
        handle.set_offset(point(current.x, px(offset)));
    }
}

/// Computes the thumb's `(top, height)` within a track of `track` pixels.
///
/// Returns [`None`] when the content fits (nothing to scroll). `viewport` is
/// the visible height, `max_offset` the maximum scroll distance and `scroll`
/// the current scrolled distance (`0..=max_offset`).
fn thumb_geometry(track: f32, viewport: f32, max_offset: f32, scroll: f32) -> Option<(f32, f32)> {
    if max_offset <= 0.0 || viewport <= 0.0 || track <= 0.0 {
        return None;
    }
    let content = viewport + max_offset;
    let thumb = (track * (viewport / content)).max(MIN_THUMB);
    if thumb >= track {
        return None;
    }
    let scrolled = scroll.clamp(0.0, max_offset);
    let top = (scrolled / max_offset) * (track - thumb);
    Some((top, thumb))
}

/// Maps a thumb top position back into a (negative) scroll offset.
fn offset_for_thumb_top(thumb_top: f32, track: f32, thumb: f32, max_offset: f32) -> f32 {
    let denom = track - thumb;
    let frac = if denom > 0.0 {
        (thumb_top / denom).clamp(0.0, 1.0)
    } else {
        0.0
    };
    -(frac * max_offset)
}

/// Layout computed during prepaint and consumed at paint time.
pub struct ScrollbarLayout {
    track: Bounds<Pixels>,
    thumb: Bounds<Pixels>,
    /// Hover-sensitive strip; the scrollbar is only shown while it's hovered.
    hover_hitbox: Hitbox,
    max_offset: f32,
}

impl IntoElement for Scrollbar {
    type Element = Self;

    fn into_element(self) -> Self::Element {
        self
    }
}

impl Element for Scrollbar {
    type RequestLayoutState = ();
    type PrepaintState = Option<ScrollbarLayout>;

    fn id(&self) -> Option<ElementId> {
        None
    }

    fn source_location(&self) -> Option<&'static Location<'static>> {
        None
    }

    fn request_layout(
        &mut self,
        _id: Option<&GlobalElementId>,
        _inspector_id: Option<&InspectorElementId>,
        window: &mut Window,
        cx: &mut App,
    ) -> (LayoutId, Self::RequestLayoutState) {
        let style = Style {
            position: Position::Absolute,
            inset: Edges::default(),
            size: size(relative(1.0), relative(1.0)).map(Into::into),
            ..Default::default()
        };
        (window.request_layout(style, None, cx), ())
    }

    fn prepaint(
        &mut self,
        _id: Option<&GlobalElementId>,
        _inspector_id: Option<&InspectorElementId>,
        bounds: Bounds<Pixels>,
        _request_layout: &mut Self::RequestLayoutState,
        window: &mut Window,
        _cx: &mut App,
    ) -> Self::PrepaintState {
        let horizontal = self.axis == Axis::Horizontal;
        let handle_bounds = self.handle.bounds();
        let handle_max = self.handle.max_offset();
        let offset = self.handle.offset();

        let (viewport, max_offset, scroll, track_len) = if horizontal {
            (
                f32::from(handle_bounds.size.width),
                f32::from(handle_max.width),
                -f32::from(offset.x),
                f32::from(bounds.size.width),
            )
        } else {
            (
                f32::from(handle_bounds.size.height),
                f32::from(handle_max.height),
                -f32::from(offset.y),
                f32::from(bounds.size.height),
            )
        };

        let (thumb_pos, thumb_len) = thumb_geometry(track_len, viewport, max_offset, scroll)?;

        let (track, thumb, hover_region) = if horizontal {
            let track_y = bounds.origin.y + bounds.size.height - WIDTH - PADDING;
            (
                Bounds::new(
                    point(bounds.origin.x, track_y),
                    size(bounds.size.width, WIDTH),
                ),
                Bounds::new(
                    point(bounds.origin.x + px(thumb_pos), track_y),
                    size(px(thumb_len), WIDTH),
                ),
                Bounds::new(
                    point(
                        bounds.origin.x,
                        bounds.origin.y + bounds.size.height - HOVER_WIDTH,
                    ),
                    size(bounds.size.width, HOVER_WIDTH),
                ),
            )
        } else {
            let right_to_left = window.right_to_left();
            let track_x = side_x(&bounds, WIDTH + PADDING, WIDTH, right_to_left);
            (
                Bounds::new(
                    point(track_x, bounds.origin.y),
                    size(WIDTH, bounds.size.height),
                ),
                Bounds::new(
                    point(track_x, bounds.origin.y + px(thumb_pos)),
                    size(WIDTH, px(thumb_len)),
                ),
                Bounds::new(
                    point(
                        side_x(&bounds, HOVER_WIDTH, HOVER_WIDTH, right_to_left),
                        bounds.origin.y,
                    ),
                    size(HOVER_WIDTH, bounds.size.height),
                ),
            )
        };

        let hover_hitbox = window.insert_hitbox(hover_region, HitboxBehavior::Normal);

        Some(ScrollbarLayout {
            track,
            thumb,
            hover_hitbox,
            max_offset,
        })
    }

    fn paint(
        &mut self,
        _id: Option<&GlobalElementId>,
        _inspector_id: Option<&InspectorElementId>,
        _bounds: Bounds<Pixels>,
        _request_layout: &mut Self::RequestLayoutState,
        prepaint: &mut Self::PrepaintState,
        window: &mut Window,
        cx: &mut App,
    ) {
        let Some(layout) = prepaint.take() else {
            return;
        };

        // Keep the default arrow cursor over the scrollbar strip (instead of the
        // pointer the underlying clickable rows would otherwise show).
        window.set_cursor_style(CursorStyle::Arrow, &layout.hover_hitbox);

        let (dragging, recently_scrolled, hovered) = {
            let state = self.state.read(cx);
            (
                state.drag_grab.is_some(),
                state.recently_scrolled(),
                state.hovered,
            )
        };
        // Reveal the scrollbar while the strip is hovered, while a drag is in
        // progress, or briefly after scrolling (even via the mouse wheel). The
        // hovered flag is updated from the mouse-move handler so visibility is
        // never stale (a plain hover move otherwise wouldn't repaint the view).
        if self.always_visible || hovered || dragging || recently_scrolled {
            let colors = cx.theme().colors();
            let (resting, dragged) = self
                .thumb_colors
                .unwrap_or((colors.scrollbar_thumb, colors.scrollbar_thumb_hover));
            let thumb_color = if dragging { dragged } else { resting };

            window.paint_quad(quad(
                layout.thumb,
                Corners::all(WIDTH / 2.0),
                thumb_color,
                Edges::default(),
                gpui::transparent_black(),
                BorderStyle::default(),
            ));
        }

        let track = layout.track;
        let thumb = layout.thumb;
        let max_offset = layout.max_offset;
        let hover_bounds = layout.hover_hitbox.bounds;
        let horizontal = self.axis == Axis::Horizontal;

        // Start dragging from the thumb, or jump-then-drag from the track.
        window.on_mouse_event({
            let state = self.state.clone();
            let handle = self.handle.clone();
            let hover_hitbox = layout.hover_hitbox.clone();
            move |event: &MouseDownEvent, phase, window, cx| {
                if phase != DispatchPhase::Bubble || event.button != MouseButton::Left {
                    return;
                }
                // A menu over the track gets the click, not the list under it.
                if !hover_hitbox.is_hovered(window) {
                    return;
                }
                if thumb.contains(&event.position) {
                    let grab =
                        main_axis(horizontal, event.position) - origin_main(horizontal, &thumb);
                    state.update(cx, |state, _| state.drag_grab = Some(grab));
                    window.refresh();
                    cx.stop_propagation();
                } else if track.contains(&event.position) {
                    let thumb_len = size_main(horizontal, &thumb);
                    let grab = thumb_len / 2.0;
                    let thumb_top = main_axis(horizontal, event.position)
                        - origin_main(horizontal, &track)
                        - grab;
                    let offset = offset_for_thumb_top(
                        thumb_top,
                        size_main(horizontal, &track),
                        thumb_len,
                        max_offset,
                    );
                    apply_offset(&handle, horizontal, offset);
                    state.update(cx, |state, _| state.drag_grab = Some(grab));
                    window.refresh();
                    cx.stop_propagation();
                }
            }
        });

        // Track hover (to reveal/hide the bar) and update the offset while
        // dragging. Hover is computed geometrically so it stays correct between
        // frames; crossing the strip boundary forces a repaint.
        window.on_mouse_event({
            let state = self.state.clone();
            let handle = self.handle.clone();
            move |event: &MouseMoveEvent, phase, window, cx| {
                if phase != DispatchPhase::Bubble {
                    return;
                }

                let inside = hover_bounds.contains(&event.position);
                let (drag_grab, hover_changed) = state.update(cx, |state, _| {
                    let hover_changed = state.hovered != inside;
                    state.hovered = inside;
                    (state.drag_grab, hover_changed)
                });

                if let Some(grab) = drag_grab {
                    if event.dragging() {
                        let thumb_top = main_axis(horizontal, event.position)
                            - origin_main(horizontal, &track)
                            - grab;
                        let offset = offset_for_thumb_top(
                            thumb_top,
                            size_main(horizontal, &track),
                            size_main(horizontal, &thumb),
                            max_offset,
                        );
                        apply_offset(&handle, horizontal, offset);
                        window.refresh();
                        cx.stop_propagation();
                        return;
                    }
                }

                if hover_changed {
                    window.refresh();
                }
            }
        });

        // Release the drag.
        window.on_mouse_event({
            let state = self.state.clone();
            move |_event: &MouseUpEvent, phase, window, cx| {
                if phase != DispatchPhase::Bubble {
                    return;
                }
                if state.read(cx).drag_grab.is_some() {
                    state.update(cx, |state, _| state.drag_grab = None);
                    window.refresh();
                }
            }
        });
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use gpui::{div, prelude::*, Context, Modifiers, Render, TestAppContext};

    struct Page(ScrollHandle);

    impl Render for Page {
        fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
            div()
                .relative()
                .size_full()
                .child(
                    div()
                        .id("page")
                        .size_full()
                        .overflow_y_scroll()
                        .track_scroll(&self.0)
                        .child(div().h(px(1000.0))),
                )
                .child(Scrollbar::page("bar", &self.0, window, cx))
        }
    }

    #[gpui::test]
    fn a_page_scrolls_by_its_bar(cx: &mut TestAppContext) {
        cx.update(|cx| theme::init(theme::Appearance::Dark, cx));
        let handle = ScrollHandle::new();
        let (_, cx) = cx.add_window_view(|_, _| Page(handle.clone()));
        cx.simulate_resize(size(px(300.0), px(200.0)));
        cx.run_until_parked();
        let track = |y: f32| point(px(300.0) - PADDING - WIDTH / 2.0, px(y));
        cx.simulate_click(track(199.0), Modifiers::default());
        assert_eq!(handle.offset().y, px(-800.0));
        // The state outlives the frame: a drag goes on.
        cx.simulate_mouse_down(track(190.0), MouseButton::Left, Modifiers::default());
        cx.simulate_mouse_move(track(0.0), MouseButton::Left, Modifiers::default());
        assert_eq!(handle.offset().y, px(0.0));
        cx.simulate_mouse_up(track(0.0), MouseButton::Left, Modifiers::default());
    }

    struct WidePage(ScrollHandle);

    impl Render for WidePage {
        fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
            div()
                .relative()
                .size_full()
                .child(
                    div()
                        .id("page")
                        .size_full()
                        .overflow_x_scroll()
                        .track_scroll(&self.0)
                        .child(div().w(px(1000.0)).h(px(10.0))),
                )
                .child(Scrollbar::page_horizontal("bar-x", &self.0, window, cx))
        }
    }

    #[gpui::test]
    fn a_wide_page_scrolls_by_its_bottom_bar(cx: &mut TestAppContext) {
        cx.update(|cx| theme::init(theme::Appearance::Dark, cx));
        let handle = ScrollHandle::new();
        let (_, cx) = cx.add_window_view(|_, _| WidePage(handle.clone()));
        cx.simulate_resize(size(px(200.0), px(300.0)));
        cx.run_until_parked();
        let track = |x: f32| point(px(x), px(300.0) - PADDING - WIDTH / 2.0);
        cx.simulate_click(track(199.0), Modifiers::default());
        assert_eq!(handle.offset().x, px(-800.0));
        cx.simulate_mouse_down(track(190.0), MouseButton::Left, Modifiers::default());
        cx.simulate_mouse_move(track(0.0), MouseButton::Left, Modifiers::default());
        assert_eq!(handle.offset().x, px(0.0));
        cx.simulate_mouse_up(track(0.0), MouseButton::Left, Modifiers::default());
    }

    #[test]
    fn no_thumb_when_content_fits() {
        assert_eq!(thumb_geometry(300.0, 300.0, 0.0, 0.0), None);
        assert_eq!(thumb_geometry(0.0, 0.0, 0.0, 0.0), None);
    }

    #[test]
    fn thumb_shrinks_with_more_content() {
        // Viewport 200 of 400 total => thumb is half the track (100 of 200).
        let (top, height) = thumb_geometry(200.0, 200.0, 200.0, 0.0).unwrap();
        assert!((height - 100.0).abs() < 0.01);
        assert!((top - 0.0).abs() < 0.01);
    }

    #[test]
    fn thumb_respects_minimum_height() {
        // Tiny viewport relative to content would give a sub-minimum thumb.
        let (_, height) = thumb_geometry(300.0, 30.0, 3000.0, 0.0).unwrap();
        assert!(height >= MIN_THUMB);
    }

    #[test]
    fn thumb_moves_to_bottom_at_max_scroll() {
        let track = 200.0;
        let (top, height) = thumb_geometry(track, 200.0, 200.0, 200.0).unwrap();
        assert!((top - (track - height)).abs() < 0.01);
    }

    #[test]
    fn scroll_marks_recently_scrolled() {
        let mut state = ScrollbarState::new();
        assert!(!state.recently_scrolled());
        state.note_scroll();
        assert!(state.recently_scrolled());
    }

    #[test]
    fn offset_round_trips_through_thumb_top() {
        // Dragging the thumb to the bottom yields -max_offset.
        let track = 200.0;
        let thumb = 100.0;
        let max = 200.0;
        assert!((offset_for_thumb_top(track - thumb, track, thumb, max) - (-max)).abs() < 0.01);
        // Top of the track maps to zero offset.
        assert_eq!(offset_for_thumb_top(0.0, track, thumb, max), 0.0);
    }

    #[test]
    fn the_bar_is_on_the_side_the_text_ends_at() {
        let bounds = Bounds::new(point(px(10.0), px(0.0)), size(px(100.0), px(50.0)));
        assert_eq!(side_x(&bounds, px(8.0), px(6.0), false), px(102.0));
        assert_eq!(side_x(&bounds, px(8.0), px(6.0), true), px(12.0));
    }
}
