use std::cell::Cell;
use std::rc::Rc;

use gpui::{
    anchored, canvas, deferred, px, AnyElement, Bounds, ClickEvent, Corner, Deferred, Entity,
    KeystrokeEvent, Point, ScrollHandle, Size, Subscription,
};

use crate::prelude::*;
use crate::{Icon, IconName, IconSize, Label, LabelSize, Scrollbar, ScrollbarState};

type EntryHandler = Rc<dyn Fn(&ClickEvent, &mut Window, &mut App) + 'static>;
type CloseHandler = Rc<dyn Fn(&mut Window, &mut App) + 'static>;
type HoverHandler = Box<dyn Fn(bool, &mut Window, &mut App) + 'static>;

/// Height of a menu entry, so a menu can be told how many fit.
pub const MENU_ENTRY_HEIGHT: Pixels = px(29.0);
/// Room the scrollbar of a scrolling section takes from its entries.
const SCROLLBAR_ROOM: Pixels = px(10.0);

/// See [`ContextMenu::scroll_first_section`].
struct ScrollSection {
    visible: usize,
    handle: ScrollHandle,
    scrollbar: Entity<ScrollbarState>,
}

/// Room a submenu is expected to need beside its menu, to pick the side it opens on.
const SUBMENU_ROOM: Pixels = px(240.0);
/// From an entry to the outer edge of its menu: the menu's padding and border.
const MENU_INSET: Pixels = px(5.0);
/// Space kept between a menu and the edge of the window.
const WINDOW_MARGIN: Pixels = px(8.0);
/// Space between a button and the menu it opens.
const BUTTON_GAP: Pixels = px(4.0);

/// What makes an entry lead to a submenu. The host draws the submenu and decides when
/// it shows, as it does with the menu itself (see [`submenu_anchor`]).
pub struct SubmenuTrigger {
    open: bool,
    bounds: Rc<Cell<Option<Bounds<Pixels>>>>,
    on_hover: HoverHandler,
}

/// What the keyboard can do with a row of the menu.
#[derive(Clone)]
struct KeyRow {
    run: EntryHandler,
    leads_to_submenu: bool,
}

/// The keyboard side of a menu on screen. The keys are taken before whatever holds the
/// focus sees them, so a menu works the same over a text field, a list or a page, and no
/// host has to hand it the focus. It lives as long as the menu is drawn.
struct MenuKeys {
    /// The row the keys are on, or the mouse was last on.
    selected: Option<usize>,
    /// One per item; `None` for a separator.
    rows: Vec<Option<KeyRow>>,
    /// Its submenu shows, and has the keys.
    submenu_open: bool,
    nested: bool,
    on_close: Option<CloseHandler>,
    scroll: Option<(ScrollHandle, usize)>,
    _keys: Subscription,
}

impl MenuKeys {
    fn new(window: &mut Window, cx: &mut Context<Self>) -> Self {
        let this = cx.weak_entity();
        let menu_window = window.window_handle();
        let keys = cx.intercept_keystrokes(move |event, window, cx| {
            if window.window_handle() == menu_window {
                if let Some(this) = this.upgrade() {
                    Self::on_key(&this, event, window, cx);
                }
            }
        });
        Self {
            selected: None,
            rows: Vec::new(),
            submenu_open: false,
            nested: false,
            on_close: None,
            scroll: None,
            _keys: keys,
        }
    }

    /// The row the selection goes to from where it is, going round the ends and over the
    /// separators.
    fn step(&self, forward: bool) -> Option<usize> {
        let count = self.rows.len();
        let from = match (self.selected, forward) {
            (Some(ix), _) => ix,
            (None, true) => count.checked_sub(1)?,
            (None, false) => 0,
        };
        (1..=count)
            .map(|by| if forward { from + by } else { from + count - by } % count)
            .find(|ix| self.rows[*ix].is_some())
    }

    fn select(&mut self, row: Option<usize>, cx: &mut Context<Self>) {
        if let (Some((handle, section)), Some(ix)) = (&self.scroll, row) {
            if ix < *section {
                handle.scroll_to_item(ix);
            }
        }
        self.selected = row;
        cx.notify();
    }

    /// The mouse entered or left a row.
    fn hover(&mut self, row: usize, hovered: bool, cx: &mut Context<Self>) {
        if hovered {
            self.selected = Some(row);
        } else if self.selected == Some(row) {
            self.selected = None;
        }
        cx.notify();
    }

    fn on_key(this: &Entity<Self>, event: &KeystrokeEvent, window: &mut Window, cx: &mut App) {
        let state = this.read(cx);
        if state.submenu_open || event.keystroke.modifiers.modified() {
            return;
        }
        let selected = state
            .selected
            .and_then(|ix| state.rows.get(ix).cloned().flatten());
        let close = state.on_close.clone();
        let nested = state.nested;
        // The submenus open the way the text goes.
        let key = match (event.keystroke.key.as_str(), cx.right_to_left()) {
            ("right", true) => "left",
            ("left", true) => "right",
            (key, _) => key,
        };
        match key {
            key @ ("down" | "up") => this.update(cx, |this, cx| {
                let row = this.step(key == "down");
                this.select(row, cx);
            }),
            key @ ("home" | "end") => this.update(cx, |this, cx| {
                this.selected = None;
                let row = this.step(key == "home");
                this.select(row, cx);
            }),
            // Without a row, Enter still isn't for what is behind the menu.
            "enter" => {
                if let Some(row) = selected {
                    (row.run)(&ClickEvent::default(), window, cx);
                }
            }
            "right" => {
                if let Some(row) = selected.filter(|row| row.leads_to_submenu) {
                    (row.run)(&ClickEvent::default(), window, cx);
                }
            }
            "left" => {
                if let Some(close) = close.filter(|_| nested) {
                    close(window, cx);
                }
            }
            "escape" => match close {
                Some(close) if !nested => close(window, cx),
                _ => return,
            },
            _ => return,
        }
        cx.stop_propagation();
    }
}

/// One row of a [`ContextMenu`].
pub enum ContextMenuItem {
    Entry {
        label: SharedString,
        /// Icon shown before the label.
        icon: Option<IconName>,
        /// The icon carries the accent dot.
        icon_dot: bool,
        /// Set when the entry leads to a submenu.
        submenu: Option<SubmenuTrigger>,
        /// Keyboard shortcut shown at the end of the row (e.g. "Ctrl+C").
        key_hint: Option<SharedString>,
        /// Font the label shows in, to preview it.
        font_family: Option<SharedString>,
        handler: EntryHandler,
    },
    Separator,
}

/// A floating menu of actions (named after Zed's `ContextMenu`). The host
/// positions it (e.g. `anchored()` at the click inside `deferred()`) and
/// closes it from the entry handlers or on an outside click.
#[derive(IntoElement, Default)]
pub struct ContextMenu {
    items: Vec<ContextMenuItem>,
    on_hover: Option<HoverHandler>,
    scroll: Option<ScrollSection>,
    on_close: Option<CloseHandler>,
    nested: bool,
}

impl ContextMenu {
    pub fn new() -> Self {
        Self::default()
    }

    /// Adds an entry running `handler` when clicked.
    pub fn entry(
        mut self,
        label: impl Into<SharedString>,
        handler: impl Fn(&ClickEvent, &mut Window, &mut App) + 'static,
    ) -> Self {
        self.items.push(ContextMenuItem::Entry {
            label: label.into(),
            icon: None,
            icon_dot: false,
            submenu: None,
            key_hint: None,
            font_family: None,
            handler: Rc::new(handler),
        });
        self
    }

    /// Adds an entry with a keyboard shortcut hint at its end.
    pub fn entry_with_key_hint(
        mut self,
        label: impl Into<SharedString>,
        key_hint: impl Into<SharedString>,
        handler: impl Fn(&ClickEvent, &mut Window, &mut App) + 'static,
    ) -> Self {
        self.items.push(ContextMenuItem::Entry {
            label: label.into(),
            icon: None,
            icon_dot: false,
            submenu: None,
            key_hint: Some(key_hint.into()),
            font_family: None,
            handler: Rc::new(handler),
        });
        self
    }

    /// Shows `name` before the last entry's label.
    pub fn icon(mut self, name: IconName) -> Self {
        if let Some(ContextMenuItem::Entry { icon, .. }) = self.items.last_mut() {
            *icon = Some(name);
        }
        self
    }

    /// Puts the accent dot on the last entry's icon when `dot`.
    pub fn icon_dot(mut self, dot: bool) -> Self {
        if let Some(ContextMenuItem::Entry { icon_dot, .. }) = self.items.last_mut() {
            *icon_dot = dot;
        }
        self
    }

    /// Makes the last entry lead to a submenu: it gets a triangle, stays highlighted while
    /// `open`, writes where it is to `bounds` on every paint and calls `on_hover` as the
    /// mouse enters and leaves it.
    pub fn submenu(
        mut self,
        open: bool,
        bounds: Rc<Cell<Option<Bounds<Pixels>>>>,
        on_hover: impl Fn(bool, &mut Window, &mut App) + 'static,
    ) -> Self {
        if let Some(ContextMenuItem::Entry { submenu, .. }) = self.items.last_mut() {
            *submenu = Some(SubmenuTrigger {
                open,
                bounds,
                on_hover: Box::new(on_hover),
            });
        }
        self
    }

    /// Calls `handler` as the mouse enters and leaves the menu.
    pub fn on_hover(mut self, handler: impl Fn(bool, &mut Window, &mut App) + 'static) -> Self {
        self.on_hover = Some(Box::new(handler));
        self
    }

    /// Calls `handler` on Escape, to close the menu.
    pub fn on_close(mut self, handler: impl Fn(&mut Window, &mut App) + 'static) -> Self {
        self.on_close = Some(Rc::new(handler));
        self
    }

    /// The menu is the submenu of another: the left arrow calls `handler`, to go back to
    /// it, and Escape is left to whoever closes them both.
    pub fn nested(mut self, handler: impl Fn(&mut Window, &mut App) + 'static) -> Self {
        self.nested = true;
        self.on_close = Some(Rc::new(handler));
        self
    }

    /// Scrolls the entries before the first separator, with a scrollbar past `visible`
    /// of them; the ones after it stay in view.
    pub fn scroll_first_section(
        mut self,
        visible: usize,
        handle: ScrollHandle,
        scrollbar: Entity<ScrollbarState>,
    ) -> Self {
        self.scroll = Some(ScrollSection {
            visible,
            handle,
            scrollbar,
        });
        self
    }

    /// Shows the last entry's label in `family`.
    pub fn in_font(mut self, family: impl Into<SharedString>) -> Self {
        if let Some(ContextMenuItem::Entry { font_family, .. }) = self.items.last_mut() {
            *font_family = Some(family.into());
        }
        self
    }

    /// Adds a separator line, unless the menu is empty or already ends with one.
    pub fn separator(mut self) -> Self {
        if matches!(self.items.last(), Some(ContextMenuItem::Entry { .. })) {
            self.items.push(ContextMenuItem::Separator);
        }
        self
    }

    /// The menu's rows.
    pub fn items(&self) -> &[ContextMenuItem] {
        &self.items
    }

    /// Whether the menu has no entries.
    pub fn is_empty(&self) -> bool {
        !self
            .items
            .iter()
            .any(|item| matches!(item, ContextMenuItem::Entry { .. }))
    }
}

impl ContextMenuItem {
    fn key_row(&self) -> Option<KeyRow> {
        match self {
            Self::Entry {
                handler, submenu, ..
            } => Some(KeyRow {
                run: handler.clone(),
                leads_to_submenu: submenu.is_some(),
            }),
            Self::Separator => None,
        }
    }

    fn submenu_open(&self) -> bool {
        matches!(
            self,
            Self::Entry {
                submenu: Some(SubmenuTrigger { open: true, .. }),
                ..
            }
        )
    }
}

impl RenderOnce for ContextMenu {
    fn render(self, window: &mut Window, cx: &mut App) -> impl IntoElement {
        let colors = *cx.theme().colors();
        let mut items = self.items;
        let on_hover = self.on_hover;
        let scroll = self.scroll;
        // A trailing separator separates nothing.
        if matches!(items.last(), Some(ContextMenuItem::Separator)) {
            items.pop();
        }
        let section_len = scroll.as_ref().map_or(0, |_| {
            items
                .iter()
                .position(|item| matches!(item, ContextMenuItem::Separator))
                .unwrap_or(items.len())
        });
        // A submenu is drawn along with its menu, and is another menu to the keys.
        let key = if self.nested {
            "submenu-keys"
        } else {
            "menu-keys"
        };
        let keys = window.use_keyed_state(key, cx, MenuKeys::new);
        let selected = keys.update(cx, |keys, _| {
            keys.rows = items.iter().map(ContextMenuItem::key_row).collect();
            keys.submenu_open = items.iter().any(ContextMenuItem::submenu_open);
            keys.nested = self.nested;
            keys.on_close = self.on_close;
            keys.scroll = scroll
                .as_ref()
                .map(|scroll| (scroll.handle.clone(), section_len));
            keys.selected = keys
                .selected
                .filter(|ix| matches!(keys.rows.get(*ix), Some(Some(_))));
            keys.selected
        });
        let mut section: Vec<AnyElement> = items
            .into_iter()
            .enumerate()
            .map(|(ix, item)| {
                match item {
                    ContextMenuItem::Separator => {
                        div().my_1().h(px(1.0)).bg(colors.border).into_any_element()
                    }
                    ContextMenuItem::Entry {
                        label,
                        icon,
                        icon_dot,
                        submenu,
                        key_hint,
                        font_family,
                        handler,
                    } => {
                        let keys = keys.clone();
                        let (submenu, on_hover) = match submenu {
                            Some(submenu) => {
                                (Some((submenu.open, submenu.bounds)), Some(submenu.on_hover))
                            }
                            None => (None, None),
                        };
                        h_flex()
                            .id(("context-menu-entry", ix))
                            .debug_selector(|| format!("context-menu-entry-{ix}"))
                            // Stretched by the column, not `w_full`: a percentage has
                            // nothing to resolve against in a menu sized by its content.
                            .gap_4()
                            .justify_between()
                            .h(MENU_ENTRY_HEIGHT)
                            .flex_shrink_0()
                            .px_2()
                            .rounded_sm()
                            .cursor_pointer()
                            // The mouse resting where the menu opens, before it moves.
                            .when(selected.is_none(), |el| {
                                el.hover(|el| el.bg(colors.element_hover))
                            })
                            .when(selected == Some(ix), |el| el.bg(colors.element_hover))
                            .on_hover(move |hovered, window, cx| {
                                keys.update(cx, |keys, cx| keys.hover(ix, *hovered, cx));
                                if let Some(on_hover) = &on_hover {
                                    on_hover(*hovered, window, cx);
                                }
                            })
                            .child(
                                h_flex()
                                    .gap_2()
                                    .when_some(icon, |el, name| {
                                        let icon = Icon::new(name)
                                            .size(IconSize::Small)
                                            .color(crate::Color::Muted);
                                        if icon_dot {
                                            el.child(
                                                crate::button::icon_with_dot(icon, colors.accent)
                                                    .into_any_element(),
                                            )
                                        } else {
                                            el.child(icon.into_any_element())
                                        }
                                    })
                                    .child(
                                        div()
                                            .when_some(font_family, |el, family| {
                                                el.font_family(family)
                                            })
                                            .child(Label::new(label).size(LabelSize::Small)),
                                    ),
                            )
                            .when_some(key_hint, |el, hint| {
                                el.child(
                                    Label::new(hint)
                                        .size(LabelSize::Small)
                                        .color(crate::Color::Muted),
                                )
                            })
                            .when_some(submenu, |el, (open, bounds)| {
                                el.relative()
                                    .when(open, |el| el.bg(colors.element_hover))
                                    .child(
                                        Icon::new(IconName::CaretRight)
                                            .size(IconSize::XXSmall)
                                            .color(crate::Color::Muted),
                                    )
                                    .child(
                                        canvas(
                                            move |entry, _, _| bounds.set(Some(entry)),
                                            |_, _, _, _| {},
                                        )
                                        .absolute()
                                        .size_full(),
                                    )
                            })
                            .on_click(move |event, window, cx| handler(event, window, cx))
                            .into_any_element()
                    }
                }
            })
            .collect();
        let rest = section.split_off(section_len);
        v_flex()
            .id("context-menu")
            .occlude()
            .when_some(on_hover, |el, on_hover| {
                el.on_hover(move |hovered, window, cx| on_hover(*hovered, window, cx))
            })
            .min_w(px(200.0))
            .p_1()
            .bg(colors.elevated_surface_background)
            .border_1()
            .border_color(colors.border)
            .rounded_md()
            .shadow_lg()
            .when_some(scroll, |el, scroll| {
                el.child(scroll.render(section, section_len))
            })
            .children(rest)
    }
}

impl ScrollSection {
    fn render(self, entries: Vec<AnyElement>, count: usize) -> impl IntoElement {
        let overflows = count > self.visible;
        v_flex()
            .relative()
            .child(
                v_flex()
                    .id("context-menu-section")
                    .debug_selector(|| "context-menu-section".to_string())
                    .track_scroll(&self.handle)
                    .overflow_y_scroll()
                    .max_h(MENU_ENTRY_HEIGHT * self.visible as f32)
                    .when(overflows, |el| el.pr(SCROLLBAR_ROOM))
                    .children(entries),
            )
            .child(Scrollbar::vertical(self.scrollbar, self.handle).always_visible())
    }
}

/// Where a submenu goes, and the corner of it that goes there: beside its menu, level
/// with the entry `trigger`, on the side the text goes to, or on the other if that one
/// has no room.
pub fn submenu_anchor(
    trigger: Bounds<Pixels>,
    viewport: Size<Pixels>,
    right_to_left: bool,
) -> (Point<Pixels>, Corner) {
    let top = trigger.top() - MENU_INSET;
    let right = trigger.right() + MENU_INSET;
    let left = trigger.left() - MENU_INSET;
    let room = SUBMENU_ROOM + WINDOW_MARGIN;
    let on_right = if right_to_left {
        left < room
    } else {
        right + room <= viewport.width
    };
    if on_right {
        (gpui::point(right, top), Corner::TopLeft)
    } else {
        (gpui::point(left, top), Corner::TopRight)
    }
}

/// The corner of a menu that goes where it was opened, `corner` where the text goes left
/// to right.
pub fn menu_corner(corner: Corner, right_to_left: bool) -> Corner {
    if right_to_left {
        corner.other_side_corner_along(gpui::Axis::Horizontal)
    } else {
        corner
    }
}

/// `content` hung from its positioning parent, the button that opened it: its `corner`
/// (where the text goes left to right) goes by that side of the button, under it for a
/// top corner and over it for a bottom one. It moves as needed to stay in the window.
pub fn hung_from_button(corner: Corner, content: impl IntoElement, cx: &App) -> Deferred {
    let under = matches!(corner, Corner::TopLeft | Corner::TopRight);
    let left = matches!(corner, Corner::TopLeft | Corner::BottomLeft);
    let hook = div().absolute().size_0();
    let hook = if under {
        hook.top_full().mt(BUTTON_GAP)
    } else {
        hook.bottom_full().mb(BUTTON_GAP)
    };
    let hook = if left { hook.left_0() } else { hook.right_0() };
    deferred(
        hook.child(
            anchored()
                .anchor(menu_corner(corner, cx.right_to_left()))
                .snap_to_window_with_margin(WINDOW_MARGIN)
                .child(content),
        ),
    )
    .with_priority(1)
}

#[cfg(test)]
mod tests {
    use super::*;
    use gpui::TestAppContext;

    struct Host;

    impl Render for Host {
        fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
            // As the hosts use it: anchored, in a box that scrolls long menus.
            div().child(gpui::deferred(
                gpui::anchored().child(
                    div().id("menu").max_h(px(400.0)).overflow_y_scroll().child(
                        ContextMenu::new()
                            .entry("A", |_, _, _| {})
                            .entry_with_key_hint("Much longer entry", "Ctrl+A", |_, _, _| {}),
                    ),
                ),
            ))
        }
    }

    #[gpui::test]
    fn entries_fill_the_width_of_the_menu(cx: &mut TestAppContext) {
        cx.update(|cx| theme::init(theme::Appearance::Dark, cx));
        let (_, cx) = cx.add_window_view(|_, _| Host);
        cx.run_until_parked();
        let short = cx
            .debug_bounds("context-menu-entry-0")
            .expect("short entry");
        let long = cx.debug_bounds("context-menu-entry-1").expect("long entry");
        assert_eq!(short.size.width, long.size.width);
        // At least the menu's minimum, less its padding (4px) and border (1px).
        assert!(short.size.width >= px(190.0), "{:?}", short.size.width);
    }

    /// A menu hung by `corner` from a small button at `left`, `top`.
    struct Hung {
        corner: Corner,
        left: Pixels,
        top: Pixels,
    }

    impl Render for Hung {
        fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
            let menu = ContextMenu::new()
                .entry("A", |_, _, _| {})
                .entry("An entry wider than the least a menu takes", |_, _, _| {});
            div().size_full().relative().child(
                div()
                    .absolute()
                    .left(self.left)
                    .top(self.top)
                    .w(px(40.0))
                    .h(px(20.0))
                    .child(hung_from_button(
                        self.corner,
                        div().debug_selector(|| "hung".into()).child(menu),
                        cx,
                    )),
            )
        }
    }

    #[gpui::test]
    fn a_menu_hangs_from_its_button_and_stays_in_the_window(cx: &mut TestAppContext) {
        cx.update(|cx| theme::init(theme::Appearance::Dark, cx));
        let (view, cx) = cx.add_window_view(|_, _| Hung {
            corner: Corner::TopLeft,
            left: px(0.0),
            top: px(0.0),
        });
        let window = px(600.0);
        cx.simulate_resize(gpui::size(window, window));
        for right_to_left in [false, true] {
            cx.update(|_, cx| cx.set_right_to_left(right_to_left));
            let mut place = |corner, left: f32, top: f32| {
                view.update(cx, |view, cx| {
                    (view.corner, view.left, view.top) = (corner, px(left), px(top));
                    cx.notify();
                });
                cx.run_until_parked();
                let menu = cx.debug_bounds("hung").expect("menu");
                // As written for left to right, to compare both.
                let start = if right_to_left {
                    window - menu.right()
                } else {
                    menu.left()
                };
                (start, menu)
            };
            // With room, by the side of the button it was given.
            let (start, menu) = place(Corner::TopLeft, 20.0, 100.0);
            assert_eq!((start, menu.top()), (px(20.0), px(124.0)));
            assert!(menu.size.width > px(200.0), "{:?}", menu.size);
            assert_eq!(menu.size.height, MENU_ENTRY_HEIGHT * 2.0 + MENU_INSET * 2.0);
            let (start, menu) = place(Corner::BottomRight, 500.0, 300.0);
            let end = start + menu.size.width;
            assert_eq!((end, menu.bottom()), (px(540.0), px(296.0)));
            // Without it, pushed back in.
            let (start, menu) = place(Corner::TopLeft, 540.0, 570.0);
            let end = start + menu.size.width;
            assert_eq!((end, menu.bottom()), (px(592.0), px(592.0)));
            let (start, menu) = place(Corner::BottomRight, 10.0, 10.0);
            assert_eq!((start, menu.top()), (px(8.0), px(8.0)));
        }
    }

    /// A menu whose entries write down what ran, and a text to fail if a key reaches it.
    struct KeyedMenu {
        ran: Rc<std::cell::RefCell<Vec<&'static str>>>,
        open: bool,
        submenu: bool,
    }

    impl Render for KeyedMenu {
        fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
            let note = |name: &'static str| {
                let ran = self.ran.clone();
                move |_: &ClickEvent, _: &mut Window, _: &mut App| ran.borrow_mut().push(name)
            };
            let view = cx.weak_entity();
            let (open_sub, close_sub, close) = (view.clone(), view.clone(), view);
            let menu = ContextMenu::new()
                .entry("A", note("a"))
                .separator()
                .entry("B", note("b"))
                .entry("More", move |_, _, cx| {
                    let _ = open_sub.update(cx, |this, cx| {
                        this.submenu = true;
                        cx.notify();
                    });
                })
                .submenu(self.submenu, Rc::default(), |_, _, _| {})
                .on_close(move |_, cx| {
                    let _ = close.update(cx, |this, cx| {
                        this.open = false;
                        cx.notify();
                    });
                });
            let nested = ContextMenu::new()
                .entry("C", note("c"))
                .nested(move |_, cx| {
                    let _ = close_sub.update(cx, |this, cx| {
                        this.submenu = false;
                        cx.notify();
                    });
                });
            div()
                .when(self.open, |el| el.child(menu))
                .when(self.open && self.submenu, |el| el.child(nested))
        }
    }

    #[gpui::test]
    fn the_keys_walk_the_menu_and_its_submenu(cx: &mut TestAppContext) {
        cx.update(|cx| theme::init(theme::Appearance::Dark, cx));
        let ran = Rc::new(std::cell::RefCell::new(Vec::new()));
        let (view, cx) = cx.add_window_view(|_, _| KeyedMenu {
            ran: ran.clone(),
            open: true,
            submenu: false,
        });
        cx.run_until_parked();
        // Nothing chosen yet: Enter does nothing.
        cx.simulate_keystrokes("enter down enter down enter");
        assert_eq!(*ran.borrow(), ["a", "b"], "over the separator");
        cx.simulate_keystrokes("home up right");
        assert!(view.read_with(cx, |view, _| view.submenu), "round the top");
        cx.simulate_keystrokes("down enter");
        assert_eq!(*ran.borrow(), ["a", "b", "c"], "the submenu has the keys");
        cx.simulate_keystrokes("left");
        assert!(!view.read_with(cx, |view, _| view.submenu));
        cx.update(|_, cx| cx.set_right_to_left(true));
        cx.simulate_keystrokes("home up left");
        assert!(view.read_with(cx, |view, _| view.submenu), "right to left");
        cx.simulate_keystrokes("right");
        assert!(!view.read_with(cx, |view, _| view.submenu));
        cx.simulate_keystrokes("end up enter");
        assert_eq!(*ran.borrow(), ["a", "b", "c", "b"]);
        cx.simulate_keystrokes("escape");
        assert!(!view.read_with(cx, |view, _| view.open));
        cx.simulate_keystrokes("down enter");
        assert_eq!(ran.borrow().len(), 4, "a closed menu takes no keys");
    }

    #[gpui::test]
    fn the_mouse_chooses_the_row_the_keys_go_on_from(cx: &mut TestAppContext) {
        cx.update(|cx| theme::init(theme::Appearance::Dark, cx));
        let ran = Rc::new(std::cell::RefCell::new(Vec::new()));
        let (_, cx) = cx.add_window_view(|_, _| KeyedMenu {
            ran: ran.clone(),
            open: true,
            submenu: false,
        });
        cx.run_until_parked();
        let first = cx.debug_bounds("context-menu-entry-0").unwrap();
        cx.simulate_mouse_move(first.center(), None, gpui::Modifiers::default());
        cx.simulate_keystrokes("down enter");
        assert_eq!(*ran.borrow(), ["b"]);
    }

    #[test]
    fn in_font_applies_to_the_last_entry() {
        let menu = ContextMenu::new()
            .entry("A", |_, _, _| {})
            .entry("B", |_, _, _| {})
            .in_font("Serif");
        let fonts: Vec<_> = menu
            .items()
            .iter()
            .map(|item| match item {
                ContextMenuItem::Entry { font_family, .. } => font_family.clone(),
                ContextMenuItem::Separator => None,
            })
            .collect();
        assert_eq!(fonts, [None, Some("Serif".into())]);
    }

    struct LongMenu {
        handle: ScrollHandle,
        scrollbar: Entity<ScrollbarState>,
    }

    impl Render for LongMenu {
        fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
            let mut menu = ContextMenu::new().scroll_first_section(
                12,
                self.handle.clone(),
                self.scrollbar.clone(),
            );
            for ix in 0..20 {
                menu = menu.entry(format!("Folder {ix}"), |_, _, _| {});
            }
            menu.separator().entry("Trash", |_, _, _| {})
        }
    }

    #[gpui::test]
    fn only_the_first_section_scrolls_and_shows_the_entries_it_was_told(cx: &mut TestAppContext) {
        cx.update(|cx| theme::init(theme::Appearance::Dark, cx));
        let (view, cx) = cx.add_window_view(|_, cx| LongMenu {
            handle: ScrollHandle::new(),
            scrollbar: cx.new(|_| ScrollbarState::new()),
        });
        cx.run_until_parked();
        let section = cx
            .debug_bounds("context-menu-section")
            .expect("the section");
        assert_eq!(section.size.height, MENU_ENTRY_HEIGHT * 12.0);
        let hidden = view.read_with(cx, |view, _| view.handle.max_offset().height);
        assert_eq!(hidden, MENU_ENTRY_HEIGHT * 8.0);
        let first = cx
            .debug_bounds("context-menu-entry-0")
            .expect("first entry");
        assert_eq!(first.size.height, MENU_ENTRY_HEIGHT);
        // 20 folders and the separator come before it: it sits below the section.
        let trash = cx
            .debug_bounds("context-menu-entry-21")
            .expect("the entry below");
        assert!(trash.top() >= section.bottom());
        assert!(first.right() + px(5.0) < trash.right(), "room for the bar");
    }

    #[test]
    fn a_submenu_opens_on_the_side_with_room() {
        let trigger = Bounds::new(
            gpui::point(px(100.0), px(50.0)),
            gpui::size(px(200.0), px(24.0)),
        );
        let wide = gpui::size(px(1000.0), px(800.0));
        assert_eq!(
            submenu_anchor(trigger, wide, false),
            (gpui::point(px(305.0), px(45.0)), Corner::TopLeft)
        );
        let narrow = gpui::size(px(500.0), px(800.0));
        assert_eq!(
            submenu_anchor(trigger, narrow, false),
            (gpui::point(px(95.0), px(45.0)), Corner::TopRight)
        );
        // Right to left: on the left first.
        assert_eq!(
            submenu_anchor(trigger, wide, true).1,
            Corner::TopLeft,
            "no room on the left"
        );
        let right = Bounds::new(gpui::point(px(700.0), px(50.0)), trigger.size);
        assert_eq!(
            submenu_anchor(right, wide, true),
            (gpui::point(px(695.0), px(45.0)), Corner::TopRight)
        );
    }

    #[test]
    fn a_menu_opens_the_way_the_text_goes() {
        assert_eq!(menu_corner(Corner::TopLeft, false), Corner::TopLeft);
        assert_eq!(menu_corner(Corner::TopLeft, true), Corner::TopRight);
        assert_eq!(menu_corner(Corner::TopRight, true), Corner::TopLeft);
    }

    #[test]
    fn submenu_applies_to_the_last_entry() {
        let bounds = Rc::new(Cell::new(None));
        let menu = ContextMenu::new()
            .submenu(false, bounds.clone(), |_, _, _| {})
            .entry("A", |_, _, _| {})
            .entry("B", |_, _, _| {})
            .submenu(true, bounds, |_, _, _| {});
        let opens: Vec<_> = menu
            .items()
            .iter()
            .map(|item| match item {
                ContextMenuItem::Entry { submenu, .. } => submenu.as_ref().map(|s| s.open),
                ContextMenuItem::Separator => None,
            })
            .collect();
        assert_eq!(opens, [None, Some(true)]);
    }

    #[test]
    fn the_icon_dot_applies_to_the_last_entry() {
        let menu = ContextMenu::new()
            .entry("A", |_, _, _| {})
            .entry("B", |_, _, _| {})
            .icon_dot(true);
        let dots: Vec<_> = menu
            .items()
            .iter()
            .map(|item| matches!(item, ContextMenuItem::Entry { icon_dot: true, .. }))
            .collect();
        assert_eq!(dots, [false, true]);
    }

    #[test]
    fn icon_applies_to_the_last_entry() {
        let menu = ContextMenu::new()
            .icon(IconName::Trash)
            .entry("A", |_, _, _| {})
            .entry_with_key_hint("B", "Ctrl+B", |_, _, _| {})
            .icon(IconName::Trash)
            .separator()
            .icon(IconName::Reply);
        let icons: Vec<_> = menu
            .items()
            .iter()
            .map(|item| match item {
                ContextMenuItem::Entry { icon, .. } => *icon,
                ContextMenuItem::Separator => None,
            })
            .collect();
        assert_eq!(icons, [None, Some(IconName::Trash), None]);
    }

    #[test]
    fn separators_only_follow_entries() {
        let menu = ContextMenu::new()
            .separator()
            .entry("Copy", |_, _, _| {})
            .separator()
            .separator()
            .entry_with_key_hint("Select all", "Ctrl+A", |_, _, _| {});
        let kinds: Vec<bool> = menu
            .items()
            .iter()
            .map(|item| matches!(item, ContextMenuItem::Entry { .. }))
            .collect();
        assert_eq!(kinds, [true, false, true]);
    }

    #[test]
    fn empty_menus_have_no_entries() {
        assert!(ContextMenu::new().is_empty());
        assert!(ContextMenu::new().separator().is_empty());
        assert!(!ContextMenu::new().entry("Copy", |_, _, _| {}).is_empty());
    }
}
