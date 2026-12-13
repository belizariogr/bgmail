//! Root view: the main window, in the macOS mail client's layout (three columns, a
//! unified top toolbar and a status bar), and the state behind it.

use std::cell::Cell;
use std::collections::{HashMap, HashSet};
use std::rc::Rc;
use std::time::{Duration, Instant};

use std::f32::consts::FRAC_PI_2;

use gpui::{
    anchored, canvas, deferred, ease_in_out, point, radians, size, svg, uniform_list, Animation,
    AnimationExt as _, AnyWindowHandle, App, AppContext as _, Bounds, ClipboardItem, Context,
    Corner, CursorStyle, DragMoveEvent, Empty, Entity, FocusHandle, Focusable, FontWeight, Hsla,
    KeyDownEvent, MouseButton, MouseDownEvent, MouseMoveEvent, PathBuilder, Point, ScrollHandle,
    ScrollStrategy, Size, Subscription, Svg, Task, TitlebarOptions, Transformation,
    UniformListScrollHandle, Window, WindowBounds, WindowControlArea, WindowHandle, WindowOptions,
};

use crate::command_palette_overlay;
use theme::ActiveTheme;
use ui::prelude::*;
use ui::{
    set_native_text_focus, Button, Color, FocusNext, FocusPrevious, Icon, IconButton, IconName,
    IconSize, Label, LabelSize, ListItem, RichDocument, Scrollbar, ScrollbarState, TextInput,
    TextInputEvent, Tooltip,
};

use crate::account_setup::{self, AccountHealth};
use crate::actions::{
    ExtendSelectionDown, ExtendSelectionUp, FindInMessage, OpenMoveMenu, OpenRowMenu,
    SelectAllMessages, SelectNextMessage, SelectNextUnread, SelectPreviousMessage,
    ToggleCommandPalette,
};
use crate::app_menus;
use crate::attachments;
use crate::command_palette::CommandPaletteState;
use crate::commands::{self, BulkSelection, CommandContext, CommandId};
use crate::compose::{
    self, BuiltDraft, Closing, ComposeAccount, ComposeInit, ComposeView, QuotedOriginal,
};
use crate::config::{self, Config};
use crate::conversations::Conversations;
use crate::crash_guard::{CrashGuard, RenderMark};
use crate::data::{self, GlobalMailbox, MailboxKind, MessageBody};
use crate::dates;
use crate::db_seed;
use crate::drafts;
use crate::locale::{self, ActiveLanguage, Key, Language};
use crate::mail_html::{
    email_document, is_openable_link, plain_text, print_document, quotable_html, quotable_text,
    DocumentColors, PrintHeader,
};
use crate::mail_service::{self, MailService, OverallStatus, StartError};
use crate::search_scope;
use crate::settings::{SettingsOpen, SettingsSection, SettingsView};
use crate::shortcuts;
use crate::sign_in_alert::{self, SignInAlerts};
use crate::signatures::{self, SignatureEntry, SignatureSlot};
use crate::source_view::{eml_name, SourceView};
use crate::store::adapter::system_folder_rank;
use crate::store::{ListRows, MailStore};
use crate::undo::{self, moved_message, MovedMessage, UndoHistory, UndoStep};
use crate::update_dialog::UpdateDialog;
use html_view::element::zoom_step;
use html_view::{
    has_too_many_tags, Appearance as PageAppearance, DetachedDocument, DocumentOptions, HitInfo,
    HtmlDocument, HtmlView, HtmlViewEvent, RenderError,
};
use mail_core::FolderRole;
use mail_core::{
    AccountConfig, Address, Draft, ParsedMessage, QuoteLabels, ReplyKind, Unsubscribe,
};
use mail_sync::{
    actions as mail_actions, AccountStatus, ActionOutcome, Command, FolderRefusal, SyncEvent,
};
use storage::{child_display_name, MailFilter, NotifySender, SenderRule, FOLDER_LEVEL_SEPARATOR};
use storage::{
    AttachmentRow, MailListQuery, MessageDetail, MessageListItem, OutgoingRow, OutgoingState,
};

/// Longest a send can be held to be undone, as in Gmail.
const MAX_UNDO_SEND_SECS: u32 = 30;
/// How long quitting waits for messages still held to go out.
const QUIT_SEND_WAIT: Duration = Duration::from_secs(10);

/// Minimum width of the accounts/folders sidebar, in pixels.
const SIDEBAR_MIN_WIDTH: f32 = 150.0;
/// Minimum width of the message list, in pixels.
const LIST_MIN_WIDTH: f32 = 210.0;
/// Minimum width reserved for the reading pane (e-mail content), in pixels.
const READER_MIN_WIDTH: f32 = 550.0;
/// Minimum window width, in pixels. Kept above `LIST_MIN_WIDTH +
/// READER_MIN_WIDTH + RESIZE_HANDLE_WIDTH` so that, even with the sidebar
/// collapsed, the docked list + reader can't shrink the titlebar enough to clip
/// the window controls (e.g. the close button).
pub(crate) const WINDOW_MIN_WIDTH: f32 = 950.0;
/// Minimum window height, in pixels.
pub(crate) const WINDOW_MIN_HEIGHT: f32 = 480.0;

/// Wayland app_id / X11 WM_CLASS of the main window: must match the packaged
/// `BGMail.desktop` (StartupWMClass) so docks show the app's icon for it.
pub(crate) const MAIN_WINDOW_APP_ID: &str = "com.bgmail.main";
/// Wayland app_id / X11 WM_CLASS of the settings window.
pub(crate) const SETTINGS_WINDOW_APP_ID: &str = "com.bgmail.settings";
/// How often the list of unsent messages is read again.
const UNSENT_REFRESH: Duration = Duration::from_secs(60);
/// Wayland app_id / X11 WM_CLASS of the compose window.
pub(crate) const COMPOSE_WINDOW_APP_ID: &str = "com.bgmail.newmail";
/// Below this window width the sidebar collapses automatically and, once
/// reopened, floats over the content instead of pushing the columns.
const NARROW_BREAKPOINT: f32 = 1200.0;
/// Hit area (width) of the draggable divider between two columns, in pixels.
const RESIZE_HANDLE_WIDTH: f32 = 6.0;
/// Duration of the sidebar fold (collapse/expand) animation, in milliseconds.
/// It is fixed (not proportional to the number of rows), so a long list folds in
/// the same time as a short one.
const FOLD_ANIM_MS: u64 = 90;
/// Tilt of the sheets behind a multiple selection's message, in degrees.
const SHEET_TILTS: [f32; 4] = [1.8, -1.3, 2.6, -2.0];
/// How much smaller a multiple selection's message shows.
const STACK_SCALE: f32 = 0.9;
/// Space around it on each side of the pane, as a fraction of the pane.
const STACK_MARGIN: f32 = (1.0 - STACK_SCALE) / 2.0;
/// Tallest a dropdown gets before it scrolls, in pixels.
const MENU_MAX_HEIGHT: f32 = 420.0;
/// Width of a list row's compact action button (`IconSize::Small`) and the gap
/// around it, in pixels.
const ROW_ACTION_WIDTH: f32 = 14.0;
const ROW_ACTION_GAP: f32 = 6.0;
/// Group of a sidebar folder's row, which takes dropped messages.
const FOLDER_ROW_GROUP: &str = "folder-row";
/// Fixed height of a sidebar row (account header and mailbox rows alike), in
/// pixels. Pinning it keeps the fold (accordion) animation's height math exact,
/// so the list never snaps at the end of the transition.
const SIDEBAR_ROW_HEIGHT: f32 = 32.0;
/// Fixed square footprint of the account header's disclosure chevron, in pixels.
/// Keeping the box constant stops the header from shifting as the chevron rotates.
const CHEVRON_BOX: f32 = 16.0;
/// Rendered size of the chevron glyph itself, in pixels.
const CHEVRON_ICON: f32 = 12.0;
/// Left indentation applied to every mailbox/folder row (i.e. everything that
/// isn't an account header), so the rows read as nested under their account and
/// the sidebar gains a tree-like feel. This indents the whole row (highlight
/// included).
const ITEM_INDENT: f32 = 16.0;
/// Extra left padding inside each sidebar row, nudging its icon/text to the right
/// while the hover/selection highlight keeps filling the full row.
const ITEM_PADDING: f32 = 4.0;
/// Distance (pixels) the cursor must travel after a toolbar mouse-down before it
/// counts as a window drag. Kept small so dragging feels immediate (a maximized
/// window restores almost at once), while still large enough that a plain click —
/// which barely moves — never starts a move / un-maximizes.
const DRAG_THRESHOLD: f32 = 2.0;
/// Width of the expanded search field in the toolbar, in pixels.
const SEARCH_FIELD_WIDTH: f32 = 220.0;
/// Delay after typing before the message list applies the search query.
const SEARCH_DEBOUNCE_MS: u64 = 150;
/// How long a search stays as it is before the servers are asked: each one costs them.
const SERVER_SEARCH_DELAY: Duration = Duration::from_secs(1);
/// What is too short to ask a server for, in bytes: one ideograph is enough.
const SERVER_SEARCH_MIN: usize = 3;
/// Body text color used when the reader is forced onto a white background. A near
/// black (not pure) for comfortable contrast on white, independent of the theme.
/// Shared with the compose body when the same preference is enabled.
pub(crate) const READER_LIGHT_TEXT: Hsla = Hsla {
    h: 0.0,
    s: 0.0,
    l: 0.13,
    a: 1.0,
};
/// Width of the collapsed search button (icon only), in pixels.
const SEARCH_ICON_WIDTH: f32 = 28.0;
/// When the container that holds the reader's toolbar buttons (compose, action
/// groups and search) is narrower than this, the search field collapses into a
/// single magnifying-glass button. Tweak this to fine-tune the breakpoint.
const SEARCH_COLLAPSE_WIDTH: f32 = 700.0;
/// How much the search field grows while it has the focus, room permitting, in pixels.
const SEARCH_FIELD_GROWTH: f32 = 100.0;
/// How long the search field takes to grow or shrink back.
const SEARCH_GROW_DURATION: Duration = Duration::from_millis(220);

/// The search field on its way to a width.
#[derive(Clone, Copy, Debug, PartialEq)]
struct SearchGrowth {
    from: f32,
    to: f32,
    started: Instant,
    /// Names the animation, so that a new target starts a new one.
    token: u64,
}

impl SearchGrowth {
    /// Its width at `now`, for a change of target halfway to start from where it is.
    fn width_at(&self, now: Instant) -> f32 {
        let elapsed = now.saturating_duration_since(self.started);
        let delta = (elapsed.as_secs_f32() / SEARCH_GROW_DURATION.as_secs_f32()).min(1.0);
        self.from + (self.to - self.from) * ease_in_out(delta)
    }
}

/// Fixed reader-segment overhead that always precedes the action groups:
/// horizontal padding, inter-child gaps and the compose + get-mail buttons.
const TOOLBAR_FIXED_OVERHEAD: f32 = 140.0;
/// Cumulative widths (incl. separators/gaps) of the centered action groups, used
/// to decide how many fit alongside the always-visible search button. Groups are
/// dropped from the right (flag/move first) so search is never overlapped.
const ACTIONS_1_WIDTH: f32 = 92.0; // reply / reply-all / forward
const ACTIONS_2_WIDTH: f32 = 193.0; // + trash / archive / junk
const ACTIONS_3_WIDTH: f32 = 340.0; // + flag / read / move (with its menu arrow)

/// Which inter-column divider is currently being dragged.
#[derive(Debug, Clone, Copy)]
enum ResizeHandle {
    /// Divider between the sidebar and the message list.
    Sidebar,
    /// Divider between the message list and the reading pane.
    List,
}

/// Drag payload used to resize a column by dragging its right-edge handle.
#[derive(Debug, Clone, Copy)]
struct ResizeDrag(ResizeHandle);

/// Which column of the main window a [`Pane`] draws.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum PaneKind {
    Sidebar,
    MessageList,
}

/// A column of the main window drawn as a view of its own, from [`RootView`]'s
/// state. GPUI keeps a cached view's last frame (its layout, hitboxes and paint)
/// until the view is notified, so a frame where only the reader changes (scrolling a
/// message, a page building, a link hovered) no longer lays out and paints the
/// sidebar and the message list: they were most of such a frame.
///
/// It re-renders whenever `RootView` notifies (every change to what it shows does),
/// and on its own when something inside it scrolls or hovers. Focus, activation,
/// resizes, drags and theme changes refresh the whole window.
struct Pane {
    root: gpui::WeakEntity<RootView>,
    kind: PaneKind,
    _root_changed: Subscription,
    /// Frames it was drawn for, for tests that check when it is reused.
    #[cfg(test)]
    renders: usize,
}

impl Pane {
    fn new(root: &Entity<RootView>, kind: PaneKind, cx: &mut Context<Self>) -> Self {
        Self {
            root: root.downgrade(),
            kind,
            _root_changed: cx.observe(root, |_, _, cx| cx.notify()),
            #[cfg(test)]
            renders: 0,
        }
    }
}

impl Render for Pane {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        #[cfg(test)]
        {
            self.renders += 1;
        }
        let kind = self.kind;
        self.root
            .update(cx, |root, cx| match kind {
                PaneKind::Sidebar => root.render_sidebar(root.narrow, cx).into_any_element(),
                PaneKind::MessageList => root.render_message_list(cx).into_any_element(),
            })
            .unwrap_or_else(|_| Empty.into_any_element())
    }
}

/// Hover group of a message of the open conversation; reveals its delete button.
const CONVERSATION_ROW_GROUP: &str = "conversation-row";
const CONVERSATION_ROW_HEIGHT: f32 = 26.0;
/// Messages of a conversation shown before it scrolls; the half says there are more.
const CONVERSATION_ROWS_SHOWN: f32 = 4.5;

/// Hover group of a message row; reveals its action buttons.
const MESSAGE_ROW_GROUP: &str = "message-row";

/// The rows selected in a mailbox when the user left it.
#[derive(Debug, Clone)]
struct RememberedSelection {
    ids: Vec<i64>,
    anchor: Option<i64>,
    focus: Option<i64>,
    /// How many rows the list held (see [`RootView::list_limit`]): coming back reads
    /// as many, so the rows selected are among them.
    limit: usize,
}

/// What is currently selected in the sidebar: a global (unified) mailbox at the
/// top, or a specific folder within an account group.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
enum Selection {
    /// A unified mailbox spanning all accounts.
    Global(GlobalMailbox),
    /// A folder within an account (`account_id` + storage path, e.g. `sys:inbox`).
    Mailbox {
        account_id: i64,
        folder_path: String,
    },
}

/// Rows shown by the message list's filter button.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
enum ListFilter {
    #[default]
    All,
    Unread,
    Starred,
    Attachments,
}

impl ListFilter {
    const OPTIONS: [ListFilter; 4] = [
        ListFilter::All,
        ListFilter::Unread,
        ListFilter::Starred,
        ListFilter::Attachments,
    ];

    /// The flag the list's rows are read with (see [`crate::store::ListRequest`]).
    fn flag(self) -> Option<storage::ListFlag> {
        match self {
            ListFilter::All => None,
            ListFilter::Unread => Some(storage::ListFlag::Unread),
            ListFilter::Starred => Some(storage::ListFlag::Starred),
            ListFilter::Attachments => Some(storage::ListFlag::Attachment),
        }
    }

    fn matches(self, message: &MessageListItem) -> bool {
        match self {
            ListFilter::All => true,
            ListFilter::Unread => message.unread,
            ListFilter::Starred => message.starred,
            ListFilter::Attachments => message.has_attachment,
        }
    }

    fn label(self) -> Key {
        match self {
            ListFilter::All => Key::FilterAll,
            ListFilter::Unread => Key::FilterUnread,
            ListFilter::Starred => Key::FilterStarred,
            ListFilter::Attachments => Key::FilterAttachments,
        }
    }
}

/// Rows selected after clicking `clicked`: Shift takes the range from the
/// `anchor`, Ctrl/Cmd (`toggle`) adds or removes that row, a plain click
/// selects only it. The result follows the list's order.
fn clicked_selection(
    list: &[i64],
    current: &[i64],
    anchor: Option<i64>,
    clicked: i64,
    extend: bool,
    toggle: bool,
) -> Vec<i64> {
    if extend {
        return selection_range(list, anchor.unwrap_or(clicked), clicked);
    }
    if toggle {
        return list
            .iter()
            .copied()
            .filter(|id| current.contains(id) != (*id == clicked))
            .collect();
    }
    vec![clicked]
}

/// Corners of `bounds` rotated by `degrees` around its center, clockwise from
/// the top left.
fn sheet_corners(bounds: Bounds<Pixels>, degrees: f32) -> [Point<Pixels>; 4] {
    let center = bounds.center();
    let (sin, cos) = degrees.to_radians().sin_cos();
    let rotate = |corner: Point<Pixels>| {
        let x = f32::from(corner.x - center.x);
        let y = f32::from(corner.y - center.y);
        point(
            center.x + px(x * cos - y * sin),
            center.y + px(x * sin + y * cos),
        )
    };
    [
        rotate(bounds.origin),
        rotate(bounds.top_right()),
        rotate(bounds.bottom_right()),
        rotate(bounds.bottom_left()),
    ]
}

/// Rows between `from` and `to`, inclusive, in the list's order.
fn selection_range(list: &[i64], from: i64, to: i64) -> Vec<i64> {
    let position = |id| list.iter().position(|row| *row == id);
    let (Some(from), Some(to)) = (position(from), position(to)) else {
        return vec![to];
    };
    list[from.min(to)..=from.max(to)].to_vec()
}

/// The row to open once `removed` leave `list`: the first one kept after the first
/// removed row (the only sensible "next" for a selection with gaps, as in Thunderbird),
/// or else the one before it.
fn row_after_removal(list: &[i64], removed: &[i64]) -> Option<i64> {
    let removed: HashSet<i64> = removed.iter().copied().collect();
    let first = list.iter().position(|id| removed.contains(id))?;
    list[first..]
        .iter()
        .find(|id| !removed.contains(id))
        .or_else(|| list[..first].last())
        .copied()
}

/// What fills a list row's background.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum RowFill {
    None,
    /// Under the pointer, or the target of the open row menu.
    Hover,
    Selected,
}

/// How a list row joins its neighbours. A run of selected rows reads as one
/// rounded block (as in macOS Mail): only its outer corners are rounded. No
/// separator touches a filled row, hovered or selected, so no line cuts into
/// the rounding.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct RowEdges {
    round_top: bool,
    round_bottom: bool,
    separator: Option<RowSeparator>,
}

/// The line under a row: the list's own, or the one inside a selection.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum RowSeparator {
    Plain,
    Selected,
}

/// `next` is `None` under the last row, which never has a separator: nothing
/// follows it for the line to divide from.
fn row_edges(previous: RowFill, fill: RowFill, next: Option<RowFill>) -> RowEdges {
    let selected = fill == RowFill::Selected;
    RowEdges {
        // Only a run of selected rows joins up; any other row keeps its corners.
        round_top: !selected || previous != RowFill::Selected,
        round_bottom: !selected || next != Some(RowFill::Selected),
        separator: match (fill, next) {
            (RowFill::None, Some(RowFill::None)) => Some(RowSeparator::Plain),
            (RowFill::Selected, Some(RowFill::Selected)) => Some(RowSeparator::Selected),
            _ => None,
        },
    }
}

/// Where a row's separator starts: under the text, past the unread dot, as in
/// macOS Mail (`px_3` padding + dot + `gap_2`). It ends at the text's right edge.
const ROW_SEPARATOR_INSET: f32 = 12.0 + 8.0 + 8.0;
const ROW_SEPARATOR_END: f32 = 12.0;
/// Gap above the first and below the last row of the message list: the rows'
/// side inset (`px_2`). `uniform_list` applies its padding twice (it shrinks the
/// viewport by it and shifts the rows by it again), so it gets half of this.
const MESSAGE_LIST_INSET_Y: f32 = 8.0;

/// Width the subject of a list row gives up for its action buttons, while hovered.
fn row_actions_room(hovered: bool) -> Pixels {
    if hovered {
        px(2.0 * (ROW_ACTION_WIDTH + ROW_ACTION_GAP))
    } else {
        px(0.0)
    }
}

/// Star button of the toolbar: filled and in the list's star color when set.
fn star_icon(starred: bool) -> IconName {
    if starred {
        IconName::StarFilled
    } else {
        IconName::Star
    }
}

fn star_color(starred: bool) -> Color {
    if starred {
        Color::Warning
    } else {
        Color::Default
    }
}

/// How someone is named in a message's recipients line: `me` for the account's own
/// address, the first name, or the address when there is no name.
fn short_recipient(address: &Address, own_email: &str, me: &'static str) -> String {
    if mail_core::same_email(&address.email, own_email) {
        return me.to_string();
    }
    address
        .name
        .as_deref()
        .and_then(|name| name.split_whitespace().next())
        .unwrap_or(&address.email)
        .to_string()
}

/// Recipients in order, each address once (someone can be in both To and Cc).
fn unique_recipients<'a>(list: impl Iterator<Item = &'a Address>) -> Vec<&'a Address> {
    let mut seen: Vec<&Address> = Vec::new();
    for address in list {
        if !seen
            .iter()
            .any(|other| mail_core::same_email(&other.email, &address.email))
        {
            seen.push(address);
        }
    }
    seen
}

/// How far a message must be dragged before it counts, in pixels.
const MESSAGE_DRAG_THRESHOLD: f32 = 50.0;
/// Opacity of the row following the pointer while dragged.
const MESSAGE_DRAG_OPACITY: f32 = 0.6;

/// Whether a drag from `origin` has gone far enough to count.
fn drag_counts(origin: Point<Pixels>, position: Point<Pixels>) -> bool {
    let dx = f32::from(position.x - origin.x);
    let dy = f32::from(position.y - origin.y);
    dx * dx + dy * dy > MESSAGE_DRAG_THRESHOLD * MESSAGE_DRAG_THRESHOLD
}

/// How far a drag went. Once past the threshold or out of the list it counts for good:
/// the way back to a folder close to where it started mustn't undo it.
#[derive(Default)]
struct DragProgress {
    /// Where it started, and the area of the list then.
    start: Cell<Option<(Point<Pixels>, Bounds<Pixels>)>>,
    counted: Cell<bool>,
}

impl DragProgress {
    fn start(&self, origin: Point<Pixels>, list: Bounds<Pixels>) {
        self.start.set(Some((origin, list)));
        self.counted.set(false);
    }

    /// Whether the drag counts with the pointer at `position`.
    fn counts_at(&self, position: Point<Pixels>) -> bool {
        if !self.counted.get() {
            let counts = self.start.get().is_some_and(|(origin, list)| {
                drag_counts(origin, position) || !list.contains(&position)
            });
            self.counted.set(counts);
        }
        self.counted.get()
    }
}

/// The messages being dragged from the list. GPUI starts a drag after a couple of
/// pixels, so its progress is kept to tell when it counts.
#[derive(Clone)]
struct DraggedMessages {
    /// The row it started on.
    row_id: i64,
    ids: Vec<i64>,
    /// The account they belong to: `None` for a selection across accounts, which
    /// has no folder in common.
    account_id: Option<i64>,
    progress: Rc<DragProgress>,
}

/// See [`RootView::selection_drag`].
struct SelectionDrag {
    /// No row is sent mail, which can't be moved.
    movable: bool,
    /// The account of every row; `None` when they differ.
    account_id: Option<i64>,
}

impl DraggedMessages {
    /// Sets the cursor once the drag counts. GPUI takes the drag out of the app while
    /// drawing its view, so this can't happen there.
    fn update_cursor(&self, position: Point<Pixels>, window: &mut Window, cx: &mut App) {
        let cursor = drag_cursor(DRAG_DRAWS_HAND);
        if self.progress.counts_at(position) && cx.active_drag_cursor_style() != Some(cursor) {
            cx.set_active_drag_cursor_style(cursor, window);
        }
    }

    /// Whether letting go at `position` on row `id` is really a click on it: the press
    /// moved enough for GPUI to call it a drag, which eats the click, but not enough to
    /// count as one.
    fn is_click_on(&self, id: i64, position: Point<Pixels>) -> bool {
        self.row_id == id && !self.progress.counts_at(position)
    }

    /// Whether they can be dropped on `folder_path` of `account_id` right now.
    fn can_drop_on(&self, account_id: i64, folder_path: &str, position: Point<Pixels>) -> bool {
        self.progress.counts_at(position)
            && self.account_id == Some(account_id)
            && !storage::is_manual_move_destination_forbidden(folder_path)
    }
}

/// Whether a drag draws its own closed hand: Windows has no such cursor (GPUI gives
/// it the arrow), so the system's is hidden and the hand painted in its place, as
/// browsers do.
const DRAG_DRAWS_HAND: bool = cfg!(target_os = "windows");
/// Size of the painted closed hand and of its outline, in pixels.
const DRAG_HAND_SIZE: f32 = 18.0;
const DRAG_HAND_OUTLINE_SIZE: f32 = 22.0;

/// The system cursor during a drag that counts.
fn drag_cursor(draws_hand: bool) -> CursorStyle {
    if draws_hand {
        CursorStyle::None
    } else {
        CursorStyle::ClosedHand
    }
}

/// Height of the card following the pointer, in pixels.
const DRAG_CARD_HEIGHT: f32 = 56.0;

/// How far inside the card's left edge and top edge the pointer sits, in pixels. Nearer
/// the top than the left, so the cursor's body hangs above the text rather than on it.
const DRAG_CARD_POINTER_INSET_X: f32 = 12.0;
const DRAG_CARD_POINTER_INSET_Y: f32 = 4.0;

/// Where the card goes for its top left corner to be just past the pointer, relative
/// to where GPUI places a drag: the pointer minus where the row was grabbed.
fn drag_card_origin(grab: Point<Pixels>) -> Point<Pixels> {
    point(
        grab.x - px(DRAG_CARD_POINTER_INSET_X),
        grab.y - px(DRAG_CARD_POINTER_INSET_Y),
    )
}

/// The row that follows the pointer: nothing until the drag counts.
struct DragPreview {
    progress: Rc<DragProgress>,
    /// Where the pointer holds the row, from its top left corner.
    grab: Point<Pixels>,
    width: Pixels,
    title: SharedString,
    subtitle: SharedString,
    draws_hand: bool,
}

impl Render for DragPreview {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        if !self.progress.counts_at(window.mouse_position()) {
            return div().into_any_element();
        }
        let colors = cx.theme().colors();
        let card = drag_card_origin(self.grab);
        let hand = |size: f32, color: Hsla| {
            svg()
                .absolute()
                .left(self.grab.x - px(size / 2.0))
                .top(self.grab.y - px(size / 2.0))
                .size(px(size))
                .path(IconName::DragHand.path())
                .text_color(color)
        };
        div()
            .relative()
            .child(
                v_flex()
                    .debug_selector(|| "drag-card".to_string())
                    .absolute()
                    .left(card.x)
                    .top(card.y)
                    .w(self.width)
                    .h(px(DRAG_CARD_HEIGHT))
                    .px_3()
                    .justify_center()
                    .gap_0p5()
                    .rounded_md()
                    .border_1()
                    .border_color(colors.border)
                    .bg(colors.elevated_surface_background)
                    .opacity(MESSAGE_DRAG_OPACITY)
                    .child(
                        div()
                            .debug_selector(|| "drag-card-title".to_string())
                            .child(
                                Label::new(self.title.clone())
                                    .weight(FontWeight::SEMIBOLD)
                                    .single_line(),
                            ),
                    )
                    // Without a line below (several messages), the title centers, clear
                    // of the pointer at the card's corner.
                    .when(!self.subtitle.is_empty(), |el| {
                        el.child(
                            Label::new(self.subtitle.clone())
                                .size(LabelSize::Small)
                                .single_line(),
                        )
                    }),
            )
            // As a system cursor: light with a dark outline, visible on anything.
            .when(self.draws_hand, |el| {
                el.child(hand(DRAG_HAND_OUTLINE_SIZE, gpui::black()))
                    .child(hand(DRAG_HAND_SIZE, gpui::white()))
            })
            .into_any_element()
    }
}

/// Rows of a mailbox the list holds at first. Never the whole folder (user decision):
/// about three screens of rows on a tall display, read in a few milliseconds whatever
/// the folder's size (see [`crate::store::ListRequest`]).
const LIST_WINDOW: usize = 100;

/// Screens of rows the list reads on once the user scrolls within a screen of the end
/// of what it holds, so scrolling never reaches it: three, for slack (user decision).
const LIST_GROWTH_SCREENS: usize = 3;

/// The fewest rows a screen counts as when the list grows: a short list (a filter, or
/// conversations folding many rows into few) still grows by a useful step.
const LIST_GROWTH_MIN_SCREEN: usize = 10;

/// How long a burst of sync events goes on before the app reloads what they changed.
const SYNC_RELOAD_DELAY: Duration = Duration::from_millis(250);

/// The reload after sync events: one at a time, coalescing the events of a burst.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum SyncReload {
    Idle,
    /// Waiting for the burst to settle: more events change nothing.
    Waiting,
    /// Reading in the background.
    Reading,
    /// Reading, and an event came meanwhile: read again once done.
    ReadingThenAgain,
}

/// A mailbox's rows being read off the UI thread (a large store; see
/// [`RootView::read_list_in_background`]).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct PendingList {
    /// Which read: a newer one replaces it.
    token: u64,
    /// The user moved to that mailbox: what it had selected comes back with its rows.
    restore: bool,
    /// The list was read here since: the read on its way only finishes showing the
    /// mailbox (see [`RootView::reload_list_rows`]).
    superseded: bool,
}

/// Builds the SQLite list query for the current sidebar selection or search.
fn mail_list_query(selection: &Selection, search: &str) -> MailListQuery {
    if !search.trim().is_empty() {
        MailListQuery::Search(search.to_string())
    } else {
        match selection {
            Selection::Global(global) => {
                MailListQuery::GlobalSystemFolder(db_seed::global_folder_path(*global).to_string())
            }
            Selection::Mailbox {
                account_id,
                folder_path,
            } => MailListQuery::AccountFolder {
                account_id: *account_id,
                folder_path: folder_path.clone(),
            },
        }
    }
}

/// The server folders behind a mailbox the user opens, as `(account, folder id)`: each is
/// synced at once, ahead of the folders still waiting in the background (Thunderbird
/// checks a folder when it is opened). Not the Inbox, which IDLE keeps current; Starred is
/// no folder of its own.
fn folders_to_sync(
    selection: &Selection,
    folders: &HashMap<i64, Vec<storage::Folder>>,
) -> Vec<(i64, i64)> {
    let mut found: Vec<(i64, i64)> = server_folders_of(selection, folders)
        .filter(|folder| folder.path != storage::system::INBOX)
        .map(|folder| (folder.account_id, folder.id))
        .collect();
    found.sort_unstable();
    found
}

/// The server folders `selection` lists: one, or a unified mailbox's in every account.
fn server_folders_of<'a>(
    selection: &'a Selection,
    folders: &'a HashMap<i64, Vec<storage::Folder>>,
) -> impl Iterator<Item = &'a storage::Folder> {
    let (account, path) = match selection {
        Selection::Global(global) => (None, db_seed::global_folder_path(*global)),
        Selection::Mailbox {
            account_id,
            folder_path,
        } => (Some(*account_id), folder_path.as_str()),
    };
    folders
        .iter()
        .filter(move |(id, _)| account.is_none_or(|account| account == **id))
        .flat_map(|(_, list)| list)
        .filter(move |folder| folder.path == path && folder.remote_name.is_some())
}

/// What "Get mail" asks of an account: a sync on the connection it has while it works
/// (no new sign-in; the worker reconnects once by itself if that connection died),
/// a fresh connection when it is offline or stopped, as Thunderbird's "Get Messages"
/// retries a failed account at once.
fn get_mail_command(status: Option<&AccountStatus>) -> Command {
    match status {
        Some(
            AccountStatus::Connecting | AccountStatus::Syncing { .. } | AccountStatus::Idle { .. },
        ) => Command::SyncNow,
        _ => Command::Reconnect,
    }
}

/// How long an Inbox checked may go unchecked before the window coming to the front
/// checks it again: switching windows back and forth costs nothing.
const STALE_INBOX_SECS: i64 = 60;

/// What the main window coming to the front asks of an account: its Inbox, when last
/// checked over a minute ago (IDLE may have missed mail, or its connection died while
/// the computer slept), as Apple Mail and the Gmail app check when brought forward; a
/// fresh try when offline and waiting a minute or more for the next one (the network
/// may be back: the user is). Nothing while it syncs, after a refused sign-in or an
/// error (those wait for the user), or without a server Inbox.
fn activation_command(
    status: Option<&AccountStatus>,
    inbox: Option<i64>,
    now: i64,
) -> Option<Command> {
    match status? {
        AccountStatus::Idle { last_sync } if now - last_sync >= STALE_INBOX_SECS => {
            inbox.map(Command::SyncFolder)
        }
        // A shorter wait ends soon by itself; a reconnect restarts the back-off, so
        // switching windows can't make it try more than once a minute or so.
        AccountStatus::Offline { retry_in_secs, .. }
            if *retry_in_secs >= STALE_INBOX_SECS as u64 =>
        {
            Some(Command::Reconnect)
        }
        _ => None,
    }
}

/// Whether a folder never synced is still downloading: its account's worker is at
/// work. Offline, or stopped by an error, nothing is on its way.
fn folder_downloading(unsynced: bool, status: Option<&AccountStatus>) -> bool {
    unsynced
        && matches!(
            status,
            Some(
                AccountStatus::Connecting
                    | AccountStatus::Syncing { .. }
                    | AccountStatus::Idle { .. }
            )
        )
}

/// Whether the folder `query` lists a message of `account_id` filed in `folders_csv`;
/// `false` for a search. Starred leaves out the Trash, as its list does.
fn query_lists(query: &MailListQuery, account_id: i64, folders_csv: &str) -> bool {
    let in_folder = |path: &str| {
        storage::message_has_folder(folders_csv, path)
            && (path != storage::system::FLAGGED
                || !storage::message_has_folder(folders_csv, storage::system::TRASH))
    };
    match query {
        MailListQuery::GlobalSystemFolder(path) => in_folder(path),
        MailListQuery::AccountFolder {
            account_id: owner,
            folder_path,
        } => *owner == account_id && in_folder(folder_path),
        MailListQuery::Search(_) | MailListQuery::SearchInFolders { .. } => false,
    }
}

/// What an action on a whole mailbox listed by conversation runs on: every message of
/// `messages` (newest first) that `filter` keeps, and the rows among them, the newest
/// of each conversation, as the list groups them.
fn mailbox_action_targets(
    mut messages: Vec<MessageListItem>,
    filter: ListFilter,
) -> (Vec<i64>, HashSet<i64>) {
    messages.retain(|message| filter.matches(message));
    let ids = messages.iter().map(|message| message.id).collect();
    Conversations::group(&mut messages);
    let rows = messages.iter().map(|message| message.id).collect();
    (ids, rows)
}

/// What Select All took of a mailbox the list holds only part of.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct AllSelected {
    /// The newest message then: mail stored since isn't part of it.
    upto: i64,
    /// How many messages it took.
    count: usize,
}

/// An in-flight fold (collapse/expand) animation for one sidebar account.
#[derive(Debug, Clone, Copy)]
struct FoldAnim {
    /// True while collapsing (animating closed); false while expanding.
    collapsing: bool,
    /// Unique token used to (re)key the GPUI animation so it replays on every
    /// toggle, and to let a stale finalize timer detect a newer toggle.
    token: u64,
}

fn mailbox_icon(kind: MailboxKind) -> IconName {
    match kind {
        MailboxKind::Inbox => IconName::Inbox,
        MailboxKind::Drafts => IconName::Drafts,
        MailboxKind::Sent => IconName::Sent,
        MailboxKind::Junk => IconName::Junk,
        MailboxKind::Trash => IconName::Trash,
        MailboxKind::Archive => IconName::Archive,
        MailboxKind::Custom => IconName::Folder,
    }
}

fn global_mailbox_icon(kind: GlobalMailbox) -> IconName {
    match kind {
        GlobalMailbox::Inbox => IconName::Inbox,
        GlobalMailbox::Flagged => IconName::Star,
        GlobalMailbox::Drafts => IconName::Drafts,
        GlobalMailbox::Sent => IconName::Sent,
    }
}

/// A right-pointing chevron rendered from an SVG (so it can be rotated, unlike
/// the font-glyph icons) at the given color, rotated `angle` radians about its
/// center. 0 points right (collapsed); `FRAC_PI_2` points down (expanded).
fn chevron_svg(color: Hsla, angle: f32) -> Svg {
    svg()
        .w(px(CHEVRON_ICON))
        .h(px(CHEVRON_ICON))
        .text_color(color)
        .path(ui::CHEVRON_RIGHT)
        .with_transformation(Transformation::rotate(radians(angle)))
}

/// Memoization key for the reader: the inputs that affect the rendered HTML
/// document. When unchanged between renders (e.g. across animation frames)
/// the body is not re-sanitized nor re-parsed.
#[derive(Clone, Copy, PartialEq)]
struct ReaderSignature {
    selected: i64,
    colors: DocumentColors,
    /// Remote content loads (always, or allowed for this message).
    remote: bool,
}

/// Bodies from this size on are built on a background thread. Smaller ones take
/// under ~4 ms (1.4 ms at the median), built right away; at ~110 KB a body takes
/// 11–16 ms, more than a frame at 120 Hz, which the UI thread can't spare.
const BACKGROUND_BUILD_BYTES: usize = 32 * 1024;

/// How long a background build keeps the previous page on screen before the
/// reader says it is preparing: most finish well within it, and swapping straight
/// to the new page doesn't flash the placeholder.
const PREPARING_PLACEHOLDER_DELAY: Duration = Duration::from_millis(150);

/// Longest a first layout can take before the message opens as text.
const UI_LAYOUT_LIMIT: std::time::Duration = std::time::Duration::from_secs(2);
const BACKGROUND_LAYOUT_LIMIT: std::time::Duration = std::time::Duration::from_secs(30);

/// Most of a plain-text body the reader shows. Text costs over 100 times its size to lay
/// out, and a body can have 256 MB. Gmail clips bodies at about 102 KB; Thunderbird shows
/// everything and hangs for minutes. Replying and forwarding use the whole body.
const MAX_SHOWN_TEXT_BYTES: usize = 2 << 20;

/// What the reader shows of a plain-text body: up to the last line that fits, or to the
/// limit if the last line is long. `None` when it all fits.
pub(crate) fn clipped_text(text: &str) -> Option<&str> {
    if text.len() <= MAX_SHOWN_TEXT_BYTES {
        return None;
    }
    let mut end = MAX_SHOWN_TEXT_BYTES;
    while !text.is_char_boundary(end) {
        end -= 1;
    }
    // A line break far back isn't worth losing the rest: `ok` before a line of 3 MB.
    const NEAR_THE_END: usize = 64 << 10;
    Some(match text[..end].rfind('\n') {
        Some(line_end) if end - line_end <= NEAR_THE_END => &text[..line_end],
        _ => &text[..end],
    })
}

/// The reader's zoom popover, open for `message` below `position`.
struct ReaderZoomMenu {
    message: i64,
    position: Point<Pixels>,
    focus: FocusHandle,
    /// Where the focus was before: it goes back there when the popover closes.
    focus_before: Option<FocusHandle>,
}

/// The magnifier of the zoom button, which says which way the page is zoomed.
fn reader_zoom_icon(zoom: f32) -> IconName {
    if zoom < 1.0 {
        IconName::ZoomOut
    } else {
        IconName::ZoomIn
    }
}

/// Whether a page zoom is 100%.
fn is_actual_size(zoom: f32) -> bool {
    (zoom - 1.0).abs() < 0.001
}

/// Everything a reader document is made from, so it can be built on any thread.
struct ReaderJob {
    message: i64,
    colors: DocumentColors,
    body: MessageBody,
    remote: bool,
    crashed: bool,
    selection_color: [u8; 4],
    /// Expected layout width: the first layout at the real one is then cheap.
    width: f32,
}

/// A reader document ready to be shown.
struct BuiltReader {
    message: i64,
    document: DetachedDocument,
    notice: Option<ReaderNotice>,
    blocked_images: usize,
}

impl ReaderJob {
    fn runs_in_background(&self) -> bool {
        let (MessageBody::Html(body) | MessageBody::Text(body)) = &self.body;
        body.len() >= BACKGROUND_BUILD_BYTES
    }

    /// Sanitizes, themes, parses and lays out the body. A message that crashed
    /// the renderer, or that it refuses (too deep), becomes plain text.
    fn build(self) -> BuiltReader {
        let options = || DocumentOptions {
            appearance: if self.colors.is_dark() {
                PageAppearance::Dark
            } else {
                PageAppearance::Light
            },
            selection_color: Some(self.selection_color),
            dark_page: self.colors.dark_page(),
            resources: html_view::Resources::new().allow_remote(self.remote),
            ..Default::default()
        };
        let as_plain = || match &self.body {
            MessageBody::Html(html) => MessageBody::Text(plain_text(html).into()),
            text => text.clone(),
        };
        // True when the text had to be clipped; the message then says so, unless it already
        // explains why this is text at all.
        let clip = |body: MessageBody| match &body {
            MessageBody::Text(text) => match clipped_text(text) {
                Some(shown) => (MessageBody::Text(shown.to_string().into()), true),
                None => (body, false),
            },
            MessageBody::Html(_) => (body, false),
        };
        let too_many_tags =
            matches!(&self.body, MessageBody::Html(html) if has_too_many_tags(html));
        let mut notice = match (&self.body, self.crashed, too_many_tags) {
            (MessageBody::Html(_), true, _) => Some(ReaderNotice::Crashed),
            (_, _, true) => Some(ReaderNotice::Unrenderable),
            _ => None,
        };
        let (shown, clipped) = if notice.is_some() {
            clip(as_plain())
        } else {
            clip(self.body.clone())
        };
        if clipped && notice.is_none() {
            notice = Some(ReaderNotice::Clipped);
        }
        let rendered = email_document(self.colors, &shown, self.remote);
        if rendered.refused {
            notice = Some(ReaderNotice::Unrenderable);
        }
        let mut document = match HtmlDocument::try_parse(&rendered.html, options()) {
            Ok(document) => document,
            Err(RenderError::TooDeep { .. } | RenderError::TooComplex) => {
                notice = Some(ReaderNotice::Unrenderable);
                let fallback = email_document(self.colors, &clip(as_plain()).0, false);
                HtmlDocument::parse(&fallback.html, options())
            }
        };
        // A last resort, as nothing else stops a hang: longer where it blocks nothing.
        let limit = if self.runs_in_background() {
            BACKGROUND_LAYOUT_LIMIT
        } else {
            UI_LAYOUT_LIMIT
        };
        if !document.prepare_within(self.width, limit) {
            notice = Some(ReaderNotice::Unrenderable);
            let fallback = email_document(self.colors, &clip(as_plain()).0, false);
            document = HtmlDocument::parse(&fallback.html, options());
            document.prepare(self.width);
        }
        BuiltReader {
            message: self.message,
            document: DetachedDocument::new(document),
            blocked_images: if notice.is_some() {
                0
            } else {
                rendered.blocked_images
            },
            notice,
        }
    }
}

/// Why the reader shows a message as plain text.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum ReaderNotice {
    /// The renderer refused it (`RenderError`).
    Unrenderable,
    /// It is plain text too long to show whole (see [`MAX_SHOWN_TEXT_BYTES`]).
    Clipped,
    /// The app closed while rendering it last time (see [`CrashGuard`]).
    Crashed,
}

/// A reader context menu: where it was summoned and what it applies to.
struct ReaderMenu {
    position: Point<Pixels>,
    hit: HitInfo,
    has_selection: bool,
}

/// The attachment chip menu (Open / Save As… / Save to Downloads): where it
/// was summoned and which attachment it acts on.
struct AttachmentMenu {
    position: Point<Pixels>,
    attachment: AttachmentRow,
}

/// How long a message stays open before it counts as read: a quick look through the list
/// leaves it unread.
const MARK_READ_DELAY: Duration = Duration::from_millis(2500);

/// Folders a Move menu shows before it scrolls.
const MOVE_MENU_VISIBLE_FOLDERS: usize = 12;
/// Height of everything in a Move menu but its rows: padding, border, separator, and the
/// margins it keeps from the window.
const MOVE_MENU_CHROME_HEIGHT: f32 = 35.0;

/// How many folders a Move menu shows with `fixed` rows below them, in a window of
/// `height`: [`MOVE_MENU_VISIBLE_FOLDERS`], or what fits, but never too few to use.
fn move_menu_visible_folders(height: Pixels, fixed: usize) -> usize {
    let row = f32::from(ui::MENU_ENTRY_HEIGHT);
    let room = f32::from(height) - MOVE_MENU_CHROME_HEIGHT - row * fixed as f32;
    ((room / row).floor().max(3.0) as usize).min(MOVE_MENU_VISIBLE_FOLDERS)
}

/// How long the folders of the row menu outlast the mouse leaving Move: on its way to
/// them, the mouse can cross the entries below.
const ROW_MENU_FOLDERS_LINGER: Duration = Duration::from_millis(250);

/// The right-click menu of a mailbox in the sidebar.
struct FolderMenu {
    position: Point<Pixels>,
    /// `None` for a unified mailbox, which belongs to no account.
    account_id: Option<i64>,
    path: String,
    name: SharedString,
    /// Read once, on opening: a folder may list thousands.
    has_unread: bool,
    has_messages: bool,
}

impl FolderMenu {
    /// The messages of the mailbox.
    fn query(&self) -> MailListQuery {
        match self.account_id {
            Some(account_id) => MailListQuery::AccountFolder {
                account_id,
                folder_path: self.path.clone(),
            },
            None => MailListQuery::GlobalSystemFolder(self.path.clone()),
        }
    }
}

/// What the folder dialog is for.
#[derive(Clone, Debug, PartialEq)]
enum FolderDialogKind {
    /// A new folder, inside the one at `parent_path` if given.
    Create {
        parent_path: Option<String>,
    },
    Rename {
        path: String,
    },
}

/// The dialog asking for the name of a folder.
struct FolderDialog {
    account_id: i64,
    kind: FolderDialogKind,
    /// The display name of the folder it is in: the dialog asks only for its own name.
    parent: Option<String>,
    input: Entity<TextInput>,
    error: Option<Key>,
}

/// What is wrong with `name` for a folder inside `parent`, among `folders`, leaving out
/// the one being renamed; `None` when it will do.
fn folder_name_problem(
    name: &str,
    parent: Option<&str>,
    folders: &[storage::Folder],
    renaming: Option<&str>,
    delimiters: &[String],
) -> Option<Key> {
    if name.is_empty() {
        return Some(Key::FolderNameEmpty);
    }
    // On the server it would make a level of its own, and another folder than the one asked.
    let splits = |delimiter: &String| !delimiter.is_empty() && name.contains(delimiter.as_str());
    if name.contains(FOLDER_LEVEL_SEPARATOR) || delimiters.iter().any(splits) {
        return Some(Key::FolderNameSlash);
    }
    let full = child_display_name(parent, name);
    // On the next folder list it would pass for that system folder and take its place. With
    // none of that kind it may well be how the account gets one, as with a Trash; the kinds
    // that are never folders of their own would just never show.
    let separator = FOLDER_LEVEL_SEPARATOR.to_string();
    let taken = |path: &str| folders.iter().any(|folder| folder.path == path);
    let reserved = match mail_core::role_from_name(&full, Some(separator.as_str())) {
        None | Some(FolderRole::Custom) => false,
        Some(FolderRole::Inbox | FolderRole::Flagged | FolderRole::Important) => true,
        Some(FolderRole::Sent) => taken(storage::system::SENT),
        Some(FolderRole::Drafts) => taken(storage::system::DRAFTS),
        Some(FolderRole::Trash) => taken(storage::system::TRASH),
        Some(FolderRole::Junk) => taken(storage::system::JUNK),
        Some(FolderRole::Archive | FolderRole::All) => taken(storage::system::ARCHIVE),
    };
    if reserved {
        return Some(Key::FolderNameReserved);
    }
    let full = full.to_lowercase();
    folders
        .iter()
        .filter(|folder| Some(folder.path.as_str()) != renaming)
        .any(|folder| folder.display_name.to_lowercase() == full)
        .then_some(Key::FolderNameTaken)
}

/// The right-click menu of a list row. It holds the focus while open, so the list's
/// keys can't act on another message behind it. The app's other shortcuts act on what
/// the menu is about: see [`RootView::shortcut_context`].
struct RowMenu {
    position: Point<Pixels>,
    /// The row clicked: the menu acts on the selection if that row is part of it,
    /// otherwise on the row alone. See [`RootView::row_menu_context`].
    id: i64,
    focus: FocusHandle,
    /// The folders of Move are showing beside the menu.
    choosing_folder: bool,
    /// Where the Move entry is, to put the folders beside it.
    move_entry_bounds: Rc<Cell<Option<Bounds<Pixels>>>>,
    /// The mouse is on the Move entry, or on the folders.
    over_move_entry: bool,
    over_folders: bool,
    /// Closes the folders after the mouse left them: see [`ROW_MENU_FOLDERS_LINGER`].
    folders_close: Option<Task<()>>,
    /// The window has been in the foreground since the menu opened. A right-click can
    /// open it on a window that is still in the background.
    window_was_active: bool,
}

/// The reader's find bar: query field and the current match.
struct FindBar {
    input: Entity<TextInput>,
    /// Number of matches of the current query.
    count: usize,
    /// Index of the selected match (`< count` when there are matches).
    current: usize,
    _observation: Subscription,
}

/// The first unread row after `current`, going on from the top; from the top with none.
fn next_unread(rows: &[MessageListItem], current: Option<i64>) -> Option<i64> {
    let start = current
        .and_then(|id| rows.iter().position(|row| row.id == id))
        .map_or(0, |ix| ix + 1);
    let (before, after) = rows.split_at(start);
    after
        .iter()
        .chain(before)
        .find(|row| row.unread && Some(row.id) != current)
        .map(|row| row.id)
}

/// Index of the find match after moving `step` (±1) from `current` among
/// `count` matches, wrapping around both ends.
fn step_match(current: usize, count: usize, step: isize) -> usize {
    if count == 0 {
        return 0;
    }
    (current as isize + step).rem_euclid(count as isize) as usize
}

/// Text selection highlight of the reader (RGBA). Over a light page it is the
/// accent already blended with the page and fully opaque: a translucent fill
/// lowers the window's own alpha where it paints, and on a translucent window
/// the dark desktop then shows through a white page, turning it dark blue.
/// Text is painted after it, so opaque hides nothing. A dark page stays
/// translucent to keep dark text on white blocks of the message readable.
fn reader_selection_color(accent: Hsla, page: Hsla) -> [u8; 4] {
    let tint = accent.opacity(0.35);
    let color = if page.l > 0.5 { page.blend(tint) } else { tint };
    let rgba: gpui::Rgba = color.into();
    let channel = |value: f32| (value.clamp(0.0, 1.0) * 255.0).round() as u8;
    [
        channel(rgba.r),
        channel(rgba.g),
        channel(rgba.b),
        channel(rgba.a),
    ]
}

/// Application state.
pub struct RootView {
    /// The mail data: the only way to the database, and the snapshot of accounts,
    /// folders and counts that drawing reads (see [`crate::store`]).
    store: MailStore,
    /// The sidebar and the message list, drawn as cached views (see [`Pane`]);
    /// made on the first frame that shows them.
    sidebar_pane: Option<Entity<Pane>>,
    list_pane: Option<Entity<Pane>>,
    /// Verified brand logos for the reader's avatar, found off the UI thread.
    brand_logos: crate::brand_logos::BrandLogos,
    /// Background sync engine. `None` until [`Self::start_mail`] (and in
    /// unit tests, which never touch the network).
    mail: Option<MailService>,
    /// Accounts that could not start syncing (no keychain secret, …).
    account_start_errors: HashMap<i64, StartError>,
    /// Where the coalesced reload after sync events is.
    reload: SyncReload,
    /// The list's rows being read off the UI thread, if any.
    pending_list: Option<PendingList>,
    /// The token of the last background list read started.
    list_read_token: u64,
    /// How many of the mailbox's newest rows the list holds (see [`LIST_WINDOW`]).
    list_limit: usize,
    /// Whether the mailbox has rows past those the list holds.
    list_more: bool,
    /// What the mailbox holds (as filtered) when the list holds only part of it.
    list_total: Option<usize>,
    /// The newest message stored when the list's rows were read: Select All stops
    /// there, as mail stored since never showed (see [`ListRows::newest`]).
    list_newest: Option<i64>,
    /// Select All took the whole mailbox, not only the rows held: every row the list
    /// reads comes selected, and an action on the selection acts on all the mailbox
    /// held then, as Thunderbird's Select All does.
    all_selected: Option<AllSelected>,
    /// Short-lived status bar note (message sent, send failed, …) and the
    /// token of the timer that clears it.
    status_note: Option<SharedString>,
    status_note_seq: u64,
    undo: UndoHistory,
    /// The "unsent" panel above the status bar is open.
    unsent_panel_open: bool,
    /// Rows of the list column: messages, or the newest of each conversation.
    list_messages: Vec<MessageListItem>,
    /// The messages of the rows that are conversations.
    conversations: Conversations,
    /// The conversation of the message in the reader, oldest first, from every folder.
    /// Empty when there is only that one.
    open_conversation: Vec<MessageListItem>,
    /// The message of the conversation in the reader, when it isn't the row's own.
    open_in_conversation: Option<i64>,
    pub(crate) conversation_view: bool,
    conversation_scroll: ScrollHandle,
    /// Full body of the selected message (for the reader).
    selected_detail: Option<MessageDetail>,
    /// Current sidebar selection (a global mailbox or an account folder).
    selected_mailbox: Selection,
    /// Indices of the accounts whose mailbox list is collapsed (target state).
    collapsed_accounts: HashSet<usize>,
    /// Fold animations currently playing, keyed by account index. An entry is
    /// present only while the collapse/expand transition is in flight.
    fold_anim: HashMap<usize, FoldAnim>,
    /// Monotonic counter handing out unique [`FoldAnim`] tokens.
    fold_seq: u64,
    /// Id of the message selected in the list.
    selected_message_id: Option<i64>,
    /// Whether the accounts sidebar is visible (toggled from the toolbar).
    show_sidebar: bool,
    /// User-adjustable width of the accounts/folders sidebar.
    sidebar_width: Pixels,
    /// The width the user chose; [`Self::sync_layout`] narrows `sidebar_width` from
    /// it for the moment only, so a smaller window or a zoom doesn't cost it.
    preferred_sidebar_width: Pixels,
    /// User-adjustable width of the message list.
    list_width: Pixels,
    /// As [`Self::preferred_sidebar_width`], for `list_width`.
    preferred_list_width: Pixels,
    /// Whether the window is currently below `NARROW_BREAKPOINT`. When narrow the
    /// sidebar is collapsed and, if reopened, floats over the content.
    narrow: bool,
    /// Live window width, tracked at render time. Used to decide toolbar layout
    /// (e.g. collapsing the search field into an icon when space is tight).
    window_width: Pixels,
    /// Last observed windowed (non-maximized) position and size of the main
    /// window, tracked at render time and persisted so it reopens where/how the
    /// user left it. While maximized these keep the pre-maximize values (the
    /// restore target), so we never persist the full-screen frame.
    window_origin: Point<Pixels>,
    window_size: Size<Pixels>,
    /// Whether the window is currently maximized (macOS: zoomed). Persisted so the
    /// app reopens maximized.
    maximized: bool,
    /// Last observed maximized frame. Persisted so the window can open directly at
    /// this size when reopening maximized (avoids the macOS zoom flicker).
    max_origin: Point<Pixels>,
    max_size: Size<Pixels>,
    /// Monotonic counter handing out tokens for the debounced settings save, so a
    /// burst of changes (e.g. a live drag) only writes the file once it settles.
    save_seq: u64,
    /// Gate that suppresses persistence during startup. It is flipped on shortly
    /// after launch, once the initial window state (including a restored maximize)
    /// has settled, so the opening sequence never overwrites the saved sizes.
    persist_ready: bool,
    /// Where settings are written; a field so tests can keep off the real profile.
    config_file: Option<std::path::PathBuf>,
    /// Gate that holds the UI behind a plain background until the window has
    /// reached its final size. On Windows the maximize-on-open is asynchronous and
    /// the `WM_SIZE` that grows GPUI's cached viewport can be lost during the busy
    /// open sequence, so laying out immediately would size the UI to the small
    /// base viewport (leaving the maximized window mostly empty). We start `false`
    /// there and flip it once the viewport matches the real window size; every
    /// other platform starts ready.
    content_ready: bool,
    /// Set on mouse-down in the draggable toolbar; the actual window move only
    /// starts once the cursor leaves a small threshold around [`Self::drag_start`],
    /// so plain clicks (and their sub-pixel jitter) never start a drag — which
    /// matters because starting a drag also un-maximizes the window.
    should_move: bool,
    /// Cursor position captured on the toolbar mouse-down, used as the origin for
    /// the drag threshold.
    drag_start: Point<Pixels>,
    /// Window top-left captured on the toolbar mouse-down. If the window's origin
    /// later differs, the window has actually moved (e.g. a slow native title-bar
    /// drag where the cursor barely moves relative to the window), which also
    /// triggers the drag/un-maximize even if the cursor threshold wasn't reached.
    drag_anchor: Point<Pixels>,
    /// Destination URL of the link currently under the cursor in the reader
    /// (empty when none). Shown centered in the status bar.
    hovered_link: String,
    /// Page zoom of the messages the user zoomed this session. One message's zoom says
    /// nothing about the next one's, so those at 100% have no entry.
    reader_zooms: HashMap<i64, f32>,
    /// The zoom icon's popover, while open.
    reader_zoom_menu: Option<ReaderZoomMenu>,
    /// The message whose document the reader view holds. Not the selection: that moves
    /// first, and the view shows the previous message until the new document arrives.
    reader_document: Option<i64>,
    /// Handle to the separate settings window while it is open (like Zed, the
    /// preferences live in their own window). `None` when it has never been
    /// opened or was closed.
    settings_window: Option<WindowHandle<SettingsView>>,
    /// A settings window was asked for and opens once this update returns.
    settings_window_opening: bool,
    /// Handle to the separate compose window while it is open. `None` when it
    /// has never been opened or was closed.
    /// The compose windows, the last opened at the end.
    compose_windows: Vec<WindowHandle<ComposeView>>,
    /// When a draft last made the worker of its account upload it.
    draft_pushed: Option<Instant>,
    /// Signature edits waiting to be written, the latest of each with its generation.
    signature_writes: std::collections::BTreeMap<i64, (u64, String, RichDocument)>,
    /// The generation of each signature's latest edit: a write of an older one is
    /// skipped (a newer one was written, or will be).
    signature_latest: HashMap<i64, u64>,
    signature_generation: u64,
    /// Writes `signature_writes` one at a time; `None` while there's nothing to write.
    signature_writer: Option<Task<()>>,
    /// Last observed position and size of the compose window, persisted so it
    /// reopens where/how the user left it.
    compose_origin: Point<Pixels>,
    compose_size: Size<Pixels>,
    /// Scroll handle (virtualized `uniform_list`) + scrollbar state for the
    /// message list.
    list_scroll: UniformListScrollHandle,
    list_scrollbar: Option<Entity<ScrollbarState>>,
    reader_v_scrollbar: Option<Entity<ScrollbarState>>,
    reader_h_scrollbar: Option<Entity<ScrollbarState>>,
    list_filter: ListFilter,
    /// Where the filter button's menu is open.
    filter_menu: Option<Point<Pixels>>,
    /// Where the Move button's menu is open.
    move_menu: Option<Point<Pixels>>,
    folder_menu: Option<FolderMenu>,
    folder_dialog: Option<FolderDialog>,
    /// Which accounts lost their sign-in, and whether the user put it off.
    sign_in_alerts: SignInAlerts,
    /// Asks the user to update now or later (see `update_dialog`); attached at startup.
    update_dialog: Option<Entity<UpdateDialog>>,
    /// What runs as BGMail quits (`schedule_quit_then`, e.g. the relaunch into an
    /// update), kept while held mail goes out first; a draft that keeps BGMail open drops it.
    quit_then: Option<crate::BeforeQuit>,
    /// Held mail is going out, and BGMail quits after it: another quit joins this one
    /// (its `before_quit` runs too) instead of cutting the sending short.
    quit_pending: bool,
    /// The scrolling folders of a Move menu, of the toolbar or of a row: one is open at a
    /// time.
    move_menu_scroll: ScrollHandle,
    move_menu_scrollbar: Option<Entity<ScrollbarState>>,
    /// The open right-click menu of a list row.
    row_menu: Option<RowMenu>,
    /// The focus handle of the last row menu and what had the focus when it opened,
    /// to give it back on closing (as Zed's `ContextMenu` does).
    row_menu_focus_return: Option<(FocusHandle, Option<FocusHandle>)>,
    /// Rows of a selection of two or more, in list order. While it is set,
    /// `selected_message_id` is `None`: the reader has no single message.
    multi_selection: Vec<i64>,
    /// Message the reader shows for a multiple selection (the row picked last).
    /// Apart from `selected_detail`, so single-message commands stay off and
    /// looking at it doesn't mark it read.
    multi_preview: Option<MessageDetail>,
    /// Fixed end of a Shift selection and the end that moves.
    selection_anchor: Option<i64>,
    selection_focus: Option<i64>,
    /// What each mailbox had selected, for coming back to it (this session only).
    remembered_selections: HashMap<Selection, RememberedSelection>,
    /// Message whose recipients show in full.
    expanded_recipients: Option<i64>,
    /// The reader recipient under the pointer, by its place in the line. Kept here
    /// because a hover style can't recolor text: it is laid out before the hover
    /// is known.
    hovered_recipient: Option<usize>,
    /// Row under the mouse, whose text makes room for its action buttons.
    hovered_row: Option<i64>,
    /// Focus of the message list (key context `MessageList`: arrows/j/k move
    /// the selection, Delete trashes, and Backspace on macOS). Created on first render.
    list_focus: Option<FocusHandle>,
    /// Focus of the open message's body area, drawn whenever a message is open: it
    /// keeps the keyboard while the page that had it isn't drawn (see
    /// [`RootView::misplaced_focus`]).
    reader_area_focus: Option<FocusHandle>,
    /// User-facing (non-inline) attachments of the selected message; empty
    /// until its body is downloaded.
    attachments: Vec<AttachmentRow>,
    /// Open attachment chip menu.
    attachment_menu: Option<AttachmentMenu>,
    /// Scroll handle + scrollbar state for the sidebar.
    sidebar_scroll: ScrollHandle,
    sidebar_scrollbar: Option<Entity<ScrollbarState>>,
    /// Native HTML view showing the selected message's body (`html_view`:
    /// Blitz layout painted by GPUI). Created on first use.
    reader_view: Option<Entity<HtmlView>>,
    /// Subscription to the reader's events (hovered/clicked links, menus).
    _reader_subscription: Option<Subscription>,
    /// Context menu opened by a secondary click in the reader.
    reader_menu: Option<ReaderMenu>,
    /// Find bar of the reader, while open.
    find_bar: Option<FindBar>,
    /// The message waiting to count as read, and what marks it after
    /// [`MARK_READ_DELAY`]: opening another replaces it.
    pending_read: Option<(i64, Task<()>)>,
    /// What the user marked unread with the button: it comes back on screen without
    /// counting as read, until it is opened again.
    kept_unread: HashSet<i64>,
    /// Why the current message is shown as plain text, if it is.
    reader_notice: Option<ReaderNotice>,
    /// Large messages the user chose to show formatted anyway.
    /// Messages whose rendering crashed the app (shown as plain text).
    crashed_messages: HashSet<i64>,
    /// Marker of the message being rendered (crash-loop protection).
    crash_guard: CrashGuard,
    /// Marks the formatted quote a reply window renders (see [`QuotedOriginal`]).
    quote_guard: CrashGuard,
    /// The formatted render of the message the reader shows (see [`CrashGuard`]).
    reader_mark: Option<RenderMark>,
    /// The database was damaged and started over, which the first frame reports.
    pub(crate) database_replaced: bool,
    /// Inputs that last produced the reader document (selected message and the
    /// colors it was themed with). Used to skip re-parsing the body on every
    /// render when nothing that affects the document has changed.
    last_reader_sig: Option<ReaderSignature>,
    /// A large message is being built in the background.
    reader_preparing: bool,
    /// The build has taken longer than [`PREPARING_PLACEHOLDER_DELAY`]: the reader
    /// says it is preparing instead of keeping the previous page.
    reader_placeholder: bool,
    /// The build whose [`PREPARING_PLACEHOLDER_DELAY`] runs: the first of the builds
    /// that kept the page on screen. One replacing it keeps its deadline, or arrowing
    /// through large messages would keep an older message's page there indefinitely.
    reader_placeholder_token: u64,
    /// Identifies the newest reader build; older ones are dropped when done.
    reader_build_token: u64,
    /// Desktop notifications for new mail (Settings ▸ Notifications).
    pub(crate) notifications_enabled: bool,
    /// Automatic update checks (Settings ▸ General ▸ Updates).
    pub(crate) auto_update: bool,
    /// Persisted "load remote content" preference. Remote content needs
    /// networking (Stage 3), so it is kept but not offered or applied yet.
    pub(crate) load_remote_images: bool,
    /// Messages whose remote images the user loaded this session.
    remote_allowed: HashSet<i64>,
    /// Where the menu of the privacy shield is open.
    shield_menu: Option<Point<Pixels>>,
    /// The ways out of the list the message in the reader came from.
    reader_unsubscribe: Vec<Unsubscribe>,
    /// Lists left this session, by the message that showed them.
    unsubscribed: HashSet<i64>,
    /// Whether the reader always paints the message body on a white background
    /// (dark text), ignoring the app theme. Persisted; off by default.
    pub(crate) reader_white_background: bool,
    /// Whether the compose message body uses a white background. Persisted; off
    /// by default.
    pub(crate) compose_white_background: bool,
    /// Seconds a sent message is held for the send to be undone.
    pub(crate) undo_send_secs: u32,
    /// Persisted copy of the UI language, a global like the theme.
    language: Language,
    /// Zoom of the whole app, applied to every window it opens.
    ui_scale: f32,
    /// Persisted copy of the theme choice (the theme itself is an app global,
    /// which the settings snapshot can't read).
    light_theme: bool,
    /// Whether the first-run setup is over; see `onboarding::needs_onboarding`.
    onboarding_completed: bool,
    /// The running first-run setup, created on first render (needs a context).
    onboarding: Option<Entity<crate::onboarding::OnboardingView>>,
    /// How many remote images were blocked in the current message (the privacy
    /// shield shows while non-zero). Recomputed when the document rebuilds.
    content_blocked_count: usize,
    /// Toolbar search field. Created lazily on first render.
    search_input: Option<Entity<TextInput>>,
    /// When the toolbar is narrow the search field collapses to an icon; this
    /// flag keeps it expanded after the user clicks that icon.
    search_force_expanded: bool,
    /// Last search query applied to the message list.
    last_search_query: String,
    server_search: ServerSearch,
    /// Token for the delayed search application. New keystrokes invalidate older
    /// timers so only the latest query reloads the list.
    search_debounce_seq: u64,
    /// The folders the search is limited to, as of the last reload of the list: asking
    /// on every frame would go through all the folders each time.
    active_scope_folders: Vec<String>,
    /// The search field's change of width, once it has grown for the first time.
    search_growth: Option<SearchGrowth>,
    /// Sidebar selection restored when the search box is cleared.
    pre_search_mailbox: Option<Selection>,
    /// Command palette state (rendered as an in-window overlay — see
    /// [`command_palette_overlay`]).
    pub(crate) command_palette: Option<CommandPaletteState>,
    /// Focus the palette search field once after open.
    command_palette_focus_pending: bool,
}

/// A list row as a detail with no body, for deciding what can be done with it: the
/// commands only look at its folders and flags, and reading the body of a message
/// nobody opened could take megabytes per frame of an open menu.
fn detail_of_row(row: &MessageListItem) -> MessageDetail {
    MessageDetail {
        id: row.id,
        account_id: row.account_id,
        sender: row.sender.clone(),
        sender_email: row.sender_email.clone(),
        subject: row.subject.clone(),
        plain_text: String::new(),
        raw_content: String::new(),
        raw_format: String::new(),
        received_at: row.received_at.clone(),
        date_ts: row.date_ts,
        to_addrs: row.to_addrs.clone(),
        cc_addrs: String::new(),
        reply_to: String::new(),
        message_id_hdr: None,
        in_reply_to: None,
        references_hdr: String::new(),
        thread_id: row.thread_id.clone(),
        body_state: storage::BODY_STATE_HEADERS,
        unread: row.unread,
        starred: row.starred,
        answered: row.answered,
        has_attachment: row.has_attachment,
        folders_csv: row.folders_csv.clone(),
    }
}

/// The ids of a stored `References`: one per line, or space-separated in rows from
/// before ids could hold spaces.
fn stored_references(stored: &str) -> Vec<String> {
    if stored.contains('\n') {
        stored.lines().map(str::to_string).collect()
    } else {
        stored.split_whitespace().map(str::to_string).collect()
    }
}

/// Minimal parsed form of a stored message whose raw source is missing (local/demo
/// messages, or one whose body wasn't downloaded yet), so reply/forward still work.
fn parsed_from_detail(detail: &MessageDetail) -> ParsedMessage {
    let from = Address::new(
        (!detail.sender.is_empty()).then(|| detail.sender.clone()),
        detail.sender_email.clone(),
    );
    let (text, html) = if detail.raw_format == "html" {
        (None, Some(detail.raw_content.clone()))
    } else {
        (Some(detail.plain_text.clone()), None)
    };
    ParsedMessage {
        message_id: detail.message_id_hdr.clone(),
        in_reply_to: detail.in_reply_to.clone(),
        references: stored_references(&detail.references_hdr),
        subject: detail.subject.clone(),
        from: Some(from),
        reply_to: mail_core::valid_addresses(&detail.reply_to),
        to: mail_core::valid_addresses(&detail.to_addrs),
        cc: mail_core::valid_addresses(&detail.cc_addrs),
        text,
        html,
        ..ParsedMessage::default()
    }
}

/// The original's real attachments, carried over when forwarding.
pub(crate) fn forwarded_attachments(
    raw: &[u8],
    parsed: &ParsedMessage,
    shown: &[AttachmentRow],
    keep_inline: bool,
) -> Vec<mail_core::OutgoingAttachment> {
    // What the reader lists goes too: an image too big to embed is inline to the parser.
    let mime_type = |info: &mail_core::AttachmentInfo| match &info.charset {
        Some(charset) => format!("{}; charset={charset}", info.mime_type),
        None => info.mime_type.clone(),
    };
    let listed: HashSet<i64> = shown.iter().map(|row| row.part_index as i64).collect();
    let attachments: Vec<_> = parsed
        .attachments
        .iter()
        .filter(|info| keep_inline || !info.inline || listed.contains(&(info.index as i64)))
        .collect();
    let indexes: Vec<usize> = attachments.iter().map(|info| info.index).collect();
    attachments
        .into_iter()
        .zip(mail_core::attachment_contents(raw, &indexes))
        .filter_map(|(info, data)| {
            Some(mail_core::OutgoingAttachment {
                filename: info.filename.clone(),
                mime_type: mime_type(info),
                data: data?,
            })
        })
        .collect()
}

/// How often a draft being written is uploaded, at most.
const DRAFT_PUSH_INTERVAL: Duration = Duration::from_secs(30);

/// What an account's mail can go out with, its own address first. An alias without a
/// name takes the account's.
fn own_addresses(account: &storage::Account) -> Vec<Address> {
    let mut addresses = vec![Address::new(
        Some(account.from_name()),
        account.email.clone(),
    )];
    for mut alias in mail_core::valid_addresses(&account.aliases) {
        if alias.name.as_deref().unwrap_or("").trim().is_empty() {
            alias.name = Some(account.from_name().to_string());
        }
        if !addresses
            .iter()
            .any(|known| mail_core::same_email(&known.email, &alias.email))
        {
            addresses.push(alias);
        }
    }
    addresses
}

/// Who a row of the list is about: its sender, or in what the user wrote its recipients
/// (Gmail, Thunderbird), since the sender is always the user.
fn row_title(message: &MessageListItem, own_email: &str, language: Language) -> SharedString {
    let paths = storage::parse_folders_csv(&message.folders_csv);
    let written_here = paths
        .iter()
        .any(|path| path == storage::system::SENT || path == storage::system::DRAFTS)
        && !paths.iter().any(|path| path == storage::system::INBOX);
    let to = written_here
        .then(|| mail_core::parse_address_list(&message.to_addrs))
        .and_then(Result::ok)
        .unwrap_or_default();
    if to.is_empty() {
        return message.sender.clone().into();
    }
    let me = Key::ReaderMe.tr(language);
    let names: Vec<String> = to
        .iter()
        .map(|address| short_recipient(address, own_email, me))
        .collect();
    Key::ReaderTo.with(language, &names.join(", ")).into()
}

/// Compose content that re-creates an unsent message for editing. Bcc never
/// reaches the headers, so envelope recipients missing from To/Cc are
/// restored as Bcc. Sending it replaces the outbox row.
fn compose_init_from_outgoing(row: &OutgoingRow, parsed: &ParsedMessage) -> ComposeInit {
    let bcc = if parsed.bcc.is_empty() {
        row.recipients
            .iter()
            .filter(|recipient| {
                !parsed
                    .to
                    .iter()
                    .chain(&parsed.cc)
                    .any(|address| mail_core::same_email(&address.email, recipient))
            })
            .map(|recipient| Address::new(None::<String>, recipient.clone()))
            .collect()
    } else {
        parsed.bcc.clone()
    };
    let saved = drafts::saved_body(&row.raw, parsed);
    // The text has the signature it was written with; one picked later goes above the
    // original it may hold.
    let quote_in_editor = saved.quoted.is_none()
        && signatures::holds_original(&saved.body.text, parsed.in_reply_to.is_some());
    ComposeInit {
        account_id: Some(row.account_id),
        draft: Draft {
            bcc,
            attachments: saved.attachments,
            ..drafts::saved_draft(parsed, &row.sender)
        },
        body: Some(saved.body),
        draft_id: None,
        replaces_outgoing: Some(row.id),
        quoted_original: saved.quoted,
        signature: None,
        quote_in_editor,
    }
}

/// Process-unique number for Message-IDs (time + counter + random seed).
pub(crate) fn unique_token() -> u64 {
    use std::hash::{BuildHasher, Hasher};
    use std::sync::atomic::{AtomicU64, Ordering};
    static COUNTER: AtomicU64 = AtomicU64::new(0);
    let mut hasher = std::collections::hash_map::RandomState::new().build_hasher();
    hasher.write_u64(COUNTER.fetch_add(1, Ordering::Relaxed));
    hasher.write_u128(
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map_or(0, |d| d.as_nanos()),
    );
    hasher.finish()
}

/// How much further in a subfolder goes than its parent in the sidebar, in pixels.
const SUBFOLDER_INDENT: f32 = 12.0;

/// How deep `name` sits under the folders in `names`, and what is left of it to show: a
/// level with no folder of its own (a server's `[Gmail]`) stays in the name, since no row
/// above says it.
fn folder_tree_position<'a>(name: &'a str, names: &HashSet<&str>) -> (usize, &'a str) {
    let mut depth = 0;
    let mut label = name;
    for (ix, _) in name.match_indices(FOLDER_LEVEL_SEPARATOR) {
        if names.contains(&name[..ix]) {
            depth += 1;
            label = &name[ix + FOLDER_LEVEL_SEPARATOR.len_utf8()..];
        }
    }
    (depth, label)
}

/// Where a search result goes: what has a star first, since it matters most, as the
/// Starred folder lists it (what is in the Trash is out of it); then under the first of
/// its folders in sidebar order, all accounts together. Mail in no folder goes last.
fn search_result_key(starred: bool, folders_csv: &str) -> SearchResultKey {
    if starred && !storage::message_has_folder(folders_csv, storage::system::TRASH) {
        return (false, false, false, None, Vec::new());
    }
    let (no_folder, user, rank, levels) = storage::parse_folders_csv(folders_csv)
        .into_iter()
        .filter(|path| path != storage::system::FLAGGED)
        .map(|path| {
            let rank = system_folder_rank(&path);
            // By levels, as in the sidebar: a subfolder right after its parent.
            let levels = path
                .to_lowercase()
                .split(FOLDER_LEVEL_SEPARATOR)
                .map(str::to_string)
                .collect();
            (false, rank.is_none(), rank, levels)
        })
        .min()
        .unwrap_or((true, true, None, Vec::new()));
    (true, no_folder, user, rank, levels)
}

/// Makes the mail of an older version findable by its recipients, the write lock free
/// for everyone else between one batch and the next.
fn index_recipients(path: &std::path::Path) -> rusqlite::Result<()> {
    let db = storage::Database::open(path)?;
    while db.index_recipients()? {
        std::thread::sleep(Duration::from_millis(50));
    }
    Ok(())
}

/// What the servers were asked to look for, and what they found so far.
#[derive(Default)]
struct ServerSearch {
    /// The search it is for, as typed; it counts for no other.
    query: String,
    text: String,
    /// Accounts yet to answer.
    waiting: HashSet<i64>,
    found: Vec<i64>,
}

/// See [`search_result_key`].
type SearchResultKey = (bool, bool, bool, Option<usize>, Vec<String>);

/// Row index after moving `step` rows from `current` in a list of `len`
/// rows, clamped to the ends. Without a current row, moving down starts at
/// the first row and moving up at the last. `None` for an empty list.
fn adjacent_index(current: Option<usize>, len: usize, step: isize) -> Option<usize> {
    if len == 0 {
        return None;
    }
    let last = len - 1;
    Some(match current {
        None if step < 0 => last,
        None => 0,
        Some(ix) => (ix.min(last) as isize + step).clamp(0, last as isize) as usize,
    })
}

/// Adapts stored accounts for compose/settings views that still use [`data::Account`].
fn ui_accounts(accounts: &[storage::Account]) -> Vec<data::Account> {
    accounts
        .iter()
        .map(|account| data::Account {
            name: account.name.clone().into(),
            email: account.email.clone().into(),
            mailboxes: Vec::new(),
        })
        .collect()
}

impl RootView {
    pub fn new(settings: Config) -> Self {
        // Development: `BGMAIL_DB` opens another database (e.g. one seeded
        // with `BGMAIL_SAMPLE_DIR`), leaving the real one untouched.
        let db_path = std::env::var_os("BGMAIL_DB")
            .map(std::path::PathBuf::from)
            .unwrap_or_else(storage::database_path);
        // Sample mail only for demos/previews; a real profile starts empty and
        // shows the "add an account" welcome.
        let seed = std::env::var_os("BGMAIL_DEMO").is_some()
            || std::env::var_os("BGMAIL_SAMPLE_DIR").is_some();
        Self::new_with_database(settings, db_path, seed)
    }

    fn new_with_database(
        settings: Config,
        db_path: impl AsRef<std::path::Path>,
        seed: bool,
    ) -> Self {
        // Restore persisted column widths, clamped to their minimums so a stale
        // config can't produce an unusable layout.
        let sidebar_width = px(settings.sidebar_width.max(SIDEBAR_MIN_WIDTH));
        let list_width = px(settings.list_width.max(LIST_MIN_WIDTH));
        let window_origin = point(px(settings.window_x), px(settings.window_y));
        let window_size = size(
            px(settings.window_width.max(WINDOW_MIN_WIDTH)),
            px(settings.window_height.max(WINDOW_MIN_HEIGHT)),
        );
        let max_origin = point(px(settings.max_x), px(settings.max_y));
        let max_size = size(px(settings.max_width), px(settings.max_height));
        let compose_origin = point(px(settings.compose_x), px(settings.compose_y));
        let compose_size = size(
            px(settings.compose_width.max(compose::COMPOSE_MIN_WIDTH)),
            px(settings.compose_height.max(compose::COMPOSE_MIN_HEIGHT)),
        );
        let crash_guard = CrashGuard::beside(db_path.as_ref());
        let quote_guard = CrashGuard::beside_for_quotes(db_path.as_ref());
        let first_list = crate::store::ListRequest {
            query: mail_list_query(&Selection::Global(GlobalMailbox::Inbox), ""),
            limit: LIST_WINDOW,
            only: None,
            keep: Vec::new(),
        };
        let (store, first_rows) = MailStore::open(db_path.as_ref(), seed, &first_list);
        let (list_more, list_total) = (first_rows.has_more(), first_rows.total);
        let list_newest = first_rows.newest;
        let mut list_messages = first_rows.rows;
        let onboarding_completed = !crate::onboarding::needs_onboarding(
            settings.onboarding_completed,
            store.state().accounts.len(),
        );
        let selected_mailbox = Selection::Global(GlobalMailbox::Inbox);
        let conversations = if settings.conversation_view {
            Conversations::group(&mut list_messages)
        } else {
            Conversations::default()
        };
        // Opening a message marks it read, so a real profile starts with no
        // selection; the demo keeps its showcase message open.
        let selected_message_id = seed
            .then(|| {
                list_messages
                    .get(3.min(list_messages.len().saturating_sub(1)))
                    .map(|m| m.id)
                    .or_else(|| list_messages.first().map(|m| m.id))
            })
            .flatten();
        let selected_detail = selected_message_id.and_then(|id| store.message(id));
        let attachments = store.attachments(selected_detail.as_ref());

        Self {
            brand_logos: crate::brand_logos::BrandLogos::new(store.path().to_path_buf()),
            database_replaced: store.was_replaced(),
            mail: None,
            account_start_errors: HashMap::new(),
            reload: SyncReload::Idle,
            pending_list: None,
            list_read_token: 0,
            list_limit: LIST_WINDOW,
            list_more,
            list_total,
            list_newest,
            all_selected: None,
            status_note: None,
            status_note_seq: 0,
            undo: UndoHistory::default(),
            unsent_panel_open: false,
            list_messages,
            conversations,
            open_conversation: Vec::new(),
            open_in_conversation: None,
            conversation_view: settings.conversation_view,
            conversation_scroll: ScrollHandle::new(),
            selected_detail,
            selected_mailbox,
            collapsed_accounts: settings.collapsed_accounts.iter().copied().collect(),
            fold_anim: HashMap::new(),
            fold_seq: 0,
            selected_message_id,
            show_sidebar: true,
            sidebar_width,
            preferred_sidebar_width: sidebar_width,
            list_width,
            preferred_list_width: list_width,
            narrow: false,
            window_width: px(settings.window_width),
            window_origin,
            window_size,
            maximized: settings.maximized,
            max_origin,
            max_size,
            save_seq: 0,
            persist_ready: false,
            config_file: config::config_path(),
            // Only Windows defers the first layout (see the field docs); elsewhere
            // the window already has its final size when the UI first renders.
            content_ready: !cfg!(target_os = "windows"),
            should_move: false,
            drag_start: point(px(0.0), px(0.0)),
            drag_anchor: point(px(0.0), px(0.0)),
            hovered_link: String::new(),
            reader_zooms: HashMap::new(),
            reader_zoom_menu: None,
            reader_document: None,
            settings_window: None,
            settings_window_opening: false,
            compose_windows: Vec::new(),
            draft_pushed: None,
            signature_writes: std::collections::BTreeMap::new(),
            signature_latest: HashMap::new(),
            signature_generation: 0,
            signature_writer: None,
            compose_origin,
            compose_size,
            list_scroll: UniformListScrollHandle::new(),
            list_scrollbar: None,
            reader_v_scrollbar: None,
            reader_h_scrollbar: None,
            list_filter: ListFilter::All,
            filter_menu: None,
            move_menu: None,
            folder_menu: None,
            folder_dialog: None,
            sign_in_alerts: SignInAlerts::default(),
            update_dialog: None,
            quit_then: None,
            quit_pending: false,
            move_menu_scroll: ScrollHandle::new(),
            move_menu_scrollbar: None,
            row_menu: None,
            row_menu_focus_return: None,
            multi_selection: Vec::new(),
            multi_preview: None,
            selection_anchor: None,
            remembered_selections: HashMap::new(),
            selection_focus: None,
            expanded_recipients: None,
            hovered_recipient: None,
            hovered_row: None,
            list_focus: None,
            reader_area_focus: None,
            attachments,
            attachment_menu: None,
            sidebar_scroll: ScrollHandle::new(),
            sidebar_scrollbar: None,
            reader_view: None,
            _reader_subscription: None,
            reader_menu: None,
            find_bar: None,
            pending_read: None,
            kept_unread: HashSet::new(),
            reader_notice: None,
            crashed_messages: crash_guard
                .take_unfinished()
                .into_iter()
                .chain(quote_guard.take_unfinished())
                .collect(),
            crash_guard,
            quote_guard,
            reader_mark: None,
            last_reader_sig: None,
            reader_preparing: false,
            reader_placeholder: false,
            reader_placeholder_token: 0,
            reader_build_token: 0,
            notifications_enabled: settings.notifications_enabled,
            auto_update: settings.auto_update,
            load_remote_images: settings.load_remote_images,
            remote_allowed: HashSet::new(),
            shield_menu: None,
            reader_unsubscribe: Vec::new(),
            unsubscribed: HashSet::new(),
            reader_white_background: settings.reader_white_background,
            compose_white_background: settings.compose_white_background,
            undo_send_secs: settings.undo_send_secs.min(MAX_UNDO_SEND_SECS),
            language: settings.language(),
            ui_scale: crate::app_zoom::sanitize(settings.ui_scale),
            light_theme: settings.light_theme,
            onboarding_completed,
            onboarding: None,
            content_blocked_count: 0,
            search_input: None,
            search_force_expanded: false,
            active_scope_folders: Vec::new(),
            search_growth: None,
            last_search_query: String::new(),
            server_search: ServerSearch::default(),
            search_debounce_seq: 0,
            pre_search_mailbox: None,
            command_palette: None,
            command_palette_focus_pending: false,
            store,
            sidebar_pane: None,
            list_pane: None,
        }
    }

    fn reload_message_list(&mut self) {
        // Every change to the mail reloads the list: the counts change with it.
        self.refresh_counts();
        self.reload_list_rows();
    }

    /// Re-reads only the list's rows, for what changes which mail it shows (another
    /// mailbox, a search, a filter) but not the mail itself: the counts stay, and a
    /// background reload in flight stays current. A search re-lists on every key, once
    /// the field's debounce settles.
    fn reload_list_rows(&mut self) {
        let rows = self.read_list_rows();
        self.show_current_rows(rows);
    }

    /// Shows `rows`, read for the list as it is now (here, or by a background reload
    /// nothing changed since), and supersedes a background read still on its way.
    fn show_current_rows(&mut self, rows: ListRows) {
        self.show_list_rows(rows);
        // Read here, it is newer than a read still on its way: that one no longer shows
        // its rows. What the mailbox had selected comes back now, with these; the read
        // wait and the menus, which need the window, when that read finishes.
        let restore = match self.pending_list.as_mut() {
            Some(pending) if !pending.superseded => {
                pending.superseded = true;
                pending.restore
            }
            _ => false,
        };
        // A search's results aren't the mailbox: its selection comes back when the
        // search ends.
        if restore && self.list_query().is_some() && self.selected_ids().is_empty() {
            self.restore_selection();
        }
    }

    /// Reads the rows of `query` (the mailbox the list shows) off the UI thread, the
    /// rows shown staying until they come; `restore` selects again what the mailbox
    /// had when they do. A read made stale meanwhile (the mail changed) reads again; one
    /// replaced (the user moved on, or the list was read here since) is dropped.
    fn read_list_in_background(
        &mut self,
        request: crate::store::ListRequest,
        restore: bool,
        cx: &mut Context<Self>,
    ) {
        // A read superseded here already brought its mailbox's selection back, owing the
        // read wait and the menus to its own end, which no longer comes once replaced.
        if self
            .pending_list
            .take()
            .is_some_and(|replaced| replaced.restore && replaced.superseded)
        {
            self.start_read_wait(cx);
            self.sync_app_menus(cx);
        }
        self.list_read_token += 1;
        let token = self.list_read_token;
        self.pending_list = Some(PendingList {
            token,
            restore,
            superseded: false,
        });
        let pending = move |this: &Self| this.pending_list.filter(|pending| pending.token == token);
        cx.spawn(async move |this, cx| {
            // Mail changing off the UI thread would leave any read stale: wait it out,
            // unless the user moved to this mailbox. Its rows show now (a long bulk
            // action, such as emptying the Trash, would leave the previous mailbox's
            // up), and the action's own reload brings them up to date when it ends.
            while !restore
                && this
                    .read_with(cx, |this, _| this.store.has_local_work())
                    .unwrap_or(false)
            {
                cx.background_executor().timer(SYNC_RELOAD_DELAY).await;
            }
            // Nothing to read for a read replaced, or one the list was read here since.
            let Ok(reader) = this.read_with(cx, |this, _| {
                pending(this)
                    .filter(|pending| !pending.superseded)
                    .map(|_| this.store.list_reader(request))
            }) else {
                return;
            };
            let read = match reader {
                Some(reader) => Some(cx.background_spawn(async move { reader.read() }).await),
                None => None,
            };
            this.update(cx, |this, cx| {
                let Some(owed) = pending(this) else {
                    return;
                };
                this.pending_list = None;
                // Read here since this read started: those rows are newer, and the
                // selection already came back with them.
                let read = read.filter(|_| !owed.superseded);
                match read {
                    // Read here since: the mailbox only finishes showing.
                    None => {
                        if restore {
                            this.start_read_wait(cx);
                            this.sync_app_menus(cx);
                        }
                        return cx.notify();
                    }
                    // The list moved on to other rows without reading them (a folder
                    // renamed on the server): read those, still owing what this owed.
                    Some(Ok(read)) if !this.list_shows(&read.request) => {
                        match this.list_request_restoring(restore) {
                            Some(request) => {
                                return this.read_list_in_background(request, restore, cx)
                            }
                            None => this.reload_list_rows(),
                        }
                    }
                    Some(Ok(read))
                        if this.store.list_is_current(&read)
                            || (restore && this.store.has_local_work()) =>
                    {
                        this.show_list_rows(read.rows)
                    }
                    Some(Ok(_)) => {
                        if let Some(request) = this.list_request_restoring(restore) {
                            return this.read_list_in_background(request, restore, cx);
                        }
                    }
                    Some(Err(error)) => {
                        eprintln!("BGMail: could not read the list: {error}");
                        this.reload_list_rows();
                    }
                }
                // A row the user chose while the rows were on their way (among the
                // previous ones, or opened from a notification) stays chosen: restoring
                // would replace it with what the mailbox had before.
                if restore && this.selected_ids().is_empty() {
                    this.mailbox_shown(cx);
                }
                cx.notify();
            })
            .ok();
        })
        .detach();
    }

    /// Shows `rows` (read for the list as it is) in the list, the selection and the
    /// keys staying on what they were on.
    fn show_list_rows(&mut self, rows: ListRows) {
        let before = self.list_ids();
        self.list_more = rows.has_more();
        self.list_total = rows.total;
        self.list_newest = rows.newest;
        self.fill_message_list(rows.rows);
        if let Some(all) = self.all_selected.filter(|_| self.multi_selection.len() > 1) {
            // Rows read on are part of what Select All took; mail come since isn't. A
            // conversation answered since stays: its earlier messages are still taken.
            self.multi_selection = self
                .list_ids()
                .into_iter()
                .filter(|row| {
                    self.conversations
                        .messages_of(&[*row])
                        .iter()
                        .any(|id| *id <= all.upto)
                })
                .collect();
        }
        // The arrow keys carry on from the row that took the place of the one they were
        // on.
        if let Some(focus) = self.selection_focus {
            let listed: HashSet<i64> = self.list_messages.iter().map(|m| m.id).collect();
            if let Some(at) = before.iter().position(|id| *id == focus) {
                if !listed.contains(&focus) {
                    self.selection_focus = before[at..]
                        .iter()
                        .chain(before[..at].iter().rev())
                        .copied()
                        .find(|id| listed.contains(id));
                }
            }
        }
    }

    /// What the list shows now: a mailbox's rows, or a search's results.
    fn read_list_rows(&mut self) -> ListRows {
        match self.list_request() {
            Some(request) => self.store.list_rows(&request).unwrap_or_default(),
            None => {
                let mut results = self.search_results();
                // Stable: each folder keeps its newest first.
                results.sort_by_cached_key(|m| search_result_key(m.starred, &m.folders_csv));
                ListRows {
                    rows: results,
                    total: None,
                    newest: None,
                }
            }
        }
    }

    /// The rows of the mailbox the list shows: as many as it holds, read with its
    /// filter, keeping what is selected. `None` while it shows a search.
    fn list_request(&self) -> Option<crate::store::ListRequest> {
        self.list_query().map(|query| crate::store::ListRequest {
            query,
            limit: self.list_limit,
            only: self.list_filter.flag(),
            keep: self.conversations.messages_of(&self.selected_ids()),
        })
    }

    /// [`Self::list_request`] for a read that brings the mailbox's selection back
    /// (`restore`): the rows it had selected come with it, wherever they are now (new
    /// mail may have pushed them past the rows held).
    fn list_request_restoring(&self, restore: bool) -> Option<crate::store::ListRequest> {
        let mut request = self.list_request()?;
        if restore {
            if let Some(saved) = self.remembered_selections.get(&self.selected_mailbox) {
                request.keep.extend(saved.ids.iter().copied());
            }
        }
        Some(request)
    }

    /// Whether the list shows the rows `request` asks for (the same mailbox, as many
    /// rows, the same filter), keeping all it keeps now. Choosing a row marks no mail
    /// changed: rows read before a selection came back (one past the window or the
    /// filter, listed only by being kept) would drop it, and the reader with it.
    fn list_shows(&self, request: &crate::store::ListRequest) -> bool {
        self.list_request().is_some_and(|shown| {
            let kept: HashSet<i64> = request.keep.iter().copied().collect();
            shown.same_rows(request) && shown.keep.iter().all(|id| kept.contains(id))
        })
    }

    /// Reads further rows of the mailbox once the user scrolled within a screen of the
    /// end of those it holds (`visible`: the rows on screen), so that scrolling never
    /// reaches it. Off the UI thread, the rows showing staying until the new ones come.
    fn grow_list_near_end(&mut self, visible: std::ops::Range<usize>, cx: &mut Context<Self>) {
        let screen = visible.len().max(LIST_GROWTH_MIN_SCREEN);
        if !self.list_more
            || self.pending_list.is_some()
            || visible.end + screen < self.list_messages.len()
        {
            return;
        }
        let Some(mut request) = self.list_request() else {
            return;
        };
        self.list_limit += LIST_GROWTH_SCREENS * screen;
        request.limit = self.list_limit;
        self.read_list_in_background(request, false, cx);
    }

    /// The query of the mailbox the list shows; `None` while it shows a search, whose
    /// results also take in what the servers found.
    fn list_query(&self) -> Option<MailListQuery> {
        self.last_search_query
            .trim()
            .is_empty()
            .then(|| mail_list_query(&self.selected_mailbox, ""))
    }

    /// Puts `rows` in the list, minus what is hidden or filtered out, grouped by
    /// conversation, and refreshes what the selection shows.
    fn fill_message_list(&mut self, rows: Vec<MessageListItem>) {
        self.list_messages = rows;
        if !self.store.hidden_accounts().is_empty() {
            let removing = self.store.hidden_accounts();
            self.list_messages
                .retain(|message| !removing.contains(&message.account_id));
        }
        if self.list_filter != ListFilter::All {
            // A message being read stays until the selection moves, even if it
            // no longer matches: an unread one becomes read while it is open.
            let filter = self.list_filter;
            let selected: HashSet<i64> = self
                .conversations
                .messages_of(&self.selected_ids())
                .into_iter()
                .collect();
            self.list_messages
                .retain(|message| filter.matches(message) || selected.contains(&message.id));
        }
        self.group_conversations();
        let collapsed = self.prune_multi_selection();
        if let Some(selected) = self.selected_message_id {
            if self.list_messages.iter().any(|m| m.id == selected) {
                self.reload_selected_detail();
                if collapsed {
                    // Now it's an open message, and it may have only its headers.
                    self.request_selected_body();
                }
            } else {
                self.clear_message_selection();
            }
        }
    }

    /// Whether the list makes one row of each conversation. A search lists messages (its
    /// results go by folder), and so does Drafts: each is a message to finish.
    fn lists_conversations(&self) -> bool {
        self.conversation_view
            && !self.searching()
            && self.list_folder().as_deref() != Some(storage::system::DRAFTS)
    }

    /// Makes one row of each conversation ([`Self::lists_conversations`]), the selection
    /// moving to the new rows.
    fn group_conversations(&mut self) {
        self.conversations = if self.lists_conversations() {
            Conversations::group(&mut self.list_messages)
        } else {
            Conversations::default()
        };
        if let Some(selected) = self.selected_message_id {
            let row = self.conversations.row_of(selected);
            if row != selected {
                // A newer message took the row: what is being read stays.
                self.open_in_conversation.get_or_insert(selected);
                self.selected_message_id = Some(row);
            }
        }
        for id in [&mut self.selection_anchor, &mut self.selection_focus]
            .into_iter()
            .flatten()
        {
            *id = self.conversations.row_of(*id);
        }
        if !self.multi_selection.is_empty() {
            let mut seen = HashSet::new();
            let rows = std::mem::take(&mut self.multi_selection);
            self.multi_selection = rows
                .into_iter()
                .map(|id| self.conversations.row_of(id))
                .filter(|id| seen.insert(*id))
                .collect();
        }
    }

    pub(crate) fn set_conversation_view(&mut self, value: bool, cx: &mut Context<Self>) {
        if self.conversation_view != value {
            self.conversation_view = value;
            // Ungrouped, the row is what is open.
            if let Some(open) = self.open_in_conversation.take() {
                self.selected_message_id = Some(open);
            }
            self.reload_list_rows();
            self.request_save(cx);
            cx.notify();
        }
    }

    /// Shows message `id` of the open conversation.
    fn open_conversation_message(&mut self, id: i64, cx: &mut Context<Self>) {
        if self.selected_detail.as_ref().map(|detail| detail.id) == Some(id) {
            return;
        }
        self.open_in_conversation = Some(id).filter(|id| self.selected_message_id != Some(*id));
        self.last_reader_sig = None;
        self.on_message_selection_changed(cx);
    }

    /// Moves one message of the open conversation to the Trash; the rest stays open.
    fn delete_from_conversation(&mut self, id: i64, cx: &mut Context<Self>) {
        let row = self.selected_message_id;
        let others = self
            .conversations
            .messages_of(&row.into_iter().collect::<Vec<_>>());
        self.run_action_on_one(id, cx, mail_actions::trash);
        if self.selected_message_id.is_some() {
            return;
        }
        // It was the row's own: the next newest takes the row.
        let next = others
            .into_iter()
            .filter(|other| *other != id)
            .map(|other| self.conversations.row_of(other))
            .find(|other| self.list_messages.iter().any(|m| m.id == *other));
        if let Some(next) = next {
            self.select_only(next);
            self.on_message_selection_changed(cx);
        }
    }

    /// Drops selected rows that left the list; one survivor is a plain selection
    /// again (`true`), and with none left the reader doesn't keep showing a message
    /// that isn't listed.
    fn prune_multi_selection(&mut self) -> bool {
        let listed: HashSet<i64> = self.list_messages.iter().map(|m| m.id).collect();
        self.multi_selection.retain(|id| listed.contains(id));
        // One row or none left is no Select All any more: an action, or the count a
        // prompt asks about, would otherwise be the whole mailbox's.
        if self.multi_selection.len() < 2 {
            self.all_selected = None;
        }
        if let [only] = self.multi_selection[..] {
            self.selected_message_id = Some(only);
            self.multi_selection.clear();
            self.multi_preview = None;
            return true;
        }
        if !self.multi_selection.is_empty() {
            self.reload_multi_preview();
        } else if self.multi_preview.is_some() {
            self.clear_message_selection();
        }
        false
    }

    /// Re-reads the message shown for a multiple selection and its chips.
    fn reload_multi_preview(&mut self) {
        let id = self
            .selection_focus
            .filter(|id| self.multi_selection.contains(id))
            .or(self.multi_selection.first().copied());
        self.multi_preview = id.and_then(|id| self.store.message(id));
        self.reload_unsubscribe();
        self.attachments = self.store.attachments(self.multi_preview.as_ref());
    }

    /// The message in the reader: the selected one or a multiple selection's.
    fn reader_detail(&self) -> Option<&MessageDetail> {
        self.selected_detail
            .as_ref()
            .or(self.multi_preview.as_ref())
    }

    /// Every selected row, however many.
    fn selected_ids(&self) -> Vec<i64> {
        match self.selected_message_id {
            Some(id) => vec![id],
            None => self.multi_selection.clone(),
        }
    }

    fn row_is_selected(&self, id: i64) -> bool {
        self.selected_message_id == Some(id) || self.multi_selection.contains(&id)
    }

    /// The fill of a list row. The row menu's target keeps the hover fill while
    /// the pointer is off on the menu, so it says which row the menu is for.
    fn row_fill(&self, id: i64) -> RowFill {
        let menu_target = self.row_menu.as_ref().is_some_and(|menu| menu.id == id);
        if self.row_is_selected(id) {
            RowFill::Selected
        } else if self.hovered_row == Some(id) || menu_target {
            RowFill::Hover
        } else {
            RowFill::None
        }
    }

    fn list_ids(&self) -> Vec<i64> {
        self.list_messages.iter().map(|m| m.id).collect()
    }

    /// Makes `ids` the selection. Returns whether a single message came out of
    /// it, which the caller then opens.
    fn apply_selection(&mut self, ids: Vec<i64>) -> bool {
        self.clear_message_selection();
        match ids[..] {
            [] => false,
            [id] => {
                self.selected_message_id = Some(id);
                true
            }
            _ => {
                self.multi_selection = ids;
                self.reload_multi_preview();
                false
            }
        }
    }

    fn set_selection(&mut self, ids: Vec<i64>, cx: &mut Context<Self>) {
        if self.apply_selection(ids) {
            self.on_message_selection_changed(cx);
        } else {
            self.fetch_multi_preview_body();
            self.sync_app_menus(cx);
            cx.notify();
        }
    }

    /// Downloads the body of a previewed message that only has its headers.
    fn fetch_multi_preview_body(&self) {
        if let (Some(detail), Some(mail)) = (&self.multi_preview, &self.mail) {
            if detail.body_state == storage::BODY_STATE_HEADERS {
                mail.engine()
                    .send(detail.account_id, Command::FetchBody(detail.id));
            }
        }
    }

    /// Mouse selection of a row: see [`clicked_selection`].
    fn click_message_row(
        &mut self,
        id: i64,
        modifiers: gpui::Modifiers,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.focus_message_list(window, cx);
        let ids = clicked_selection(
            &self.list_ids(),
            &self.selected_ids(),
            self.selection_anchor,
            id,
            modifiers.shift,
            modifiers.secondary(),
        );
        if !modifiers.shift {
            self.selection_anchor = Some(id);
        }
        self.selection_focus = Some(id);
        // Clicking what is already selected changes nothing: reloading would
        // rebuild the reader and make it flash.
        if ids == self.selected_ids() {
            return;
        }
        self.set_selection(ids, cx);
    }

    /// Core of Shift+arrow: moves the free end of the selection `step` rows.
    /// Returns the selected rows, or `None` when it can't move.
    fn extended_selection(&mut self, step: isize) -> Option<Vec<i64>> {
        let list = self.list_ids();
        let focus = self.selection_focus.or(self.selected_message_id);
        let current = focus.and_then(|id| list.iter().position(|row| *row == id));
        let target = list[adjacent_index(current, list.len(), step)?];
        let anchor = self.selection_anchor.or(focus).unwrap_or(target);
        self.selection_anchor = Some(anchor);
        self.selection_focus = Some(target);
        Some(selection_range(&list, anchor, target))
    }

    fn extend_selection(&mut self, step: isize, cx: &mut Context<Self>) {
        if let Some(ids) = self.extended_selection(step) {
            if let Some(ix) = self
                .selection_focus
                .and_then(|id| self.list_messages.iter().position(|m| m.id == id))
            {
                self.list_scroll.scroll_to_item(ix, ScrollStrategy::Top);
            }
            self.set_selection(ids, cx);
        }
    }

    fn set_list_filter(&mut self, filter: ListFilter, cx: &mut Context<Self>) {
        self.list_filter = filter;
        self.filter_menu = None;
        // Another list: from its newest rows, what is selected staying. Select All took
        // the mailbox as the old filter narrowed it: the rows it selected stay, as rows,
        // rather than an action reaching what the new filter lists and not those.
        self.all_selected = None;
        self.list_limit = LIST_WINDOW;
        self.reload_list_rows();
        self.sync_app_menus(cx);
        cx.notify();
    }

    fn clear_message_selection(&mut self) {
        // What leaves the screen stops counting as being read.
        self.pending_read = None;
        self.all_selected = None;
        self.multi_selection.clear();
        self.multi_preview = None;
        self.selected_message_id = None;
        self.open_in_conversation = None;
        self.open_conversation.clear();
        self.selected_detail = None;
        self.attachments.clear();
        self.attachment_menu = None;
        self.last_reader_sig = None;
    }

    /// Re-reads the selected message and its attachment chips.
    /// Reads how to leave the list of the message in the reader.
    fn reload_unsubscribe(&mut self) {
        self.reader_unsubscribe = self
            .reader_detail()
            .and_then(|detail| self.store.message_head(detail.id))
            .map(|head| mail_core::unsubscribe_ways(&head))
            .unwrap_or_default();
    }

    fn reload_selected_detail(&mut self) {
        self.reload_open_conversation();
        self.selected_detail = self
            .open_in_conversation
            .or(self.selected_message_id)
            .and_then(|id| self.store.message(id));
        self.reload_unsubscribe();
        self.attachments = self.store.attachments(self.selected_detail.as_ref());
        if self
            .attachment_menu
            .as_ref()
            .is_some_and(|menu| Some(menu.attachment.message_id) != self.open_message_id())
        {
            self.attachment_menu = None;
        }
    }

    /// Re-reads the conversation of the selected row. What was open and left it (moved
    /// to the Trash) gives way to the row's own message.
    fn reload_open_conversation(&mut self) {
        self.open_conversation = match self.selected_message_id {
            Some(id) if self.conversation_view => self.store.conversation(id),
            _ => Vec::new(),
        };
        self.open_in_conversation = self
            .open_in_conversation
            .filter(|open| self.open_conversation.iter().any(|m| m.id == *open));
        if self.open_conversation.len() < 2 {
            self.open_conversation.clear();
        }
        let shown = self.open_in_conversation.or(self.selected_message_id);
        if let Some(ix) = self
            .open_conversation
            .iter()
            .position(|message| Some(message.id) == shown)
        {
            self.conversation_scroll.scroll_to_item(ix);
        }
    }

    /// The message in the reader for the selected row.
    fn open_message_id(&self) -> Option<i64> {
        self.selected_detail.as_ref().map(|detail| detail.id)
    }

    fn on_message_selection_changed(&mut self, cx: &mut Context<Self>) {
        self.reload_selected_detail();
        self.open_selected_message(cx);
        self.sync_app_menus(cx);
        cx.notify();
    }

    /// Selects the message `step` rows below (positive) or above the current
    /// one (keyboard navigation), opens it and keeps it visible. Returns
    /// whether the selection moved.
    fn move_selection(&mut self, step: isize, cx: &mut Context<Self>) -> bool {
        if !self.select_adjacent_message(step) {
            return false;
        }
        self.reveal_selected_message();
        self.on_message_selection_changed(cx);
        true
    }

    /// Opens the next unread message down the list, going on from the top.
    fn select_next_unread(&mut self, cx: &mut Context<Self>) {
        let current = self.selected_message_id.or(self.selection_focus);
        let after = current
            .and_then(|id| self.list_messages.iter().position(|row| row.id == id))
            .map_or(0, |ix| ix + 1);
        let unread_after = self.list_messages[after.min(self.list_messages.len())..]
            .iter()
            .any(|row| row.unread && Some(row.id) != current);
        // None left among the rows held: the next one may be past them, before going
        // round to the top.
        let past = (!unread_after && self.list_more)
            .then(|| self.unread_past_the_list(current))
            .flatten();
        let Some(id) = past.or_else(|| next_unread(&self.list_messages, current)) else {
            return;
        };
        if past.is_some() {
            // Listed by keeping it; the rows before it come as the list grows to it.
            // Through the counts, which marks the mail changed: a sync reload read
            // before, without it kept, would otherwise drop it from the list.
            self.select_only(id);
            self.reload_message_list();
        }
        // Past the rows held, it may belong to the conversation of a row that is: that
        // row is selected, with it open.
        let row = self.conversations.row_of(id);
        self.select_only(row);
        if row != id {
            self.open_in_conversation = Some(id);
        }
        self.reveal_selected_message();
        self.on_message_selection_changed(cx);
    }

    /// The first unread message of the mailbox past the rows the list holds, below
    /// row `current` when there is one: never one above it, as newer mail not read into
    /// the list yet, or rows between the window and a row kept past it.
    fn unread_past_the_list(&self, current: Option<i64>) -> Option<i64> {
        let query = self.list_query()?;
        let listed = self.conversations.messages_of(&self.list_ids());
        self.store
            .first_unread_besides(&query, self.list_filter.flag(), &listed, current)
    }

    /// The row the keys are on and where a menu about it goes.
    fn keyed_row(&self) -> Option<(i64, Point<Pixels>)> {
        let id = self
            .selected_message_id
            .or(self.selection_focus)
            .or_else(|| self.multi_selection.first().copied())?;
        let row = self.list_messages.iter().position(|m| m.id == id)?;
        let scroll = self.list_scroll.0.borrow();
        let bounds = scroll.base_handle.bounds();
        let inset = px(MESSAGE_LIST_INSET_Y);
        let contents = scroll
            .last_item_size
            .map_or(bounds.size.height, |size| size.contents.height);
        let row_height = (contents - inset) / self.list_messages.len() as f32;
        let y =
            bounds.top() + scroll.base_handle.offset().y + inset + row_height * (row as f32 + 0.5);
        // The row may be scrolled out of sight.
        let y = y.clamp(bounds.top(), bounds.bottom().max(bounds.top()));
        Some((id, point(bounds.left() + bounds.size.width / 4.0, y)))
    }

    /// The Move menu, from the keyboard.
    fn open_move_menu(&mut self, cx: &mut Context<Self>) {
        if self
            .command_context()
            .move_targets(cx.language())
            .is_empty()
        {
            return;
        }
        if let Some((_, position)) = self.keyed_row() {
            self.move_menu = Some(position);
            cx.notify();
        }
    }

    /// Core of [`Self::move_selection`] without side effects on the server
    /// or the window: moves `selected_message_id` (no wrap-around).
    fn select_adjacent_message(&mut self, step: isize) -> bool {
        let current = self
            .selected_message_id
            .or(self.selection_focus)
            .and_then(|id| self.list_messages.iter().position(|m| m.id == id));
        // With nothing open, the row the keys are on is the next one to open.
        let nothing_selected =
            self.selected_message_id.is_none() && self.multi_selection.is_empty();
        let target = match current {
            Some(row) if nothing_selected => Some(row),
            _ => adjacent_index(current, self.list_messages.len(), step),
        };
        let Some(target) = target else {
            return false;
        };
        if !nothing_selected && Some(target) == current {
            return false;
        }
        let id = self.list_messages[target].id;
        self.select_only(id);
        true
    }

    /// Selects every row; when the list holds only part of the mailbox, the whole of
    /// it (see [`Self::all_selected`]).
    fn select_all(&mut self, cx: &mut Context<Self>) {
        self.set_selection(self.list_ids(), cx);
        // While the rows of the mailbox moved to are on their way, those shown are the
        // previous mailbox's: the whole of the new one isn't what the user selected.
        // Nor while an account is being removed: the mailbox's ids and count still hold its
        // mail, which the list no longer shows.
        let whole = self.list_more
            && !self.mailbox_rows_coming()
            && self.store.hidden_accounts().is_empty()
            && self.multi_selection.len() > 1;
        // It stops at the newest mail when the rows were read: mail stored since (a
        // sync reload still on its way) never showed, nor is it counted. With no newest
        // id to stop at, mail stored later would be acted on too: only the rows held
        // are selected then.
        self.all_selected = whole
            .then_some(self.list_newest)
            .flatten()
            .map(|upto| AllSelected {
                upto,
                count: self.mailbox_message_count(),
            });
        // The menus were built by `set_selection`, before this: taking the whole of a
        // unified mailbox changes where the selection can move (every account's folders).
        if self.all_selected.is_some() {
            self.sync_app_menus(cx);
        }
    }

    /// Whether the rows of the mailbox the user moved to are still on their way (a
    /// large store reads them off the UI thread): the rows shown are the previous
    /// mailbox's, which [`Self::list_query`] no longer lists.
    fn mailbox_rows_coming(&self) -> bool {
        self.pending_list
            .is_some_and(|pending| pending.restore && !pending.superseded)
    }

    /// The mailbox an action on the selection acts on all of (Select All), and the
    /// newest message it took.
    fn all_selected_query(&self) -> Option<(MailListQuery, i64)> {
        let all = self.all_selected?;
        Some((self.list_query()?, all.upto))
    }

    /// How many messages the mailbox shown holds (as filtered): its total when the list
    /// holds part of it, else the messages its rows stand for. Messages either way, as
    /// the status bar says, whether or not rows are conversations.
    fn mailbox_message_count(&self) -> usize {
        self.list_total.unwrap_or_else(|| {
            self.list_messages
                .iter()
                .map(|row| self.conversations.count(row.id))
                .sum()
        })
    }

    /// How many messages the selection stands for: the mailbox's total under Select
    /// All.
    fn selected_count(&self) -> usize {
        // As actions do (`all_selected_query`): during a search the rows selected are
        // what an action takes, not the mailbox Select All took.
        match self.all_selected.filter(|_| self.list_query().is_some()) {
            Some(all) => all.count,
            None => self.multi_selection.len(),
        }
    }

    /// Makes `id` the only selected row, ending any multiple selection and its preview
    /// (and a Select All of the whole mailbox: a later action is on this row alone).
    fn select_only(&mut self, id: i64) {
        self.all_selected = None;
        self.multi_selection.clear();
        self.multi_preview = None;
        self.selected_message_id = Some(id);
        self.open_in_conversation = None;
        self.selection_anchor = Some(id);
        self.selection_focus = Some(id);
        self.last_reader_sig = None;
    }

    /// Scrolls the message list so the selected row is visible.
    fn reveal_selected_message(&self) {
        if let Some(ix) = self
            .selected_message_id
            .and_then(|id| self.list_messages.iter().position(|m| m.id == id))
        {
            self.list_scroll.scroll_to_item(ix, ScrollStrategy::Top);
        }
    }

    /// Side effects of opening the selected message: a body that was not downloaded yet
    /// is fetched now, and after [`MARK_READ_DELAY`] it becomes read (on the server too),
    /// unless the user has moved on.
    fn open_selected_message(&mut self, cx: &mut Context<Self>) {
        if let Some(id) = self.selected_message_id {
            self.kept_unread.remove(&id);
        }
        self.start_read_wait(cx);
        self.request_selected_body();
    }

    /// Starts the wait for what is open to count as read, unless it is already waiting or
    /// the user said to keep it unread.
    fn start_read_wait(&mut self, cx: &mut Context<Self>) {
        let Some(detail) = self
            .selected_detail
            .as_ref()
            .filter(|detail| !self.kept_unread.contains(&detail.id))
        else {
            self.pending_read = None;
            return;
        };
        let id = detail.id;
        // The conversation may go on past the rows held with unread mail, which the
        // wait reads too (see `finish_pending_read`), though all the rows show read.
        if !detail.unread
            && self.unread_of_selected().is_empty()
            && self
                .selected_message_id
                .is_none_or(|row| self.conversation_unread_past_the_list(row).is_empty())
        {
            self.pending_read = None;
            return;
        }
        // Reopening what is already waiting doesn't start the wait over.
        if self.pending_read.as_ref().map(|(id, _)| *id) != Some(id) {
            let timer = cx.background_executor().timer(MARK_READ_DELAY);
            let task = cx.spawn(async move |this, cx| {
                timer.await;
                let _ = this.update(cx, |this, cx| this.finish_pending_read(id, cx));
            });
            self.pending_read = Some((id, task));
        }
    }

    /// The unread messages of the selected row, when it is a conversation.
    fn unread_of_selected(&self) -> Vec<i64> {
        self.selected_message_id
            .map(|row| self.conversations.unread_of(row))
            .unwrap_or_default()
    }

    /// The wait for message `id` is over: it becomes read if it is still the one open,
    /// and the rest of its conversation with it, as in Gmail.
    fn finish_pending_read(&mut self, id: i64, cx: &mut Context<Self>) {
        self.pending_read = None;
        let Some(detail) = self
            .selected_detail
            .as_ref()
            .filter(|detail| detail.id == id)
        else {
            return;
        };
        let account_id = detail.account_id;
        let mut unread = self.unread_of_selected();
        if detail.unread && !unread.contains(&id) {
            unread.push(id);
        }
        // A conversation going on past the rows held is read there too.
        if let Some(row) = self.selected_message_id {
            for past in self.conversation_unread_past_the_list(row) {
                if !unread.contains(&past) {
                    unread.push(past);
                }
            }
        }
        if unread.is_empty() {
            return;
        }
        for id in unread {
            let read = |db: &storage::Database, id| mail_actions::set_read(db, id, true);
            if let Ok(outcome) = self.store.apply_to_message(id, read) {
                self.after_action(account_id, outcome);
            }
        }
        self.refresh_counts();
        if let Some(row) = self.selected_message_id {
            self.conversations.set_read(row);
            if let Some(item) = self.list_messages.iter_mut().find(|m| m.id == row) {
                item.unread = false;
            }
        }
        self.reload_selected_detail();
        self.sync_app_menus(cx);
        cx.notify();
    }

    /// Fetches the selected message's body, if it was not downloaded yet.
    fn request_selected_body(&self) {
        let Some(detail) = self
            .selected_detail
            .as_ref()
            .filter(|detail| detail.body_state == storage::BODY_STATE_HEADERS)
        else {
            return;
        };
        if let Some(mail) = &self.mail {
            mail.engine()
                .send(detail.account_id, Command::FetchBody(detail.id));
        }
    }

    /// Hands queued server work to the account's sync worker.
    fn after_action(&self, account_id: i64, outcome: ActionOutcome) {
        if outcome.needs_sync {
            if let Some(mail) = &self.mail {
                mail.process_queue(account_id);
            }
        }
    }

    /// Runs a message action on the selected message through `mail_sync`
    /// (local change now, server op queued); see [`Self::apply_message_action`]
    /// for what stays selected.
    fn run_message_action(
        &mut self,
        cx: &mut Context<Self>,
        action: impl Fn(&storage::Database, i64) -> rusqlite::Result<ActionOutcome> + Send + 'static,
    ) {
        if !self.multi_selection.is_empty() {
            self.apply_action_to_selection(action, cx);
            return;
        }
        let Some(id) = self.selected_message_id else {
            return;
        };
        self.run_action_on_message(id, cx, action);
    }

    /// Runs `action` on every row of a multiple selection, even if one fails (the
    /// first error is reported), and leaves nothing selected: opening the next message
    /// would mark it read without it being asked for (deleting asks for it, in
    /// [`Self::delete_selection`]). The rows leave the list now.
    fn apply_action_to_selection(
        &mut self,
        action: impl Fn(&storage::Database, i64) -> rusqlite::Result<ActionOutcome> + Send + 'static,
        cx: &mut Context<Self>,
    ) {
        let all = self.all_selected_query();
        let ids = std::mem::take(&mut self.multi_selection);
        match all {
            Some((query, upto)) => self.run_on_mailbox(query, upto, &ids, action, cx),
            None => self.run_on_conversations(&ids, action, cx),
        }
        let ids: HashSet<i64> = ids.into_iter().collect();
        self.list_messages
            .retain(|message| !ids.contains(&message.id));
        self.clear_message_selection();
        self.sync_app_menus(cx);
        cx.notify();
    }

    /// Runs `action` on every row of a multiple selection that stays selected
    /// afterwards, because the rows stay listed (read state, star).
    fn apply_action_keeping_selection(
        &mut self,
        action: impl Fn(&storage::Database, i64) -> rusqlite::Result<ActionOutcome> + Send + 'static,
        cx: &mut Context<Self>,
    ) {
        match self.all_selected_query() {
            Some((query, upto)) => {
                self.run_on_mailbox(query, upto, &self.multi_selection, action, cx);
                // Under a filter the action may change what it narrows by (marking the
                // unread read): the mailbox it lists is no longer what was taken, so the
                // whole-mailbox selection ends and the rows held stay selected, as
                // Gmail's "all conversations selected" ends after a bulk action.
                if self.list_filter != ListFilter::All {
                    self.all_selected = None;
                    self.sync_app_menus(cx);
                    cx.notify();
                }
            }
            None => self.run_on_conversations(&self.multi_selection, action, cx),
        }
    }

    /// Runs `action` on every message of mailbox `query` (as the list's filter narrows
    /// it), read where the action runs: Select All of a mailbox the list holds only part
    /// of. The rows `held` (selected among those listed) go too: one listed whatever the
    /// filter (the open message, read since) shows selected and is counted.
    fn run_on_mailbox(
        &self,
        query: MailListQuery,
        upto: i64,
        held: &[i64],
        action: impl Fn(&storage::Database, i64) -> rusqlite::Result<ActionOutcome> + Send + 'static,
        cx: &mut Context<Self>,
    ) {
        let only = self.list_filter.flag();
        // Mail stored since Select All isn't part of it, held or not (an answer that
        // took a conversation's row).
        let held_rows: HashSet<i64> = held.iter().copied().filter(|id| *id <= upto).collect();
        let mut held = self.conversations.messages_of(held);
        held.retain(|id| *id <= upto);
        let with_held = move |mut ids: Vec<i64>| {
            let mut seen: HashSet<i64> = ids.iter().copied().collect();
            ids.extend(held.into_iter().filter(|id| seen.insert(*id)));
            ids
        };
        if !self.lists_conversations() {
            let ids = move |db: &storage::Database| {
                let mut ids = db.message_ids(&query, only)?;
                ids.retain(|id| *id <= upto);
                Ok(with_held(ids))
            };
            self.run_bulk_action_on(ids, action, true, cx);
            return;
        }
        // As the rows do ([`Self::run_on_conversations`]): only the newest message of
        // each conversation acts as itself, the rest as the rest of it (a report as spam
        // mutes the sender of the row, not everyone who answered).
        let filter = self.list_filter;
        let rows = std::sync::Arc::new(std::sync::OnceLock::<HashSet<i64>>::new());
        let ids = {
            let rows = rows.clone();
            move |db: &storage::Database| {
                let mut messages = db.list_messages(&query)?;
                messages.retain(|message| message.id <= upto);
                let (ids, mut heads) = mailbox_action_targets(messages, filter);
                // A row held acts as itself, as it does in the list.
                heads.extend(held_rows);
                rows.set(heads).ok();
                Ok(with_held(ids))
            }
        };
        let action = move |db: &storage::Database, id: i64| {
            if rows.get().is_some_and(|rows| rows.contains(&id)) {
                action(db, id)
            } else {
                mail_sync::as_rest_of_conversation(db, id, &action)
            }
        };
        self.run_bulk_action_on(ids, action, true, cx);
    }

    /// Runs `action` on every message of the conversations of `rows`, as Gmail does.
    /// Only the rows themselves teach Junk anything: reporting a conversation as spam
    /// mutes the sender of the row reported, not everyone who wrote in it.
    fn run_on_conversations(
        &self,
        rows: &[i64],
        action: impl Fn(&storage::Database, i64) -> rusqlite::Result<ActionOutcome> + Send + 'static,
        cx: &mut Context<Self>,
    ) {
        let listed = self.conversations.messages_of(rows);
        let rows: HashSet<i64> = rows.iter().copied().collect();
        // The list holds a window of the mailbox: a conversation can go on past it. The
        // rest of it in the mailbox (as the list's filter narrows it) is read where the
        // action runs.
        // Not while the rows shown are the previous mailbox's: the query is the next one's,
        // where the same thread would reach mail the user never saw.
        let query = self
            .list_query()
            .filter(|_| self.lists_conversations() && !self.mailbox_rows_coming());
        let only = self.list_filter.flag();
        // Mail stored since the rows were read never showed: an answer that came in
        // meanwhile isn't acted on unseen, as Select All leaves it (`AllSelected::upto`).
        let newest = self.list_newest;
        let threads: HashSet<(i64, String)> = match query {
            Some(_) => self
                .list_messages
                .iter()
                .filter(|message| rows.contains(&message.id))
                .filter_map(|message| Some((message.account_id, message.thread_id.clone()?)))
                .collect(),
            None => HashSet::new(),
        };
        let ids = move |db: &storage::Database| {
            let mut ids = listed;
            if let Some(query) = &query {
                let mut seen: HashSet<i64> = ids.iter().copied().collect();
                for (account_id, thread) in &threads {
                    for id in db.conversation_ids(query, only, *account_id, thread)? {
                        if newest.is_none_or(|newest| id <= newest) && seen.insert(id) {
                            ids.push(id);
                        }
                    }
                }
            }
            Ok(ids)
        };
        let action = move |db: &storage::Database, id: i64| {
            if rows.contains(&id) {
                action(db, id)
            } else {
                mail_sync::as_rest_of_conversation(db, id, &action)
            }
        };
        self.run_bulk_action_on(ids, action, true, cx);
    }

    /// Runs `action` on `ids` off the UI thread, on a connection of its own: each
    /// message takes several disk writes, and a selection can hold every message of
    /// a folder. Then reloads, reports the first error and wakes the workers. The moves
    /// can be undone if `undoable`.
    fn run_bulk_action(
        &self,
        ids: Vec<i64>,
        action: impl Fn(&storage::Database, i64) -> rusqlite::Result<ActionOutcome> + Send + 'static,
        undoable: bool,
        cx: &mut Context<Self>,
    ) {
        self.run_bulk_action_on(move |_| Ok(ids), action, undoable, cx);
    }

    /// [`Self::run_bulk_action`] on the messages `ids` picks on the action's own
    /// connection: a whole folder's (marking it read, emptying it) is read there too,
    /// off the UI thread.
    fn run_bulk_action_on(
        &self,
        ids: impl FnOnce(&storage::Database) -> rusqlite::Result<Vec<i64>> + Send + 'static,
        action: impl Fn(&storage::Database, i64) -> rusqlite::Result<ActionOutcome> + Send + 'static,
        undoable: bool,
        cx: &mut Context<Self>,
    ) {
        // The rows may already be gone from the list: a sync reload read before or
        // while this runs would bring them back until the work is done.
        self.store.begin_local_work();
        let path = self.store.path().to_path_buf();
        let work = cx.background_spawn(async move {
            let mut to_wake = HashSet::new();
            let opened =
                storage::Database::open(&path).and_then(|db| ids(&db).map(|ids| (db, ids)));
            let (db, ids) = match opened {
                Ok(opened) => opened,
                Err(error) => return (to_wake, Some(error), false, Vec::new()),
            };
            let mut first_error = None;
            let mut no_destination = false;
            let mut moved = Vec::new();
            for id in ids {
                let place = || db.message_place(id).ok().flatten();
                let before = place();
                let account_id = before.as_ref().map(|(account_id, _)| *account_id);
                let result = action(&db, id);
                moved.extend(moved_message(id, before, place()));
                match result {
                    Ok(outcome) => {
                        no_destination |= outcome.no_destination;
                        if outcome.needs_sync {
                            to_wake.extend(account_id);
                        }
                    }
                    Err(error) => {
                        first_error.get_or_insert(error);
                    }
                }
            }
            (to_wake, first_error, no_destination, moved)
        });
        cx.spawn(async move |this, cx| {
            let (to_wake, error, no_destination, moved) = work.await;
            this.update(cx, |this, cx| {
                this.store.end_local_work();
                for account_id in to_wake {
                    this.after_action(
                        account_id,
                        ActionOutcome {
                            changed: true,
                            needs_sync: true,
                            no_destination: false,
                        },
                    );
                }
                this.reload_message_list();
                this.last_reader_sig = None;
                if undoable {
                    this.record_moves(moved, cx);
                }
                this.refresh_notify_senders(cx);
                if let Some(error) = error {
                    this.set_status_note(Key::StatusActionFailed.with(cx.language(), &error), cx);
                } else if no_destination {
                    this.set_status_note(Key::StatusNoDestination.tr(cx.language()), cx);
                }
                this.sync_app_menus(cx);
                cx.notify();
            })
            .ok();
        })
        .detach();
    }

    /// Runs `action` on message `id` and hands its server work to the worker.
    fn act_on_message(
        &self,
        id: i64,
        action: impl FnOnce(&storage::Database, i64) -> rusqlite::Result<ActionOutcome>,
    ) -> rusqlite::Result<()> {
        let account_id = self
            .list_messages
            .iter()
            .find(|message| message.id == id)
            .map(|message| message.account_id)
            .or_else(|| {
                self.selected_detail
                    .as_ref()
                    .filter(|detail| detail.id == id)
                    .map(|detail| detail.account_id)
            });
        self.store.apply_to_message(id, action).map(|outcome| {
            if let Some(account_id) = account_id {
                self.after_action(account_id, outcome);
            }
        })
    }

    /// [`Self::run_message_action`] for any row, selected or not: on every message of
    /// its conversation, as in Gmail.
    fn run_action_on_message(
        &mut self,
        id: i64,
        cx: &mut Context<Self>,
        action: impl Fn(&storage::Database, i64) -> rusqlite::Result<ActionOutcome> + Send + 'static,
    ) {
        if self.conversations.is_several(id) || self.conversation_goes_on_past_the_list(id) {
            self.run_on_conversations(&[id], action, cx);
        } else {
            self.run_action_on_one(id, cx, action);
        }
    }

    /// Whether row `id`, alone among the rows held, has more of its conversation in
    /// the mailbox past them: it acts as the conversation it is.
    fn conversation_goes_on_past_the_list(&self, id: i64) -> bool {
        self.conversation_past_the_list(id).is_some()
    }

    /// The messages of the mailbox that row `id` stands for when its conversation goes
    /// on past the rows held (see [`Self::conversation_goes_on_past_the_list`]); `None`
    /// when the row is all of it, and while the rows shown are another mailbox's
    /// ([`Self::mailbox_rows_coming`]).
    fn conversation_past_the_list(&self, id: i64) -> Option<Vec<i64>> {
        let query = self.list_query().filter(|_| {
            self.list_more && self.lists_conversations() && !self.mailbox_rows_coming()
        })?;
        let (account_id, thread) = self
            .list_messages
            .iter()
            .find(|row| row.id == id)
            .and_then(|row| Some((row.account_id, row.thread_id.as_deref()?)))?;
        // Mail stored since the rows were read never showed (see `run_on_conversations`):
        // neither marked read nor deleted with the row.
        let listed = self.conversations.messages_of(&[id]);
        let ids: Vec<i64> = self
            .store
            .conversation_ids(&query, self.list_filter.flag(), account_id, thread)
            .into_iter()
            .filter(|member| {
                listed.contains(member) || self.list_newest.is_none_or(|newest| *member <= newest)
            })
            .collect();
        (ids.len() > 1).then_some(ids)
    }

    /// The unread messages of row `id`'s conversation in the mailbox (as the list's
    /// filter narrows it) when it goes on past the rows held; empty when the row is all
    /// of it.
    fn conversation_unread_past_the_list(&self, id: i64) -> Vec<i64> {
        let Some(members) = self.conversation_past_the_list(id) else {
            return Vec::new();
        };
        let (Some(query), Some((account_id, thread))) = (
            self.list_query(),
            self.list_messages
                .iter()
                .find(|row| row.id == id)
                .and_then(|row| Some((row.account_id, row.thread_id.clone()?))),
        ) else {
            return Vec::new();
        };
        self.store
            .conversation_ids(&query, Some(storage::ListFlag::Unread), account_id, &thread)
            .into_iter()
            .filter(|id| members.contains(id))
            .collect()
    }

    fn run_action_on_one(
        &mut self,
        id: i64,
        cx: &mut Context<Self>,
        action: impl FnOnce(&storage::Database, i64) -> rusqlite::Result<ActionOutcome>,
    ) {
        // Rebuilding the reader for a message it isn't showing would lose its scroll.
        let shown = self.row_is_selected(id) || self.open_message_id() == Some(id);
        let no_destination = Cell::new(false);
        let before = self.store.message_place(id);
        let result = self.apply_message_action(id, |db, id| {
            let outcome = action(db, id)?;
            no_destination.set(outcome.no_destination);
            Ok(outcome)
        });
        if let Err(error) = result {
            self.set_status_note(Key::StatusActionFailed.with(cx.language(), &error), cx);
        } else if no_destination.get() {
            self.set_status_note(Key::StatusNoDestination.tr(cx.language()), cx);
        }
        let after = self.store.message_place(id);
        self.record_moves(moved_message(id, before, after).into_iter().collect(), cx);
        self.refresh_notify_senders(cx);
        self.sync_app_menus(cx);
        if shown {
            self.last_reader_sig = None;
        }
        cx.notify();
    }

    /// Runs `action` on message `id` and refreshes the list. A selected message that
    /// left the list leaves nothing open, rather than opening the next one and marking
    /// it read; the arrow keys carry on from the row that took its place. Deleting goes
    /// on to the next row itself: see [`Self::delete_message`].
    fn apply_message_action(
        &mut self,
        id: i64,
        action: impl FnOnce(&storage::Database, i64) -> rusqlite::Result<ActionOutcome>,
    ) -> rusqlite::Result<()> {
        let position = self.list_messages.iter().position(|m| m.id == id);
        // The keys can be on a row that isn't selected: with nothing open, they carry on
        // from it, and Ctrl-clicking a row off leaves them there.
        let keys_on_it = self.selected_message_id == Some(id) || self.selection_focus == Some(id);
        let result = self.act_on_message(id, action);
        self.reload_message_list();
        let left_the_list = !self.list_messages.iter().any(|m| m.id == id);
        if keys_on_it && left_the_list {
            // The first of several is also the row the reader falls back on showing.
            let selected = self
                .selected_message_id
                .or(self.multi_selection.first().copied());
            self.selection_focus = match selected {
                Some(selected) => Some(selected),
                None => position.and_then(|ix| {
                    self.list_messages
                        .get(ix)
                        .or_else(|| self.list_messages.last())
                        .map(|m| m.id)
                }),
            };
        }
        if left_the_list && self.selection_anchor == Some(id) {
            self.selection_anchor = self.selection_focus;
        }
        result
    }

    /// Offers to undo what moved `moved`.
    fn record_moves(&mut self, moved: Vec<MovedMessage>, cx: &mut Context<Self>) {
        let Some(first) = moved.first() else {
            return;
        };
        let language = cx.language();
        let path = first.target();
        let folder = self
            .store
            .state()
            .folders
            .get(&first.account_id)
            .into_iter()
            .flatten()
            .find(|folder| folder.path == path)
            .map_or_else(
                || commands::system_folder_label(path, language),
                |folder| commands::folder_display_name(folder, language),
            );
        let text = locale::moved_notice(language, moved.len(), &folder);
        self.undo.push(UndoStep::Moved(moved));
        self.show_notice(text, true, undo::MOVE_NOTICE, cx);
    }

    /// Shows `text` at the bottom of the window for `time`.
    fn show_notice(
        &mut self,
        text: impl Into<SharedString>,
        can_undo: bool,
        time: Duration,
        cx: &mut Context<Self>,
    ) {
        let seq = self.undo.show(text, can_undo);
        cx.spawn(async move |this, cx| {
            cx.background_executor().timer(time).await;
            this.update(cx, |this, cx| {
                if this.undo.hide(Some(seq)) {
                    cx.notify();
                }
            })
            .ok();
        })
        .detach();
        cx.notify();
    }

    /// Undoes the last move, or the send of a message still here, which opens again.
    pub(crate) fn undo_last(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(step) = self.undo.pop() else {
            return;
        };
        self.undo.hide(None);
        match step {
            UndoStep::Moved(moved) => {
                let ids = moved.iter().map(|message| message.id).collect();
                let before: HashMap<i64, Vec<String>> = moved
                    .into_iter()
                    .map(|message| (message.id, message.before))
                    .collect();
                self.run_bulk_action(
                    ids,
                    move |db, id| match before.get(&id) {
                        Some(folders) => mail_actions::undo_move(db, id, folders),
                        None => Ok(ActionOutcome::default()),
                    },
                    false,
                    cx,
                );
                let done = Key::NoticeUndone.tr(cx.language());
                self.show_notice(done, false, undo::MOVE_NOTICE / 2, cx);
            }
            UndoStep::Queued(id) => match self.store.stop_outgoing(id) {
                Ok(true) => self.edit_unsent(id, window, cx),
                Ok(false) => {
                    let late = Key::NoticeTooLate.tr(cx.language());
                    self.show_notice(late, false, undo::MOVE_NOTICE / 2, cx);
                }
                Err(error) => self.report_unsent_error(error, cx),
            },
        }
        self.sync_app_menus(cx);
        cx.notify();
    }

    pub(crate) fn set_undo_send_secs(&mut self, secs: u32, cx: &mut Context<Self>) {
        if self.undo_send_secs != secs {
            self.undo_send_secs = secs.min(MAX_UNDO_SEND_SECS);
            self.request_save(cx);
            cx.notify();
        }
    }

    /// Whether no message is being held for its send to be undone. The ones held go out
    /// now, and the app quits by itself once they did: left here, they would only go at
    /// the next launch.
    fn held_mail_is_out(&mut self, cx: &mut Context<Self>) -> bool {
        let now = dates::now_unix();
        let horizon = now + i64::from(MAX_UNDO_SEND_SECS);
        let held: Vec<OutgoingRow> = self
            .store
            .state()
            .accounts
            .iter()
            .flat_map(|account| self.store.due_outgoing(account.id, horizon))
            .filter(|row| {
                row.state == OutgoingState::Queued
                    && row.deferrals == 0
                    && row.next_attempt_at > now
            })
            .collect();
        if held.is_empty() || self.mail.is_none() {
            return true;
        }
        for row in &held {
            if let Err(error) = self.store.release_outgoing(row.id, now) {
                eprintln!("BGMail: could not send a held message: {error}");
            }
            self.undo.forget_queued(row.id);
            self.wake_account(row.account_id);
        }
        let sending = Key::NoticeSending.tr(cx.language());
        self.show_notice(sending, false, QUIT_SEND_WAIT, cx);
        // The quit goes on once the mail is out, with what was to run as it quits
        // (`quit_then`, joined by any quit asked for meanwhile).
        self.quit_pending = true;
        cx.spawn(async move |this, cx| {
            let step = Duration::from_millis(250);
            for _ in 0..(QUIT_SEND_WAIT.as_millis() / step.as_millis()) {
                cx.background_executor().timer(step).await;
                let waiting = this.update(cx, |this, _| {
                    held.iter().any(|row| {
                        this.store.outgoing(row.id).is_some_and(|row| {
                            matches!(row.state, OutgoingState::Queued | OutgoingState::Sending)
                                && row.deferrals == 0
                        })
                    })
                });
                if !waiting.unwrap_or(false) {
                    break;
                }
            }
            let then = this.update(cx, |this, _| {
                this.quit_pending = false;
                this.quit_then.take()
            });
            let _ = cx.update(|cx| match then {
                Ok(Some(then)) => crate::schedule_quit_then(cx, then),
                _ => crate::schedule_quit(cx),
            });
        })
        .detach();
        false
    }

    fn render_notice(&self, notice: &undo::Notice, cx: &mut Context<Self>) -> impl IntoElement {
        let colors = cx.theme().colors();
        let language = cx.language();
        div()
            .absolute()
            .left_0()
            .right_0()
            .bottom(px(36.0))
            .flex()
            .justify_center()
            .child(
                h_flex()
                    .id("notice")
                    .occlude()
                    .max_w(px(520.0))
                    .pl_3()
                    .pr_1()
                    .py_1()
                    .gap_2()
                    .bg(colors.elevated_surface_background)
                    .border_1()
                    .border_color(colors.border)
                    .rounded_md()
                    .shadow_lg()
                    .child(
                        div().min_w_0().py_1().child(
                            Label::new(notice.text.clone())
                                .size(LabelSize::Small)
                                .single_line(),
                        ),
                    )
                    .when(notice.can_undo, |el| {
                        el.child(
                            Button::new("notice-undo", Key::CommandUndo.tr(language))
                                .style(ui::ButtonStyle::Ghost)
                                .on_click(cx.listener(|this, _, window, cx| {
                                    this.undo_last(window, cx);
                                })),
                        )
                    })
                    .child(
                        IconButton::new("notice-close", IconName::Clear)
                            .color(Color::Muted)
                            .on_click(cx.listener(|this, _, _, cx| {
                                this.undo.hide(None);
                                cx.notify();
                            })),
                    ),
            )
    }

    /// Moves messages dragged onto a folder of their account.
    fn move_messages_to_folder(&mut self, ids: &[i64], folder_path: &str, cx: &mut Context<Self>) {
        let target = folder_path.to_string();
        let action =
            move |db: &storage::Database, id: i64| mail_actions::move_to_folder(db, id, &target);
        match ids {
            [id] => self.run_action_on_message(*id, cx, action),
            _ => {
                self.multi_selection = ids.to_vec();
                self.run_message_action(cx, action);
            }
        }
    }

    /// What dragging a row of a multiple selection means, worked out once per list render:
    /// it takes reading every row.
    fn selection_drag(&self) -> Option<SelectionDrag> {
        if self.multi_selection.is_empty() {
            return None;
        }
        let chosen: HashSet<i64> = self.multi_selection.iter().copied().collect();
        let mut rows = self
            .list_messages
            .iter()
            .filter(|message| chosen.contains(&message.id));
        let mut movable = true;
        let mut first_account = None;
        let mut one_account = true;
        for message in &mut rows {
            movable &= !commands::message_only_in_sent(&message.folders_csv);
            one_account &= *first_account.get_or_insert(message.account_id) == message.account_id;
        }
        // Select All of a unified mailbox also takes the rows past those held, which may
        // be any account's: no one account's folder can take them all.
        let one_account = one_account && !self.all_selected_spans_accounts();
        Some(SelectionDrag {
            movable,
            account_id: first_account.filter(|_| one_account),
        })
    }

    /// Whether Select All took a unified mailbox while there are several accounts: the
    /// messages past the rows held can belong to accounts none of those rows does.
    fn all_selected_spans_accounts(&self) -> bool {
        matches!(
            self.all_selected_query(),
            Some((MailListQuery::GlobalSystemFolder(_), _))
        ) && self.store.state().accounts.len() > 1
    }

    /// What dragging `message` takes along: the whole selection when the row is part of
    /// it. `None` when that includes sent mail, which can't be moved.
    fn dragged_messages(
        &self,
        message: &MessageListItem,
        selection: Option<&SelectionDrag>,
    ) -> Option<DraggedMessages> {
        if self.showing_sent() {
            return None;
        }
        let (ids, account_id, movable) = match selection {
            Some(drag) if self.multi_selection.contains(&message.id) => {
                (self.multi_selection.clone(), drag.account_id, drag.movable)
            }
            _ => (
                vec![message.id],
                Some(message.account_id),
                !commands::message_only_in_sent(&message.folders_csv),
            ),
        };
        movable.then(|| DraggedMessages {
            row_id: message.id,
            ids,
            account_id,
            progress: Rc::default(),
        })
    }

    /// Toggles read/unread of the selected message (it stays selected).
    pub(crate) fn toggle_message_read(&mut self, cx: &mut Context<Self>) {
        // The user has decided: the wait must not undo a choice of unread.
        self.pending_read = None;
        if let Some(bulk) = self.bulk_selection() {
            let read = bulk.has_unread;
            self.apply_action_keeping_selection(
                move |db, id| mail_actions::set_read(db, id, read),
                cx,
            );
            return;
        }
        let Some(detail) = self.selected_detail.as_ref() else {
            return;
        };
        let read = detail.unread || !self.unread_of_selected().is_empty();
        let id = detail.id;
        if read {
            self.kept_unread.remove(&id);
        } else {
            self.kept_unread.insert(id);
        }
        self.run_message_action(cx, move |db, id| mail_actions::set_read(db, id, read));
    }

    // ----- Sync engine ------------------------------------------------------

    /// Starts the sync engine and every remote account. Secrets are read from
    /// the keychain asynchronously, so startup never waits on them (or on the
    /// network).
    pub(crate) fn start_mail(&mut self, cx: &mut Context<Self>) {
        if self.mail.is_some() {
            return;
        }
        let (service, events) = MailService::new(self.store.path().to_path_buf());
        self.mail = Some(service);
        cx.spawn(async move |this, cx| {
            while let Ok(event) = events.recv().await {
                if this
                    .update(cx, |this, cx| this.on_sync_event(event, cx))
                    .is_err()
                {
                    break;
                }
            }
        })
        .detach();
        for account in self.store.state().accounts.clone() {
            self.start_account(&account, cx);
        }
        let path = self.store.path().to_path_buf();
        cx.background_spawn(async move {
            if let Err(error) = index_recipients(&path) {
                eprintln!("BGMail: could not index the recipients: {error}");
            }
        })
        .detach();
    }

    /// The account's key in the keychain (see [`MailStore::secret_key`]).
    fn secret_key(&self, config: &AccountConfig) -> Option<String> {
        self.store.secret_key(config)
    }

    /// Reads an account's secret from the keychain and starts its worker.
    fn start_account(&mut self, account: &storage::Account, cx: &mut Context<Self>) {
        if account.provider == storage::PROVIDER_LOCAL {
            return;
        }
        let Some(config) = AccountConfig::from_json(&account.config_json) else {
            self.account_start_errors
                .insert(account.id, StartError::NotRemote);
            return;
        };
        let Some(key) = self.secret_key(&config) else {
            self.start_account_with_secret(account.id, &account.config_json, None, cx);
            return;
        };
        let read = cx.read_credentials(&key);
        let account_id = account.id;
        let config_json = account.config_json.clone();
        let mut first = Some(read);
        let mut app = cx.to_async();
        let executor = cx.background_executor().clone();
        let wait = move || executor.timer(crate::sign_in_alert::RECHECK_DELAY);
        let this_for_read = cx.entity().downgrade();
        cx.spawn(async move |this, cx| {
            let read = || {
                first.take().unwrap_or_else(|| {
                    this_for_read
                        .update(&mut app, |_, cx| cx.read_credentials(&key))
                        .unwrap_or_else(|error| Task::ready(Err(error)))
                })
            };
            let secret = crate::sign_in_alert::read_secret(read, wait).await;
            this.update(cx, |this, cx| {
                this.start_account_with_secret(account_id, &config_json, secret.as_deref(), cx)
            })
            .ok();
        })
        .detach();
    }

    fn start_account_with_secret(
        &mut self,
        account_id: i64,
        config_json: &str,
        secret: Option<&[u8]>,
        cx: &mut Context<Self>,
    ) {
        // Removed while its keychain read was pending: a worker started now
        // would outlive the account, the removal's stop job being superseded.
        if !self
            .store
            .state()
            .accounts
            .iter()
            .any(|account| account.id == account_id)
        {
            return;
        }
        let Some(mail) = self.mail.as_mut() else {
            return;
        };
        let (tokens, rotated) = async_channel::unbounded::<String>();
        let connector = secret.ok_or(StartError::MissingSecret).and_then(|secret| {
            mail_service::connector_for(config_json, secret, move |token| {
                let _ = tokens.try_send(token.to_string());
            })
        });
        match connector {
            Ok(connector) => {
                self.account_start_errors.remove(&account_id);
                // Replacing a running worker waits for it to wind down.
                let start = mail.start_account(account_id, connector);
                cx.background_spawn(async move { start() }).detach();
                self.keep_refresh_tokens(account_id, config_json, rotated, cx);
            }
            Err(error) => {
                self.account_start_errors.insert(account_id, error);
                // After this update: it may come from Settings (new credentials), which
                // `ask_sign_in` reads.
                let this = cx.entity().downgrade();
                cx.defer(move |cx| {
                    this.update(cx, |this, cx| this.ask_sign_in(cx)).ok();
                });
            }
        }
        cx.notify();
    }

    /// Stores each refresh token the provider gives an account, until its connector goes.
    fn keep_refresh_tokens(
        &self,
        account_id: i64,
        config_json: &str,
        rotated: async_channel::Receiver<String>,
        cx: &mut Context<Self>,
    ) {
        let Some(config) = AccountConfig::from_json(config_json) else {
            return;
        };
        cx.spawn(async move |this, cx| {
            while let Ok(token) = rotated.recv().await {
                let kept = this.update(cx, |this, cx| {
                    // Removed meanwhile: its secret was forgotten, and stays so.
                    if this
                        .store
                        .state()
                        .accounts
                        .iter()
                        .any(|account| account.id == account_id)
                    {
                        this.store_secret(&config, &token, cx);
                    }
                });
                if kept.is_err() {
                    break;
                }
            }
        })
        .detach();
    }

    /// Applies one engine event to the UI.
    fn on_sync_event(&mut self, event: SyncEvent, cx: &mut Context<Self>) {
        match event {
            SyncEvent::Status { account_id, status } => {
                if self.store.hidden_accounts().contains(&account_id) {
                    return;
                }
                if self.sign_in_alerts.on_status(account_id, &status) {
                    self.recheck_sign_in(account_id, cx);
                }
                if let Some(mail) = self.mail.as_mut() {
                    mail.set_status(account_id, status);
                }
                // The first sync's end comes with a status change.
                self.store.refresh_inbox_synced(account_id);
                self.ask_sign_in(cx);
                cx.notify();
            }
            SyncEvent::FolderRenamed {
                account_id,
                old_path,
                new_path,
            } => {
                self.follow_folder_rename(account_id, &old_path, &new_path);
                // The open mailbox now has the new name: a background read in flight
                // may still list the old one, and showing it would leave the folder
                // as missing. Reading the folders now also drops that read.
                self.store.refresh_accounts();
                // The badges are kept by path: the renamed folder's would read 0.
                self.store.refresh_counts();
                cx.notify();
            }
            SyncEvent::FolderActionFailed { error, refusal, .. } => {
                let language = cx.language();
                let note = match refusal {
                    Some(FolderRefusal::HoldsSystemFolder) => {
                        Key::FolderHoldsSystem.tr(language).to_string()
                    }
                    Some(FolderRefusal::NoTrash) => {
                        Key::FolderDeleteNoTrash.tr(language).to_string()
                    }
                    Some(FolderRefusal::MailKeepsArriving) => {
                        Key::FolderMailKeepsArriving.tr(language).to_string()
                    }
                    None => Key::StatusActionFailed.with(language, &error),
                };
                self.set_status_note(note, cx);
            }
            SyncEvent::MailboxChanged { .. } | SyncEvent::FoldersChanged { .. } => {
                self.schedule_reload(cx);
            }
            // Each folder synced in the background already said its mail changed.
            SyncEvent::FoldersSynced { .. } => {}
            SyncEvent::NewMail {
                account_id,
                messages,
            } => {
                if self.notifications_enabled {
                    let account = self
                        .store
                        .state()
                        .accounts
                        .iter()
                        .find(|account| account.id == account_id)
                        .map(|account| account.name.clone())
                        .unwrap_or_default();
                    let clicks = cx
                        .try_global::<crate::NotificationClicks>()
                        .map(|clicks| clicks.0.clone());
                    crate::notifications::notify_new_mail(
                        &account,
                        &messages,
                        cx.language(),
                        clicks,
                    );
                }
                self.schedule_reload(cx);
            }
            SyncEvent::SearchFound {
                account_id,
                text,
                message_ids,
            } => {
                if text == self.server_search.text && self.server_search.waiting.remove(&account_id)
                {
                    self.server_search.found.extend(message_ids);
                    if self.searching() {
                        self.reload_list_rows();
                    }
                    cx.notify();
                }
            }
            SyncEvent::BodyReady { message_id } => {
                self.brand_logos.body_ready(message_id);
                if self.open_message_id() == Some(message_id) {
                    self.reload_selected_detail();
                    self.last_reader_sig = None;
                }
                if self
                    .multi_preview
                    .as_ref()
                    .is_some_and(|d| d.id == message_id)
                {
                    self.reload_multi_preview();
                    self.last_reader_sig = None;
                }
                self.schedule_reload(cx);
            }
            SyncEvent::BodyFailed { message_id, error } => {
                if self.open_message_id() == Some(message_id) {
                    self.set_status_note(Key::StatusBodyFailed.with(cx.language(), &error), cx);
                }
            }
            SyncEvent::BodyRejected { message_id } => {
                if self.open_message_id() == Some(message_id) {
                    self.set_status_note(Key::StatusBodyRejected.tr(cx.language()), cx);
                }
            }
            SyncEvent::Sent { outbox_id, .. } => {
                self.undo.forget_queued(outbox_id);
                self.set_status_note(Key::StatusMessageSent.tr(cx.language()), cx);
                self.refresh_unsent();
                self.schedule_reload(cx);
            }
            SyncEvent::SendFailed {
                error, permanent, ..
            } => {
                let key = if permanent {
                    Key::StatusSendFailed
                } else {
                    Key::StatusSendRetrying
                };
                self.set_status_note(key.with(cx.language(), &error), cx);
                self.refresh_unsent();
            }
            SyncEvent::SentCopyFailed { error, .. } => {
                let failed = Key::StatusSentCopyFailed.tr(cx.language());
                self.set_status_note(format!("{failed}: {error}"), cx);
            }
        }
    }

    /// Shows `note` in the status bar for a few seconds.
    pub(crate) fn set_status_note(
        &mut self,
        note: impl Into<SharedString>,
        cx: &mut Context<Self>,
    ) {
        self.status_note = Some(note.into());
        self.status_note_seq += 1;
        let token = self.status_note_seq;
        cx.spawn(async move |this, cx| {
            cx.background_executor().timer(Duration::from_secs(6)).await;
            this.update(cx, |this, cx| {
                if this.status_note_seq == token {
                    this.status_note = None;
                    cx.notify();
                }
            })
            .ok();
        })
        .detach();
        cx.notify();
    }

    /// Reloads accounts, folders and the list once a burst of engine events
    /// settles (an initial sync emits one event per header batch). The reading runs
    /// off the UI thread ([`crate::store::SnapshotReader`]): this comes while the user
    /// may be scrolling, and a large folder takes tens of milliseconds to read.
    fn schedule_reload(&mut self, cx: &mut Context<Self>) {
        match self.reload {
            SyncReload::Idle => {}
            SyncReload::Waiting => return,
            // What changed now may have been read already: read again after.
            SyncReload::Reading | SyncReload::ReadingThenAgain => {
                self.reload = SyncReload::ReadingThenAgain;
                return;
            }
        }
        self.reload = SyncReload::Waiting;
        cx.spawn(async move |this, cx| {
            // No read is current while a bulk action writes: wait for it to end rather
            // than read all the mail, drop it and read it again every step meanwhile.
            loop {
                cx.background_executor().timer(SYNC_RELOAD_DELAY).await;
                match this.update(cx, |this, _| this.store.has_local_work()) {
                    Ok(true) => {}
                    Ok(false) => break,
                    Err(_) => return,
                }
            }
            let Ok((reader, query)) = this.update(cx, |this, _| {
                this.reload = SyncReload::Reading;
                (this.store.snapshot_reader(), this.sync_reload_request())
            }) else {
                return;
            };
            let read = cx.background_spawn({
                let query = query.clone();
                async move { reader.read(query.as_ref()) }
            });
            let snapshot = read.await;
            this.update(cx, |this, cx| {
                let again = this.reload == SyncReload::ReadingThenAgain;
                this.reload = SyncReload::Idle;
                if this.finish_sync_reload(snapshot, query, cx) || again {
                    this.schedule_reload(cx);
                }
            })
            .ok();
        })
        .detach();
    }

    /// The rows a sync reload reads with its snapshot: the list's, and, while the rows of
    /// the mailbox moved to are on their way, what it had selected wherever new mail
    /// pushed it, as that read keeps it: rows shown before it come would drop it.
    fn sync_reload_request(&self) -> Option<crate::store::ListRequest> {
        self.list_request_restoring(self.mailbox_rows_coming())
    }

    /// Shows a snapshot read for a sync reload. The list's rows are used only if the
    /// list still shows what they were read for; otherwise (the user moved meanwhile,
    /// or the read failed) the list is read again here. A snapshot read before
    /// something the app shows was refreshed (the user read, moved or deleted mail) is
    /// older than what shows: it is dropped, and `true` asks for another read.
    fn finish_sync_reload(
        &mut self,
        snapshot: rusqlite::Result<crate::store::Snapshot>,
        query: Option<crate::store::ListRequest>,
        cx: &mut Context<Self>,
    ) -> bool {
        // Whether the snapshot brought the counts: a list read here then needs none.
        let (rows, counted) = match snapshot {
            Ok(snapshot) if !self.store.is_current(&snapshot) => return true,
            Ok(snapshot) => (self.store.apply(snapshot), true),
            Err(error) => {
                eprintln!("BGMail: could not read the mail: {error}");
                self.store.refresh_accounts();
                self.store.refresh_unsent();
                (None, false)
            }
        };
        self.leave_missing_mailboxes();
        match rows.filter(|_| query.as_ref().is_some_and(|query| self.list_shows(query))) {
            // As current as a read of this mailbox still on its way (nothing changed
            // since the snapshot was read): that one no longer shows its rows.
            Some(rows) => self.show_current_rows(rows),
            // A search, or a mailbox the user moved to: only its rows are missing. A
            // large one is read off the UI thread, again if a read was on its way (it may
            // be older than this snapshot).
            None if counted => {
                // A read superseded already brought its selection back.
                let restore = self.mailbox_rows_coming();
                match self
                    .list_request_restoring(restore)
                    .filter(|_| self.store.lists_read_in_background())
                {
                    Some(query) => self.read_list_in_background(query, restore, cx),
                    None => self.reload_list_rows(),
                }
            }
            None => self.reload_message_list(),
        }
        if self.store.state().unsent.is_empty() {
            self.unsent_panel_open = false;
        }
        self.refresh_notify_senders(cx);
        self.sync_app_menus(cx);
        cx.notify();
        false
    }

    /// Re-reads accounts, folders and the current list from the database.
    pub(crate) fn reload_from_database(&mut self) {
        self.store.refresh_accounts();
        self.leave_missing_mailboxes();
        self.reload_message_list();
        self.refresh_unsent();
    }

    /// The database file, for work on its own connection.
    pub(crate) fn database_path(&self) -> &std::path::Path {
        self.store.path()
    }

    /// What was open may be gone, or may be back under its old name after the server
    /// refused a rename: an empty list would be left titled with a raw path.
    fn leave_missing_mailboxes(&mut self) {
        let folders = &self.store.state().folders;
        // With a folder change in the queue it may be on its way: the engine says so when
        // it is done, and a renamed folder stays open.
        let settled = |account_id: i64| self.store.folders_settled(account_id);
        let missing = |mailbox: &Selection| match mailbox {
            Selection::Global(_) => false,
            Selection::Mailbox {
                account_id,
                folder_path,
            } => {
                folders.get(account_id).is_some_and(|folders| {
                    !folders.iter().any(|folder| folder.path == *folder_path)
                }) && settled(*account_id)
            }
        };
        let inbox = Selection::Global(GlobalMailbox::Inbox);
        if self.pre_search_mailbox.as_ref().is_some_and(missing) {
            self.pre_search_mailbox = Some(inbox.clone());
        }
        if missing(&self.selected_mailbox) {
            self.clear_message_selection();
            self.selected_mailbox = inbox;
        }
    }

    /// Re-reads the outbox rows that stopped retrying (subjects already
    /// parsed are reused: the raw may carry large attachments).
    fn refresh_unsent(&mut self) {
        self.store.refresh_unsent();
        if self.store.state().unsent.is_empty() {
            self.unsent_panel_open = false;
        }
    }

    /// Moves off the mailboxes of an account going away: the one shown and the one a
    /// search returns to.
    fn forget_removed_account_mailboxes(&mut self, account_id: i64) {
        let inbox = Selection::Global(GlobalMailbox::Inbox);
        let of_account = |mailbox: &Selection| matches!(mailbox, Selection::Mailbox { account_id: id, .. } if *id == account_id);
        if of_account(&self.selected_mailbox) {
            self.selected_mailbox = inbox.clone();
        }
        if self.pre_search_mailbox.as_ref().is_some_and(of_account) {
            self.pre_search_mailbox = Some(inbox);
        }
    }

    /// Keeps the unsent list current on its own: a message can get stuck with no event
    /// to tell, as when its account is offline.
    pub(crate) fn watch_unsent(&self, cx: &mut Context<Self>) {
        cx.spawn(async move |this, cx| loop {
            cx.background_executor().timer(UNSENT_REFRESH).await;
            let alive = this.update(cx, |this, cx| {
                let before = this.store.state().unsent.clone();
                this.refresh_unsent();
                if this.store.state().unsent != before {
                    cx.notify();
                }
            });
            if alive.is_err() {
                return;
            }
        })
        .detach();
    }

    /// Opens what a clicked new-mail notification was about: the unified Inbox (new
    /// mail always lands in an Inbox), at that message. A summary of several, or a
    /// message no longer there, just shows the Inbox. Returns whether the message
    /// was found and selected.
    pub(crate) fn open_from_notification(
        &mut self,
        message_id: Option<i64>,
        cx: &mut Context<Self>,
    ) -> bool {
        if self.onboarding_active() {
            return false;
        }
        let inbox = Selection::Global(GlobalMailbox::Inbox);
        if self.search_is_active(cx) || self.selected_mailbox != inbox {
            self.select_mailbox(inbox, cx);
            // The message is looked for among the Inbox's rows: read them now rather
            // than find it among the previous mailbox's, still shown while a large
            // store reads the Inbox off the UI thread.
            if self.pending_list.is_some_and(|pending| !pending.superseded) {
                self.reload_list_rows();
                self.mailbox_shown(cx);
            }
        }
        let Some(id) = message_id else {
            return false;
        };
        let listed = |view: &Self| {
            let row = view.conversations.row_of(id);
            view.list_messages
                .iter()
                .any(|m| m.id == row)
                .then_some(row)
        };
        if listed(self).is_none() {
            // It may have come after the last reload, be hidden by a filter, or be older
            // than the rows the list holds: read it with them.
            self.list_filter = ListFilter::All;
            self.refresh_counts();
            match self.list_request() {
                Some(mut request) => {
                    request.keep.push(id);
                    let rows = self.store.list_rows(&request).unwrap_or_default();
                    self.show_current_rows(rows);
                }
                None => self.reload_list_rows(),
            }
            cx.notify();
        }
        let Some(row) = listed(self) else {
            return false;
        };
        self.selection_anchor = Some(row);
        self.selection_focus = Some(row);
        // Already open: reloading would only make the reader flash.
        if self.open_message_id() != Some(id) {
            self.select_only(row);
            self.open_in_conversation = Some(id).filter(|id| *id != row);
            self.on_message_selection_changed(cx);
        }
        self.reveal_selected_message();
        true
    }

    /// Asks every account to sync now ("Get mail").
    pub(crate) fn sync_now(&mut self, cx: &mut Context<Self>) {
        if let Some(mail) = &self.mail {
            for account in &self.store.state().accounts {
                let command = get_mail_command(mail.status(account.id));
                mail.engine().send(account.id, command);
            }
        }
        cx.notify();
    }

    // ----- Accounts -----------------------------------------------------------

    /// The stored accounts (settings window).
    pub(crate) fn accounts(&self) -> &[storage::Account] {
        &self.store.state().accounts
    }

    /// Sync status of an account, for the settings window.
    pub(crate) fn account_status(&self, account_id: i64) -> Option<mail_sync::AccountStatus> {
        self.mail
            .as_ref()
            .and_then(|mail| mail.status(account_id).cloned())
    }

    /// How an account is doing, for Settings and the sidebar. A first refusal, being
    /// checked again (`sign_in_alert`), still reads as connecting.
    pub(crate) fn account_health(&self, account: &storage::Account) -> AccountHealth {
        let status = self.account_status(account.id);
        if self.sign_in_alerts.rechecking(account.id)
            && matches!(status, Some(AccountStatus::AuthFailed { .. }))
        {
            return AccountHealth::Syncing;
        }
        let uses_oauth =
            AccountConfig::from_json(&account.config_json).is_some_and(|c| c.uses_oauth());
        account_setup::account_health(
            &account.provider,
            uses_oauth,
            status.as_ref(),
            self.account_start_error(account.id),
        )
    }

    /// Whether the account lost its sign-in for good and only the user can bring it
    /// back: the sidebar and the status bar say so.
    fn account_needs_sign_in(&self, account: &storage::Account) -> bool {
        self.sign_in_alerts.needs_user(
            account.id,
            self.account_health(account),
            self.account_start_error(account.id).is_some(),
        )
    }

    /// The account to ask about now: the first, in the sidebar's order, that needs the
    /// user and wasn't asked about this refusal. None during the first-run setup.
    fn sign_in_to_ask(&self) -> Option<i64> {
        if self.onboarding_active() {
            return None;
        }
        self.store
            .state()
            .accounts
            .iter()
            .find(|account| {
                self.sign_in_alerts.should_ask(
                    account.id,
                    self.account_health(account),
                    self.account_start_error(account.id).is_some(),
                )
            })
            .map(|account| account.id)
    }

    /// Tries a first refusal once more after a moment (see `sign_in_alert`), unless the
    /// account moved on meanwhile (the user's "Get mail", new credentials).
    fn recheck_sign_in(&mut self, account_id: i64, cx: &mut Context<Self>) {
        let timer = cx.background_executor().timer(sign_in_alert::RECHECK_DELAY);
        cx.spawn(async move |this, cx| {
            timer.await;
            this.update(cx, |this, _| {
                let Some(mail) = &this.mail else {
                    return;
                };
                if this.sign_in_alerts.rechecking(account_id)
                    && matches!(
                        mail.status(account_id),
                        Some(AccountStatus::AuthFailed { .. })
                    )
                {
                    mail.engine().send(account_id, Command::Reconnect);
                }
            })
            .ok();
        })
        .detach();
    }

    /// Opens Settings ▸ Accounts on the reconnect panel of an account that lost its
    /// sign-in, as Thunderbird puts its login prompt in front of the user, once per
    /// refusal (`sign_in_alert`).
    /// One account at a time, as Thunderbird's prompts queue: while the panel shows
    /// another account, the next waits until it is put off or the window closes, so a
    /// new password being tried there keeps its panel and shows how it went.
    pub(crate) fn ask_sign_in(&mut self, cx: &mut Context<Self>) {
        // A window on its way (opened after this update) will show the one asked first.
        if self.settings_window_opening {
            return;
        }
        let Some(account_id) = self.sign_in_to_ask() else {
            return;
        };
        let shown = self
            .settings_window
            .and_then(|handle| handle.read(cx).ok())
            .and_then(|settings| settings.reconnect_account());
        let waits = shown.is_some_and(|shown| {
            shown != account_id
                && self
                    .store
                    .state()
                    .accounts
                    .iter()
                    .any(|account| account.id == shown)
        });
        if waits {
            return;
        }
        self.sign_in_alerts.asked(account_id);
        self.open_settings_on(SettingsOpen::Reconnect(account_id), None, cx);
    }

    /// The reconnect panel of an account, asked for from the sidebar or the status bar.
    fn open_reconnect(&mut self, account_id: i64, window: &Window, cx: &mut Context<Self>) {
        self.sign_in_alerts.asked(account_id);
        self.open_settings_on(SettingsOpen::Reconnect(account_id), Some(window), cx);
    }

    /// "Try again" with the same credentials: a new connection.
    pub(crate) fn reconnect_account(&self, account_id: i64) {
        if let Some(mail) = &self.mail {
            mail.engine().send(account_id, Command::Reconnect);
        }
    }

    /// What the account's server said when it refused the sign-in, if it did.
    pub(crate) fn sign_in_refusal(&self, account_id: i64) -> Option<String> {
        match self.account_status(account_id)? {
            AccountStatus::AuthFailed { error } => Some(error),
            _ => None,
        }
    }

    /// Whether the Inbox of an account was synced to its end at least once.
    pub(crate) fn inbox_synced(&self, account_id: i64) -> bool {
        self.store.state().inbox_synced.contains(&account_id)
    }

    /// Whether `folder`'s mail hasn't arrived yet and is on its way.
    fn folder_downloading(&self, folder: &storage::Folder) -> bool {
        let status = self
            .mail
            .as_ref()
            .and_then(|mail| mail.status(folder.account_id));
        folder_downloading(
            self.store.state().unsynced_folders.contains(&folder.id),
            status,
        )
    }

    /// Whether the open mailbox waits for mail being downloaded: its empty list then
    /// says so instead of reading as an empty folder.
    fn mailbox_downloading(&self) -> bool {
        server_folders_of(&self.selected_mailbox, &self.store.state().folders)
            .any(|folder| self.folder_downloading(folder))
    }

    /// Why an account isn't syncing, when it couldn't start.
    pub(crate) fn account_start_error(&self, account_id: i64) -> Option<&StartError> {
        self.account_start_errors.get(&account_id)
    }

    /// Creates a remote account, stores its secret (password or OAuth refresh
    /// token) in the platform keychain and starts syncing it. Returns the new
    /// account id.
    pub(crate) fn add_remote_account(
        &mut self,
        name: &str,
        sender_name: &str,
        config: AccountConfig,
        secret: String,
        cx: &mut Context<Self>,
    ) -> Result<i64, String> {
        // Without its key the secret wouldn't be kept, and after a restart the account
        // would have no password: better no account, and the reason, at once.
        if self.secret_key(&config).is_none() {
            return Err(Key::AccountErrSecretNotKept.tr(cx.language()).into());
        }
        let provider = crate::account_setup::provider_of(&config);
        let name = if name.trim().is_empty() {
            config.email.clone()
        } else {
            name.trim().to_string()
        };
        let config_json = config.to_json();
        let account_id = self
            .store
            .create_account(&name, sender_name.trim(), provider, &config)
            .map_err(|error| error.to_string())?;
        self.store_secret(&config, &secret, cx);
        self.reload_from_database();
        // A new worker begins with a full sync; no `SyncNow` needed (and it
        // starts off-thread, so it would not be running yet anyway).
        self.start_account_with_secret(account_id, &config_json, Some(secret.as_bytes()), cx);
        cx.notify();
        Ok(account_id)
    }

    /// Replaces an account's secret (e.g. after a password change) and
    /// reconnects it. The worker restart runs off the UI thread.
    /// Changes the names of an account: `name`, what the sidebar shows, and
    /// `sender_name`, what its mail goes out with. A blank `name` is ignored.
    pub(crate) fn set_account_names(
        &mut self,
        account_id: i64,
        name: &str,
        sender_name: &str,
        aliases: &str,
        cx: &mut Context<Self>,
    ) {
        let name = name.trim();
        if name.is_empty() {
            return;
        }
        let saved =
            self.store
                .set_account_names(account_id, name, sender_name.trim(), aliases.trim());
        match saved {
            Ok(()) => {
                self.reload_from_database();
                let accounts = self.compose_accounts();
                self.each_compose_window(cx, |view, _, _| view.set_accounts(accounts.clone()));
            }
            Err(error) => {
                self.set_status_note(Key::StatusActionFailed.with(cx.language(), &error), cx)
            }
        }
        cx.notify();
    }

    // ----- Signatures ---------------------------------------------------------

    /// The saved signatures, read now: they're only needed when a message opens or
    /// the settings show them, never at startup.
    pub(crate) fn signatures(&self) -> Vec<SignatureEntry> {
        // Edits not written yet are newer than their rows.
        self.store.signatures(|id| {
            self.signature_writes
                .get(&id)
                .map(|(_, name, document)| SignatureEntry {
                    id,
                    name: name.clone(),
                    document: document.clone(),
                })
        })
    }

    /// Adds a signature named `name` with nothing in it; its id, or `None` after a
    /// status note.
    pub(crate) fn create_signature(&mut self, name: &str, cx: &mut Context<Self>) -> Option<i64> {
        let created = self.store.create_signature(name, &RichDocument::default());
        self.after_signature_change(created.map(Some), true, cx)
    }

    /// Saves signature `id`. Messages being written keep the copy they have.
    ///
    /// The cache and an open compose window take it at once; the database gets it
    /// from a background writer (encoding its images is the heavy part), the latest
    /// edit of each signature only.
    pub(crate) fn save_signature(
        &mut self,
        id: i64,
        name: &str,
        document: &RichDocument,
        cx: &mut Context<Self>,
    ) {
        let generation = self.signature_edited(id, name, document, cx);
        self.signature_writes
            .insert(id, (generation, name.to_string(), document.clone()));
        self.write_signatures_in_background(cx);
    }

    /// [`Self::save_signature`] written before it returns (a page going away).
    pub(crate) fn save_signature_now(
        &mut self,
        id: i64,
        name: &str,
        document: &RichDocument,
        cx: &mut Context<Self>,
    ) {
        self.signature_edited(id, name, document, cx);
        self.signature_writes.remove(&id);
        let written = self
            .store
            .write_signature(id, name, &signatures::document_json(document));
        self.signature_write_result(written, cx);
    }

    /// Writes every signature edit still waiting, before the app quits.
    pub(crate) fn flush_signature_writes(&mut self) {
        for (id, (_, name, document)) in std::mem::take(&mut self.signature_writes) {
            let written =
                self.store
                    .write_signature(id, &name, &signatures::document_json(&document));
            if let Err(error) = written {
                eprintln!("BGMail: could not save the signature: {error}");
            }
        }
    }

    /// Starts the writer of `signature_writes` unless it runs: one at a time, the
    /// JSON (images in base64) built on the background executor, the row written
    /// here only if no newer edit of that signature came meanwhile.
    fn write_signatures_in_background(&mut self, cx: &mut Context<Self>) {
        if self.signature_writer.is_some() {
            return;
        }
        self.signature_writer = Some(cx.spawn(async move |this, cx| loop {
            let next = this.update(cx, |root, _| {
                let next = root.signature_writes.pop_first();
                if next.is_none() {
                    root.signature_writer = None;
                }
                next
            });
            let Ok(Some((id, (generation, name, document)))) = next else {
                break;
            };
            let json = cx
                .background_executor()
                .spawn(async move { signatures::document_json(&document) })
                .await;
            let written = this.update(cx, |root, cx| {
                if root.signature_latest.get(&id) == Some(&generation) {
                    let written = root.store.write_signature(id, &name, &json);
                    root.signature_write_result(written, cx);
                }
            });
            if written.is_err() {
                break;
            }
        }));
    }

    fn signature_write_result(&mut self, written: rusqlite::Result<()>, cx: &mut Context<Self>) {
        if let Err(error) = written {
            let note = Key::SignatureSaveFailed.with(cx.language(), &error);
            self.set_status_note(note, cx);
        }
    }

    /// Takes an edit of a signature in the cache and an open compose window, and
    /// returns its generation.
    fn signature_edited(
        &mut self,
        id: i64,
        name: &str,
        document: &RichDocument,
        cx: &mut Context<Self>,
    ) -> u64 {
        self.signature_generation += 1;
        let generation = self.signature_generation;
        self.signature_latest.insert(id, generation);
        // Only this one changed: the cache and an open compose window take it as it
        // is, without reading and decoding every signature again.
        let entry = SignatureEntry {
            id,
            name: name.to_string(),
            document: document.clone(),
        };
        self.store.signature_edited(entry.clone());
        self.each_compose_window(cx, |view, _, cx| view.update_signature(entry.clone(), cx));
        generation
    }

    /// Deletes signature `id`; the accounts that used it go without one.
    pub(crate) fn delete_signature(&mut self, id: i64, cx: &mut Context<Self>) {
        // An edit still to be written goes with it.
        self.signature_writes.remove(&id);
        self.signature_latest.remove(&id);
        let deleted = self.store.delete_signature(id);
        self.after_signature_change(deleted.map(|()| None), true, cx);
    }

    /// The user's filters (from the snapshot).
    pub(crate) fn filters(&self) -> &[MailFilter] {
        &self.store.state().filters
    }

    /// Adds or replaces a filter; whether it was saved.
    pub(crate) fn save_filter(&mut self, filter: &MailFilter, cx: &mut Context<Self>) -> bool {
        let saved = self.store.save_filter(filter);
        self.after_filter_change(saved, cx)
    }

    pub(crate) fn delete_filter(&mut self, id: i64, cx: &mut Context<Self>) {
        let deleted = self.store.delete_filter(id);
        self.after_filter_change(deleted, cx);
    }

    fn after_filter_change(
        &mut self,
        result: rusqlite::Result<()>,
        cx: &mut Context<Self>,
    ) -> bool {
        if let Err(error) = &result {
            let note = Key::FilterSaveFailed.with(cx.language(), &error);
            self.set_status_note(note, cx);
        }
        cx.notify();
        result.is_ok()
    }

    /// Puts what is already in the Inbox through a filter, as Thunderbird's "Run Now".
    pub(crate) fn apply_filter_to_inbox(&mut self, filter: MailFilter, cx: &mut Context<Self>) {
        let query = MailListQuery::GlobalSystemFolder(storage::system::INBOX.into());
        let ids = move |db: &storage::Database| db.message_ids(&query, None);
        let apply = move |db: &storage::Database, id: i64| {
            if db.filter_matches(&filter, id)? {
                mail_sync::apply_filter(db, &filter, id)
            } else {
                Ok(ActionOutcome::default())
            }
        };
        self.run_bulk_action_on(ids, apply, true, cx);
    }

    /// The folders a filter of `account_id` can move mail to: name and path. One of every
    /// account only has those all accounts do.
    pub(crate) fn filter_folders(
        &self,
        account_id: Option<i64>,
        language: Language,
    ) -> Vec<(SharedString, String)> {
        let Some(account_id) = account_id else {
            return [
                storage::system::ARCHIVE,
                storage::system::JUNK,
                storage::system::TRASH,
            ]
            .map(|path| {
                let name = db_seed::folder_display_name(path, "", language);
                (name, path.to_string())
            })
            .into();
        };
        self.store
            .state()
            .folders
            .get(&account_id)
            .into_iter()
            .flatten()
            .filter(|folder| {
                folder.path != storage::system::INBOX
                    && !storage::is_manual_move_destination_forbidden(&folder.path)
            })
            .map(|folder| {
                let name =
                    db_seed::folder_display_name(&folder.path, &folder.display_name, language);
                (name, folder.path.clone())
            })
            .collect()
    }

    /// Which signature account `account_id` puts in new mail and in replies and forwards.
    pub(crate) fn set_account_signatures(
        &mut self,
        account_id: i64,
        new_mail: Option<i64>,
        replies: Option<i64>,
        cx: &mut Context<Self>,
    ) {
        let set = self
            .store
            .set_account_signatures(account_id, new_mail, replies);
        self.after_signature_change(set.map(|()| None), false, cx);
    }

    /// Rereads what a signature change touched (the accounts, and the signatures when
    /// `signatures_changed`) and hands it to the compose window.
    fn after_signature_change(
        &mut self,
        result: rusqlite::Result<Option<i64>>,
        signatures_changed: bool,
        cx: &mut Context<Self>,
    ) -> Option<i64> {
        let id = match result {
            Ok(id) => id,
            Err(error) => {
                let note = Key::SignatureSaveFailed.with(cx.language(), &error);
                self.set_status_note(note, cx);
                return None;
            }
        };
        self.store.refresh_accounts();
        if !self.compose_windows.is_empty() {
            let signatures = signatures_changed.then(|| self.signatures());
            let accounts = self.compose_accounts();
            self.each_compose_window(cx, |view, _, cx| {
                view.set_accounts(accounts.clone());
                if let Some(signatures) = &signatures {
                    view.set_signatures(signatures.clone(), cx);
                }
            });
        }
        cx.notify();
        id
    }

    /// Keeps an account's new password or refresh token and restarts it with it. Fails,
    /// changing nothing, when the secret couldn't be kept: it would be gone at the next
    /// start.
    pub(crate) fn update_account_secret(
        &mut self,
        account_id: i64,
        secret: String,
        cx: &mut Context<Self>,
    ) -> Result<(), String> {
        let Some(account) = self
            .store
            .state()
            .accounts
            .iter()
            .find(|a| a.id == account_id)
            .cloned()
        else {
            return Ok(());
        };
        let Some(config) = AccountConfig::from_json(&account.config_json) else {
            return Ok(());
        };
        if self.secret_key(&config).is_none() {
            return Err(Key::AccountErrSecretNotKept.tr(cx.language()).into());
        }
        self.store_secret(&config, &secret, cx);
        self.start_account_with_secret(
            account_id,
            &account.config_json,
            Some(secret.as_bytes()),
            cx,
        );
        Ok(())
    }

    fn store_secret(&self, config: &AccountConfig, secret: &str, cx: &mut Context<Self>) {
        let Some(key) = self.secret_key(config) else {
            return;
        };
        let write = cx.write_credentials(&key, &config.username, secret.as_bytes());
        cx.background_spawn(async move {
            if let Err(error) = write.await {
                eprintln!("BGMail: could not save the account secret: {error}");
            }
        })
        .detach();
    }

    /// Stops syncing an account, forgets its secret and deletes its local mail.
    /// The account disappears from the UI at once; stopping its worker (up to
    /// a second) and deleting its mail (seconds for a big account) run in the
    /// background on their own connection, then everything reloads. A failed
    /// delete brings the account back with a status note.
    pub(crate) fn remove_account(&mut self, account_id: i64, cx: &mut Context<Self>) {
        let Some(account) = self
            .store
            .state()
            .accounts
            .iter()
            .find(|a| a.id == account_id)
            .cloned()
        else {
            return;
        };
        let stop = self.mail.as_mut().map(|mail| mail.stop_account(account_id));
        self.account_start_errors.remove(&account_id);
        self.sign_in_alerts.forget(account_id);
        self.store.hide_account(account_id);
        // The mailbox Select All took holds the account's mail, which leaves the list.
        self.all_selected = None;
        if self
            .selected_detail
            .as_ref()
            .is_some_and(|detail| detail.account_id == account_id)
        {
            self.clear_message_selection();
        }
        self.forget_removed_account_mailboxes(account_id);
        self.collapsed_accounts.clear();
        self.reload_from_database();
        self.sync_app_menus(cx);
        // Its reconnect panel may have been up: the next account waiting comes up
        // (after this update: Settings, which removes accounts, is being updated).
        let this = cx.entity().downgrade();
        cx.defer(move |cx| {
            this.update(cx, |this, cx| this.ask_sign_in(cx)).ok();
        });
        cx.notify();

        let db_path = self.store.path().to_path_buf();
        let removal = cx.background_spawn(async move {
            if let Some(stop) = stop {
                stop();
            }
            storage::Database::open(&db_path).and_then(|db| db.delete_account(account_id))
        });
        cx.spawn(async move |this, cx| {
            let result = removal.await;
            this.update(cx, |this, cx| {
                this.store.unhide_account(account_id);
                let failure = result.err();
                if let Some(error) = &failure {
                    let failed = Key::StatusRemoveAccountFailed.tr(cx.language());
                    this.set_status_note(format!("{failed}: {error}"), cx);
                } else if let Some(config) = AccountConfig::from_json(&account.config_json) {
                    // Only now: a failed removal keeps a working account. And only if
                    // no other account logs in with the same secret.
                    let key = this.secret_key(&config);
                    if let Some(key) = key.filter(|_| !this.store.secret_in_use(&config)) {
                        let delete = cx.delete_credentials(&key);
                        cx.background_spawn(async move {
                            delete.await.ok();
                        })
                        .detach();
                    }
                }
                this.reload_from_database();
                if failure.is_some() {
                    this.start_account(&account, cx);
                }
                this.sync_app_menus(cx);
                cx.notify();
            })
            .ok();
        })
        .detach();
    }

    // ----- Unsent mail ----------------------------------------------------------

    pub(crate) fn toggle_unsent_panel(&mut self, cx: &mut Context<Self>) {
        self.unsent_panel_open = !self.unsent_panel_open && !self.store.state().unsent.is_empty();
        cx.notify();
    }

    /// Shows a failed unsent-message action as a status note.
    fn report_unsent_error(&mut self, error: impl std::fmt::Display, cx: &mut Context<Self>) {
        let failed = Key::UnsentActionFailed.tr(cx.language());
        self.set_status_note(format!("{failed}: {error}"), cx);
    }

    /// Puts an unsent message back in the queue and wakes its worker.
    pub(crate) fn retry_unsent(&mut self, id: i64, cx: &mut Context<Self>) {
        // The original would go out, and then the edited copy too.
        let mut being_edited = false;
        self.each_compose_window(cx, |view, _, _| {
            being_edited |= view.replaces_outgoing() == Some(id);
        });
        if being_edited {
            self.set_status_note(Key::UnsentBeingEdited.tr(cx.language()), cx);
            return;
        }
        let account_id = self
            .store
            .state()
            .unsent
            .iter()
            .find(|item| item.id == id)
            .map(|item| item.account_id);
        let now = dates::now_unix();
        let retried = match self.store.state().unsent.iter().find(|item| item.id == id) {
            Some(item) if item.scheduled_at.is_some() => self.store.release_outgoing(id, now),
            _ => self.store.retry_outgoing(id),
        };
        match retried {
            // Not stopped any more: nothing to do, the refresh below shows it.
            Ok(false) => {}
            Ok(true) => {
                if let (Some(mail), Some(account_id)) = (&self.mail, account_id) {
                    mail.process_queue(account_id);
                }
                self.set_status_note(Key::StatusSyncing.tr(cx.language()), cx);
            }
            Err(error) => self.report_unsent_error(error, cx),
        }
        self.refresh_unsent();
        cx.notify();
    }

    /// Opens compose prefilled with an unsent message. The outbox row stays
    /// until the edited message is queued (`send_draft` replaces it), so
    /// closing compose loses nothing. A row still being retried stops first: the
    /// unedited message mustn't go out while it is being edited.
    pub(crate) fn edit_unsent(&mut self, id: i64, window: &mut Window, cx: &mut Context<Self>) {
        if self.focus_compose_window(cx, |view| view.replaces_outgoing() == Some(id)) {
            return;
        }
        if let Err(error) = self.store.stop_outgoing(id) {
            self.report_unsent_error(error, cx);
            return;
        }
        let row = match self.store.try_outgoing(id) {
            Ok(row) => row.filter(|row| row.state.is_stopped()),
            Err(error) => {
                self.report_unsent_error(error, cx);
                return;
            }
        };
        let Some(row) = row else {
            self.refresh_unsent();
            cx.notify();
            return;
        };
        let parsed = mail_core::parse_message(&row.raw).unwrap_or_default();
        self.unsent_panel_open = false;
        self.open_compose_with(Some(compose_init_from_outgoing(&row, &parsed)), window, cx);
    }

    /// Deletes an unsent message after confirmation.
    pub(crate) fn discard_unsent(&mut self, id: i64, window: &mut Window, cx: &mut Context<Self>) {
        let language = cx.language();
        let answer = window.prompt(
            gpui::PromptLevel::Warning,
            Key::ComposeDiscardConfirm.tr(language),
            Some(Key::UnsentDiscardDetail.tr(language)),
            &[
                Key::ComposeDiscardButton.tr(language),
                Key::AccountCancel.tr(language),
            ],
            cx,
        );
        cx.spawn(async move |this, cx| {
            if answer.await.ok() != Some(0) {
                return;
            }
            this.update(cx, |this, cx| {
                match this.store.delete_outgoing(id) {
                    Ok(true) => {}
                    Ok(false) => {
                        if this.store.outgoing(id).is_some() {
                            this.set_status_note(Key::UnsentBusy.tr(cx.language()), cx);
                        }
                    }
                    Err(error) => this.report_unsent_error(error, cx),
                }
                this.refresh_unsent();
                cx.notify();
            })
            .ok();
        })
        .detach();
    }

    /// Summary of a multiple selection for the commands.
    fn bulk_selection(&self) -> Option<BulkSelection> {
        if self.multi_selection.is_empty() {
            return None;
        }
        let selected: HashSet<i64> = self.multi_selection.iter().copied().collect();
        let mut bulk = BulkSelection {
            all_starred: true,
            ..Default::default()
        };
        for message in self
            .list_messages
            .iter()
            .filter(|m| selected.contains(&m.id))
        {
            if !bulk.account_ids.contains(&message.account_id) {
                bulk.account_ids.push(message.account_id);
            }
            bulk.has_unread |= message.unread;
            bulk.all_starred &= message.starred;
            bulk.any_sent_only |= commands::message_only_in_sent(&message.folders_csv);
        }
        // Select All of a unified mailbox acts on rows past those held too, of any
        // account: it moves only to folders every account has.
        if self.all_selected_spans_accounts() {
            for account in &self.store.state().accounts {
                if !bulk.account_ids.contains(&account.id) {
                    bulk.account_ids.push(account.id);
                }
            }
        }
        Some(bulk)
    }

    /// Whether what is open is unread and starred, its whole conversation counting: the
    /// commands act on all of it.
    fn selected_row_flags(&self, detail: &MessageDetail) -> (bool, bool) {
        let row = self
            .selected_message_id
            .filter(|row| self.conversations.is_several(*row))
            .and_then(|row| self.list_messages.iter().find(|m| m.id == row));
        row.map_or((detail.unread, detail.starred), |row| {
            (row.unread, row.starred)
        })
    }

    /// Builds the command context snapshot used by menus and the palette.
    pub(crate) fn command_context(&self) -> CommandContext {
        let detail = self.selected_detail.clone().map(|mut detail| {
            (detail.unread, detail.starred) = self.selected_row_flags(&detail);
            detail
        });
        self.command_context_of(self.selected_message_id, detail, self.bulk_selection())
    }

    /// [`Self::command_context`] for the given target instead of the selection.
    fn command_context_of(
        &self,
        selected_message_id: Option<i64>,
        message_detail: Option<MessageDetail>,
        bulk: Option<BulkSelection>,
    ) -> CommandContext {
        let sender = message_detail.as_ref().map(|detail| {
            let email = detail.sender_email.trim().to_lowercase();
            // Any account's: a sender's alerts are muted for all of them.
            let own = self
                .store
                .state()
                .accounts
                .iter()
                .any(|account| mail_sync::is_own_address(account, &email));
            (email, own)
        });
        CommandContext {
            sender_muted: sender.as_ref().is_some_and(|(email, _)| {
                // Sorted by address, as SQLite compares them.
                self.store
                    .state()
                    .notify_senders
                    .binary_search_by(|rule| rule.email.as_str().cmp(email))
                    .is_ok_and(|ix| self.store.state().notify_senders[ix].rule == SenderRule::Muted)
            }),
            sender_is_own: sender.is_some_and(|(_, own)| own),
            selected_message_id,
            message_detail,
            folders_by_account: self.store.state().folders.clone(),
            bulk,
            can_undo: !self.undo.is_empty(),
            list_in_trash: self.showing_trash(),
            list_in_sent: self.showing_sent(),
            list_folder: self.list_folder(),
        }
    }

    /// The folder the list shows, in one account or in all of them. A search has none:
    /// its results come from every folder.
    fn list_folder(&self) -> Option<String> {
        if self.searching() {
            // Limited to one folder, it is that folder's rows that it lists.
            return match &self.active_scope_folders[..] {
                [path] => Some(path.clone()),
                _ => None,
            };
        }
        Some(match &self.selected_mailbox {
            Selection::Mailbox { folder_path, .. } => folder_path.clone(),
            Selection::Global(global) => db_seed::global_folder_path(*global).to_string(),
        })
    }

    /// Refreshes the global menu bar (disabled states follow the current selection).
    pub(crate) fn sync_app_menus(&self, cx: &mut Context<Self>) {
        if self.compose_window_open_and_active(cx) {
            return;
        }
        // While the row menu is open, the commands of the menu bar act on what it is about.
        let ctx = self.shortcut_context();
        let language = cx.language();
        app_menus::sync_menus(cx, &ctx, language);
    }

    /// Called when the compose window closes (menu, shortcut, or traffic lights).
    pub(crate) fn on_compose_window_closed(
        &mut self,
        closed: AnyWindowHandle,
        cx: &mut Context<Self>,
    ) {
        self.compose_windows
            .retain(|window| window.window_id() != closed.window_id());
        self.persist_now();
        self.sync_app_menus(cx);
    }

    /// Called when the settings window closes (menu, shortcut, or traffic lights).
    pub(crate) fn on_settings_window_closed(&mut self, cx: &mut Context<Self>) {
        self.settings_window = None;
        self.sync_app_menus(cx);
        // Closing a reconnect panel puts it off, as "Later" does: the next account
        // waiting for one comes up.
        self.ask_sign_in(cx);
        cx.notify();
    }

    /// Closes the auxiliary window that currently has focus (settings or compose).
    pub(crate) fn close_focused_auxiliary_window(&mut self, cx: &mut Context<Self>) {
        if self
            .settings_window
            .as_ref()
            .is_some_and(|handle| handle.is_active(cx).unwrap_or(false))
        {
            self.close_settings_window(cx);
            return;
        }
        // From the main window, it isn't the compose window behind it that gets closed.
        if !self.compose_window_open_and_active(cx) {
            return;
        }
        let _ = self.with_compose_window(cx, |view, window, cx| {
            view.request_close(window, cx);
        });
    }

    /// Sets what runs as BGMail quits, should this quit go ahead; with a quit already on
    /// its way (held mail going out), it runs as well.
    pub(crate) fn queue_before_quit(&mut self, before_quit: Option<crate::BeforeQuit>) {
        self.quit_then = match (self.quit_pending, self.quit_then.take(), before_quit) {
            (true, Some(first), Some(then)) => Some(Box::new(move |cx: &mut App| {
                first(cx);
                then(cx);
            })),
            (true, first, then) => first.or(then),
            (false, _, then) => then,
        };
    }

    /// What runs as BGMail quits, taken to run it.
    pub(crate) fn take_before_quit(&mut self) -> Option<crate::BeforeQuit> {
        self.quit_then.take()
    }

    /// Whether the app may quit now: what is being written is saved in Drafts, and a
    /// message that can't be is asked about first, in its window; the user quits again
    /// after answering. While a quit is on its way behind held mail, not
    /// again (and the window stays: closing it would drop what is to run as it quits).
    pub(crate) fn may_quit(&mut self, cx: &mut Context<Self>) -> bool {
        // Already on its way: it quits once the held mail is out.
        if self.quit_pending {
            return false;
        }
        for handle in self.compose_windows.clone() {
            let Ok(view) = handle.entity(cx) else {
                continue;
            };
            if self.keep_compose(&view, cx) {
                continue;
            }
            let _ = handle.update(cx, |view, window, cx| {
                window.activate_window();
                view.confirm_discard(window, cx);
            });
            // Not quitting: what was to run as it quits doesn't.
            self.quit_then = None;
            return false;
        }
        self.held_mail_is_out(cx)
    }

    /// Saves in Drafts what a compose window holds, before it closes. `false`: it can't be
    /// kept, and closing would lose it.
    pub(crate) fn keep_compose(
        &mut self,
        view: &Entity<ComposeView>,
        cx: &mut Context<Self>,
    ) -> bool {
        let (closing, existing) = {
            let compose = view.read(cx);
            (compose.closing(cx), compose.draft_id())
        };
        match closing {
            Closing::Loses => false,
            Closing::Free => {
                if let Some(detail) = existing.and_then(|id| self.store.message(id)) {
                    self.wake_account(detail.account_id);
                }
                true
            }
            Closing::Saves(to_save) => {
                let id = self.store_draft(existing, &to_save.build(), true, cx);
                view.update(cx, |view, cx| view.draft_stored(id, cx));
                id.is_some()
            }
        }
    }

    /// Stores a draft, as `existing` or a new one; its id. The server gets it at once when
    /// its window is `closing`, else at most every [`DRAFT_PUSH_INTERVAL`]: each version is
    /// a whole upload, attachments included.
    pub(crate) fn store_draft(
        &mut self,
        existing: Option<i64>,
        built: &BuiltDraft,
        closing: bool,
        cx: &mut Context<Self>,
    ) -> Option<i64> {
        match self
            .store
            .save_draft(built.account_id, existing, &built.raw)
        {
            Ok((id, outcome)) => {
                let due = self
                    .draft_pushed
                    .is_none_or(|at| at.elapsed() >= DRAFT_PUSH_INTERVAL);
                if outcome.needs_sync && (closing || due) {
                    self.draft_pushed = Some(Instant::now());
                    self.wake_account(built.account_id);
                }
                self.schedule_reload(cx);
                Some(id)
            }
            Err(error) => {
                eprintln!("BGMail: could not save a draft: {error}");
                None
            }
        }
    }

    /// Deletes a draft for good: it was sent, or discarded.
    pub(crate) fn forget_draft(&mut self, id: i64, cx: &mut Context<Self>) {
        let account_id = self.store.message(id).map(|detail| detail.account_id);
        match self.store.discard_draft(id) {
            Ok(outcome) => {
                if let Some(account_id) = account_id {
                    self.after_action(account_id, outcome);
                }
                self.schedule_reload(cx);
            }
            Err(error) => eprintln!("BGMail: could not discard a draft: {error}"),
        }
    }

    /// Makes the account's worker handle what is queued.
    fn wake_account(&self, account_id: i64) {
        if let Some(mail) = &self.mail {
            mail.process_queue(account_id);
        }
    }

    /// Opens a message of Drafts to go on writing it, or the window that already has it.
    pub(crate) fn edit_draft(&mut self, id: i64, window: &mut Window, cx: &mut Context<Self>) {
        if self.focus_compose_window(cx, |view| view.draft_id() == Some(id)) {
            return;
        }
        let Some(detail) = self.store.message(id) else {
            return;
        };
        let Some(raw) = self.store.message_raw(id) else {
            if let Some(mail) = &self.mail {
                mail.engine()
                    .send(detail.account_id, Command::FetchBody(id));
            }
            self.set_status_note(Key::StatusForwardNeedsBody.tr(cx.language()), cx);
            return;
        };
        let parsed = mail_core::parse_message(&raw).unwrap_or_default();
        let saved = drafts::saved_body(&raw, &parsed);
        let mut draft = drafts::saved_draft(&parsed, &detail.sender_email);
        draft.attachments = saved.attachments;
        let quote_in_editor = saved.quoted.is_none()
            && signatures::holds_original(&saved.body.text, parsed.in_reply_to.is_some());
        let init = ComposeInit {
            account_id: Some(detail.account_id),
            draft,
            body: Some(saved.body),
            draft_id: Some(id),
            replaces_outgoing: None,
            quoted_original: saved.quoted,
            signature: None,
            quote_in_editor,
        };
        self.open_compose_with(Some(init), window, cx);
    }

    /// Whether the message open in the reader is a draft.
    fn reader_shows_draft(&self) -> bool {
        self.reader_detail().is_some_and(|detail| {
            storage::message_has_folder(&detail.folders_csv, storage::system::DRAFTS)
                && !storage::message_has_folder(&detail.folders_csv, storage::system::TRASH)
        })
    }

    /// Runs `f` on every compose window.
    fn each_compose_window(
        &self,
        cx: &mut Context<Self>,
        mut f: impl FnMut(&mut ComposeView, &mut Window, &mut Context<ComposeView>),
    ) {
        for handle in self.compose_windows.clone() {
            let _ = handle.update(cx, &mut f);
        }
    }

    /// Brings forward the compose window that satisfies `test`; whether there is one.
    fn focus_compose_window(
        &self,
        cx: &mut Context<Self>,
        test: impl Fn(&ComposeView) -> bool,
    ) -> bool {
        self.compose_windows.iter().any(|handle| {
            handle
                .update(cx, |view, window, _| {
                    let found = test(view);
                    if found {
                        window.activate_window();
                    }
                    found
                })
                .unwrap_or(false)
        })
    }

    /// Closes the settings window when it is open (global shortcut / menu fallback).
    pub(crate) fn close_settings_window(&mut self, cx: &mut Context<Self>) {
        if let Some(handle) = self.settings_window.as_ref() {
            let _ = handle.update(cx, |view, window, cx| {
                view.close_window(window, cx);
            });
        }
    }

    fn compose_window_open_and_active(&self, cx: &mut Context<Self>) -> bool {
        self.active_compose_window(cx).is_some()
    }

    fn active_compose_window(&self, cx: &mut Context<Self>) -> Option<WindowHandle<ComposeView>> {
        self.compose_windows
            .iter()
            .copied()
            .find(|handle| handle.is_active(cx).unwrap_or(false))
    }

    /// Runs `f` on the compose window in front, else on the last opened.
    pub(crate) fn with_compose_window<R>(
        &self,
        cx: &mut Context<Self>,
        f: impl FnOnce(&mut ComposeView, &mut Window, &mut Context<ComposeView>) -> R,
    ) -> Option<R> {
        self.active_compose_window(cx)
            .or_else(|| self.compose_windows.last().copied())
            .and_then(|compose| {
                compose
                    .update(cx, |view, window, cx| f(view, window, cx))
                    .ok()
            })
    }

    fn ensure_command_palette(&mut self, cx: &mut Context<Self>) {
        if self.command_palette.is_none() {
            let input = cx.new(|cx| TextInput::new("", cx));
            let root = cx.weak_entity();
            cx.observe(&input, move |_, _, cx| {
                let root = root.clone();
                cx.defer(move |cx| {
                    if let Some(root) = root.upgrade() {
                        root.update(cx, |this, cx| {
                            this.sync_command_palette_query(cx);
                        });
                    }
                });
            })
            .detach();
            self.command_palette = Some(CommandPaletteState {
                open: false,
                query: String::new(),
                selected_ix: 0,
                input: Some(input),
            });
        }
    }

    fn sync_command_palette_query(&mut self, cx: &mut Context<Self>) {
        let Some(palette) = &mut self.command_palette else {
            return;
        };
        let query = palette
            .input
            .as_ref()
            .map(|input| input.read(cx).content().to_string())
            .unwrap_or_default();
        if query != palette.query {
            palette.on_query_change(query);
            cx.notify();
        }
    }

    pub(crate) fn toggle_command_palette(&mut self, window: &Window, cx: &mut Context<Self>) {
        // The setup replaces the screen that shows the palette; the dialogs are modal.
        if self.onboarding_active() || self.dialog_open(cx) {
            return;
        }
        self.toggle_command_palette_internal(window, cx);
    }

    fn toggle_command_palette_internal(&mut self, window: &Window, cx: &mut Context<Self>) {
        self.ensure_command_palette(cx);
        let Some(palette) = &mut self.command_palette else {
            return;
        };
        if palette.open {
            self.close_command_palette(cx);
            return;
        }
        if !can_open_command_palette(window.is_window_active()) {
            return;
        }
        palette.open = true;
        palette.query.clear();
        palette.selected_ix = 0;
        if let Some(input) = &palette.input {
            input.update(cx, |field, cx| field.clear(cx));
        }
        self.command_palette_focus_pending = true;
        cx.notify();
    }

    pub(crate) fn dismiss_command_palette(&mut self, cx: &mut Context<Self>) {
        if let Some(palette) = &mut self.command_palette {
            palette.open = false;
        }
        self.command_palette_focus_pending = false;
        cx.notify();
    }

    pub(crate) fn close_command_palette(&mut self, cx: &mut Context<Self>) {
        self.dismiss_command_palette(cx);
    }

    /// Snapshot of palette rows for the in-window overlay.
    fn command_palette_render_args(
        &self,
        cx: &App,
    ) -> Option<(Vec<crate::commands::CommandEntry>, usize, Entity<TextInput>)> {
        let palette = self.command_palette.as_ref().filter(|p| p.open)?;
        let language = cx.language();
        let ctx = self.command_context();
        let entries = palette.filtered_entries(language, &ctx);
        let selected_ix = if entries.is_empty() {
            0
        } else {
            palette.selected_ix.min(entries.len() - 1)
        };
        let input = palette.input.clone()?;
        Some((entries, selected_ix, input))
    }

    pub(crate) fn execute_command(
        &mut self,
        id: &CommandId,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        // The dialog is all there is until it is answered, as with any other modal.
        if self.dialog_open(cx) {
            return;
        }
        // A shortcut behind the row menu: the ones it shows run on what it is about.
        if let Some(menu) = self.row_menu.take() {
            cx.notify();
            match id {
                CommandId::ComposeNew
                | CommandId::OpenSettings
                | CommandId::ToggleSidebar
                | CommandId::Undo
                | CommandId::SyncNow => {}
                CommandId::MoveToFolder(path) => {
                    return self.move_from_row_menu(menu.id, path.as_ref(), cx)
                }
                _ => return self.run_row_menu_command(menu.id, id, window, cx),
            }
        }
        match id {
            CommandId::ComposeNew => self.open_compose(window, cx),
            CommandId::OpenSettings => self.open_settings(window, cx),
            CommandId::ToggleSidebar => {
                self.toggle_sidebar();
                self.sync_app_menus(cx);
                cx.notify();
            }
            CommandId::MessageDelete => self.delete_message_to_trash(cx),
            CommandId::MessageDeletePermanent => {
                self.confirm_delete_forever(self.selected_ids(), window, cx)
            }
            CommandId::MessageRestore => self.restore_message(cx),
            CommandId::MessageArchive => self.archive_message(cx),
            CommandId::MessageMarkJunk => self.mark_message_junk(cx),
            CommandId::MessageToggleFlag => self.toggle_message_flag(cx),
            CommandId::MessagePrint => self.print_message(cx),
            CommandId::MessageSave => self.save_message(cx),
            CommandId::MessageViewSource => self.view_source(cx),
            CommandId::MessageFindFromSender => {
                let ctx = self.command_context();
                self.find_from_sender(&ctx, window, cx);
            }
            CommandId::MessageFilterLike => {
                let ctx = self.command_context();
                self.filter_like(&ctx, window, cx);
            }
            CommandId::MessageToggleSenderAlerts => {
                let ctx = self.command_context();
                self.toggle_sender_alerts(&ctx, cx);
            }
            CommandId::MoveToFolder(path) => self.move_message_to_folder(path.as_ref(), cx),
            CommandId::MessageToggleRead => self.toggle_message_read(cx),
            CommandId::SyncNow => self.sync_now(cx),
            CommandId::Undo => self.undo_last(window, cx),
            CommandId::MessageReply => self.reply_to_selected(ReplyKind::Reply, window, cx),
            CommandId::MessageReplyAll => self.reply_to_selected(ReplyKind::ReplyAll, window, cx),
            CommandId::MessageForward => self.reply_to_selected(ReplyKind::Forward, window, cx),
        }
        self.close_command_palette(cx);
    }

    /// Whether a message loads remote content: always (Settings ▸ Privacy, or its
    /// sender's) or because the user loaded it from the privacy shield.
    fn remote_allowed_for(&self, detail: &MessageDetail) -> bool {
        self.load_remote_images
            || self.remote_allowed.contains(&detail.id)
            || self
                .store
                .state()
                .image_senders
                .contains(&detail.sender_email.trim().to_lowercase())
    }

    /// Always loads, or stops loading, the remote images of `email`.
    pub(crate) fn set_image_sender(&mut self, email: &str, allowed: bool, cx: &mut Context<Self>) {
        if let Err(error) = self.store.set_image_sender(email, allowed) {
            self.set_status_note(Key::StatusActionFailed.with(cx.language(), &error), cx);
        }
        cx.refresh_windows();
        cx.notify();
    }

    /// Those senders, sorted.
    pub(crate) fn image_senders(&self) -> Vec<String> {
        let mut senders: Vec<String> = self.store.state().image_senders.iter().cloned().collect();
        senders.sort();
        senders
    }

    /// The raw source of the selected message; says so when it isn't here yet.
    fn selected_source(&mut self, cx: &mut Context<Self>) -> Option<(Vec<u8>, String)> {
        let detail = self.selected_detail.as_ref()?;
        let (id, subject) = (detail.id, detail.subject.clone());
        let raw = self.store.message_raw(id);
        if raw.is_none() {
            self.request_selected_body();
            self.set_status_note(Key::StatusSourceNeedsBody.tr(cx.language()), cx);
        }
        raw.map(|raw| (raw, subject))
    }

    /// Saves the selected message as an `.eml` file, asking where.
    pub(crate) fn save_message(&mut self, cx: &mut Context<Self>) {
        let Some((raw, subject)) = self.selected_source(cx) else {
            return;
        };
        let name = eml_name(&subject);
        let prompt = cx.prompt_for_new_path(&attachments::downloads_dir(), Some(&name));
        cx.spawn(async move |this, cx| {
            let Ok(Ok(Some(path))) = prompt.await else {
                return;
            };
            let result = cx
                .background_spawn(async move { std::fs::write(&path, raw).map(|()| path) })
                .await;
            this.update(cx, |this, cx| this.report_attachment_saved(result, cx))
                .ok();
        })
        .detach();
    }

    /// Opens a window on the source of the selected message.
    pub(crate) fn view_source(&mut self, cx: &mut Context<Self>) {
        let Some((raw, subject)) = self.selected_source(cx) else {
            return;
        };
        let ui_scale = self.ui_scale;
        let title = format!("{} · {subject}", Key::CommandViewSource.tr(cx.language()));
        let options = WindowOptions {
            window_bounds: Some(WindowBounds::Windowed(Bounds::centered(
                None,
                size(px(820.0), px(640.0)),
                cx,
            ))),
            titlebar: Some(TitlebarOptions {
                title: Some(title.into()),
                appears_transparent: false,
                traffic_light_position: None,
            }),
            app_id: Some(COMPOSE_WINDOW_APP_ID.into()),
            ..Default::default()
        };
        cx.defer(move |cx| {
            let opened = cx.open_window(options, |window, cx| {
                window.set_content_scale(ui_scale, cx);
                cx.new(|_| SourceView::new(raw, &subject))
            });
            if let Ok(handle) = opened {
                let _ = handle.update(cx, |_, window, _| window.activate_window());
            }
        });
    }

    /// Asks, then leaves the list of the message in the reader the best way it offers:
    /// the request Gmail makes, a message sent from the account, or its page.
    fn confirm_unsubscribe(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some((detail, way)) = self.reader_detail().zip(self.reader_unsubscribe.first()) else {
            return;
        };
        let language = cx.language();
        let (id, account_id, way) = (detail.id, detail.account_id, way.clone());
        let sender = if detail.sender.trim().is_empty() {
            &detail.sender_email
        } else {
            &detail.sender
        };
        let how = match &way {
            Unsubscribe::OneClick(_) => Key::UnsubscribeByRequest,
            Unsubscribe::Mail(_) => Key::UnsubscribeByMail,
            Unsubscribe::Page(_) => Key::UnsubscribeByPage,
        };
        let answer = window.prompt(
            gpui::PromptLevel::Info,
            &Key::UnsubscribeConfirm.tr(language).replace("{}", sender),
            Some(how.tr(language)),
            &[
                Key::CommandUnsubscribe.tr(language),
                Key::AccountCancel.tr(language),
            ],
            cx,
        );
        cx.spawn(async move |this, cx| {
            if answer.await.ok() != Some(0) {
                return;
            }
            this.update(cx, |this, cx| this.unsubscribe(id, account_id, way, cx))
                .ok();
        })
        .detach();
    }

    fn unsubscribe(
        &mut self,
        message_id: i64,
        account_id: i64,
        way: Unsubscribe,
        cx: &mut Context<Self>,
    ) {
        match way {
            Unsubscribe::OneClick(url) => {
                let request =
                    cx.background_spawn(async move { protocols::unsubscribe::one_click(&url) });
                cx.spawn(async move |this, cx| {
                    let result = request.await;
                    this.update(cx, |this, cx| match result {
                        Ok(()) => this.finish_unsubscribe(message_id, cx),
                        Err(error) => {
                            let failed = Key::UnsubscribeFailed.tr(cx.language());
                            this.set_status_note(format!("{failed}: {error}"), cx);
                        }
                    })
                    .ok();
                })
                .detach();
            }
            Unsubscribe::Mail(uri) => {
                let from = self
                    .store
                    .state()
                    .accounts
                    .iter()
                    .find(|account| account.id == account_id)
                    .map(|account| account.email.clone());
                let (Some(draft), Some(from)) = (mail_core::draft_from_mailto(&uri), from) else {
                    return;
                };
                let draft = Draft {
                    from: Address::new(None::<String>, from),
                    ..draft
                };
                match self.send_draft(account_id, draft, None, None, None, cx) {
                    Ok(()) => self.finish_unsubscribe(message_id, cx),
                    Err(error) => self.set_status_note(error, cx),
                }
            }
            Unsubscribe::Page(url) => cx.open_url(&url),
        }
    }

    fn finish_unsubscribe(&mut self, message_id: i64, cx: &mut Context<Self>) {
        self.unsubscribed.insert(message_id);
        self.set_status_note(Key::UnsubscribeDone.tr(cx.language()), cx);
        cx.notify();
    }

    /// "Unsubscribe" beside the sender, as in Gmail.
    fn render_unsubscribe(
        &self,
        message: &MessageDetail,
        cx: &mut Context<Self>,
    ) -> Option<gpui::AnyElement> {
        self.reader_unsubscribe.first()?;
        let language = cx.language();
        if self.unsubscribed.contains(&message.id) {
            return Some(
                Label::new(Key::UnsubscribeDone.tr(language))
                    .size(LabelSize::Small)
                    .color(Color::Muted)
                    .into_any_element(),
            );
        }
        Some(
            div()
                .id("unsubscribe")
                .flex_shrink_0()
                .cursor_pointer()
                .on_click(cx.listener(|this, _, window, cx| {
                    this.confirm_unsubscribe(window, cx);
                }))
                .child(
                    Label::new(Key::CommandUnsubscribe.tr(language))
                        .size(LabelSize::Small)
                        .color(Color::Accent),
                )
                .into_any_element(),
        )
    }

    /// The choices of the privacy shield: this message's images, or all the sender's.
    fn render_shield_menu(
        &self,
        position: Point<Pixels>,
        cx: &mut Context<Self>,
    ) -> gpui::AnyElement {
        let language = cx.language();
        let sender = self
            .reader_detail()
            .map(|detail| detail.sender_email.trim().to_string())
            .unwrap_or_default();
        let root = cx.weak_entity();
        let once = root.clone();
        let mut items =
            ui::ContextMenu::new().entry(Key::ShieldLoadOnce.tr(language), move |_, _, cx| {
                let _ = once.update(cx, |this, cx| {
                    this.shield_menu = None;
                    this.load_remote_for_selected(cx);
                });
            });
        if !sender.is_empty() {
            let label = Key::ShieldLoadAlways.tr(language).replace("{}", &sender);
            items = items.entry(label, move |_, _, cx| {
                let _ = root.update(cx, |this, cx| {
                    this.shield_menu = None;
                    this.set_image_sender(&sender, true, cx);
                });
            });
        }
        Self::render_dropdown(
            "shield-menu",
            position,
            items,
            |this, _, _, _| this.shield_menu = None,
            cx,
        )
        .into_any_element()
    }

    /// Loads the remote images of the selected message (privacy shield).
    fn load_remote_for_selected(&mut self, cx: &mut Context<Self>) {
        if let Some(id) = self.reader_detail().map(|detail| detail.id) {
            self.remote_allowed.insert(id);
            cx.notify();
        }
    }

    /// Sets "always load remote images", persisting it and re-rendering the
    /// reader.
    pub(crate) fn set_load_remote_images(&mut self, value: bool, cx: &mut Context<Self>) {
        if self.load_remote_images != value {
            self.load_remote_images = value;
            self.request_save(cx);
            cx.refresh_windows();
        }
    }

    /// Turns desktop notifications for new mail on or off (persisted).
    pub(crate) fn set_notifications_enabled(&mut self, value: bool, cx: &mut Context<Self>) {
        if self.notifications_enabled != value {
            self.notifications_enabled = value;
            if value {
                crate::notifications::request_permission();
            }
            self.request_save(cx);
            cx.notify();
        }
    }

    pub(crate) fn set_auto_update(&mut self, value: bool, cx: &mut Context<Self>) {
        if self.auto_update != value {
            self.auto_update = value;
            crate::auto_update_ui::set_enabled(value, cx);
            self.request_save(cx);
            cx.notify();
        }
    }

    /// Prints the selected message: a standalone print page (light theme,
    /// header, remote content blocked; `mail_html::print_document`) written
    /// to a private temporary file and opened in the system browser, which
    /// shows the print dialog.
    pub(crate) fn print_message(&mut self, cx: &mut Context<Self>) {
        let Some(detail) = self.selected_detail.as_ref() else {
            return;
        };
        let language = cx.language();
        // A message without its body would print as a blank page.
        if detail.body_state == storage::BODY_STATE_HEADERS {
            self.request_selected_body();
            self.set_status_note(Key::StatusPrintNeedsBody.tr(language), cx);
            return;
        }
        let from = if detail.sender_email.is_empty() {
            detail.sender.clone()
        } else {
            format!("{} <{}>", detail.sender, detail.sender_email)
        };
        let header = PrintHeader {
            subject: &detail.subject,
            from_label: Key::PrintFrom.tr(language),
            from: &from,
            date_label: Key::PrintDate.tr(language),
            date: &detail.received_at,
        };
        let body = db_seed::message_body_from_detail(detail);
        let nonce = crate::print::nonce();
        let html = print_document(&header, &body, &nonce, self.remote_allowed_for(detail));
        match crate::print::write_print_page(&crate::print::print_dir(), &html, &nonce) {
            Ok(path) => cx.open_with_system(&path),
            Err(error) => eprintln!("BGMail: could not write the print page: {error}"),
        }
    }

    /// Raw source of the message an attachment belongs to (where its bytes
    /// live); reports a failure in the status bar when it is missing.
    fn attachment_raw(
        &mut self,
        attachment: &AttachmentRow,
        failure: Key,
        cx: &mut Context<Self>,
    ) -> Option<Vec<u8>> {
        let raw = self.store.message_raw(attachment.message_id);
        if raw.is_none() {
            self.set_status_note(failure.tr(cx.language()), cx);
        }
        raw
    }

    /// "Open": decodes the attachment on a background thread, writes it to
    /// the private temp directory and opens it with the system's default app.
    pub(crate) fn open_attachment(&mut self, attachment: AttachmentRow, cx: &mut Context<Self>) {
        self.attachment_menu = None;
        if attachments::runs_code(&attachment.filename) {
            self.set_status_note(Key::StatusAttachmentRunsCode.tr(cx.language()), cx);
            return;
        }
        let Some(raw) = self.attachment_raw(&attachment, Key::StatusAttachmentOpenFailed, cx)
        else {
            return;
        };
        let task = cx.background_spawn(async move {
            let data = attachments::extract(&raw, attachment.part_index)?;
            attachments::write_for_open(&attachment.filename, &data)
        });
        cx.spawn(async move |this, cx| {
            let result = task.await;
            this.update(cx, |this, cx| match result {
                Ok(path) => cx.open_with_system(&path),
                Err(error) => this.set_status_note(
                    Key::StatusAttachmentOpenFailed.with(cx.language(), &error),
                    cx,
                ),
            })
            .ok();
        })
        .detach();
        cx.notify();
    }

    /// "Save As…": asks where to save (starting in Downloads, suggesting the
    /// sanitized name), then decodes and writes on a background thread.
    pub(crate) fn save_attachment_as(&mut self, attachment: AttachmentRow, cx: &mut Context<Self>) {
        self.attachment_menu = None;
        let Some(raw) = self.attachment_raw(&attachment, Key::StatusAttachmentFailed, cx) else {
            return;
        };
        let suggested = attachments::sanitize_filename(&attachment.filename);
        let prompt = cx.prompt_for_new_path(&attachments::downloads_dir(), Some(&suggested));
        cx.spawn(async move |this, cx| {
            let Ok(Ok(Some(path))) = prompt.await else {
                return;
            };
            let result = cx
                .background_spawn(async move {
                    let data = attachments::extract(&raw, attachment.part_index)?;
                    std::fs::write(&path, data).map(|()| path)
                })
                .await;
            this.update(cx, |this, cx| this.report_attachment_saved(result, cx))
                .ok();
        })
        .detach();
        cx.notify();
    }

    /// "Save to Downloads": writes the attachment into the Downloads folder
    /// under a free name (never overwriting) on a background thread.
    pub(crate) fn save_attachment_to_downloads(
        &mut self,
        attachment: AttachmentRow,
        cx: &mut Context<Self>,
    ) {
        self.attachment_menu = None;
        let Some(raw) = self.attachment_raw(&attachment, Key::StatusAttachmentFailed, cx) else {
            return;
        };
        let task = cx.background_spawn(async move {
            let data = attachments::extract(&raw, attachment.part_index)?;
            attachments::write_unique(
                &attachments::downloads_dir(),
                &attachment.filename,
                &data,
                false,
            )
        });
        cx.spawn(async move |this, cx| {
            let result = task.await;
            this.update(cx, |this, cx| this.report_attachment_saved(result, cx))
                .ok();
        })
        .detach();
        cx.notify();
    }

    /// Status bar note for a finished save: the saved path, or the error.
    fn report_attachment_saved(
        &mut self,
        result: std::io::Result<std::path::PathBuf>,
        cx: &mut Context<Self>,
    ) {
        let language = cx.language();
        let note = match result {
            Ok(path) => Key::StatusAttachmentSaved.with(language, &path.display()),
            Err(error) => Key::StatusAttachmentFailed.with(language, &error),
        };
        self.set_status_note(note, cx);
    }

    pub(crate) fn delete_message_to_trash(&mut self, cx: &mut Context<Self>) {
        // Trashing what is already in the Trash would delete it for good.
        let selection = std::mem::take(&mut self.multi_selection);
        self.multi_selection = selection
            .into_iter()
            .filter(|id| self.row_can_be_trashed(*id))
            .collect();
        self.delete_selection(cx, mail_actions::trash);
    }

    /// Runs a deleting `action` on the selection, then opens the row after it.
    fn delete_selection(
        &mut self,
        cx: &mut Context<Self>,
        action: impl Fn(&storage::Database, i64) -> rusqlite::Result<ActionOutcome> + Send + 'static,
    ) {
        if self.multi_selection.is_empty() {
            if let Some(id) = self.selected_message_id {
                self.delete_message(id, cx, action);
            }
            return;
        }
        let next = row_after_removal(&self.list_ids(), &self.multi_selection);
        self.apply_action_to_selection(action, cx);
        self.open_row_after_delete(next, cx);
    }

    /// Runs a deleting `action` on message `id`. As in Thunderbird, deleting the open
    /// message opens the next row, or the previous one after the last; deleting any
    /// other row leaves the selection alone.
    fn delete_message(
        &mut self,
        id: i64,
        cx: &mut Context<Self>,
        action: impl Fn(&storage::Database, i64) -> rusqlite::Result<ActionOutcome> + Send + 'static,
    ) {
        let next = if self.selected_message_id == Some(id) {
            row_after_removal(&self.list_ids(), &[id])
        } else {
            None
        };
        // A conversation going on past the rows held is deleted in the background too.
        let conversation =
            self.conversations.is_several(id) || self.conversation_goes_on_past_the_list(id);
        self.run_action_on_message(id, cx, action);
        if conversation {
            // Deleted in the background: the row leaves now.
            self.list_messages.retain(|message| message.id != id);
            if self.selected_message_id == Some(id) {
                self.clear_message_selection();
            }
            cx.notify();
        }
        self.open_row_after_delete(next, cx);
    }

    /// Opens `next`, unless the deleted message is still selected: the action failed,
    /// or a search still lists it.
    fn open_row_after_delete(&mut self, next: Option<i64>, cx: &mut Context<Self>) {
        if self.selected_message_id.is_some() {
            return;
        }
        let Some(next) = next.filter(|id| self.list_messages.iter().any(|m| m.id == *id)) else {
            return;
        };
        self.select_only(next);
        self.reveal_selected_message();
        self.on_message_selection_changed(cx);
    }

    /// Delete button of a list row: acts on that row, leaving the selection
    /// alone. What is already in the Trash goes for good, once confirmed.
    fn delete_row_message(&mut self, id: i64, window: &mut Window, cx: &mut Context<Self>) {
        if self.row_can_be_trashed(id) {
            self.delete_message(id, cx, mail_actions::trash);
        } else {
            self.confirm_delete_forever(vec![id], window, cx);
        }
    }

    fn row_can_be_trashed(&self, id: i64) -> bool {
        self.store.message_is_in_trash(id) == Ok(false)
    }

    /// Whether the list shows a Trash folder, whose rows offer no delete button.
    fn showing_sent(&self) -> bool {
        // Results come from every folder, whichever one the search started from.
        if self.searching() {
            return false;
        }
        match &self.selected_mailbox {
            Selection::Global(mailbox) => *mailbox == GlobalMailbox::Sent,
            Selection::Mailbox { folder_path, .. } => folder_path == storage::system::SENT,
        }
    }

    fn showing_trash(&self) -> bool {
        if self.searching() {
            return self.selection_all_in_trash();
        }
        matches!(
            &self.selected_mailbox,
            Selection::Mailbox { folder_path, .. } if folder_path == storage::system::TRASH
        )
    }

    fn searching(&self) -> bool {
        !self.last_search_query.trim().is_empty()
    }

    /// Whether every row of a multiple selection is in the Trash.
    fn selection_all_in_trash(&self) -> bool {
        let selected: HashSet<i64> = self.multi_selection.iter().copied().collect();
        !selected.is_empty()
            && self
                .list_messages
                .iter()
                .filter(|message| selected.contains(&message.id))
                .all(|message| {
                    storage::message_has_folder(&message.folders_csv, storage::system::TRASH)
                })
    }

    /// Asks before deleting `ids` for good, from whatever folder they are in (the
    /// Trash, or anywhere through Shift+Delete, as in Thunderbird), then deletes the
    /// ones still here.
    fn confirm_delete_forever(
        &mut self,
        ids: Vec<i64>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if ids.is_empty() {
            return;
        }
        // A row whose conversation goes on past the rows held deletes all of it.
        let past = match ids[..] {
            [row] if !self.conversations.is_several(row) => self.conversation_past_the_list(row),
            _ => None,
        };
        let row = match ids[..] {
            [row] if self.conversations.is_several(row) || past.is_some() => Some(row),
            _ => None,
        };
        let ids = past.unwrap_or_else(|| self.conversations.messages_of(&ids));
        // Only what is still where the question saw it goes: a sync may move a message
        // (out of the Trash, say) while the question is open.
        let places: Vec<_> = ids
            .iter()
            .map(|id| (*id, self.store.message_place(*id)))
            .collect();
        // Under Select All the whole mailbox goes, not only the rows held.
        let count = match self.all_selected_query() {
            Some(_) if ids.len() > 1 => self.selected_count().max(ids.len()),
            _ => ids.len(),
        };
        let answer = ask_delete_forever(count, window, cx);
        cx.spawn(async move |this, cx| {
            if answer.await != Some(0) {
                return;
            }
            this.update(cx, |this, cx| {
                let mut still_here: Vec<i64> = places
                    .into_iter()
                    .filter(|(id, place)| {
                        place.is_some() && this.store.message_place(*id) == *place
                    })
                    .map(|(id, _)| id)
                    .collect();
                let row = row.filter(|row| {
                    this.conversations.is_several(*row)
                        || this.conversation_goes_on_past_the_list(*row)
                });
                if let ([id], _) | (_, Some(id)) = (&still_here[..], row.as_ref()) {
                    this.delete_message(*id, cx, mail_actions::delete_permanently);
                } else if still_here.len() > 1 {
                    this.multi_selection = std::mem::take(&mut still_here);
                    this.delete_selection(cx, mail_actions::delete_permanently);
                }
            })
            .ok();
        })
        .detach();
    }

    /// The Delete command wherever it comes from (toolbar, key, menu): to the
    /// Trash, or for good, with confirmation, for what is already there. With Shift
    /// held (`shift`) it is for good from any folder, as Thunderbird's Shift+Delete.
    pub(crate) fn request_delete(
        &mut self,
        shift: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let ctx = self.shortcut_context();
        let trash = CommandId::MessageDelete;
        let forever = CommandId::MessageDeletePermanent;
        if !shift && commands::command_enabled(&trash, &ctx) {
            self.execute_command(&trash, window, cx);
        } else if commands::command_enabled(&forever, &ctx) {
            self.execute_command(&forever, window, cx);
        }
    }

    pub(crate) fn restore_message(&mut self, cx: &mut Context<Self>) {
        self.run_message_action(cx, mail_actions::restore_from_trash);
    }

    pub(crate) fn archive_message(&mut self, cx: &mut Context<Self>) {
        if !self.command_context().selection_movable() {
            return;
        }
        self.run_message_action(cx, mail_actions::archive);
    }

    pub(crate) fn mark_message_junk(&mut self, cx: &mut Context<Self>) {
        if !self.command_context().selection_movable() {
            return;
        }
        self.run_message_action(cx, mail_actions::junk);
    }

    pub(crate) fn toggle_message_flag(&mut self, cx: &mut Context<Self>) {
        if let Some(bulk) = self.bulk_selection() {
            let starred = !bulk.all_starred;
            self.apply_action_keeping_selection(
                move |db, id| mail_actions::set_starred(db, id, starred),
                cx,
            );
            return;
        }
        let Some(detail) = self.selected_detail.as_ref() else {
            return;
        };
        let starred = !self.selected_row_flags(detail).1;
        self.run_message_action(cx, move |db, id| mail_actions::set_starred(db, id, starred));
    }

    pub(crate) fn move_message_to_folder(&mut self, folder_path: &str, cx: &mut Context<Self>) {
        if !self.command_context().selection_movable() {
            return;
        }
        let target = folder_path.to_string();
        self.run_message_action(cx, move |db, id| {
            mail_actions::move_to_folder(db, id, &target)
        });
    }

    /// The palette is modal: Tab must not move focus to the fields behind it.
    fn palette_traps_tab(&self) -> bool {
        self.command_palette.as_ref().is_some_and(|p| p.open) || self.folder_dialog.is_some()
    }

    pub(crate) fn handle_command_palette_key(
        &mut self,
        event: &gpui::KeyDownEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        if !self.command_palette.as_ref().is_some_and(|p| p.open) {
            return false;
        }
        let language = cx.language();
        let ctx = self.command_context();
        let entries = self
            .command_palette
            .as_ref()
            .expect("palette open")
            .filtered_entries(language, &ctx);
        if let Some(palette) = &mut self.command_palette {
            palette.clamp_selection(entries.len());
        }
        match event.keystroke.key.as_str() {
            "escape" => {
                self.dismiss_command_palette(cx);
                true
            }
            "up" => {
                let changed = self
                    .command_palette
                    .as_mut()
                    .expect("palette open")
                    .move_selection(-1, entries.len());
                if changed {
                    cx.notify();
                }
                true
            }
            "down" => {
                let changed = self
                    .command_palette
                    .as_mut()
                    .expect("palette open")
                    .move_selection(1, entries.len());
                if changed {
                    cx.notify();
                }
                true
            }
            "enter" => {
                if let Some(id) = self
                    .command_palette
                    .as_ref()
                    .and_then(|palette| palette.selected_command(&entries))
                    .cloned()
                {
                    self.execute_command(&id, window, cx);
                }
                true
            }
            _ => false,
        }
    }

    /// Writes the current settings to disk immediately (synchronous, best-effort).
    /// Used to flush on close, bypassing the debounced [`Self::request_save`].
    /// No-op until persistence is armed, so closing mid-startup can't clobber the
    /// saved sizes.
    pub(crate) fn persist_now(&self) {
        if self.persist_ready {
            self.save_config();
        }
    }

    /// Best effort; there is nobody to tell.
    fn save_config(&self) {
        if let Some(path) = &self.config_file {
            let _ = config::save_to(path, &self.current_config());
        }
    }

    /// Arms settings persistence once the initial window state has settled.
    pub(crate) fn enable_persistence(&mut self) {
        self.persist_ready = true;
    }

    /// Reveals the UI once the window has reached its final size (see
    /// [`Self::content_ready`]). Idempotent; redraws on the transition.
    // Only the Windows open sequence calls this; other platforms reveal eagerly.
    #[cfg_attr(not(target_os = "windows"), allow(dead_code))]
    pub(crate) fn mark_content_ready(&mut self, cx: &mut Context<Self>) {
        if !self.content_ready {
            self.content_ready = true;
            cx.notify();
        }
    }

    /// Snapshot of the persisted settings, taken from the live layout state.
    fn current_config(&self) -> Config {
        Config {
            window_x: f32::from(self.window_origin.x),
            window_y: f32::from(self.window_origin.y),
            window_width: f32::from(self.window_size.width),
            window_height: f32::from(self.window_size.height),
            maximized: self.maximized,
            max_x: f32::from(self.max_origin.x),
            max_y: f32::from(self.max_origin.y),
            max_width: f32::from(self.max_size.width),
            max_height: f32::from(self.max_size.height),
            sidebar_width: f32::from(self.preferred_sidebar_width),
            list_width: f32::from(self.preferred_list_width),
            load_remote_images: self.load_remote_images,
            notifications_enabled: self.notifications_enabled,
            auto_update: self.auto_update,
            reader_white_background: self.reader_white_background,
            compose_white_background: self.compose_white_background,
            conversation_view: self.conversation_view,
            undo_send_secs: self.undo_send_secs,
            language: self.language.code().to_string(),
            ui_scale: self.ui_scale,
            light_theme: self.light_theme,
            onboarding_completed: self.onboarding_completed,
            collapsed_accounts: {
                let mut groups: Vec<usize> = self.collapsed_accounts.iter().copied().collect();
                groups.sort_unstable();
                groups
            },
            compose_x: f32::from(self.compose_origin.x),
            compose_y: f32::from(self.compose_origin.y),
            compose_width: f32::from(self.compose_size.width),
            compose_height: f32::from(self.compose_size.height),
        }
    }

    /// Records a move/resize of the compose window and debounces a settings
    /// write, mirroring the main window's persistence path.
    pub(crate) fn sync_compose_window_bounds(
        &mut self,
        origin: Point<Pixels>,
        window_size: Size<Pixels>,
        cx: &mut Context<Self>,
    ) {
        if !self.persist_ready {
            return;
        }
        if origin != self.compose_origin || window_size != self.compose_size {
            self.compose_origin = origin;
            self.compose_size = window_size;
            self.request_save(cx);
        }
    }

    /// Schedules a debounced settings write. Each call invalidates any pending
    /// save, so a stream of changes (a live window/column resize) only hits disk
    /// once it has been quiet for a short moment. The write runs on a background
    /// thread and is best-effort.
    fn request_save(&mut self, cx: &mut Context<Self>) {
        if !self.persist_ready {
            return;
        }
        self.save_seq += 1;
        let token = self.save_seq;
        let timer = cx.background_executor().timer(Duration::from_millis(500));
        cx.spawn(async move |this, cx| {
            timer.await;
            let _ = this.update(cx, |this, _| {
                // Skip if a newer change has since scheduled its own save.
                if this.save_seq == token {
                    this.save_config();
                }
            });
        })
        .detach();
    }

    /// Lazily creates the scrollbar state entities (needs an app context, which
    /// is only available at render time).
    fn ensure_scrollbar_states(&mut self, cx: &mut Context<Self>) {
        for slot in [
            &mut self.list_scrollbar,
            &mut self.sidebar_scrollbar,
            &mut self.reader_v_scrollbar,
            &mut self.reader_h_scrollbar,
            &mut self.move_menu_scrollbar,
        ] {
            slot.get_or_insert_with(|| cx.new(|_| ScrollbarState::new()));
        }
    }

    /// Focus handle of the message list, created on first use.
    fn ensure_list_focus(&mut self, cx: &mut Context<Self>) -> FocusHandle {
        self.list_focus
            .get_or_insert_with(|| cx.focus_handle())
            .clone()
    }

    /// Where the keyboard should go when it is somewhere no key can reach: the message
    /// list when nothing has it (startup, after the search field blurs), so arrows and
    /// Delete work without a click first. The page of the open message leaves the
    /// screen while its body downloads (j or Delete from it): undrawn, it would take
    /// every key, so its body area holds the keyboard meanwhile and gives it back once
    /// the page is drawn again, the arrows scrolling it as before. With no message left
    /// open, the list takes it. `None` while the palette is open, or nothing to fix.
    fn misplaced_focus(&mut self, window: &Window, cx: &mut Context<Self>) -> Option<FocusHandle> {
        if self.command_palette_is_open() {
            return None;
        }
        let list = self.ensure_list_focus(cx);
        let area = self.ensure_reader_area_focus(cx);
        let page = self
            .reader_view
            .as_ref()
            .map(|view| view.read(cx).focus_handle(cx));
        let drawn = self.reader_page_drawn();
        let message = self.reader_detail().is_some();
        let page_focused = page.as_ref().is_some_and(|page| page.is_focused(window));
        if window.focused(cx).is_none() {
            Some(list)
        } else if page_focused && !drawn {
            Some(if message { area } else { list })
        } else if area.is_focused(window) && drawn {
            page
        } else if area.is_focused(window) && !message {
            Some(list)
        } else {
            None
        }
    }

    /// Whether the command palette is open (it keeps the keyboard).
    pub(crate) fn command_palette_is_open(&self) -> bool {
        self.command_palette
            .as_ref()
            .is_some_and(|palette| palette.open)
    }

    /// Focus handle of the open message's body area, created on first use.
    fn ensure_reader_area_focus(&mut self, cx: &mut Context<Self>) -> FocusHandle {
        self.reader_area_focus
            .get_or_insert_with(|| cx.focus_handle())
            .clone()
    }

    /// Whether a menu or popover is open over the mail view (the unsent panel too).
    /// Most don't take the focus, so the keys of what has it would act behind them.
    fn menu_open(&self) -> bool {
        self.unsent_panel_open
            || self.row_menu.is_some()
            || self.reader_menu.is_some()
            || self.reader_zoom_menu.is_some()
            || self.attachment_menu.is_some()
            || self.filter_menu.is_some()
            || self.move_menu.is_some()
            || self.shield_menu.is_some()
            || self.folder_menu.is_some()
    }

    /// Gives the keyboard to the message list, where the selection's keys live.
    fn focus_message_list(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let focus = self.ensure_list_focus(cx);
        window.focus(&focus);
    }

    /// Answers a click on a new-mail notification: opens its message (see
    /// [`Self::open_from_notification`]) with the keyboard on the list, as a click
    /// on its row would, so Delete and the other keys act on it right away rather
    /// than on whatever had the focus before (the search field, the find bar). Only
    /// once it is the one selected: otherwise Delete would take another message. Only
    /// from the mail view either (see [`Self::keyboard_on_mail`]): a dialog, a prompt
    /// or the palette keeps the keyboard, what is typed there is the user's. The menus
    /// close, as they were about what was shown before; the keyboard is judged where
    /// they would have given it back.
    pub(crate) fn notification_clicked(
        &mut self,
        message_id: Option<i64>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let opened = self.open_from_notification(message_id, cx);
        if !opened || self.dialog_open(cx) {
            return;
        }
        let focused = window.focused(cx);
        let underneath = self.focus_under_menus(window, cx);
        let row_menu_open = self.row_menu.is_some();
        self.close_menus_under_dialog();
        self.row_menu_focus_return = None;
        self.reader_zoom_menu = None;
        // Drawn again even when the message was already open: a closed menu left on
        // screen would still take clicks.
        if row_menu_open {
            self.sync_app_menus(cx);
        }
        cx.notify();
        if self.keyboard_on_mail(underneath.as_ref(), cx) {
            self.focus_message_list(window, cx);
        } else if underneath != focused {
            // The menu that had it is gone: back where it would have returned.
            if let Some(focus) = &underneath {
                window.focus(focus);
            }
        }
    }

    /// Where the keyboard is beneath a menu holding it (the row menu, the zoom
    /// popover): where that menu gives it back once closed. Otherwise the focus itself.
    fn focus_under_menus(&self, window: &Window, cx: &App) -> Option<FocusHandle> {
        if let Some((menu, before)) = &self.row_menu_focus_return {
            if menu.is_focused(window) {
                return before.clone();
            }
        }
        if let Some(menu) = &self.reader_zoom_menu {
            if menu.focus.is_focused(window) {
                return menu.focus_before.clone();
            }
        }
        window.focused(cx)
    }

    /// Whether `focused` is on the mail view itself: nowhere, the list, the open
    /// message's body, the search field or the find bar, with no menu or panel open
    /// over it. Not on what opens over it (dialogs, prompts drawn in the window, the
    /// palette), which an outside event such as a notification click must leave alone.
    fn keyboard_on_mail(&self, focused: Option<&FocusHandle>, cx: &App) -> bool {
        if self.menu_open() {
            return false;
        }
        let Some(focused) = focused else {
            return true;
        };
        let reader = self
            .reader_view
            .as_ref()
            .map(|view| view.read(cx).focus_handle(cx));
        let search = self
            .search_input
            .as_ref()
            .map(|input| input.read(cx).focus_handle(cx));
        let find = self
            .find_bar
            .as_ref()
            .map(|bar| bar.input.read(cx).focus_handle(cx));
        let area = self.reader_area_focus.clone();
        [self.list_focus.clone(), area, reader, search, find]
            .into_iter()
            .flatten()
            .any(|handle| handle == *focused)
    }

    /// Lazily creates the toolbar search field.
    fn ensure_search_input(
        &mut self,
        language: Language,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.search_input.is_none() {
            let placeholder = Key::SearchPlaceholder.tr(language);
            let input = cx.new(|cx| TextInput::new(placeholder, cx));
            // Apply the search after a short debounce. Defer so we never update
            // this view while it is already on the stack (GPUI panics).
            let root = cx.weak_entity();
            cx.observe(&input, move |_, _, cx| {
                let root = root.clone();
                cx.defer(move |cx| {
                    if let Some(root) = root.upgrade() {
                        root.update(cx, |this, cx| this.schedule_search_sync(cx));
                    }
                });
            })
            .detach();
            let focus_handle = input.read(cx).focus_handle(cx);
            cx.on_blur(&focus_handle, window, |this, _, cx| this.on_search_blur(cx))
                .detach();
            // The field's width follows its focus.
            cx.on_focus(&focus_handle, window, |_, _, cx| cx.notify())
                .detach();
            self.search_input = Some(input);
        } else if let Some(input) = &self.search_input {
            input.update(cx, |field, _| {
                field.set_placeholder(Key::SearchPlaceholder.tr(language));
            });
        }
    }

    /// Reconciles selection/scroll when the search query changed since the last
    /// frame. Called from [`Render::render`] so we never observe the input
    /// entity (that would try to update this view while it is already on the
    /// stack and panic).
    fn sync_search_if_needed(&mut self, cx: &mut Context<Self>) {
        let query = self.search_query(cx);
        if query == self.last_search_query {
            return;
        }
        let was_active = !self.last_search_query.trim().is_empty();
        let now_active = !query.trim().is_empty();
        if now_active && !was_active {
            self.pre_search_mailbox = Some(self.selected_mailbox.clone());
            self.remember_selection();
            self.clear_message_selection();
        }
        if !now_active && was_active {
            if let Some(prev) = self.pre_search_mailbox.take() {
                self.selected_mailbox = prev;
            }
        }
        self.last_search_query = query;
        self.schedule_server_search(cx);
        self.reload_list_rows();
        self.sync_search_selection();
        if !now_active && was_active {
            self.restore_selection_after_search();
            self.start_read_wait(cx);
        }
    }

    /// Asks the servers too, unless the search changes meanwhile: the older mail and most
    /// bodies are only there.
    fn schedule_server_search(&mut self, cx: &mut Context<Self>) {
        self.server_search = ServerSearch::default();
        let query = self.last_search_query.clone();
        cx.spawn(async move |this, cx| {
            cx.background_executor().timer(SERVER_SEARCH_DELAY).await;
            this.update(cx, |this, cx| {
                if this.last_search_query == query && this.server_search.query != query {
                    this.search_servers();
                    cx.notify();
                }
            })
            .ok();
        })
        .detach();
    }

    fn search_servers(&mut self) {
        let text = match self.search_scope() {
            Some((_, text)) => text,
            None => self.last_search_query.trim().to_string(),
        };
        let Some(mail) = self
            .mail
            .as_ref()
            .filter(|_| text.len() >= SERVER_SEARCH_MIN)
        else {
            return;
        };
        let waiting = self
            .store
            .state()
            .accounts
            .iter()
            .map(|account| account.id)
            .filter(|id| mail.engine().send(*id, Command::Search(text.clone())))
            .collect();
        self.server_search = ServerSearch {
            query: self.last_search_query.clone(),
            text,
            waiting,
            found: Vec::new(),
        };
    }

    /// Whether the search on screen can't see all the mail yet: some folder of a server
    /// is still downloading (its headers aren't here, nor can its server be asked).
    fn search_incomplete(&self) -> bool {
        self.searching()
            && self
                .store
                .state()
                .folders
                .values()
                .flatten()
                .any(|folder| self.folder_downloading(folder))
    }

    /// Whether a server has yet to answer the search on screen.
    fn searching_servers(&self) -> bool {
        self.searching()
            && self.server_search.query == self.last_search_query
            && !self.server_search.waiting.is_empty()
    }

    /// Back from a search, the mailbox shows what it did before, unless a result the
    /// user opened is listed there too: that one stays open.
    fn restore_selection_after_search(&mut self) {
        if self.selected_ids().is_empty() {
            self.restore_selection();
        }
    }

    fn next_search_debounce_token(&mut self) -> u64 {
        self.search_debounce_seq = self.search_debounce_seq.wrapping_add(1);
        self.search_debounce_seq
    }

    fn search_debounce_token_current(&self, token: u64) -> bool {
        self.search_debounce_seq == token
    }

    fn schedule_search_sync(&mut self, cx: &mut Context<Self>) {
        let token = self.next_search_debounce_token();
        let timer = cx
            .background_executor()
            .timer(Duration::from_millis(SEARCH_DEBOUNCE_MS));
        cx.spawn(async move |this, cx| {
            timer.await;
            let _ = this.update(cx, |this, cx| {
                if this.search_debounce_token_current(token) {
                    this.sync_search_if_needed(cx);
                    cx.notify();
                }
            });
        })
        .detach();
    }

    /// Current search query (empty when the field has not been created yet).
    fn search_query(&self, cx: &App) -> String {
        self.search_input
            .as_ref()
            .map(|input| input.read(cx).content().to_string())
            .unwrap_or_default()
    }

    /// Whether the search query is non-empty.
    fn search_is_active(&self, _cx: &App) -> bool {
        !self.last_search_query.trim().is_empty()
    }

    /// Whether the toolbar should show the expanded search field (as opposed to
    /// the compact magnifying-glass button).
    fn show_search_expanded(&self) -> bool {
        !self.search_is_compact() || self.search_force_expanded
    }

    /// Keeps the compact toolbar search expanded so its input can receive focus.
    fn prepare_search_focus(&mut self) {
        self.search_force_expanded = true;
    }

    /// Whether the clear affordance inside the expanded search field should stay
    /// visible even when the query is empty (compact toolbar forced open).
    fn show_search_clear_in_field(&self, cx: &App) -> bool {
        self.show_search_clear_in_field_for_query(&self.search_query(cx))
    }

    fn show_search_clear_in_field_for_query(&self, query: &str) -> bool {
        if self.search_is_compact() && self.search_force_expanded {
            return true;
        }
        !query.trim().is_empty()
    }

    /// Clears the query, restores the pre-search mailbox when needed, and
    /// collapses a force-expanded compact search back to the icon button.
    fn clear_search(&mut self, cx: &mut Context<Self>) {
        let collapse = self.search_is_compact() && self.search_force_expanded;
        let had_text = !self.search_query(cx).trim().is_empty();

        if let Some(input) = &self.search_input {
            input.update(cx, |field, cx| field.clear(cx));
        }
        // Drop any pending debounced apply so stale text cannot re-enter search.
        self.next_search_debounce_token();

        let was_active = !self.last_search_query.trim().is_empty();
        if was_active || had_text {
            if let Some(prev) = self.pre_search_mailbox.take() {
                self.selected_mailbox = prev;
            }
            self.last_search_query.clear();
            self.reload_list_rows();
            self.sync_search_selection();
            self.restore_selection_after_search();
            self.start_read_wait(cx);
        }

        if collapse {
            self.search_force_expanded = false;
        }
        cx.notify();
    }

    /// Keeps the selected message inside the filtered list and scrolls back to
    /// the top when the query changes.
    fn sync_search_selection(&mut self) {
        if self.list_messages.is_empty() {
            self.list_scroll
                .0
                .borrow()
                .base_handle
                .set_offset(point(px(0.0), px(0.0)));
            return;
        }
        if let Some(selected) = self.selected_message_id {
            if !self.list_messages.iter().any(|m| m.id == selected) {
                self.clear_message_selection();
            }
        }
        let visible = self
            .selected_message_id
            .and_then(|id| self.list_messages.iter().position(|m| m.id == id))
            .unwrap_or(0);
        self.list_scroll
            .scroll_to_item_strict(visible, ScrollStrategy::Top);
    }

    pub(crate) fn focus_search_input(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        // Behind a modal dialog, the keyboard stays with it.
        if self.dialog_open(cx) {
            return;
        }
        self.prepare_search_focus();
        set_native_text_focus(window);
        if let Some(input) = &self.search_input {
            let focus_handle = input.read(cx).focus_handle(cx);
            window.defer(cx, move |window, _| {
                set_native_text_focus(window);
                window.focus(&focus_handle);
            });
        }
        cx.notify();
    }

    fn search_input_focused(&self, window: &Window, cx: &App) -> bool {
        self.search_input
            .as_ref()
            .is_some_and(|input| input.read(cx).focus_handle(cx).is_focused(window))
    }

    /// Drops keyboard focus from the search field when it is active.
    fn blur_search_if_focused(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.search_input_focused(window, cx) {
            window.blur();
        }
    }

    /// Whether a compact, force-expanded search should collapse once it loses focus.
    fn should_collapse_search_after_blur(&self, query: &str) -> bool {
        self.search_is_compact() && self.search_force_expanded && query.trim().is_empty()
    }

    /// Collapses a compact search opened via the icon when it blurs while empty.
    fn on_search_blur(&mut self, cx: &mut Context<Self>) {
        if self.should_collapse_search_after_blur(&self.search_query(cx)) {
            self.search_force_expanded = false;
        }
        cx.notify();
    }

    /// Room for the search field to grow without reaching the action groups shown, which
    /// stay decided by its resting width. They are centered, so only half of the spare
    /// width is on the field's side.
    fn search_growth_room(&self) -> f32 {
        let actions = match self.visible_action_groups() {
            3 => ACTIONS_3_WIDTH,
            2 => ACTIONS_2_WIDTH,
            1 => ACTIONS_1_WIDTH,
            _ => 0.0,
        };
        let spare = f32::from(self.reader_segment_width())
            - TOOLBAR_FIXED_OVERHEAD
            - SEARCH_FIELD_WIDTH
            - actions;
        (spare / 2.0).clamp(0.0, SEARCH_FIELD_GROWTH)
    }

    /// Starts moving the search field to the width it should have now, from wherever it
    /// is: wider with the focus or with text in it, where there is room.
    fn sync_search_growth(&mut self, window: &Window, cx: &App) {
        let wide =
            self.search_input_focused(window, cx) || !self.search_query(cx).trim().is_empty();
        let target = if wide {
            SEARCH_FIELD_WIDTH + self.search_growth_room()
        } else {
            SEARCH_FIELD_WIDTH
        };
        let current = self.search_growth.map_or(SEARCH_FIELD_WIDTH, |g| g.to);
        if target != current {
            let now = Instant::now();
            let from = self
                .search_growth
                .map_or(SEARCH_FIELD_WIDTH, |g| g.width_at(now));
            let token = self.search_growth.map_or(0, |g| g.token + 1);
            self.search_growth = Some(SearchGrowth {
                from,
                to: target,
                started: now,
                token,
            });
        }
    }

    /// Refreshes the custom caption layout when the main window is activated, and
    /// brings each account's Inbox up to date (`activation_command`).
    pub(crate) fn on_main_window_activated(&mut self, cx: &mut Context<Self>) {
        crate::window_frame::refresh_caption_layout();
        if let Some(mail) = &self.mail {
            let now = dates::now_unix();
            for (account_id, folders) in &self.store.state().folders {
                let inbox = folders
                    .iter()
                    .find(|folder| {
                        folder.path == storage::system::INBOX && folder.remote_name.is_some()
                    })
                    .map(|folder| folder.id);
                if let Some(command) = activation_command(mail.status(*account_id), inbox, now) {
                    mail.engine().send(*account_id, command);
                }
            }
        }
        cx.notify();
    }

    /// Keeps the reader document in sync with the selected message and theme:
    /// sanitizes and themes the body, parses it with `html_view` and hands it
    /// to the reader view, which lays it out at the pane width.
    fn sync_reader(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        // It belongs to one message and sits over the reader: another message showing, or
        // a dialog opening over it, by any route, closes it.
        let shown = self.reader_detail().map(|detail| detail.id);
        let covered = self.command_palette.is_some() || self.dialog_open(cx);
        if self
            .reader_zoom_menu
            .as_ref()
            .is_some_and(|menu| covered || Some(menu.message) != shown)
        {
            self.close_reader_zoom_menu(window, cx);
        }
        let Some(detail) = self.reader_detail() else {
            self.last_reader_sig = None;
            self.reader_notice = None;
            self.reader_preparing = false;
            self.reader_build_token += 1;
            // The page the view still holds is no longer on screen: the next message
            // that builds in the background must not show it under its own header.
            self.reader_document = None;
            self.set_reader_guard(None);
            return;
        };
        let scale = if self.multi_selection.is_empty() {
            1.0
        } else {
            STACK_SCALE
        };
        if let Some(view) = &self.reader_view {
            view.update(cx, |view, cx| view.set_display_scale(scale, cx));
        }
        let colors = cx.theme().colors();
        // Force a white page (dark text) when the user keeps the reader light,
        // regardless of the app theme; otherwise follow the theme.
        let (background, text) = if self.reader_white_background {
            (gpui::white(), READER_LIGHT_TEXT)
        } else {
            (colors.background, colors.text)
        };
        let doc_colors = DocumentColors {
            background,
            text,
            accent: colors.accent,
        };
        let id = detail.id;
        let remote = self.remote_allowed_for(detail);
        let signature = ReaderSignature {
            selected: id,
            colors: doc_colors,
            remote,
        };
        if (self.reader_view.is_some() || self.reader_preparing)
            && self.last_reader_sig == Some(signature)
        {
            return;
        }
        let job = ReaderJob {
            message: id,
            colors: doc_colors,
            body: db_seed::message_body_from_detail(detail),
            remote,
            crashed: self.crashed_messages.contains(&id),
            selection_color: reader_selection_color(colors.accent, background),
            width: f32::from(self.reader_segment_width()),
        };
        // A crash rendering formatted HTML must not repeat on every start: mark
        // the message before parsing it (parsing can crash too) for as long as it
        // shows.
        let guarded = !job.crashed && matches!(job.body, MessageBody::Html(_));
        self.set_reader_guard(guarded.then_some(id));
        self.reader_build_token += 1;
        self.last_reader_sig = Some(signature);
        self.reader_menu = None;
        if !job.runs_in_background() {
            self.reader_preparing = false;
            self.install_reader(job.build(), cx);
            return;
        }
        // Only a page that is on screen is kept while this builds: with none (nothing
        // was open), or the placeholder already standing in for it (the build this one
        // replaces was slow), the placeholder shows at once rather than an older
        // message's page.
        let placeholder_showing = self.reader_preparing && self.reader_placeholder;
        // The page has already been kept for the build this one replaces: the wait
        // started then, and doesn't start over.
        let already_waiting = self.reader_preparing && !self.reader_placeholder;
        self.reader_preparing = true;
        self.reader_placeholder = self.reader_document.is_none() || placeholder_showing;
        self.reader_notice = None;
        self.content_blocked_count = 0;
        let token = self.reader_build_token;
        let built =
            cx.background_spawn(async move { html_view::with_render_stack(|| job.build()) });
        if !already_waiting {
            self.reader_placeholder_token = token;
            self.show_placeholder_later(token, cx);
        }
        cx.spawn_in(window, async move |this, cx| {
            let built = built.await;
            this.update_in(cx, |this, _, cx| {
                // The user may have moved on while this one was being built.
                if this.reader_build_token == token {
                    this.reader_preparing = false;
                    this.install_reader(built, cx);
                    cx.notify();
                }
            })
            .ok();
        })
        .detach();
    }

    /// Whether the reader still shows the previous message's page while the selected
    /// one builds (before the placeholder replaces it).
    fn reader_page_is_stale(&self) -> bool {
        self.reader_preparing && !self.reader_placeholder
    }

    /// Whether the reader draws a message's page: not while there is no message, nor
    /// while its body downloads or the placeholder stands in for a slow build.
    fn reader_page_drawn(&self) -> bool {
        let Some(message) = self.reader_detail() else {
            return false;
        };
        self.reader_view.is_some()
            && message.body_state != storage::BODY_STATE_HEADERS
            && !(self.reader_preparing && self.reader_placeholder)
    }

    /// Has the reader say it is preparing once [`PREPARING_PLACEHOLDER_DELAY`] has
    /// passed since build `token` started, if a background build still runs and the
    /// wait still counts from that one (see [`Self::reader_placeholder_token`]).
    fn show_placeholder_later(&self, token: u64, cx: &mut Context<Self>) {
        cx.spawn(async move |this, cx| {
            cx.background_executor()
                .timer(PREPARING_PLACEHOLDER_DELAY)
                .await;
            this.update(cx, |this, cx| {
                if this.reader_preparing && this.reader_placeholder_token == token {
                    this.reader_placeholder = true;
                    cx.notify();
                }
            })
            .ok();
        })
        .detach();
    }

    /// Marks message `id` as the one being rendered, or none.
    fn set_reader_guard(&mut self, id: Option<i64>) {
        // The mark it replaces goes first, so its marker isn't rewritten for nothing.
        self.reader_mark = None;
        self.reader_mark = id.map(|id| self.crash_guard.begin(id));
    }

    /// The reader's and the reply quotes' crash guards, which the app clears when it
    /// quits on its own.
    pub(crate) fn render_guards(&self) -> [CrashGuard; 2] {
        [self.crash_guard.clone(), self.quote_guard.clone()]
    }

    /// Hands a built document to the reader view.
    fn install_reader(&mut self, built: BuiltReader, cx: &mut Context<Self>) {
        self.content_blocked_count = built.blocked_images;
        self.reader_notice = built.notice;
        let document = built.document.into_inner();
        self.reader_document = Some(built.message);
        let zoom = self.reader_zoom_of(built.message);
        match &self.reader_view {
            Some(view) => view.update(cx, |view, cx| {
                view.set_document_at_zoom(document, zoom, cx);
            }),
            None => {
                let view = cx.new(|cx| HtmlView::new(document, cx));
                self._reader_subscription = Some(cx.subscribe(&view, Self::on_reader_event));
                self.reader_view = Some(view);
            }
        }
        // Keep an open find bar's query applied to the new document.
        self.run_find(cx);
    }

    /// The page zoom of message `id` (1 = 100%).
    fn reader_zoom_of(&self, id: i64) -> f32 {
        self.reader_zooms.get(&id).copied().unwrap_or(1.0)
    }

    /// Records the page zoom the user gave message `id`.
    fn remember_reader_zoom(&mut self, id: i64, zoom: f32) {
        if is_actual_size(zoom) {
            self.reader_zooms.remove(&id);
        } else {
            self.reader_zooms.insert(id, zoom);
        }
    }

    /// Puts the open message at `zoom`. While it builds, the view still holds the previous
    /// message, which must stay as it is: the new document picks the zoom up on arrival.
    fn set_reader_zoom(&mut self, zoom: f32, cx: &mut Context<Self>) {
        let Some(id) = self.reader_detail().map(|detail| detail.id) else {
            return;
        };
        self.remember_reader_zoom(id, zoom);
        if self.reader_document == Some(id) {
            if let Some(view) = &self.reader_view {
                view.update(cx, |view, cx| view.set_zoom(zoom, cx));
            }
        }
        cx.notify();
    }

    /// Moves the open message `steps` zoom levels from where it is.
    fn step_reader_zoom(&mut self, steps: i32, cx: &mut Context<Self>) {
        if let Some(id) = self.reader_detail().map(|detail| detail.id) {
            let zoom = zoom_step(self.reader_zoom_of(id), steps);
            self.set_reader_zoom(zoom, cx);
        }
    }

    /// Opens the zoom popover of the open message, below `position`.
    fn open_reader_zoom_menu(
        &mut self,
        position: Point<Pixels>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(message) = self.reader_detail().map(|detail| detail.id) else {
            return;
        };
        let focus = cx.focus_handle();
        let focus_before = window.focused(cx);
        window.focus(&focus);
        self.reader_zoom_menu = Some(ReaderZoomMenu {
            message,
            position,
            focus,
            focus_before,
        });
        cx.notify();
    }

    /// Closes the zoom popover and gives the focus back, unless it already moved on.
    /// Deferred because this can run while the window draws.
    fn close_reader_zoom_menu(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(menu) = self.reader_zoom_menu.take() else {
            return;
        };
        if let Some(before) = menu.focus_before.filter(|_| menu.focus.is_focused(window)) {
            window.defer(cx, move |window, _| window.focus(&before));
        }
        cx.notify();
    }

    /// Next to the subject while the open message isn't at 100%, or its popover is open
    /// (stepping through 100% must not pull it away): says so, and a click opens the
    /// popover.
    fn render_reader_zoom(&self, cx: &mut Context<Self>) -> Option<impl IntoElement> {
        let id = self.reader_detail()?.id;
        let zoom = self.reader_zoom_of(id);
        if is_actual_size(zoom) && self.reader_zoom_menu.is_none() {
            return None;
        }
        Some(
            div()
                .id("reader-zoom")
                .flex_shrink_0()
                // The button overhangs its row: the row keeps its height, and the icon,
                // not the hover background, lines up with the date below.
                .my(px(-4.0))
                .mr(px(-6.0))
                .tooltip(Tooltip::text(locale::status_zoom(cx.language(), zoom)))
                .child(
                    IconButton::new("reader-zoom-button", reader_zoom_icon(zoom))
                        .size(IconSize::Medium)
                        .color(Color::Muted)
                        .on_click(cx.listener(|this, event: &gpui::ClickEvent, window, cx| {
                            this.open_reader_zoom_menu(event.position(), window, cx);
                        })),
                ),
        )
    }

    /// A zoom button of the popover: dead at the end of the levels.
    fn render_reader_zoom_step(
        &self,
        id: &'static str,
        icon: IconName,
        tooltip: Key,
        (zoom, steps): (f32, i32),
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        Self::icon_button_with_tooltip(
            id,
            tooltip.tr(cx.language()),
            None,
            IconButton::new(SharedString::from(format!("{id}-button")), icon)
                .size(IconSize::Small)
                .disabled(zoom_step(zoom, steps) == zoom)
                .on_click(cx.listener(move |this, _, _, cx| this.step_reader_zoom(steps, cx))),
        )
    }

    /// The zoom icon's popover: the level, steps either way and back to 100%. Escape or a
    /// mouse-down outside closes it.
    fn render_reader_zoom_menu(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let Some(menu) = &self.reader_zoom_menu else {
            return div().into_any_element();
        };
        let colors = cx.theme().colors();
        let zoom = self.reader_zoom_of(menu.message);
        let controls = h_flex()
            .id("reader-zoom-menu")
            .occlude()
            .p_1p5()
            .gap_1()
            .items_center()
            .rounded_md()
            .border_1()
            .border_color(colors.border)
            .bg(colors.elevated_surface_background)
            .shadow_md()
            .on_any_mouse_down(|_, _, cx| cx.stop_propagation())
            .child(
                // Wide enough for "500%", so the buttons stay under the pointer.
                div().w(px(40.0)).pl_1().child(
                    Label::new(locale::zoom_percent(zoom))
                        .size(LabelSize::Small)
                        .single_line(),
                ),
            )
            .child(self.render_reader_zoom_step(
                "reader-zoom-out",
                IconName::Minus,
                Key::ViewZoomOut,
                (zoom, -1),
                cx,
            ))
            .child(self.render_reader_zoom_step(
                "reader-zoom-in",
                IconName::Plus,
                Key::ViewZoomIn,
                (zoom, 1),
                cx,
            ))
            .child(
                Button::new("reader-zoom-reset", Key::ReaderZoomReset.tr(cx.language())).on_click(
                    cx.listener(|this, _, window, cx| {
                        this.close_reader_zoom_menu(window, cx);
                        this.set_reader_zoom(1.0, cx);
                    }),
                ),
            );
        div()
            .absolute()
            .inset_0()
            .track_focus(&menu.focus)
            .on_key_down(cx.listener(|this, event: &KeyDownEvent, window, cx| {
                if event.keystroke.key == "escape" {
                    this.close_reader_zoom_menu(window, cx);
                    cx.stop_propagation();
                }
            }))
            .child(Self::render_menu_backdrop(
                menu.position + point(px(0.0), px(10.0)),
                Corner::TopRight,
                controls,
                |this, _, window, cx| this.close_reader_zoom_menu(window, cx),
                cx,
            ))
            .into_any_element()
    }

    /// Notice above a message shown as plain text, explaining why; large
    /// messages offer to show the formatted version anyway.
    fn render_reader_notice(&self, cx: &mut Context<Self>) -> impl IntoElement {
        if self.reader_shows_draft() {
            return self.render_draft_notice(cx).into_any_element();
        }
        let Some(notice) = self.reader_notice else {
            return div().into_any_element();
        };
        let language = cx.language();
        let text = match notice {
            ReaderNotice::Unrenderable => Key::NoticeTooDeep,
            ReaderNotice::Clipped => Key::NoticeClipped,
            ReaderNotice::Crashed => Key::NoticeCrashed,
        }
        .tr(language);
        self.notice_bar(text, cx)
            .when(notice == ReaderNotice::Crashed, |el| {
                el.child(
                    Button::new("view-normally", Key::NoticeViewNormally.tr(language))
                        .on_click(cx.listener(|this, _, _, cx| this.view_crashed_normally(cx))),
                )
            })
            .into_any_element()
    }

    /// The strip above the message with something to say about it.
    fn notice_bar(&self, text: &'static str, cx: &App) -> gpui::Div {
        let colors = cx.theme().colors();
        h_flex()
            .flex_shrink_0()
            .w_full()
            .px_6()
            .py_1p5()
            .gap_3()
            .items_center()
            .border_b_1()
            .border_color(colors.border)
            .bg(colors.surface_background)
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .child(Label::new(text).size(LabelSize::Small).color(Color::Muted)),
            )
    }

    /// Says the open message is a draft, with the way to go on writing it.
    fn render_draft_notice(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let language = cx.language();
        self.notice_bar(Key::ReaderDraftNotice.tr(language), cx)
            .child(
                Button::new("edit-draft", Key::CommandEditDraft.tr(language)).on_click(
                    cx.listener(|this, _, window, cx| {
                        if let Some(id) = this.reader_detail().map(|detail| detail.id) {
                            this.edit_draft(id, window, cx);
                        }
                    }),
                ),
            )
    }

    /// Shows the message formatted again, after a crash that may have had nothing to do
    /// with it. The crash guard arms again, so if it was the cause, the app comes back to
    /// plain text after the next crash instead of crashing on every start.
    fn view_crashed_normally(&mut self, cx: &mut Context<Self>) {
        let Some(id) = self.reader_detail().map(|detail| detail.id) else {
            return;
        };
        self.crashed_messages.remove(&id);
        self.last_reader_sig = None;
        cx.notify();
    }

    /// Reacts to the reader: link under the pointer (status bar), link clicks
    /// (opened outside the app), page zoom (per message) and context menus.
    fn on_reader_event(
        &mut self,
        view: Entity<HtmlView>,
        event: &HtmlViewEvent,
        cx: &mut Context<Self>,
    ) {
        match event {
            HtmlViewEvent::LinkHovered(link) => {
                self.hovered_link = link.clone().unwrap_or_default();
                cx.notify();
            }
            HtmlViewEvent::LinkActivated(url) => {
                if is_openable_link(url) {
                    cx.open_url(url);
                }
            }
            HtmlViewEvent::ZoomChanged(zoom) => {
                if let Some(id) = self.reader_document {
                    self.remember_reader_zoom(id, *zoom);
                }
                cx.notify();
            }
            HtmlViewEvent::ContextMenu { position, hit } => {
                self.reader_menu = Some(ReaderMenu {
                    position: *position,
                    hit: hit.clone(),
                    has_selection: view.read(cx).has_selection(),
                });
                cx.notify();
            }
            HtmlViewEvent::Rendered => {
                // While another message builds, the view still shows the previous one.
                if let Some(mark) = self.reader_mark.as_ref().filter(|_| !self.reader_preparing) {
                    mark.rendered();
                }
            }
        }
    }

    /// Opens (or focuses) the reader's find bar.
    pub(crate) fn open_find_bar(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.reader_detail().is_none() || self.dialog_open(cx) {
            return;
        }
        if self.find_bar.is_none() {
            let placeholder = Key::FindPlaceholder.tr(cx.language());
            let input = cx.new(|cx| TextInput::new(placeholder, cx));
            // Defer: the input notifies while it is being updated.
            let root = cx.weak_entity();
            // Not on every notification: moving the caret would restart the search.
            let observation = cx.subscribe(&input, move |_, _, event: &TextInputEvent, cx| {
                if matches!(event, TextInputEvent::Changed) {
                    let root = root.clone();
                    cx.defer(move |cx| {
                        let _ = root.update(cx, |this, cx| this.run_find(cx));
                    });
                }
            });
            self.find_bar = Some(FindBar {
                input,
                count: 0,
                current: 0,
                _observation: observation,
            });
        }
        if let Some(bar) = &self.find_bar {
            let focus = bar.input.read(cx).focus_handle(cx);
            window.focus(&focus);
        }
        cx.notify();
    }

    /// Closes the find bar, clearing its highlight, and focuses the reader.
    fn close_find_bar(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.find_bar.take().is_none() {
            return;
        }
        if let Some(view) = &self.reader_view {
            view.update(cx, |view, cx| {
                view.find("", cx);
            });
            let focus = view.read(cx).focus_handle(cx);
            window.focus(&focus);
        }
        cx.notify();
    }

    /// Searches the reader for the find bar's query and selects the first match.
    fn run_find(&mut self, cx: &mut Context<Self>) {
        let (Some(bar), Some(view)) = (&mut self.find_bar, &self.reader_view) else {
            return;
        };
        // While the next message builds, the view still holds the previous one's page:
        // matches there would select and scroll text under the new header. The new
        // page runs the search again when it is installed.
        if self.reader_preparing {
            bar.count = 0;
            bar.current = 0;
            cx.notify();
            return;
        }
        let query = bar.input.read(cx).content().to_string();
        bar.count = view.update(cx, |view, cx| view.find(&query, cx));
        bar.current = 0;
        if bar.count > 0 {
            view.update(cx, |view, cx| view.select_match(0, cx));
        }
        cx.notify();
    }

    /// Moves to the next (`step` = 1) or previous (-1) find match.
    fn step_find(&mut self, step: isize, cx: &mut Context<Self>) {
        let (Some(bar), Some(view)) = (&mut self.find_bar, &self.reader_view) else {
            return;
        };
        // The matches are the previous message's page while the next one builds.
        if bar.count == 0 || self.reader_preparing {
            return;
        }
        bar.current = step_match(bar.current, bar.count, step);
        let current = bar.current;
        view.update(cx, |view, cx| view.select_match(current, cx));
        cx.notify();
    }

    /// Toggles whether the reader forces a white background, persisting the
    /// preference and re-rendering so the open message is re-themed.
    pub(crate) fn set_reader_white_background(&mut self, value: bool, cx: &mut Context<Self>) {
        if self.reader_white_background != value {
            self.reader_white_background = value;
            self.request_save(cx);
            cx.refresh_windows();
        }
    }

    /// Toggles whether the compose body forces a white background, persisting
    /// the preference and updating an open compose window.
    /// Steps the zoom of the whole app (`0` = back to normal), in every window, and
    /// remembers it. `window` is the main one, whose handle is busy with this update.
    pub(crate) fn zoom_app(&mut self, steps: i32, window: &mut Window, cx: &mut Context<Self>) {
        self.ui_scale = if steps == 0 {
            1.0
        } else {
            crate::app_zoom::step(self.ui_scale, steps)
        };
        let scale = self.ui_scale;
        window.set_content_scale(scale, cx);
        if let Some(handle) = self.settings_window {
            let _ = handle.update(cx, |_, window, cx| window.set_content_scale(scale, cx));
        }
        self.each_compose_window(cx, |_, window, cx| window.set_content_scale(scale, cx));
        self.set_status_note(locale::status_zoom(cx.language(), scale), cx);
        self.request_save(cx);
        cx.notify();
    }

    /// Switches the UI language and remembers it for the next launch.
    pub(crate) fn set_language(&mut self, language: Language, cx: &mut Context<Self>) {
        self.language = language;
        locale::set_language(language, cx);
        self.sync_app_menus(cx);
        self.request_save(cx);
        cx.notify();
    }

    /// Switches the app theme and remembers it for the next launch.
    pub(crate) fn set_appearance(&mut self, appearance: theme::Appearance, cx: &mut Context<Self>) {
        self.light_theme = appearance.is_light();
        theme::set_theme(theme::Theme::for_appearance(appearance), cx);
        self.request_save(cx);
        cx.notify();
    }

    /// Whether the first-run setup is on screen.
    pub(crate) fn onboarding_active(&self) -> bool {
        !self.onboarding_completed
    }

    /// Shows the update dialog over this window whenever the updater asks the user.
    pub(crate) fn attach_update_dialog(
        &mut self,
        updater: Entity<crate::auto_update_ui::AutoUpdater>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let dialog = cx.new(|cx| UpdateDialog::new(updater, window, cx));
        cx.observe(&dialog, |_, _, cx| cx.notify()).detach();
        self.update_dialog = Some(dialog);
        cx.notify();
    }

    /// The update dialog, while it is up.
    fn open_update_dialog(&self, cx: &App) -> Option<Entity<UpdateDialog>> {
        self.update_dialog
            .clone()
            .filter(|dialog| dialog.read(cx).is_open(cx))
    }

    /// Menus are drawn over everything (deferred), so one open as the update dialog
    /// comes up would sit, and take clicks, above it: they close.
    fn close_menus_under_dialog(&mut self) {
        self.row_menu = None;
        self.reader_menu = None;
        self.attachment_menu = None;
        self.filter_menu = None;
        self.move_menu = None;
        self.shield_menu = None;
        self.folder_menu = None;
    }

    /// A modal dialog (folder name, update) is up: the window behind takes no commands.
    fn dialog_open(&self, cx: &App) -> bool {
        self.folder_dialog.is_some() || self.open_update_dialog(cx).is_some()
    }

    /// Leaves the first-run setup for good and shows the mail.
    pub(crate) fn finish_onboarding(&mut self, cx: &mut Context<Self>) {
        self.onboarding_completed = true;
        self.onboarding = None;
        self.persist_now();
        cx.notify();
    }

    /// The first-run setup, under a title bar that keeps the window movable and
    /// its controls reachable (the toolbar that normally does this isn't shown).
    fn render_onboarding(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> gpui::AnyElement {
        let root = cx.entity();
        let view = self
            .onboarding
            .get_or_insert_with(|| cx.new(|cx| crate::onboarding::OnboardingView::new(root, cx)))
            .clone();
        let colors = *cx.theme().colors();
        let title_bar = Self::window_drag_bar(h_flex().h(px(52.0)).w_full().flex_shrink_0(), cx)
            .pl(crate::window_frame::toolbar_left_padding(cx))
            .pr(crate::window_frame::toolbar_right_padding(cx))
            .children(crate::window_frame::render_left_window_controls(window))
            .child(crate::onboarding::brand_mark())
            .child(div().flex_1())
            .children(crate::window_frame::render_right_window_controls(window));
        // An update asks over the first-run setup too.
        let content = v_flex()
            .size_full()
            .child(title_bar)
            .child(view)
            .children(self.open_update_dialog(cx));
        let content = crate::onboarding::page(content, cx).into_any_element();
        crate::window_frame::wrap_client_decorations(content, window, colors.border)
    }

    pub(crate) fn set_compose_white_background(&mut self, value: bool, cx: &mut Context<Self>) {
        if self.compose_white_background != value {
            self.compose_white_background = value;
            self.request_save(cx);
            self.each_compose_window(cx, |view, _, cx| view.set_white_background(value, cx));
            cx.refresh_windows();
        }
    }

    /// Opens the preferences in their own window (like Zed). If it is already
    /// open, just brings it to the front rather than spawning a duplicate.
    pub(crate) fn open_settings(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.open_settings_section(SettingsSection::General, window, cx);
    }

    /// Opens (or focuses) the settings window on `section`.
    pub(crate) fn open_settings_section(
        &mut self,
        section: SettingsSection,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.open_settings_on(SettingsOpen::Section(section), Some(window), cx);
    }

    /// Opens (or focuses) the settings window on `target`.
    fn open_settings_on(
        &mut self,
        target: SettingsOpen,
        window: Option<&Window>,
        cx: &mut Context<Self>,
    ) {
        if let Some(handle) = self.settings_window {
            if handle
                .update(cx, |view, window, cx| {
                    view.open(target.clone(), window, cx);
                    window.activate_window()
                })
                .is_ok()
            {
                return;
            }
            // The window was closed since we last opened it; reopen a fresh one.
            self.settings_window = None;
        }

        let accounts = ui_accounts(&self.store.state().accounts);
        let root = cx.entity().downgrade();
        let ui_scale = self.ui_scale;
        // The asking window's display; asked by itself (a lost sign-in), the main
        // window's, read once that window is free again; else the primary one.
        let asked_on = window
            .and_then(|window| window.display(cx))
            .map(|display| display.id());
        let main_window = cx.try_global::<crate::MainWindow>().map(|main| main.0);

        // Opened after this update returns: the settings view reads `RootView`
        // while rendering, and GPUI renders a new window synchronously, which
        // would otherwise re-enter the entity being updated (panic).
        self.settings_window_opening = true;
        cx.defer(move |cx| {
            let display = asked_on
                .or_else(|| {
                    main_window
                        .and_then(|main| main.update(cx, |_, window, cx| window.display(cx)).ok())
                        .flatten()
                        .map(|display| display.id())
                })
                .and_then(|id| cx.find_display(id))
                .or_else(|| cx.primary_display());
            let open =
                crate::settings::open_size(ui_scale, display.as_ref().map(|d| d.bounds().size));
            let bounds = Bounds::centered(display.map(|display| display.id()), open, cx);
            let (min_width, min_height) = crate::settings::SETTINGS_MIN_SIZE;
            let options = WindowOptions {
                window_bounds: Some(WindowBounds::Windowed(bounds)),
                window_min_size: Some(size(px(min_width), px(min_height))),
                titlebar: Some(TitlebarOptions {
                    title: Some(Key::SettingsTitle.tr(cx.language()).into()),
                    appears_transparent: false,
                    traffic_light_position: None,
                }),
                app_id: Some(SETTINGS_WINDOW_APP_ID.into()),
                ..Default::default()
            };
            let root_for_close = root.clone();
            let root_for_handle = root.clone();
            let root_for_failure = root.clone();
            let Ok(handle) = cx.open_window(options, |window, cx| {
                window.set_content_scale(ui_scale, cx);
                let section = target.section();
                let view = cx.new(|_| {
                    let mut view = SettingsView::new(accounts, root);
                    view.section = section;
                    view
                });
                match target {
                    SettingsOpen::Section(_) => {}
                    SettingsOpen::Filter(filter) => {
                        view.update(cx, |view, cx| view.show_filter(filter, cx))
                    }
                    SettingsOpen::Reconnect(account_id) => {
                        view.update(cx, |view, cx| view.show_reconnect(account_id, window, cx))
                    }
                }
                window.on_window_should_close(cx, move |_, cx| {
                    if let Some(root) = root_for_close.upgrade() {
                        root.update(cx, |root, cx| {
                            root.on_settings_window_closed(cx);
                        });
                    }
                    true
                });
                view
            }) else {
                if let Some(root) = root_for_failure.upgrade() {
                    root.update(cx, |root, _| root.settings_window_opening = false);
                }
                return;
            };
            let _ = handle.update(cx, |_, window, _| window.activate_window());
            if let Some(root) = root_for_handle.upgrade() {
                root.update(cx, |root, cx| {
                    root.settings_window_opening = false;
                    root.settings_window = Some(handle);
                    root.sync_app_menus(cx);
                    cx.notify();
                });
            }
        });
    }

    /// Opens an empty compose window, or focuses it if it is already open.
    pub(crate) fn open_compose(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.open_compose_with(None, window, cx);
    }

    /// Accounts offered in the compose "From" picker (sending ones first).
    pub(crate) fn compose_accounts(&self) -> Vec<ComposeAccount> {
        let mut accounts: Vec<ComposeAccount> = self
            .store
            .state()
            .accounts
            .iter()
            .flat_map(|account| {
                own_addresses(account)
                    .into_iter()
                    .map(move |address| ComposeAccount {
                        id: account.id,
                        name: address.name.unwrap_or_default(),
                        email: address.email,
                        can_send: account.provider != storage::PROVIDER_LOCAL,
                        signature_new: account.signature_new,
                        signature_reply: account.signature_reply,
                    })
            })
            .collect();
        accounts.sort_by_key(|account| !account.can_send);
        accounts
    }

    /// Opens a reply / reply all / forward of the selected message.
    pub(crate) fn reply_to_selected(
        &mut self,
        kind: ReplyKind,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(detail) = self.selected_detail.clone() else {
            return;
        };
        // A reply can go without the body, but a forward would carry nothing at all.
        if kind == ReplyKind::Forward && detail.body_state == storage::BODY_STATE_HEADERS {
            if let Some(mail) = &self.mail {
                mail.engine()
                    .send(detail.account_id, Command::FetchBody(detail.id));
            }
            self.set_status_note(Key::StatusForwardNeedsBody.tr(cx.language()), cx);
            return;
        }
        let raw = self.store.message_raw(detail.id);
        let parsed = raw
            .as_deref()
            .and_then(mail_core::parse_message)
            .unwrap_or_else(|| parsed_from_detail(&detail));
        let me: Vec<Address> = self
            .store
            .state()
            .accounts
            .iter()
            .filter(|account| account.id == detail.account_id)
            .flat_map(own_addresses)
            .collect();
        let language = cx.language();
        let date = dates::full_date(detail.date_ts, &detail.received_at, language);
        let sender = Address::new(
            (!detail.sender.is_empty()).then(|| detail.sender.clone()),
            detail.sender_email.clone(),
        )
        .display();
        let quote_date = dates::quote_date(detail.date_ts, &detail.received_at, language);
        let labels = QuoteLabels {
            attribution: locale::reply_attribution(language, &quote_date, &sender),
            forward_header: Key::ForwardHeader.tr(language).to_string(),
            from: Key::QuoteFrom.tr(language).to_string(),
            date: Key::QuoteDate.tr(language).to_string(),
            subject: Key::QuoteSubject.tr(language).to_string(),
            to: Key::QuoteTo.tr(language).to_string(),
            formatted_date: date,
        };
        let mut draft = mail_core::prepare_reply(&parsed, kind, &me, &labels);
        // As in Gmail, the editor only holds what the user writes; the quote
        // shows below it and is added when sending.
        let quoted_html = parsed
            .html
            .as_deref()
            // Sanitizing it would freeze the window.
            .filter(|html| !has_too_many_tags(html))
            .map(quotable_html)
            .or_else(|| parsed.text.as_deref().map(quotable_text))
            .filter(|html| kind != ReplyKind::Forward && !html.trim().is_empty());
        // A forward holds the original in the editor, and so does a reply whose quote
        // couldn't be kept out of it: the signature goes above it.
        let quote_in_editor = quoted_html.is_none();
        let quoted_original = quoted_html.map(|html| QuotedOriginal {
            block: std::mem::take(&mut draft.text).trim_start().to_string(),
            attribution: labels.attribution.clone(),
            html,
            load_remote: self.remote_allowed_for(&detail),
            render_guard: (!self.crashed_messages.contains(&detail.id))
                .then(|| (self.quote_guard.clone(), detail.id)),
        });
        if kind == ReplyKind::Forward {
            if let Some(raw) = raw.as_deref() {
                let shown = self.store.attachments(Some(&detail));
                draft.attachments = forwarded_attachments(raw, &parsed, &shown, false);
            }
        }
        let init = ComposeInit {
            account_id: Some(detail.account_id),
            draft,
            body: None,
            draft_id: None,
            replaces_outgoing: None,
            quoted_original,
            signature: Some(SignatureSlot::Reply),
            quote_in_editor,
        };
        self.open_compose_with(Some(init), window, cx);
    }

    /// Queues `draft` for sending from `account_id` and wakes its worker;
    /// `replaces_outgoing` (an edited unsent message) is deleted once the new
    /// copy is queued. It goes out at `send_at` (unix seconds) or, with `None`, once the
    /// time to undo the send is over. Errors are localized, ready for the compose window.
    pub(crate) fn send_draft(
        &mut self,
        account_id: i64,
        draft: Draft,
        replaces_outgoing: Option<i64>,
        draft_id: Option<i64>,
        send_at: Option<i64>,
        cx: &mut Context<Self>,
    ) -> Result<(), String> {
        let language = cx.language();
        let account = self
            .store
            .state()
            .accounts
            .iter()
            .find(|account| account.id == account_id)
            .ok_or_else(|| Key::ComposeLocalAccount.tr(language).to_string())?;
        if account.provider == storage::PROVIDER_LOCAL {
            return Err(Key::ComposeLocalAccount.tr(language).to_string());
        }
        let recipients = mail_core::envelope_recipients(&draft);
        if recipients.is_empty() {
            return Err(Key::ComposeNoRecipients.tr(language).to_string());
        }
        let message_id = mail_core::new_message_id(&draft.from.email, unique_token());
        let raw = mail_core::build_message(&draft, &message_id, dates::now_unix());
        let hold = i64::from(self.undo_send_secs);
        let message = storage::NewOutgoing {
            account_id,
            sender: &draft.from.email,
            recipients: &recipients,
            raw: &raw,
            message_id_hdr: Some(&message_id),
            send_at: match send_at {
                Some(at) => at,
                None if hold > 0 => dates::now_unix() + hold,
                None => 0,
            },
        };
        // An edited unsent message: its original goes in the same step.
        let queued = self
            .store
            .enqueue_outgoing(&message, replaces_outgoing)
            .map_err(|error| error.to_string())?
            .ok_or_else(|| Key::ComposeOriginalSending.tr(language).to_string())?;
        // Whoever mail goes to joins the catalog, by address (their name comes when
        // they write back), as someone written to, whom Junk no longer mutes.
        if let Err(error) = self.store.record_written_to(&recipients) {
            eprintln!("BGMail: could not record contacts: {error}");
        }
        self.refresh_unsent();
        if let Some(id) = draft_id {
            self.forget_draft(id, cx);
        }
        self.wake_account(account_id);
        self.offer_undo_send(queued, send_at, cx);
        Ok(())
    }

    /// Says that a message is going out, or when it will, and how to stop it.
    fn offer_undo_send(&mut self, outbox_id: i64, send_at: Option<i64>, cx: &mut Context<Self>) {
        let language = cx.language();
        let (text, time) = match send_at {
            Some(at) => {
                let when = dates::full_date(at, "", language);
                let text = Key::NoticeScheduled.tr(language).replace("{}", &when);
                (text, undo::MOVE_NOTICE)
            }
            None if self.undo_send_secs == 0 => {
                self.set_status_note(Key::StatusSyncing.tr(language), cx);
                return;
            }
            None => (
                Key::NoticeSending.tr(language).to_string(),
                Duration::from_secs(self.undo_send_secs.into()),
            ),
        };
        self.undo.push(UndoStep::Queued(outbox_id));
        self.show_notice(text, true, time, cx);
        // Ctrl+Z later on is about a move, not about a message long gone.
        cx.spawn(async move |this, cx| {
            cx.background_executor().timer(time).await;
            this.update(cx, |this, cx| {
                this.undo.forget_queued(outbox_id);
                this.sync_app_menus(cx);
            })
            .ok();
        })
        .detach();
    }

    /// Opens the compose window (optionally prefilled), or focuses it if it
    /// is already open.
    /// Starts a message from a `mailto:` link, from the first account that can
    /// send. A message being written is never replaced by one from outside.
    pub(crate) fn open_mailto(&mut self, uri: &str, window: &mut Window, cx: &mut Context<Self>) {
        let Some(draft) = mail_core::draft_from_mailto(uri) else {
            return;
        };
        let init = ComposeInit {
            draft,
            signature: Some(SignatureSlot::NewMail),
            ..Default::default()
        };
        self.open_compose_with(Some(init), window, cx);
    }

    pub(crate) fn open_compose_with(
        &mut self,
        init: Option<ComposeInit>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let contacts = self.store.contacts();
        let signatures = self.signatures();
        // A window nothing was written in takes the new message; the others stay, as in
        // Gmail and Thunderbird, where several are written at a time.
        self.compose_windows
            .retain(|handle| handle.is_active(cx).is_some());
        for handle in self.compose_windows.clone().into_iter().rev() {
            let reused = handle.update(cx, |view, window, cx| {
                if view.has_edits()
                    || view.draft_id().is_some()
                    || view.replaces_outgoing().is_some()
                {
                    return false;
                }
                view.set_contacts(contacts.clone(), cx);
                view.set_accounts(self.compose_accounts());
                view.set_signatures(signatures.clone(), cx);
                window.activate_window();
                if init.is_some() {
                    view.apply_init(init.clone(), window, cx);
                }
                true
            });
            if reused.unwrap_or(false) {
                return;
            }
        }

        let accounts = self.compose_accounts();
        let root = cx.entity().downgrade();
        let compose_white = self.compose_white_background;
        let title = compose::window_title(cx.language());
        let toolbar = compose::toolbar_width(cx.language(), |text, size| {
            compose::text_width(window, text, size)
        });
        let bounds = compose::open_bounds(
            self.compose_origin,
            self.compose_size,
            self.ui_scale,
            toolbar,
            window.display(cx),
            cx,
        );
        let options = WindowOptions {
            window_bounds: Some(WindowBounds::Windowed(bounds)),
            window_min_size: Some(size(
                px(compose::COMPOSE_MIN_WIDTH),
                px(compose::COMPOSE_MIN_HEIGHT),
            )),
            titlebar: Some(TitlebarOptions {
                title: Some(title.into()),
                appears_transparent: false,
                traffic_light_position: None,
            }),
            app_id: Some(COMPOSE_WINDOW_APP_ID.into()),
            ..Default::default()
        };

        let ui_scale = self.ui_scale;
        if let Ok(handle) = cx.open_window(options, |window, cx| {
            window.set_content_scale(ui_scale, cx);
            let root_for_close = root.clone();
            let view = cx.new(|cx| {
                ComposeView::new(
                    accounts,
                    contacts,
                    signatures,
                    root,
                    compose_white,
                    init,
                    window,
                    cx,
                )
            });
            let compose = view.downgrade();
            window.on_window_should_close(cx, move |window, cx| {
                if let Some(compose) = compose.upgrade().filter(|c| c.read(cx).has_edits()) {
                    compose.update(cx, |view, cx| view.request_close(window, cx));
                    return false;
                }
                if let Some(root) = root_for_close.upgrade() {
                    root.update(cx, |root, cx| {
                        root.on_compose_window_closed(window.window_handle(), cx);
                    });
                }
                true
            });
            view
        }) {
            let _ = handle.update(cx, |_, window, _| window.activate_window());
            self.compose_windows.push(handle);
            cx.notify();
        }
    }

    /// Selects a sidebar mailbox and redraws. See [`Self::apply_mailbox_selection`]
    /// for the dismissal behavior in the narrow layout.
    fn select_mailbox(&mut self, selection: Selection, cx: &mut Context<Self>) {
        if self.search_is_active(cx) {
            if let Some(input) = &self.search_input {
                input.update(cx, |field, cx| field.clear(cx));
            }
            self.last_search_query.clear();
            self.pre_search_mailbox = None;
        } else {
            self.remember_selection();
        }
        self.clear_message_selection();
        self.apply_mailbox_selection(selection);
        self.sync_opened_mailbox();
        // As many rows as when the user left it, and what it had selected wherever it
        // is, which then comes back.
        let saved = self.remembered_selections.get(&self.selected_mailbox);
        self.list_limit = saved.map_or(LIST_WINDOW, |saved| saved.limit.max(LIST_WINDOW));
        match self.list_request_restoring(true) {
            // A large mailbox is read off the UI thread: the sidebar moves at once, and
            // its rows replace the previous ones when they come.
            Some(request) if self.store.lists_read_in_background() => {
                self.read_list_in_background(request, true, cx)
            }
            Some(request) => {
                let rows = self.store.list_rows(&request).unwrap_or_default();
                self.show_current_rows(rows);
                self.mailbox_shown(cx);
            }
            None => {
                self.reload_list_rows();
                self.mailbox_shown(cx);
            }
        }
        cx.notify();
    }

    /// Has the folders of the mailbox just opened synced now (see [`folders_to_sync`]).
    fn sync_opened_mailbox(&self) {
        let Some(mail) = &self.mail else {
            return;
        };
        for (account_id, folder_id) in
            folders_to_sync(&self.selected_mailbox, &self.store.state().folders)
        {
            mail.engine()
                .send(account_id, Command::SyncFolder(folder_id));
        }
    }

    /// Once the rows of the mailbox the user moved to are in: selects again what it had,
    /// and refreshes what depends on the selection.
    fn mailbox_shown(&mut self, cx: &mut Context<Self>) {
        self.restore_selection();
        self.start_read_wait(cx);
        self.sync_app_menus(cx);
    }

    /// Whether the sidebar marks `selection` as what the list shows. Nothing is during a
    /// search: its results come from every folder.
    fn sidebar_shows_selected(&self, selection: &Selection) -> bool {
        !self.searching() && self.selected_mailbox == *selection
    }

    /// Notes what the current mailbox has selected, before leaving it.
    fn remember_selection(&mut self) {
        // The mailbox's rows are still on their way (a large store): what shows is the
        // previous mailbox's, so it keeps what it had rather than forgetting it.
        if self.mailbox_rows_coming() {
            return;
        }
        let ids = self.selected_ids();
        let mailbox = self.selected_mailbox.clone();
        if ids.is_empty() {
            self.remembered_selections.remove(&mailbox);
        } else {
            self.remembered_selections.insert(
                mailbox,
                RememberedSelection {
                    ids,
                    anchor: self.selection_anchor,
                    focus: self.selection_focus,
                    limit: self.list_limit,
                },
            );
        }
    }

    /// Selects again what the current mailbox had when the user left it, as far as
    /// those rows are still listed. Returning isn't opening: a message the user marked
    /// unread stays so, as it would have had they never left.
    fn restore_selection(&mut self) {
        let Some(saved) = self.remembered_selections.get(&self.selected_mailbox) else {
            return;
        };
        let listed: HashSet<i64> = self.list_messages.iter().map(|m| m.id).collect();
        let row_of = |id: i64| self.conversations.row_of(id);
        let mut ids: Vec<i64> = saved
            .ids
            .iter()
            .map(|id| row_of(*id))
            .filter(|id| listed.contains(id))
            .collect();
        ids.dedup();
        let (anchor, focus) = (saved.anchor.map(row_of), saved.focus.map(row_of));
        let Some(&first) = ids.first() else {
            return;
        };
        let still_selected = |id: Option<i64>| id.filter(|id| ids.contains(id)).or(Some(first));
        let (anchor, focus) = (still_selected(anchor), still_selected(focus));
        self.selection_anchor = anchor;
        self.selection_focus = focus;
        if self.apply_selection(ids) {
            self.reload_selected_detail();
            self.request_selected_body();
        }
        self.reveal_selected_message();
    }

    /// Core of [`Self::select_mailbox`], without the redraw (so it is unit-testable
    /// without a window context). Sets the selection and, in the narrow layout —
    /// where the sidebar floats over the content as an overlay — dismisses it
    /// (like a mobile navigation drawer). When docked, the sidebar stays put.
    fn apply_mailbox_selection(&mut self, selection: Selection) {
        self.selected_mailbox = selection;
        if self.narrow {
            self.show_sidebar = false;
        }
    }

    /// Marks the given scrollbar as just-scrolled and schedules a re-render once
    /// the auto-hide window elapses, so the bar fades out after scrolling stops.
    fn note_scroll(
        states: impl IntoIterator<Item = Option<Entity<ScrollbarState>>>,
        cx: &mut Context<Self>,
    ) {
        for state in states.into_iter().flatten() {
            state.update(cx, |state, _| state.note_scroll());
        }
        cx.notify();

        // Re-render slightly after the auto-hide window so visibility is
        // re-evaluated (and the bar hidden) when scrolling has stopped.
        let timer = cx
            .background_executor()
            .timer(ui::AUTO_HIDE + Duration::from_millis(100));
        cx.spawn(async move |this, cx| {
            timer.await;
            let _ = this.update(cx, |_, cx| cx.notify());
        })
        .detach();
    }

    /// Show or hide the accounts sidebar (toolbar toggle, like Mail).
    pub(crate) fn toggle_sidebar(&mut self) {
        self.show_sidebar = !self.show_sidebar;
    }

    /// Whether the given account's mailbox list is collapsed (target state).
    fn is_account_collapsed(&self, account_idx: usize) -> bool {
        self.collapsed_accounts.contains(&account_idx)
    }

    /// Toggles an account between collapsed and expanded, starting the fold
    /// animation and returning its descriptor so the caller can schedule the
    /// finalize timer that clears it once the transition completes.
    fn toggle_account(&mut self, account_idx: usize) -> FoldAnim {
        let collapsing = !self.collapsed_accounts.contains(&account_idx);
        if collapsing {
            self.collapsed_accounts.insert(account_idx);
        } else {
            self.collapsed_accounts.remove(&account_idx);
        }
        self.fold_seq += 1;
        let anim = FoldAnim {
            collapsing,
            token: self.fold_seq,
        };
        self.fold_anim.insert(account_idx, anim);
        anim
    }

    /// Clears a finished fold animation, but only if it is still the current one
    /// (a newer toggle bumps the token, so a stale timer is ignored). Returns
    /// whether the state changed and a re-render is therefore warranted.
    fn clear_fold(&mut self, account_idx: usize, token: u64) -> bool {
        if self
            .fold_anim
            .get(&account_idx)
            .is_some_and(|anim| anim.token == token)
        {
            self.fold_anim.remove(&account_idx);
            true
        } else {
            false
        }
    }

    /// Whether the account's mailbox list should be rendered: while expanded, or
    /// while a collapse animation is still playing it out.
    fn account_list_visible(&self, account_idx: usize) -> bool {
        !self.is_account_collapsed(account_idx)
            || self
                .fold_anim
                .get(&account_idx)
                .is_some_and(|anim| anim.collapsing)
    }

    /// Whether the sidebar occupies a column in the layout (vs. hidden or
    /// floating). When it isn't docked, the message-list controls move from the
    /// top toolbar into a header at the top of the list.
    fn sidebar_docked(&self) -> bool {
        self.show_sidebar && !self.narrow
    }

    /// Horizontal space the reader's toolbar segment (compose + actions + search)
    /// gets, i.e. the window width minus the sidebar and list segments.
    fn reader_segment_width(&self) -> Pixels {
        let sidebar_segment = if self.sidebar_docked() {
            self.sidebar_width
        } else {
            px(240.0)
        };
        let list_segment = if self.sidebar_docked() {
            self.list_width
        } else {
            px(0.0)
        };
        self.window_width
            - sidebar_segment
            - list_segment
            - crate::window_frame::left_controls_reserved_width()
            - crate::window_frame::right_controls_reserved_width()
    }

    /// Whether the toolbar search field should collapse into an icon button,
    /// i.e. when the container holding the reader's toolbar buttons is narrower
    /// than `SEARCH_COLLAPSE_WIDTH`.
    fn search_is_compact(&self) -> bool {
        self.reader_segment_width() < px(SEARCH_COLLAPSE_WIDTH)
    }

    /// How many of the centered action groups (reply, trash, flag/move) fit in
    /// the reader segment without pushing into the always-visible search button.
    /// Groups are dropped from the right as space shrinks.
    fn visible_action_groups(&self) -> usize {
        let search_width = if self.search_is_compact() {
            SEARCH_ICON_WIDTH
        } else {
            SEARCH_FIELD_WIDTH
        };
        let budget = f32::from(self.reader_segment_width()) - TOOLBAR_FIXED_OVERHEAD - search_width;
        if budget >= ACTIONS_3_WIDTH {
            3
        } else if budget >= ACTIONS_2_WIDTH {
            2
        } else if budget >= ACTIONS_1_WIDTH {
            1
        } else {
            0
        }
    }

    /// The folders `slug` stands for, in any account and in any language of the app: mail
    /// clients show them in the user's, but "inbox" stays easy to remember.
    fn folders_of_slug(&self, slug: &str) -> Vec<String> {
        let slugs = search_scope::typed_slugs(slug);
        let matches = |name: &str| slugs.contains(&search_scope::folder_slug(name));
        let mut paths = Vec::new();
        for language in Language::ALL {
            for global in GlobalMailbox::ALL {
                if matches(global.display_name(language)) {
                    paths.push(db_seed::global_folder_path(global).to_string());
                }
            }
            for folder in self.store.state().folders.values().flatten() {
                let name =
                    db_seed::folder_display_name(&folder.path, &folder.display_name, language);
                if matches(&name) {
                    paths.push(folder.path.clone());
                }
            }
        }
        paths.sort_unstable();
        paths.dedup();
        paths
    }

    /// The folders the search is limited to, and what to look for in them: `inbox: text`.
    /// A word that names no folder is part of the text, as in `re: hello`.
    fn search_scope(&self) -> Option<(Vec<String>, String)> {
        let (slug, text) = search_scope::split_scope(&self.last_search_query)?;
        let paths = self.folders_of_slug(slug);
        (!paths.is_empty()).then(|| (paths, text.to_string()))
    }

    /// What the search finds. A scope without text yet lists the whole folder.
    fn search_results(&mut self) -> Vec<MessageListItem> {
        let scope = self.search_scope();
        self.active_scope_folders = scope
            .as_ref()
            .map(|(paths, _)| paths.clone())
            .unwrap_or_default();
        let query = match scope {
            Some((folders, text)) => MailListQuery::SearchInFolders { text, folders },
            None => MailListQuery::Search(self.last_search_query.clone()),
        };
        let mut results = self.store.list_messages(&query).unwrap_or_default();
        let servers = &self.server_search;
        if servers.query == self.last_search_query && !servers.found.is_empty() {
            let here: HashSet<i64> = results.iter().map(|message| message.id).collect();
            let found = self
                .store
                .messages_by_id(&servers.found)
                .unwrap_or_default();
            let folders = &self.active_scope_folders;
            results.extend(found.into_iter().filter(|message| {
                let in_scope =
                    |path: &String| storage::message_has_folder(&message.folders_csv, path);
                !here.contains(&message.id) && (folders.is_empty() || folders.iter().any(in_scope))
            }));
            results.sort_by_key(|message| std::cmp::Reverse(message.date_ts));
        }
        results
    }

    /// What the list is called: the search, or else the mailbox it shows.
    fn list_title(&self, language: Language) -> SharedString {
        if self.searching() {
            return Key::SearchActiveTitle.tr(language).into();
        }
        match &self.selected_mailbox {
            Selection::Global(global) => global.display_name(language).into(),
            Selection::Mailbox {
                account_id,
                folder_path,
            } => self
                .store
                .state()
                .folders
                .get(account_id)
                .and_then(|folders| folders.iter().find(|f| f.path == *folder_path))
                .map(|folder| {
                    db_seed::folder_display_name(&folder.path, &folder.display_name, language)
                })
                .unwrap_or_else(|| folder_path.clone().into()),
        }
    }

    /// The message-list controls (mailbox title + count on the left, filter/more
    /// on the right). Rendered in the top toolbar while the sidebar is docked,
    /// and inside the list's own header otherwise.
    fn render_list_controls(&self, show_count: bool, cx: &mut Context<Self>) -> impl IntoElement {
        let language = cx.language();
        let list_title = self.list_title(language);
        let list_count = locale::message_count(language, self.list_messages.len());

        h_flex()
            .w_full()
            .items_center()
            .justify_between()
            .child(
                v_flex()
                    .child(Label::new(list_title).weight(FontWeight::SEMIBOLD))
                    .when(show_count, |this| {
                        this.child(
                            Label::new(list_count)
                                .size(LabelSize::XSmall)
                                .color(Color::Muted),
                        )
                    }),
            )
            .child(
                h_flex()
                    .gap_1()
                    .child(Self::icon_button_with_tooltip(
                        "get-mail",
                        Key::CommandSyncNow.tr(language),
                        Some((shortcuts::GET_MAIL_MAC, shortcuts::GET_MAIL_OTHER)),
                        IconButton::new("get-mail", IconName::Refresh).on_click(cx.listener(
                            |this, _, _, cx| {
                                this.sync_now(cx);
                            },
                        )),
                    ))
                    .child(Self::icon_button_with_tooltip(
                        "filter",
                        Key::ToolbarFilter.tr(language),
                        None,
                        IconButton::new("filter", IconName::Filter)
                            .opens_menu()
                            .selected(self.list_filter != ListFilter::All)
                            .on_click(cx.listener(|this, event: &gpui::ClickEvent, _, cx| {
                                this.filter_menu = Some(event.position());
                                cx.notify();
                            })),
                    ))
                    .child(Self::icon_button_with_tooltip(
                        "more",
                        Key::ToolbarMore.tr(language),
                        Some((
                            shortcuts::COMMAND_PALETTE_MAC,
                            shortcuts::COMMAND_PALETTE_OTHER,
                        )),
                        IconButton::new("more", IconName::More).on_click(cx.listener(
                            |this, _, window, cx| {
                                this.toggle_command_palette(window, cx);
                            },
                        )),
                    )),
            )
    }

    /// Reconciles layout state with the current window width: tracks the narrow
    /// breakpoint (auto-collapsing the sidebar when crossing into it and
    /// restoring it when leaving) and clamps the column widths so every column
    /// keeps its minimum and the reader never shrinks past `READER_MIN_WIDTH`.
    fn sync_layout(&mut self, total: Pixels) {
        let width_changed = total != self.window_width;
        self.window_width = total;
        let now_narrow = total < px(NARROW_BREAKPOINT);

        if now_narrow {
            // Below the breakpoint the sidebar is collapsed. It can still be
            // reopened as a floating overlay via the toolbar toggle, but entering
            // the narrow range — or any resize while inside it — re-collapses it.
            if !self.narrow || width_changed {
                self.show_sidebar = false;
            }
        } else if self.narrow {
            // Restore the docked sidebar once the window grows back.
            self.show_sidebar = true;
        }
        self.narrow = now_narrow;

        // The sidebar yields only what the list's minimum can't: a window or zoom that
        // has room again gets the widths the user chose back.
        let sidebar = if self.show_sidebar && !self.narrow {
            let sidebar_max =
                (total - px(LIST_MIN_WIDTH) - px(READER_MIN_WIDTH)).max(px(SIDEBAR_MIN_WIDTH));
            self.sidebar_width = self
                .preferred_sidebar_width
                .clamp(px(SIDEBAR_MIN_WIDTH), sidebar_max);
            self.sidebar_width
        } else {
            px(0.0)
        };

        // Keep the list within [min, available-for-reader].
        let list_max = (total - sidebar - px(READER_MIN_WIDTH)).max(px(LIST_MIN_WIDTH));
        self.list_width = self
            .preferred_list_width
            .clamp(px(LIST_MIN_WIDTH), list_max);
    }

    /// Applies a divider drag: `x` is the cursor position relative to the row's
    /// left edge and `total` is the row width. Widths are clamped so the reader
    /// keeps at least `READER_MIN_WIDTH`.
    fn resize(&mut self, handle: ResizeHandle, x: Pixels, total: Pixels) {
        match handle {
            ResizeHandle::Sidebar => {
                let max =
                    (total - self.list_width - px(READER_MIN_WIDTH)).max(px(SIDEBAR_MIN_WIDTH));
                self.sidebar_width = x.clamp(px(SIDEBAR_MIN_WIDTH), max);
                self.preferred_sidebar_width = self.sidebar_width;
            }
            ResizeHandle::List => {
                let left = if self.show_sidebar && !self.narrow {
                    self.sidebar_width
                } else {
                    px(0.0)
                };
                let max = (total - left - px(READER_MIN_WIDTH)).max(px(LIST_MIN_WIDTH));
                self.list_width = (x - left).clamp(px(LIST_MIN_WIDTH), max);
                self.preferred_list_width = self.list_width;
            }
        }
    }

    // ----- Top toolbar (unified title bar) --------------------------------

    /// Makes `bar` act as the window's title bar.
    fn window_drag_bar(bar: gpui::Div, cx: &mut Context<Self>) -> gpui::Div {
        bar
            // We arm the drag on
            // mouse-down and only begin moving on the first mouse-move, so clicks
            // on the toolbar's own buttons keep working. A double-click performs
            // the platform's default title-bar action (zoom/minimize on macOS).
            .window_control_area(WindowControlArea::Drag)
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(|this, event: &MouseDownEvent, window, _| {
                    // The native click count already honors the platform's
                    // double-click time/distance, so a slow click-pause-click is
                    // two single clicks, not a double-click.
                    if event.click_count == 2 {
                        this.should_move = false;
                        window.titlebar_double_click();
                    } else {
                        this.should_move = true;
                        this.drag_start = event.position;
                        this.drag_anchor = window.bounds().origin;
                    }
                }),
            )
            .on_mouse_up(
                MouseButton::Left,
                cx.listener(|this, _, _, _| this.should_move = false),
            )
            .on_mouse_down_out(cx.listener(|this, _, _, _| this.should_move = false))
            .on_mouse_move(cx.listener(|this, event: &MouseMoveEvent, window, _| {
                if !this.should_move {
                    return;
                }
                // Begin the drag (and un-maximize) once either the cursor has
                // clearly moved or the window itself has moved from where it was at
                // mouse-down. The latter catches slow native title-bar drags, where
                // the window keeps up with the cursor so the cursor delta stays
                // near zero. A plain click moves neither, so it never triggers.
                let dx = f32::from(event.position.x - this.drag_start.x).abs();
                let dy = f32::from(event.position.y - this.drag_start.y).abs();
                let window_moved = window.bounds().origin != this.drag_anchor;
                if window_moved || dx > DRAG_THRESHOLD || dy > DRAG_THRESHOLD {
                    this.should_move = false;
                    crate::window_drag::start_window_drag(window, this.maximized, this.window_size);
                }
            }))
    }

    fn render_toolbar(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let colors = cx.theme().colors();
        let bg = colors.title_bar_background;
        let border = colors.border;
        let search_bg = colors.element_background;
        let language = cx.language();
        // Keep the toolbar segments aligned with the resizable columns below. When
        // the sidebar is docked its segment matches the sidebar width; otherwise it
        // only reserves room for the traffic lights + toggle controls.
        let sidebar_docked = self.sidebar_docked();
        let sidebar_segment_width = if sidebar_docked {
            self.sidebar_width
        } else {
            px(240.0)
        };

        // The list controls live in the toolbar only while the sidebar is docked;
        // otherwise they move into the list's own header (see `render_message_list`).
        let list_segment = sidebar_docked.then(|| {
            h_flex()
                .w(self.list_width)
                .flex_shrink_0()
                .items_center()
                .px_3()
                .child(self.render_list_controls(true, cx))
        });

        // When the reader's toolbar segment gets too tight the full search field
        // would be clipped, so we collapse it into a single icon button unless
        // the user explicitly expanded it.
        let compact_search = !self.show_search_expanded();

        let bar = h_flex()
            .h(px(52.0))
            .w_full()
            .flex_shrink_0()
            .pr(crate::window_frame::toolbar_right_padding(cx))
            .bg(bg)
            .border_b_1()
            .border_color(border);
        Self::window_drag_bar(bar, cx)
            // Segment 1: over the sidebar — titlebar spacing + sidebar toggle
            // and app settings (theme switching lives in Settings ▸ Appearance).
            .child(
                h_flex()
                    .w(sidebar_segment_width)
                    .flex_shrink_0()
                    .items_center()
                    .gap_1()
                    .pl(crate::window_frame::toolbar_left_padding(cx))
                    .children(crate::window_frame::render_left_window_controls(window))
                    .child(Self::icon_button_with_tooltip(
                        "toggle-sidebar",
                        Key::ToolbarToggleSidebar.tr(language),
                        Some((
                            shortcuts::TOGGLE_SIDEBAR_MAC,
                            shortcuts::TOGGLE_SIDEBAR_OTHER,
                        )),
                        IconButton::new("toggle-sidebar", IconName::Sidebar)
                            .selected(self.show_sidebar)
                            .on_click(cx.listener(|this, _, _, cx| {
                                this.toggle_sidebar();
                                cx.notify();
                            })),
                    ))
                    .child(Self::icon_button_with_tooltip(
                        "settings",
                        Key::SettingsTitle.tr(language),
                        Some((shortcuts::SETTINGS_MAC, shortcuts::SETTINGS_OTHER)),
                        IconButton::new("settings", IconName::Settings).on_click(cx.listener(
                            |this, _, window, cx| {
                                this.open_settings(window, cx);
                            },
                        )),
                    )),
            )
            // Segment 2: over the message list — title + count on the left,
            // filter/more on the right. Only present while the sidebar is docked.
            .children(list_segment)
            // Segment 3: over the reader — compose, action groups, search, app controls.
            .child(
                h_flex()
                    .flex_1()
                    // Let this segment yield width to the window controls beside it
                    // (which are `flex_shrink_0`). Without it the segment refuses to
                    // shrink below its content and pushes the caption buttons — the
                    // close button included — off the right edge of the window.
                    .min_w_0()
                    .items_center()
                    .gap_3()
                    .px_3()
                    // Left-aligned: compose.
                    .child(Self::icon_button_with_tooltip(
                        "compose",
                        Key::ComposeWindowTitle.tr(language),
                        Some((shortcuts::COMPOSE_MAC, shortcuts::COMPOSE_OTHER)),
                        IconButton::new("compose", IconName::Compose)
                            .size(IconSize::Medium)
                            .on_click(cx.listener(|this, _, window, cx| {
                                this.open_compose(window, cx);
                            })),
                    ))
                    .child(div().flex_1())
                    // Centered action groups, divided like macOS Mail. Whole groups
                    // are dropped (right to left) as space shrinks so they never
                    // overlap the search button on the right.
                    .map(|el| {
                        let groups = self.visible_action_groups();
                        let ctx = self.command_context();
                        let enabled = |id: CommandId| commands::command_enabled(&id, &ctx);
                        let read_label = if ctx.message_unread() {
                            Key::CommandMarkRead.tr(language)
                        } else {
                            Key::CommandMarkUnread.tr(language)
                        };
                        el.child(
                            h_flex()
                                .gap_2()
                                .when(groups >= 1, |cluster| {
                                    cluster.child(
                                        h_flex()
                                            .gap_1()
                                            .child(Self::icon_button_with_tooltip(
                                                "reply",
                                                Key::ToolbarReply.tr(language),
                                                Some((
                                                    shortcuts::REPLY_MAC,
                                                    shortcuts::REPLY_OTHER,
                                                )),
                                                IconButton::new("reply", IconName::Reply)
                                                    .disabled(!enabled(CommandId::MessageReply))
                                                    .on_click(cx.listener(
                                                        |this, _, window, cx| {
                                                            this.reply_to_selected(
                                                                ReplyKind::Reply,
                                                                window,
                                                                cx,
                                                            );
                                                        },
                                                    )),
                                            ))
                                            .child(Self::icon_button_with_tooltip(
                                                "reply-all",
                                                Key::ToolbarReplyAll.tr(language),
                                                Some((
                                                    shortcuts::REPLY_ALL_MAC,
                                                    shortcuts::REPLY_ALL_OTHER,
                                                )),
                                                IconButton::new("reply-all", IconName::ReplyAll)
                                                    .disabled(!enabled(CommandId::MessageReplyAll))
                                                    .on_click(cx.listener(
                                                        |this, _, window, cx| {
                                                            this.reply_to_selected(
                                                                ReplyKind::ReplyAll,
                                                                window,
                                                                cx,
                                                            );
                                                        },
                                                    )),
                                            ))
                                            .child(Self::icon_button_with_tooltip(
                                                "forward",
                                                Key::ToolbarForward.tr(language),
                                                Some((
                                                    shortcuts::FORWARD_MAC,
                                                    shortcuts::FORWARD_OTHER,
                                                )),
                                                IconButton::new("forward", IconName::Forward)
                                                    .disabled(!enabled(CommandId::MessageForward))
                                                    .on_click(cx.listener(
                                                        |this, _, window, cx| {
                                                            this.reply_to_selected(
                                                                ReplyKind::Forward,
                                                                window,
                                                                cx,
                                                            );
                                                        },
                                                    )),
                                            )),
                                    )
                                })
                                .when(groups >= 2, |cluster| {
                                    cluster.child(Self::render_toolbar_separator(border)).child(
                                        h_flex()
                                            .gap_1()
                                            .child(Self::icon_button_with_tooltip(
                                                "trash",
                                                if enabled(CommandId::MessageDelete) {
                                                    Key::CommandDelete.tr(language)
                                                } else {
                                                    Key::CommandDeletePermanent.tr(language)
                                                },
                                                Some((
                                                    shortcuts::DELETE_MESSAGE_MAC,
                                                    shortcuts::DELETE_MESSAGE_OTHER,
                                                )),
                                                IconButton::new("trash", IconName::Trash)
                                                    .color(Color::Danger)
                                                    .disabled(
                                                        !enabled(CommandId::MessageDelete)
                                                            && !enabled(
                                                                CommandId::MessageDeletePermanent,
                                                            ),
                                                    )
                                                    .on_click(cx.listener(
                                                        |this,
                                                         event: &gpui::ClickEvent,
                                                         window,
                                                         cx| {
                                                            let shift = event.modifiers().shift;
                                                            this.request_delete(shift, window, cx);
                                                        },
                                                    )),
                                            ))
                                            .child(Self::icon_button_with_tooltip(
                                                "archive",
                                                Key::CommandArchive.tr(language),
                                                Some((
                                                    shortcuts::ARCHIVE_MAC,
                                                    shortcuts::ARCHIVE_OTHER,
                                                )),
                                                IconButton::new("archive", IconName::Archive)
                                                    .disabled(!enabled(CommandId::MessageArchive))
                                                    .on_click(cx.listener(|this, _, _, cx| {
                                                        this.archive_message(cx);
                                                    })),
                                            ))
                                            .child(Self::icon_button_with_tooltip(
                                                "junk",
                                                Key::CommandMarkJunk.tr(language),
                                                Some((
                                                    shortcuts::MARK_JUNK_MAC,
                                                    shortcuts::MARK_JUNK_OTHER,
                                                )),
                                                IconButton::new("junk", IconName::Junk)
                                                    .disabled(!enabled(CommandId::MessageMarkJunk))
                                                    .on_click(cx.listener(|this, _, _, cx| {
                                                        this.mark_message_junk(cx);
                                                    })),
                                            )),
                                    )
                                })
                                .when(groups >= 3, |cluster| {
                                    cluster.child(Self::render_toolbar_separator(border)).child(
                                        h_flex()
                                            .gap_1()
                                            .child(Self::icon_button_with_tooltip(
                                                "flag",
                                                Key::ToolbarFlag.tr(language),
                                                Some((
                                                    shortcuts::TOGGLE_FLAG_MAC,
                                                    shortcuts::TOGGLE_FLAG_OTHER,
                                                )),
                                                IconButton::new(
                                                    "flag",
                                                    star_icon(ctx.message_starred()),
                                                )
                                                .color(star_color(ctx.message_starred()))
                                                .disabled(!enabled(CommandId::MessageToggleFlag))
                                                .on_click(cx.listener(|this, _, _, cx| {
                                                    this.toggle_message_flag(cx);
                                                })),
                                            ))
                                            .child(Self::icon_button_with_tooltip(
                                                "toggle-read",
                                                read_label,
                                                Some((
                                                    shortcuts::TOGGLE_READ_MAC,
                                                    shortcuts::TOGGLE_READ_OTHER,
                                                )),
                                                IconButton::new("toggle-read", IconName::Mail)
                                                    .dot(!ctx.message_unread())
                                                    .disabled(!enabled(
                                                        CommandId::MessageToggleRead,
                                                    ))
                                                    .on_click(cx.listener(|this, _, _, cx| {
                                                        this.toggle_message_read(cx);
                                                    })),
                                            ))
                                            .child(Self::icon_button_with_tooltip(
                                                "move",
                                                Key::ToolbarMove.tr(language),
                                                None,
                                                IconButton::new("move", IconName::Folder)
                                                    .opens_menu()
                                                    .disabled(!enabled(CommandId::MoveToFolder(
                                                        SharedString::default(),
                                                    )))
                                                    .on_click(cx.listener(
                                                        |this, event: &gpui::ClickEvent, _, cx| {
                                                            this.move_menu = Some(event.position());
                                                            cx.notify();
                                                        },
                                                    )),
                                            )),
                                    )
                                }),
                        )
                    })
                    .child(div().flex_1())
                    .child(self.render_search_control(compact_search, search_bg, language, cx)),
            )
            .children(crate::window_frame::render_right_window_controls(window))
    }

    /// Search control: compact magnifying-glass icon, or expanded field with clear.
    fn render_search_control(
        &self,
        compact_search: bool,
        search_bg: Hsla,
        language: Language,
        cx: &mut Context<Self>,
    ) -> gpui::AnyElement {
        if compact_search {
            return div()
                .id("search")
                .child(Self::icon_button_with_tooltip(
                    "search-open",
                    Key::SearchPlaceholder.tr(language),
                    None,
                    IconButton::new("search", IconName::Search).on_click(cx.listener(
                        |this, _, window, cx| {
                            this.focus_search_input(window, cx);
                        },
                    )),
                ))
                .into_any_element();
        }

        let field = h_flex()
            .id("search")
            .debug_selector(|| "search-field".to_string())
            .absolute()
            .top_0()
            .right_0()
            .h(px(28.0))
            .px_2()
            .gap_1p5()
            .items_center()
            .rounded_md()
            .bg(search_bg)
            // On the light toolbar the field's fill barely differs from it.
            .when(cx.theme().appearance().is_light(), |el| {
                el.border_1().border_color(cx.theme().colors().border_input)
            })
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(|this, _, window, cx| {
                    cx.stop_propagation();
                    this.focus_search_input(window, cx);
                }),
            )
            .child(
                Icon::new(IconName::Search)
                    .size(IconSize::Small)
                    .color(Color::Muted),
            )
            .child(
                self.search_input
                    .clone()
                    .expect("search input is created before render"),
            )
            .when(self.show_search_clear_in_field(cx), |el| {
                el.child(Self::render_search_clear_button(language, cx))
            });
        let field = match self.search_growth {
            Some(growth) => field
                .with_animation(
                    ("search-grow", growth.token),
                    Animation::new(SEARCH_GROW_DURATION).with_easing(ease_in_out),
                    move |field, delta| {
                        field.w(px(growth.from + (growth.to - growth.from) * delta))
                    },
                )
                .into_any_element(),
            None => field.w(px(SEARCH_FIELD_WIDTH)).into_any_element(),
        };
        // The toolbar only ever sees the field at rest: as it grows, to the left over the
        // free space, the buttons stay where they are.
        div()
            .debug_selector(|| "search-slot".to_string())
            .relative()
            .flex_shrink_0()
            .w(px(SEARCH_FIELD_WIDTH))
            .h(px(28.0))
            .child(field)
            .into_any_element()
    }

    /// Micro clear control at the end of the expanded search field.
    fn render_search_clear_button(language: Language, cx: &mut Context<Self>) -> impl IntoElement {
        let hover_bg = cx.theme().colors().element_hover;
        div()
            .id("search-clear")
            .tooltip(Tooltip::text(Key::SearchClear.tr(language)))
            .flex()
            .flex_shrink_0()
            .justify_center()
            .items_center()
            .size(px(20.0))
            .rounded_md()
            .hover(move |el| el.bg(hover_bg))
            .cursor_pointer()
            .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
            .on_click(cx.listener(|this, _, _, cx| this.clear_search(cx)))
            .child(
                Icon::new(IconName::Clear)
                    .size(IconSize::XXSmall)
                    .color(Color::Muted),
            )
    }

    /// Wraps an [`IconButton`] with a localized tooltip (GPUI attaches tooltips to
    /// elements via `div`, not to `IconButton` directly).
    fn icon_button_with_tooltip(
        id: &'static str,
        label: &'static str,
        shortcut: Option<(&'static str, &'static str)>,
        button: IconButton,
    ) -> impl IntoElement {
        if let Some((mac, other)) = shortcut {
            let formatted = shortcuts::format_binding(shortcuts::primary_binding(mac, other));
            div()
                .id(id)
                .tooltip(Tooltip::with_shortcut(label, formatted))
                .child(button)
        } else {
            div().id(id).tooltip(Tooltip::text(label)).child(button)
        }
    }

    /// A thin vertical divider used to separate toolbar button groups.
    fn render_toolbar_separator(color: Hsla) -> impl IntoElement {
        div().w(px(1.0)).h(px(20.0)).bg(color)
    }

    // ----- Sidebar (accounts and mailboxes) -------------------------------

    /// The column `kind` as a cached view, sized as the column itself is (its own
    /// root lays out inside these bounds).
    fn cached_pane(&mut self, kind: PaneKind, cx: &mut Context<Self>) -> gpui::AnyView {
        let root = cx.entity();
        let (slot, width) = match kind {
            PaneKind::Sidebar => (&mut self.sidebar_pane, self.sidebar_width),
            PaneKind::MessageList => (&mut self.list_pane, self.list_width),
        };
        let pane = slot
            .get_or_insert_with(|| cx.new(|cx| Pane::new(&root, kind, cx)))
            .clone();
        gpui::AnyView::from(pane).cached(
            gpui::StyleRefinement::default()
                .w(width)
                .h_full()
                .flex_shrink_0(),
        )
    }

    fn render_sidebar(&self, floating: bool, cx: &mut Context<Self>) -> impl IntoElement {
        let colors = cx.theme().colors();
        let bg = colors.panel_background;
        let border = colors.border;

        let mut content = v_flex()
            .id("sidebar")
            .size_full()
            .overflow_y_scroll()
            .track_scroll(&self.sidebar_scroll)
            .on_scroll_wheel(cx.listener(|this, _, _, cx| {
                Self::note_scroll([this.sidebar_scrollbar.clone()], cx);
            }))
            .pt_2();

        content = content.child(self.render_global_section(cx));

        for (account_idx, account) in self.store.state().accounts.iter().enumerate() {
            content = content.child(self.render_account(account_idx, account, cx));
        }

        let scrollbar = self
            .sidebar_scrollbar
            .clone()
            .map(|state| Scrollbar::vertical(state, self.sidebar_scroll.clone()));

        div()
            .relative()
            .w(self.sidebar_width)
            .flex_shrink_0()
            .h_full()
            .bg(bg)
            .border_r_1()
            .border_color(border)
            .when(floating, |el| el.shadow_lg())
            .child(content)
            .children(scrollbar)
            .child(self.render_resize_handle(ResizeHandle::Sidebar, cx))
    }

    /// A thin draggable strip overlaid on a column's right edge that resizes the
    /// column. The actual width update happens in the row-level `on_drag_move`
    /// handler (see `render`), which has the full row bounds to work with.
    fn render_resize_handle(
        &self,
        kind: ResizeHandle,
        _cx: &mut Context<Self>,
    ) -> impl IntoElement {
        let id = match kind {
            ResizeHandle::Sidebar => "resize-handle-sidebar",
            ResizeHandle::List => "resize-handle-list",
        };
        div()
            .id(id)
            .absolute()
            .top_0()
            .right(px(-RESIZE_HANDLE_WIDTH / 2.0))
            .w(px(RESIZE_HANDLE_WIDTH))
            .h_full()
            .cursor_col_resize()
            .occlude()
            .on_drag(ResizeDrag(kind), |_, _, _, cx| cx.new(|_| Empty))
    }

    /// Aggregated unread count for a global (unified) mailbox. In the mock this
    /// is derived from the sample data; it will come from the real mail layer
    /// later. Inbox sums every account's inbox; Flagged counts starred messages.
    fn global_unread(&self, global: GlobalMailbox) -> usize {
        self.store.state().counts.global_unread(global)
    }

    /// Re-reads the counts the sidebar and status bar show. Called where the mail
    /// changes (every list reload, marking read on open), so drawing a frame never
    /// queries the database.
    fn refresh_counts(&mut self) {
        self.store.refresh_counts();
    }

    /// The unified mailboxes pinned to the top of the sidebar, above the account
    /// groups. They are not nested under any account (no indentation), and a thin
    /// divider separates them from the groups below.
    fn render_global_section(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let language = cx.language();
        let divider = cx.theme().colors().border_variant;

        let mut section = v_flex().px_2().pb_2();
        for global in GlobalMailbox::ALL {
            let selected = self.sidebar_shows_selected(&Selection::Global(global));
            let count = self.global_unread(global);
            let badge = (count > 0).then(|| self.render_count_badge(count, selected, cx));

            let mut item = ListItem::new(("global", global as usize))
                .selected(selected)
                .inset(px(ITEM_PADDING))
                .start_slot(
                    Icon::new(global_mailbox_icon(global))
                        .size(IconSize::Small)
                        .color(if selected {
                            Color::Accent
                        } else {
                            Color::Muted
                        }),
                )
                .child(
                    Label::new(global.display_name(language))
                        .size(LabelSize::Small)
                        .single_line(),
                )
                .on_click(cx.listener(move |this, _, _, cx| {
                    this.select_mailbox(Selection::Global(global), cx);
                }));

            if let Some(badge) = badge {
                item = item.end_slot(badge);
            }

            let name: SharedString = global.display_name(language).into();
            let path = db_seed::global_folder_path(global).to_string();
            section = section.child(
                div()
                    .debug_selector(|| format!("sidebar-global-{}", global as usize))
                    .h(px(SIDEBAR_ROW_HEIGHT))
                    .flex_shrink_0()
                    .on_mouse_down(
                        MouseButton::Right,
                        cx.listener(move |this, event: &MouseDownEvent, _, cx| {
                            this.open_folder_menu(
                                event.position,
                                None,
                                path.clone(),
                                name.clone(),
                                cx,
                            );
                        }),
                    )
                    .child(item),
            );
        }

        section.child(div().h(px(1.0)).mx_2().mt_1().bg(divider))
    }

    fn render_account(
        &self,
        account_idx: usize,
        account: &storage::Account,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        let language = cx.language();
        let chevron_color = cx.theme().colors().text_muted;
        let section = v_flex().px_2().pb_3().child(
            h_flex()
                .id(("account-header", account_idx))
                .h(px(SIDEBAR_ROW_HEIGHT))
                .items_center()
                .px_2()
                .gap_2()
                .rounded_md()
                .cursor_pointer()
                .hover(|el| el.bg(cx.theme().colors().element_hover))
                .on_click(cx.listener(move |this, _, _, cx| {
                    let token = this.toggle_account(account_idx).token;
                    // Persist the new open/closed state (debounced).
                    this.request_save(cx);
                    // Clear the animation once it has played out so the list and
                    // chevron settle into their final (static) state.
                    let timer = cx
                        .background_executor()
                        .timer(Duration::from_millis(FOLD_ANIM_MS + 30));
                    cx.spawn(async move |this, cx| {
                        timer.await;
                        let _ = this.update(cx, |this, cx| {
                            if this.clear_fold(account_idx, token) {
                                cx.notify();
                            }
                        });
                    })
                    .detach();
                    cx.notify();
                }))
                .child(self.render_account_chevron(account_idx, chevron_color))
                .child(
                    Label::new(account.name.clone())
                        .size(LabelSize::XSmall)
                        .color(Color::Muted)
                        .weight(FontWeight::SEMIBOLD),
                )
                .when(self.account_needs_sign_in(account), |header| {
                    let account_id = account.id;
                    let tip = self.account_health(account).key().tr(language);
                    header.child(div().flex_1()).child(
                        div()
                            .id(("account-sign-in", account_idx))
                            .debug_selector(move || format!("account-sign-in-{account_id}"))
                            .tooltip(Tooltip::text(tip))
                            .on_click(cx.listener(move |this, _, window, cx| {
                                // The header behind it folds the account.
                                cx.stop_propagation();
                                this.open_reconnect(account_id, window, cx);
                            }))
                            .child(
                                Icon::new(IconName::Warning)
                                    .size(IconSize::XSmall)
                                    .color(Color::Error),
                            ),
                    )
                }),
        );

        if !self.account_list_visible(account_idx) {
            return section;
        }

        let mut list = v_flex();
        let folders = self
            .store
            .state()
            .folders
            .get(&account.id)
            .cloned()
            .unwrap_or_default();
        let names: HashSet<&str> = folders
            .iter()
            .map(|folder| folder.display_name.as_str())
            .filter(|name| !name.is_empty())
            .collect();
        for (mailbox_idx, folder) in folders.iter().enumerate() {
            let kind = db_seed::folder_kind_from_path(&folder.path);
            let (depth, label) = folder_tree_position(&folder.display_name, &names);
            let selected = self.sidebar_shows_selected(&Selection::Mailbox {
                account_id: account.id,
                folder_path: folder.path.clone(),
            });
            let unread = self
                .store
                .state()
                .counts
                .folder_unread(account.id, &folder.path);
            // A folder still downloading shows it where its count will be.
            let badge = if self.folder_downloading(folder) {
                Some(
                    Icon::new(IconName::Refresh)
                        .size(IconSize::XSmall)
                        .color(Color::Muted)
                        .into_any_element(),
                )
            } else if unread > 0 {
                Some(
                    self.render_count_badge(unread, selected, cx)
                        .into_any_element(),
                )
            } else {
                None
            };
            let folder_path = folder.path.clone();
            let account_id = account.id;

            // Keyed by account id + row so accounts with 100+ folders never
            // share element ids.
            let mut item =
                ListItem::new(gpui::ElementId::NamedInteger(
                    format!("mailbox-{}", account.id).into(),
                    mailbox_idx as u64,
                ))
                .selected(selected)
                .inset(px(ITEM_PADDING))
                .start_slot(Icon::new(mailbox_icon(kind)).size(IconSize::Small).color(
                    if selected {
                        Color::Accent
                    } else {
                        Color::Muted
                    },
                ))
                .child(
                    Label::new(db_seed::folder_display_name(&folder.path, label, language))
                        .size(LabelSize::Small)
                        .single_line(),
                )
                .on_click(cx.listener(move |this, _, _, cx| {
                    this.select_mailbox(
                        Selection::Mailbox {
                            account_id,
                            folder_path: folder_path.clone(),
                        },
                        cx,
                    );
                }));

            if let Some(badge) = badge {
                item = item.end_slot(badge);
            }

            // Each row is pinned to a fixed height so the accordion animation
            // below can compute the list's total height exactly. The whole row
            // (highlight included) is indented so it reads as nested under its
            // account header.
            let drop_highlight = cx.theme().colors().element_selected;
            let menu_path = folder.path.clone();
            let menu_name =
                db_seed::folder_display_name(&folder.path, &folder.display_name, language);
            let target_path = folder.path.clone();
            let drop_path = folder.path.clone();
            let accepts = move |dragged: &dyn std::any::Any, window: &mut Window, _: &mut App| {
                dragged
                    .downcast_ref::<DraggedMessages>()
                    .is_some_and(|dragged| {
                        dragged.can_drop_on(account_id, &drop_path, window.mouse_position())
                    })
            };
            // The whole row takes the drop; the highlight goes on the item itself, to
            // look like its selected state: same corners, without the row's indent.
            list = list.child(
                div()
                    .group(FOLDER_ROW_GROUP)
                    .h(px(SIDEBAR_ROW_HEIGHT))
                    .flex_shrink_0()
                    .pl(px(ITEM_INDENT + depth as f32 * SUBFOLDER_INDENT))
                    .debug_selector({
                        let path = folder.path.clone();
                        move || format!("sidebar-folder-{path}")
                    })
                    .on_mouse_down(
                        MouseButton::Right,
                        cx.listener(move |this, event: &MouseDownEvent, _, cx| {
                            this.open_folder_menu(
                                event.position,
                                Some(account_id),
                                menu_path.clone(),
                                menu_name.clone(),
                                cx,
                            );
                        }),
                    )
                    .can_drop(accepts.clone())
                    .on_drop(cx.listener(move |this, dragged: &DraggedMessages, _, cx| {
                        this.move_messages_to_folder(&dragged.ids, &target_path, cx);
                    }))
                    .child(
                        div()
                            .rounded_md()
                            // GPUI only applies drag styles to elements with a hitbox,
                            // and an empty hover style is what gives this one its own.
                            .group_hover(FOLDER_ROW_GROUP, |style| style)
                            .can_drop(accepts)
                            .group_drag_over::<DraggedMessages>(FOLDER_ROW_GROUP, move |style| {
                                style.bg(drop_highlight)
                            })
                            .child(item),
                    ),
            );
        }

        // While a fold animation is in flight, play it as an accordion: the list
        // lives inside an `overflow_hidden` box whose height grows (expand) or
        // shrinks (collapse), so the rows below slide down and up. It also fades
        // in/out so the reveal isn't purely geometric. Keyed by token so each
        // toggle replays from the start; once cleared the list renders at its
        // natural (and identical) height and full opacity, so there is no snap.
        let folder_count = self
            .store
            .state()
            .folders
            .get(&account.id)
            .map(|f| f.len())
            .unwrap_or(0);
        let content_height = px(folder_count as f32 * SIDEBAR_ROW_HEIGHT);
        let list_el = match self.fold_anim.get(&account_idx).copied() {
            Some(anim) => div()
                .overflow_hidden()
                .child(list)
                .with_animation(
                    ("account-reveal", anim.token),
                    Animation::new(Duration::from_millis(FOLD_ANIM_MS)).with_easing(ease_in_out),
                    move |el, delta| {
                        let shown = if anim.collapsing { 1.0 - delta } else { delta };
                        el.h(content_height * shown).opacity(shown)
                    },
                )
                .into_any_element(),
            None => list.into_any_element(),
        };

        section.child(list_el)
    }

    /// The account header's disclosure chevron, rendered inside a fixed-size box
    /// so it never shifts the header. It points right when collapsed and down
    /// when expanded; during a fold it animates by rotating between the two
    /// (0 ↔ 90°), keyed by token so it replays per toggle.
    fn render_account_chevron(&self, account_idx: usize, color: Hsla) -> gpui::AnyElement {
        let inner = match self.fold_anim.get(&account_idx).copied() {
            Some(anim) => chevron_svg(color, 0.0)
                .with_animation(
                    ("account-chevron", anim.token),
                    Animation::new(Duration::from_millis(FOLD_ANIM_MS)).with_easing(ease_in_out),
                    move |chevron, delta| {
                        let t = if anim.collapsing { 1.0 - delta } else { delta };
                        chevron.with_transformation(Transformation::rotate(radians(t * FRAC_PI_2)))
                    },
                )
                .into_any_element(),
            None => {
                let angle = if self.is_account_collapsed(account_idx) {
                    0.0
                } else {
                    FRAC_PI_2
                };
                chevron_svg(color, angle).into_any_element()
            }
        };

        div()
            .w(px(CHEVRON_BOX))
            .h(px(CHEVRON_BOX))
            .flex_shrink_0()
            .flex()
            .items_center()
            .justify_center()
            .child(inner)
            .into_any_element()
    }

    fn render_count_badge(
        &self,
        count: usize,
        selected: bool,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        let colors = cx.theme().colors();
        let bg = if selected {
            colors.accent
        } else {
            colors.element_active
        };
        let text = if selected {
            colors.text_on_accent
        } else {
            colors.text_muted
        };

        // A fixed height paired with a line height tight to the glyph keeps the
        // digit optically centered: with the default (looser) line height the
        // text box is taller than the number, leaving it ~1px off center.
        h_flex()
            .h(px(19.0))
            .min_w(px(21.0))
            .px_1p5()
            .justify_center()
            .rounded_full()
            .bg(bg)
            .text_size(ui::ui_text_size(-4.0))
            .text_color(text)
            .child(count.to_string())
    }

    // ----- Message list ---------------------------------------------------

    fn render_message_list(&mut self, cx: &mut Context<Self>) -> impl IntoElement {
        let colors = cx.theme().colors();
        // Match the reader pane (the email panel) rather than the sidebar, so the
        // list and the open message share one surface.
        let bg = colors.background;
        let border = colors.border;
        let header_bg = colors.panel_background;
        let language = cx.language();
        let list_focus = self.ensure_list_focus(cx);

        // Virtualized: only the visible rows are built, so mailboxes with
        // thousands of messages stay cheap. Rows have a uniform height
        // (measured from the first one).
        let no_results = if self.list_filter != ListFilter::All {
            Key::FilterNoResults
        } else if self.searching_servers() {
            Key::StatusSearchingServers
        } else if self.search_incomplete() {
            Key::StatusSearchIncomplete
        } else {
            Key::SearchNoResults
        };
        let filtering = self.list_filter != ListFilter::All || self.search_is_active(cx);
        let empty_note = if !self.list_messages.is_empty() {
            None
        } else if filtering {
            Some(no_results)
        } else if self.mailbox_downloading() {
            Some(Key::ListDownloading)
        } else {
            None
        };
        let content = if let Some(note) = empty_note {
            div()
                .id("message-list")
                .size_full()
                .child(
                    div().w_full().py_8().flex().justify_center().child(
                        Label::new(note.tr(language))
                            .size(LabelSize::Small)
                            .color(Color::Muted),
                    ),
                )
                .into_any_element()
        } else {
            uniform_list(
                "message-list",
                self.list_messages.len(),
                cx.processor(|this, range: std::ops::Range<usize>, _window, cx| {
                    this.grow_list_near_end(range.clone(), cx);
                    let end = range.end.min(this.list_messages.len());
                    let start = range.start.min(end);
                    let this = &*this;
                    let selection = this.selection_drag();
                    let fill = |index: usize| {
                        this.list_messages
                            .get(index)
                            .map(|message| this.row_fill(message.id))
                    };
                    (start..end)
                        .map(|index| {
                            let previous = index.checked_sub(1).and_then(fill);
                            let edges = row_edges(
                                previous.unwrap_or(RowFill::None),
                                fill(index).unwrap_or(RowFill::None),
                                fill(index + 1),
                            );
                            this.render_message_row(
                                &this.list_messages[index],
                                edges,
                                selection.as_ref(),
                                cx,
                            )
                        })
                        .collect::<Vec<_>>()
                }),
            )
            .size_full()
            // Inside the scroll area, matching the rows' side inset, so the first
            // and last rows (and their rounded selection) clear the column edges.
            .py(px(MESSAGE_LIST_INSET_Y / 2.0))
            .track_scroll(self.list_scroll.clone())
            .on_scroll_wheel(cx.listener(|this, _, _, cx| {
                Self::note_scroll([this.list_scrollbar.clone()], cx);
            }))
            .into_any_element()
        };

        let scroll_base = self.list_scroll.0.borrow().base_handle.clone();
        let scrollbar = self
            .list_scrollbar
            .clone()
            .map(|state| Scrollbar::vertical(state, scroll_base));

        // When the sidebar isn't docked, the list controls that normally live in
        // the top toolbar move here, pinned to the top of the list.
        let header = (!self.sidebar_docked()).then(|| {
            h_flex()
                .w_full()
                .flex_shrink_0()
                .px_3()
                .py_2()
                // Match the sidebar surface: in this collapsed layout the list's
                // own toolbar stands in for the (hidden) sidebar's top region.
                .bg(header_bg)
                .border_b_1()
                .border_color(border)
                .child(self.render_list_controls(false, cx))
        });

        v_flex()
            .relative()
            .w(self.list_width)
            .flex_shrink_0()
            .h_full()
            .bg(bg)
            .border_r_1()
            .border_color(border)
            .track_focus(&list_focus)
            .key_context(shortcuts::MESSAGE_LIST_CONTEXT)
            .map(|el| Self::on_message_key_actions(el, cx))
            .on_action(cx.listener(|this, _: &ExtendSelectionDown, _, cx| {
                this.extend_selection(1, cx);
            }))
            .on_action(cx.listener(|this, _: &ExtendSelectionUp, _, cx| {
                this.extend_selection(-1, cx);
            }))
            .on_action(cx.listener(|this, _: &SelectAllMessages, _, cx| {
                this.select_all(cx);
            }))
            .on_action(cx.listener(|this, _: &OpenRowMenu, window, cx| {
                if let Some((id, position)) = this.keyed_row() {
                    this.open_row_menu(id, position, window, cx);
                }
            }))
            .children(header)
            .child(
                // Inner relative wrapper so the scrollbar overlay aligns with the
                // scrollable area (below the header) instead of the whole column.
                div()
                    .relative()
                    .flex_1()
                    .min_h_0()
                    .w_full()
                    .child(content)
                    .children(scrollbar),
            )
            .child(self.render_resize_handle(ResizeHandle::List, cx))
    }

    /// Handlers of the message keys that act on the list itself (next / previous
    /// message, next unread, the move menu), shared by the list and the open message's
    /// body: both keep the selection's keys (see [`shortcuts::MESSAGE_READER_CONTEXT`]).
    fn on_message_key_actions(element: gpui::Div, cx: &mut Context<Self>) -> gpui::Div {
        element
            .on_action(cx.listener(|this, _: &SelectNextMessage, _, cx| {
                this.move_selection(1, cx);
            }))
            .on_action(cx.listener(|this, _: &SelectPreviousMessage, _, cx| {
                this.move_selection(-1, cx);
            }))
            .on_action(cx.listener(|this, _: &SelectNextUnread, _, cx| {
                this.select_next_unread(cx);
            }))
            .on_action(cx.listener(|this, _: &OpenMoveMenu, _, cx| this.open_move_menu(cx)))
    }

    fn render_message_row(
        &self,
        message: &MessageListItem,
        edges: RowEdges,
        selection: Option<&SelectionDrag>,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        let colors = cx.theme().colors();
        let selected = self.row_is_selected(message.id);
        let bg_selected = colors.element_selected;
        let hover = colors.element_hover;
        let separator = edges.separator.map(|kind| match kind {
            RowSeparator::Plain => colors.border_variant,
            RowSeparator::Selected => colors.border_selected,
        });
        let accent = colors.accent;

        let own_email = self
            .store
            .state()
            .accounts
            .iter()
            .find(|account| account.id == message.account_id)
            .map_or("", |account| account.email.as_str());
        let title = self
            .conversations
            .senders(message.id)
            .filter(|_| !self.showing_sent())
            .map_or_else(
                || row_title(message, own_email, cx.language()),
                SharedString::from,
            );
        let count = self.conversations.count(message.id);

        let sender_weight = if message.unread {
            FontWeight::SEMIBOLD
        } else {
            FontWeight::NORMAL
        };

        // Unread indicator (blue dot) or equivalent spacing.
        let unread_dot = div().w(px(8.0)).flex_shrink_0().child(if message.unread {
            div()
                .size(px(8.0))
                .rounded_full()
                .bg(accent)
                .into_any_element()
        } else {
            div().into_any_element()
        });

        let mut meta = h_flex().gap_1();
        if message.answered {
            meta = meta.child(
                Icon::new(IconName::Reply)
                    .size(IconSize::XSmall)
                    .color(Color::Muted),
            );
        }
        if message.starred {
            meta = meta.child(
                Icon::new(IconName::StarFilled)
                    .size(IconSize::XSmall)
                    .color(Color::Warning),
            );
        }
        if message.has_attachment {
            meta = meta.child(
                Icon::new(IconName::Attachment)
                    .size(IconSize::XSmall)
                    .color(Color::Muted),
            );
        }
        meta = meta.child(
            Label::new(dates::list_date(
                message.date_ts,
                &message.received_at,
                cx.language(),
            ))
            .size(LabelSize::XSmall)
            .color(Color::Muted),
        );

        let message_id = message.id;
        // The subject, on the line the action buttons sit on, gives way to them.
        // The sender/date line above and the preview below never move.
        let room_for_actions = row_actions_room(self.hovered_row == Some(message_id));
        let hovered = self.row_fill(message_id) == RowFill::Hover;
        let row = h_flex()
            .id(("message", message_id as u64))
            .group(MESSAGE_ROW_GROUP)
            .relative()
            .w_full()
            .items_start()
            .gap_2()
            .px_3()
            .py_2()
            .when(edges.round_top, |el| el.rounded_t_lg())
            .when(edges.round_bottom, |el| el.rounded_b_lg())
            .when(selected, |el| el.bg(bg_selected))
            // From the view's hover state rather than `.hover()`, so the fill
            // and the neighbours' separators always agree.
            .when(hovered, |el| el.bg(hover))
            .cursor_pointer()
            .on_mouse_down(
                MouseButton::Right,
                cx.listener(move |this, event: &MouseDownEvent, window, cx| {
                    cx.stop_propagation();
                    this.open_row_menu(message_id, event.position, window, cx);
                }),
            )
            // Keeps the list column from taking focus on press: a row takes it
            // on click, so starting a drag leaves focus where it was.
            .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
            .when_some(self.dragged_messages(message, selection), |row, dragged| {
                row.on_drag(dragged, {
                    let width = self.list_width;
                    let title = title.clone();
                    let subject: SharedString = message.subject.clone().into();
                    let language = cx.language();
                    let list = self.list_scroll.clone();
                    move |dragged: &DraggedMessages, grab, window, cx| {
                        let area = list.0.borrow().base_handle.bounds();
                        dragged.progress.start(window.mouse_position(), area);
                        let (title, subtitle) = if dragged.ids.len() > 1 {
                            (
                                locale::messages_selected(language, dragged.ids.len()).into(),
                                SharedString::default(),
                            )
                        } else {
                            (title.clone(), subject.clone())
                        };
                        let progress = dragged.progress.clone();
                        cx.new(|_| DragPreview {
                            progress,
                            grab,
                            draws_hand: DRAG_DRAWS_HAND,
                            width,
                            title,
                            subtitle,
                        })
                    }
                })
            })
            .on_drop(
                cx.listener(move |this, dragged: &DraggedMessages, window, cx| {
                    if dragged.is_click_on(message_id, window.mouse_position()) {
                        this.click_message_row(message_id, window.modifiers(), window, cx);
                    }
                }),
            )
            .on_hover(cx.listener(move |this, hovered: &bool, _, cx| {
                let row = hovered.then_some(message_id);
                if *hovered || this.hovered_row == Some(message_id) {
                    this.hovered_row = row;
                    cx.notify();
                }
            }))
            .children(separator.map(|color| {
                div()
                    .absolute()
                    .bottom_0()
                    .left(px(ROW_SEPARATOR_INSET))
                    .right(px(ROW_SEPARATOR_END))
                    .h(px(1.0))
                    .bg(color)
            }))
            .child(div().pt_1().child(unread_dot))
            .child(
                v_flex()
                    .flex_1()
                    .min_w_0()
                    .gap_0p5()
                    .child(
                        h_flex()
                            .justify_between()
                            .gap_2()
                            .child(
                                h_flex()
                                    .flex_1()
                                    .min_w_0()
                                    .gap_1()
                                    .child(
                                        div().min_w_0().child(
                                            Label::new(title.clone())
                                                .weight(sender_weight)
                                                .single_line(),
                                        ),
                                    )
                                    .when(count > 1, |el| {
                                        el.child(
                                            Label::new(count.to_string())
                                                .size(LabelSize::Small)
                                                .color(Color::Muted),
                                        )
                                    }),
                            )
                            .child(meta),
                    )
                    .child(
                        h_flex().mr(room_for_actions).child(
                            div().flex_1().min_w_0().child(
                                Label::new(message.subject.clone())
                                    .size(LabelSize::Small)
                                    .single_line(),
                            ),
                        ),
                    )
                    .child(
                        Label::new(message.preview.clone())
                            .size(LabelSize::Small)
                            .color(Color::Muted)
                            .single_line(),
                    ),
            )
            .child(self.render_message_row_actions(message_id, cx))
            .on_click(
                cx.listener(move |this, event: &gpui::ClickEvent, window, cx| {
                    this.click_message_row(message_id, event.modifiers(), window, cx);
                    if event.click_count() == 2 && this.reader_shows_draft() {
                        this.edit_draft(message_id, window, cx);
                    }
                }),
            );
        // Inset from the column edges so the rounded selection floats in the list.
        div().w_full().px_2().child(row)
    }

    /// Selects and opens a row of the list.
    fn select_message_row(&mut self, id: i64, window: &mut Window, cx: &mut Context<Self>) {
        self.focus_message_list(window, cx);
        self.select_only(id);
        self.on_message_selection_changed(cx);
    }

    /// Opens the right-click menu of a row. As in Thunderbird, this changes neither
    /// the selection nor what the reader shows: an unread message stays unread.
    fn open_row_menu(
        &mut self,
        id: i64,
        position: Point<Pixels>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let focus = cx.focus_handle();
        // From another row's open menu, the focus to give back is still the one it kept.
        let before = match self.row_menu_focus_return.take() {
            Some((open, before)) if open.is_focused(window) => before,
            _ => window.focused(cx),
        };
        self.row_menu_focus_return = Some((focus.clone(), before));
        window.focus(&focus);
        self.row_menu = Some(RowMenu {
            position,
            id,
            focus,
            choosing_folder: false,
            move_entry_bounds: Rc::default(),
            over_move_entry: false,
            over_folders: false,
            folders_close: None,
            window_was_active: window.is_window_active(),
        });
        self.sync_app_menus(cx);
        cx.notify();
    }

    /// What a shortcut acts on: what the row menu is about while it is open, as the
    /// shortcuts it shows beside its entries promise, otherwise the selection.
    pub(crate) fn shortcut_context(&self) -> CommandContext {
        self.row_menu
            .as_ref()
            .and_then(|menu| self.row_menu_context(menu.id))
            .unwrap_or_else(|| self.command_context())
    }

    /// What the commands of a row's menu apply to: the selection if the row is part
    /// of it, otherwise that row alone. `None` once the row has left the list.
    fn row_menu_context(&self, id: i64) -> Option<CommandContext> {
        let row = self.list_messages.iter().find(|m| m.id == id)?;
        Some(if self.multi_selection.contains(&id) {
            self.command_context_of(None, None, self.bulk_selection())
        } else {
            self.command_context_of(Some(id), Some(detail_of_row(row)), None)
        })
    }

    /// Closes the row menu once it has nothing left to do: the window lost the
    /// foreground, the focus went elsewhere (a menu of the menu bar opened the find
    /// bar) or its row left the list. With no folder left, only the folders close.
    fn sync_row_menu(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let language = cx.language();
        let active = window.is_window_active();
        let Some(menu) = &mut self.row_menu else {
            // An action may have sent the focus somewhere on purpose: only take back
            // what the menu still holds.
            if let Some((menu_focus, before)) = self.row_menu_focus_return.take() {
                self.sync_app_menus(cx);
                if menu_focus.is_focused(window) {
                    // With no message in the reader, its find bar isn't on screen.
                    let before = before.filter(|_| self.reader_detail().is_some());
                    if let Some(focus) = before.or_else(|| self.list_focus.clone()) {
                        window.focus(&focus);
                    }
                }
            }
            return;
        };
        let id = menu.id;
        let lost_foreground = menu.window_was_active && !active;
        menu.window_was_active |= active;
        let (focus, choosing_folder) = (menu.focus.clone(), menu.choosing_folder);
        let keep = !lost_foreground
            && focus.is_focused(window)
            && self.list_messages.iter().any(|m| m.id == id);
        if !keep {
            self.row_menu = None;
            self.sync_row_menu(window, cx);
        } else if choosing_folder
            && self
                .row_menu_context(id)
                .is_none_or(|ctx| ctx.move_targets(language).is_empty())
        {
            if let Some(menu) = &mut self.row_menu {
                menu.choosing_folder = false;
            }
        }
    }

    /// Runs an action of the menu of row `id`, on what [`Self::row_menu_context`]
    /// says. On a row outside the selection, the selection stays as it is, except
    /// for what needs the message open, as with the Reply button of a row.
    fn run_row_menu_command(
        &mut self,
        id: i64,
        command: &CommandId,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        cx.notify();
        if matches!(command, CommandId::MoveToFolder(_)) {
            if let Some(menu) = &mut self.row_menu {
                menu.choosing_folder = true;
            }
            return;
        }
        self.row_menu = None;
        self.keep_row_menu_focus();
        // The list may have changed under the menu since it was drawn.
        let Some(ctx) = self
            .row_menu_context(id)
            .filter(|ctx| commands::command_enabled(command, ctx))
        else {
            return;
        };
        if self.row_is_selected(id) {
            self.execute_command(command, window, cx);
            return;
        }
        let (unread, starred) = (ctx.message_unread(), ctx.message_starred());
        match command {
            CommandId::MessageReply
            | CommandId::MessageReplyAll
            | CommandId::MessageForward
            | CommandId::MessageSave
            | CommandId::MessageViewSource
            | CommandId::MessagePrint => {
                self.select_message_row(id, window, cx);
                self.execute_command(command, window, cx);
            }
            CommandId::MessageDelete => self.delete_row_message(id, window, cx),
            CommandId::MessageDeletePermanent => self.confirm_delete_forever(vec![id], window, cx),
            CommandId::MessageRestore => {
                self.run_action_on_message(id, cx, mail_actions::restore_from_trash)
            }
            CommandId::MessageArchive => self.run_action_on_message(id, cx, mail_actions::archive),
            CommandId::MessageMarkJunk => self.run_action_on_message(id, cx, mail_actions::junk),
            CommandId::MessageToggleFlag => self.run_action_on_message(id, cx, move |db, id| {
                mail_actions::set_starred(db, id, !starred)
            }),
            CommandId::MessageToggleRead => self.run_action_on_message(id, cx, move |db, id| {
                mail_actions::set_read(db, id, unread)
            }),
            CommandId::MessageFindFromSender => self.find_from_sender(&ctx, window, cx),
            CommandId::MessageFilterLike => self.filter_like(&ctx, window, cx),
            CommandId::MessageToggleSenderAlerts => self.toggle_sender_alerts(&ctx, cx),
            // Not actions on a message, or handled above: listed so that a new
            // command has to be decided on here.
            CommandId::ComposeNew
            | CommandId::OpenSettings
            | CommandId::ToggleSidebar
            | CommandId::SyncNow
            | CommandId::Undo
            | CommandId::MoveToFolder(_) => {}
        }
    }

    /// The mouse entered or left the Move entry (`on_entry`) or the folders. Reaching
    /// Move shows them; once it is on neither, they close after a moment.
    fn hover_row_menu_folders(&mut self, on_entry: bool, hovered: bool, cx: &mut Context<Self>) {
        let Some(menu) = &mut self.row_menu else {
            return;
        };
        if on_entry {
            menu.over_move_entry = hovered;
            menu.choosing_folder |= hovered;
        } else {
            menu.over_folders = hovered;
        }
        menu.folders_close = (!menu.over_move_entry && !menu.over_folders).then(|| {
            let timer = cx.background_executor().timer(ROW_MENU_FOLDERS_LINGER);
            cx.spawn(async move |this, cx| {
                timer.await;
                let _ = this.update(cx, |this, cx| {
                    if let Some(menu) = &mut this.row_menu {
                        menu.choosing_folder = false;
                        cx.notify();
                    }
                });
            })
        });
        cx.notify();
    }

    /// Lists the mail of the sender of what `ctx` is about, by putting the address in
    /// the search field, with the caret after it, ready for the user to change it.
    fn find_from_sender(
        &mut self,
        ctx: &CommandContext,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(detail) = &ctx.message_detail else {
            return;
        };
        self.search_for(&detail.sender_email, window, cx);
    }

    /// Gmail's "Filter messages like these": a new filter by the message's sender, in its
    /// account.
    fn filter_like(&mut self, ctx: &CommandContext, window: &mut Window, cx: &mut Context<Self>) {
        let Some(detail) = &ctx.message_detail else {
            return;
        };
        let filter = MailFilter {
            account_id: Some(detail.account_id),
            from: detail.sender_email.clone(),
            ..Default::default()
        };
        self.open_settings_on(SettingsOpen::Filter(filter), Some(window), cx);
    }

    /// Mutes the new-mail alerts of the sender of what `ctx` is about or, muted, always
    /// allows them: the user's word, which Junk doesn't overrule (Gmail's "Never send it
    /// to Spam", Thunderbird's junk whitelist).
    fn toggle_sender_alerts(&mut self, ctx: &CommandContext, cx: &mut Context<Self>) {
        let Some(detail) = &ctx.message_detail else {
            return;
        };
        let email = detail.sender_email.trim().to_lowercase();
        let (rule, notice) = if ctx.sender_muted {
            (SenderRule::Allowed, Key::NoticeSenderNotified)
        } else {
            (SenderRule::Muted, Key::NoticeSenderMuted)
        };
        if self.set_sender_rule(&email, Some(rule), cx) {
            // In the status bar: a notice would take the place of a move's Undo.
            let text = notice.tr(cx.language()).replace("{}", &email);
            self.set_status_note(text, cx);
        }
    }

    /// Senders whose new mail does or doesn't notify, sorted. Read when asked: the sync
    /// engine adds those Junk mutes.
    pub(crate) fn notify_senders(&self) -> &[NotifySender] {
        &self.store.state().notify_senders
    }

    /// Re-reads [`Self::notify_senders`] after something that may teach Junk mutes (a
    /// move, its undo), redrawing Settings when they changed.
    fn refresh_notify_senders(&mut self, cx: &mut Context<Self>) {
        if self.store.refresh_senders() {
            cx.refresh_windows();
        }
    }

    /// Mutes, always notifies or (`None`) forgets a sender; whether it was saved.
    pub(crate) fn set_sender_rule(
        &mut self,
        email: &str,
        rule: Option<SenderRule>,
        cx: &mut Context<Self>,
    ) -> bool {
        let saved = self.store.set_sender_rule(email, rule);
        if let Err(error) = &saved {
            self.set_status_note(Key::StatusActionFailed.with(cx.language(), error), cx);
        }
        self.sync_app_menus(cx);
        cx.refresh_windows();
        cx.notify();
        saved.is_ok()
    }

    /// Puts `text` in the search field and applies it right away, this not being typing,
    /// with the caret after it, ready for the user to go on.
    fn search_for(&mut self, text: &str, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(input) = &self.search_input {
            input.update(cx, |field, cx| field.set_content(text, cx));
        }
        self.next_search_debounce_token();
        self.sync_search_if_needed(cx);
        self.focus_search_input(window, cx);
    }

    /// Opens the right-click menu of a mailbox in the sidebar.
    fn open_folder_menu(
        &mut self,
        position: Point<Pixels>,
        account_id: Option<i64>,
        path: String,
        name: SharedString,
        cx: &mut Context<Self>,
    ) {
        let mut menu = FolderMenu {
            position,
            account_id,
            path,
            name,
            has_unread: false,
            has_messages: false,
        };
        let query = menu.query();
        menu.has_messages = self.store.has_messages(&query, None);
        menu.has_unread = menu.has_messages
            && self
                .store
                .has_messages(&query, Some(storage::ListFlag::Unread));
        self.folder_menu = Some(menu);
        cx.notify();
    }

    /// Marks what `query` lists read.
    fn mark_all_read(&mut self, query: &MailListQuery, cx: &mut Context<Self>) {
        let query = query.clone();
        let unread =
            move |db: &storage::Database| db.message_ids(&query, Some(storage::ListFlag::Unread));
        self.run_bulk_action_on(
            unread,
            |db, id| mail_actions::set_read(db, id, true),
            false,
            cx,
        );
    }

    /// Asks before deleting for good all that the Trash or Junk of `query` holds.
    fn confirm_empty_folder(
        &mut self,
        query: MailListQuery,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let count = self.store.message_count(&query);
        let answer = ask_delete_forever(count, window, cx);
        cx.spawn(async move |this, cx| {
            if answer.await != Some(0) {
                return;
            }
            this.update(cx, |this, cx| {
                // What is selected there is going, whatever the list shows (the unified
                // Trash, a search): the reader and the selection let go of it now.
                let going = |account_id: i64, csv: &str| query_lists(&query, account_id, csv);
                if this.list_query().as_ref() == Some(&query)
                    || this
                        .selected_detail
                        .as_ref()
                        .is_some_and(|detail| going(detail.account_id, &detail.folders_csv))
                {
                    this.clear_message_selection();
                } else if !this.multi_selection.is_empty() {
                    let gone: HashSet<i64> = this
                        .list_messages
                        .iter()
                        .filter(|message| going(message.account_id, &message.folders_csv))
                        .map(|message| message.id)
                        .collect();
                    let before = this.multi_selection.len();
                    this.multi_selection.retain(|id| !gone.contains(id));
                    if this.multi_selection.is_empty() {
                        this.clear_message_selection();
                    } else if this.multi_selection.len() != before {
                        this.reload_multi_preview();
                    }
                }
                let ids = move |db: &storage::Database| db.message_ids(&query, None);
                this.run_bulk_action_on(ids, mail_actions::delete_permanently, false, cx);
            })
            .ok();
        })
        .detach();
    }

    /// The menu of a mailbox: marking it read, emptying the Trash or Junk, searching it, a new folder beside it and, for the user's
    /// own, renaming and deleting it. System folders stay as they are.
    fn render_folder_menu(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let Some(menu) = &self.folder_menu else {
            return div().into_any_element();
        };
        let language = cx.language();
        let root = cx.weak_entity();
        let mut items = ui::ContextMenu::new();
        if let Some(prefix) = search_scope::scope_prefix(&menu.name) {
            let root = root.clone();
            items = items
                .entry(Key::FolderMenuSearch.tr(language), move |_, window, cx| {
                    let _ = root.update(cx, |this, cx| {
                        this.folder_menu = None;
                        // A floating sidebar would hide the results.
                        if this.narrow {
                            this.show_sidebar = false;
                        }
                        this.search_for(&prefix, window, cx);
                    });
                })
                .icon(IconName::Search);
        }
        let query = menu.query();
        if menu.has_unread {
            let (root, query) = (root.clone(), query.clone());
            items = items
                .entry(Key::FolderMenuMarkAllRead.tr(language), move |_, _, cx| {
                    let _ = root.update(cx, |this, cx| {
                        this.folder_menu = None;
                        this.mark_all_read(&query, cx);
                    });
                })
                .icon(IconName::Mail);
        }
        let empties = match menu.path.as_str() {
            storage::system::TRASH => Some(Key::FolderMenuEmptyTrash),
            storage::system::JUNK => Some(Key::FolderMenuEmptyJunk),
            _ => None,
        };
        if let Some(label) = empties.filter(|_| menu.has_messages) {
            let root = root.clone();
            items = items
                .entry(label.tr(language), move |_, window, cx| {
                    let _ = root.update(cx, |this, cx| {
                        this.folder_menu = None;
                        this.confirm_empty_folder(query.clone(), window, cx);
                    });
                })
                .icon(IconName::Trash);
        }
        if let Some(account_id) = menu.account_id {
            items = items.separator();
            let on_new = root.clone();
            items = items
                .entry(Key::FolderMenuNew.tr(language), move |_, window, cx| {
                    let _ = on_new.update(cx, |this, cx| {
                        this.folder_menu = None;
                        let kind = FolderDialogKind::Create { parent_path: None };
                        this.open_folder_dialog(account_id, kind, None, "", window, cx);
                    });
                })
                .icon(IconName::Folder);
            if !storage::is_system_path(&menu.path) {
                let (path, name) = (menu.path.clone(), menu.name.clone());
                let on_new_sub = root.clone();
                items = items
                    .entry(Key::FolderMenuNewSub.tr(language), move |_, window, cx| {
                        let kind = FolderDialogKind::Create {
                            parent_path: Some(path.clone()),
                        };
                        let _ = on_new_sub.update(cx, |this, cx| {
                            this.folder_menu = None;
                            this.open_folder_dialog(
                                account_id,
                                kind,
                                Some(name.to_string()),
                                "",
                                window,
                                cx,
                            );
                        });
                    })
                    .icon(IconName::Folder);
                let (path, name) = (menu.path.clone(), menu.name.clone());
                let on_rename = root.clone();
                items = items
                    .entry(Key::FolderMenuRename.tr(language), move |_, window, cx| {
                        let kind = FolderDialogKind::Rename { path: path.clone() };
                        let _ = on_rename.update(cx, |this, cx| {
                            this.folder_menu = None;
                            let parent = name
                                .rsplit_once(FOLDER_LEVEL_SEPARATOR)
                                .map(|(parent, _)| parent.to_string());
                            let leaf = mail_actions::folder_leaf(&name);
                            this.open_folder_dialog(account_id, kind, parent, leaf, window, cx);
                        });
                    })
                    .icon(IconName::Compose);
                let (path, name) = (menu.path.clone(), menu.name.clone());
                items = items
                    .entry(Key::FolderMenuDelete.tr(language), move |_, window, cx| {
                        let _ = root.update(cx, |this, cx| {
                            this.folder_menu = None;
                            this.confirm_delete_folder(account_id, path.clone(), &name, window, cx);
                        });
                    })
                    .icon(IconName::Trash);
            }
        }
        Self::render_dropdown(
            "folder-menu",
            menu.position,
            items,
            |this, _, _, _| this.folder_menu = None,
            cx,
        )
        .into_any_element()
    }

    /// Opens the dialog for the name of a folder, with `name` in it, ready to be typed over.
    fn open_folder_dialog(
        &mut self,
        account_id: i64,
        kind: FolderDialogKind,
        parent: Option<String>,
        name: &str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let placeholder = Key::FolderNamePlaceholder.tr(cx.language());
        let input = cx.new(|cx| {
            let mut input = TextInput::new(placeholder, cx);
            input.set_content(name, cx);
            input.select_all_content(cx);
            input
        });
        set_native_text_focus(window);
        window.focus(&input.read(cx).focus_handle(cx));
        self.folder_dialog = Some(FolderDialog {
            account_id,
            kind,
            parent,
            input,
            error: None,
        });
        cx.notify();
    }

    /// Creates or renames the folder, unless the name won't do: then the dialog says why.
    fn submit_folder_dialog(&mut self, cx: &mut Context<Self>) {
        let Some(dialog) = &mut self.folder_dialog else {
            return;
        };
        let content = dialog.input.read(cx).content();
        let name = content.trim();
        let account_id = dialog.account_id;
        let empty = Vec::new();
        let folders = self
            .store
            .state()
            .folders
            .get(&account_id)
            .unwrap_or(&empty);
        let renaming = match &dialog.kind {
            FolderDialogKind::Rename { path } => Some(path.clone()),
            FolderDialogKind::Create { .. } => None,
        };
        let parent = dialog.parent.clone();
        let kind = dialog.kind.clone();
        let delimiters = self.store.account_delimiters(account_id);
        dialog.error = folder_name_problem(
            name,
            parent.as_deref(),
            folders,
            renaming.as_deref(),
            &delimiters,
        );
        if dialog.error.is_none() {
            // A subfolder of it could land on another folder.
            let old = renaming.as_ref().and_then(|path| {
                folders
                    .iter()
                    .find(|folder| folder.path == *path)
                    .map(|folder| folder.display_name.as_str())
            });
            if let Some(old) = old {
                let full = child_display_name(parent.as_deref(), name);
                let names: Vec<&str> = folders.iter().map(|f| f.display_name.as_str()).collect();
                if mail_actions::rename_collides(&names, old, &full) {
                    dialog.error = Some(Key::FolderNameTaken);
                }
                let path = renaming.as_deref().unwrap_or_default();
                if self.store.holds_system_folder(account_id, path) {
                    dialog.error = Some(Key::FolderHoldsSystem);
                }
            }
        }
        cx.notify();
        if dialog.error.is_some() {
            return;
        }
        self.folder_dialog = None;
        let result = match &kind {
            FolderDialogKind::Rename { path } => self.store.rename_folder(account_id, path, name),
            FolderDialogKind::Create { parent_path } => {
                self.store
                    .create_folder(account_id, parent_path.as_deref(), name)
            }
        };
        match &result {
            Ok(outcome) => self.after_action(account_id, *outcome),
            Err(error) => {
                let note = Key::StatusActionFailed.with(cx.language(), &error);
                self.set_status_note(note, cx);
                return;
            }
        }
        // Local accounts have it done; on a server account the engine says when it is.
        if let (Some(renamed), Ok(outcome)) = (&renaming, &result) {
            if outcome.changed && !outcome.needs_sync {
                let full = child_display_name(parent.as_deref(), name);
                self.follow_folder_rename(account_id, renamed, &storage::user_folder_path(&full));
            }
        }
        self.reload_folders_after_change(cx);
    }

    /// What was open keeps showing, under its new name: the folder or one under it.
    fn follow_folder_rename(&mut self, account_id: i64, old_path: &str, new_path: &str) {
        let separator = FOLDER_LEVEL_SEPARATOR.to_string();
        for mailbox in [
            Some(&mut self.selected_mailbox),
            self.pre_search_mailbox.as_mut(),
        ]
        .into_iter()
        .flatten()
        {
            if let Selection::Mailbox {
                account_id: shown,
                folder_path,
            } = mailbox
            {
                if *shown == account_id {
                    let moved = mail_sync::plan::name_after_rename(
                        folder_path,
                        old_path,
                        new_path,
                        &separator,
                    );
                    if let Some(moved) = moved {
                        *folder_path = moved;
                    }
                }
            }
        }
    }

    /// The folder list changed here: what shows follows now, not with the next reload.
    fn reload_folders_after_change(&mut self, cx: &mut Context<Self>) {
        self.reload_from_database();
        cx.notify();
    }

    /// The account the status bar says lost its sign-in, and what it says: the first
    /// that needs the user, in the sidebar's order.
    fn sign_in_status(&self, language: Language) -> Option<(i64, SharedString)> {
        let account = self
            .store
            .state()
            .accounts
            .iter()
            .find(|account| self.account_needs_sign_in(account))?;
        let text = Key::StatusAuthFailed.with(language, &account.email);
        Some((account.id, text.into()))
    }

    /// The dialog for the name of a folder, over the window.
    fn render_folder_dialog(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let Some(dialog) = &self.folder_dialog else {
            return div().into_any_element();
        };
        let colors = cx.theme().colors();
        let language = cx.language();
        let (title, confirm) = match dialog.kind {
            FolderDialogKind::Create { parent_path: None } => {
                (Key::FolderNewTitle, Key::FolderCreate)
            }
            FolderDialogKind::Create { .. } => (Key::FolderNewSubTitle, Key::FolderCreate),
            FolderDialogKind::Rename { .. } => (Key::FolderRenameTitle, Key::FolderRename),
        };
        div()
            .absolute()
            .inset_0()
            .occlude()
            .flex()
            .items_center()
            .justify_center()
            .on_key_down(cx.listener(|this, event: &KeyDownEvent, _, cx| {
                match event.keystroke.key.as_str() {
                    "enter" => this.submit_folder_dialog(cx),
                    "escape" => {
                        this.folder_dialog = None;
                        cx.notify();
                    }
                    _ => {}
                }
            }))
            .child(
                v_flex()
                    .debug_selector(|| "folder-dialog".to_string())
                    .w(px(340.0))
                    .p_4()
                    .gap_3()
                    .rounded_md()
                    .border_1()
                    .border_color(colors.border)
                    .bg(colors.elevated_surface_background)
                    .shadow_lg()
                    .child(Label::new(title.tr(language)).weight(FontWeight::SEMIBOLD))
                    .child(
                        h_flex()
                            .h(px(28.0))
                            .px_2()
                            .rounded_md()
                            .bg(colors.element_background)
                            .child(dialog.input.clone()),
                    )
                    .when_some(dialog.error, |el, error| {
                        el.child(
                            Label::new(error.tr(language))
                                .size(LabelSize::Small)
                                .color(Color::Error),
                        )
                    })
                    .child(
                        h_flex()
                            .justify_end()
                            .gap_2()
                            .child(
                                Button::new("folder-cancel", Key::AccountCancel.tr(language))
                                    .on_click(cx.listener(|this, _, _, cx| {
                                        this.folder_dialog = None;
                                        cx.notify();
                                    })),
                            )
                            .child(
                                Button::new("folder-confirm", confirm.tr(language))
                                    .style(ui::ButtonStyle::Filled)
                                    .on_click(cx.listener(|this, _, _, cx| {
                                        this.submit_folder_dialog(cx);
                                    })),
                            ),
                    ),
            )
            .into_any_element()
    }

    /// Asks before deleting a folder, saying what happens to its mail.
    fn confirm_delete_folder(
        &mut self,
        account_id: i64,
        path: String,
        name: &str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let language = cx.language();
        if self.store.holds_system_folder(account_id, &path) {
            self.set_status_note(Key::FolderHoldsSystem.tr(language), cx);
            return;
        }
        // A Gmail folder is a label on mail that may show elsewhere too: that mail stays.
        let gmail = self
            .store
            .account(account_id)
            .is_some_and(|account| mail_actions::folders_are_labels(&account));
        let detail = if gmail {
            Key::FolderDeleteGmailToTrash
        } else {
            Key::FolderDeleteToTrash
        };
        let answer = window.prompt(
            gpui::PromptLevel::Warning,
            &Key::FolderDeleteConfirm.tr(language).replace("{}", name),
            Some(detail.tr(language)),
            &[
                Key::CommandDelete.tr(language),
                Key::AccountCancel.tr(language),
            ],
            cx,
        );
        cx.spawn(async move |this, cx| {
            if answer.await.ok() != Some(0) {
                return;
            }
            let _ = this.update(cx, |this, cx| this.delete_folder(account_id, &path, cx));
        })
        .detach();
    }

    /// Deletes a folder of the user's. If it is what the list shows, the Inbox takes over.
    fn delete_folder(&mut self, account_id: i64, path: &str, cx: &mut Context<Self>) {
        let language = cx.language();
        match self.store.delete_folder(account_id, path) {
            Ok(outcome) if outcome.no_destination => {
                self.set_status_note(Key::FolderDeleteNoTrash.tr(language), cx);
                return;
            }
            Ok(outcome) => self.after_action(account_id, outcome),
            Err(error) => {
                self.set_status_note(Key::StatusActionFailed.with(language, &error), cx);
                return;
            }
        }
        let shown = Selection::Mailbox {
            account_id,
            folder_path: path.to_string(),
        };
        if self.pre_search_mailbox.as_ref() == Some(&shown) {
            self.pre_search_mailbox = Some(Selection::Global(GlobalMailbox::Inbox));
        }
        if self.selected_mailbox == shown {
            let inbox = Selection::Global(GlobalMailbox::Inbox);
            if self.searching() {
                // The results on screen stay: only where the search goes back to changes.
                self.selected_mailbox = inbox;
            } else {
                self.select_mailbox(inbox, cx);
            }
        }
        self.reload_folders_after_change(cx);
    }

    /// After an action, the focus returns to the list instead of what had it: the action
    /// may have removed that (the reader's find bar goes with its message).
    fn keep_row_menu_focus(&mut self) {
        if let Some((_, before)) = &mut self.row_menu_focus_return {
            *before = None;
        }
    }

    /// Moves what the menu of row `id` applies to into the chosen folder, if it can
    /// still go there: the list may have changed under the menu.
    fn move_from_row_menu(&mut self, id: i64, folder_path: &str, cx: &mut Context<Self>) {
        self.row_menu = None;
        self.keep_row_menu_focus();
        cx.notify();
        let allowed = self.row_menu_context(id).is_some_and(|ctx| {
            ctx.move_targets(cx.language())
                .iter()
                .any(|(_, path)| path.as_ref() == folder_path)
        });
        if !allowed {
            return;
        }
        if self.row_is_selected(id) {
            self.move_message_to_folder(folder_path, cx);
        } else {
            self.move_messages_to_folder(&[id], folder_path, cx);
        }
    }

    /// The list row under `position`, for a mouse event the rows can't see because the
    /// menu's backdrop covers them. Rows have a uniform height.
    fn list_row_at(&self, position: Point<Pixels>) -> Option<i64> {
        let scroll = self.list_scroll.0.borrow();
        let bounds = scroll.base_handle.bounds();
        if !bounds.contains(&position) || self.list_messages.is_empty() {
            return None;
        }
        // The contents hold half the inset above and below the rows; the rows
        // start a whole inset down (see `MESSAGE_LIST_INSET_Y`).
        let inset = px(MESSAGE_LIST_INSET_Y);
        let contents = scroll.last_item_size?.contents.height;
        let row_height = (contents - inset) / self.list_messages.len() as f32;
        let y = position.y - bounds.top() - scroll.base_handle.offset().y - inset;
        let row = (y / row_height).floor();
        if row < 0.0 {
            return None;
        }
        self.list_messages.get(row as usize).map(|m| m.id)
    }

    /// The menu of a list row, with the folders beside it once Move is reached.
    fn render_row_menu(&self, window: &Window, cx: &mut Context<Self>) -> impl IntoElement {
        let Some((menu, ctx)) = self
            .row_menu
            .as_ref()
            .and_then(|menu| Some((menu, self.row_menu_context(menu.id)?)))
        else {
            return div().into_any_element();
        };
        let language = cx.language();
        let root = cx.weak_entity();
        let id = menu.id;
        let mut items = ui::ContextMenu::new();
        // Holding Shift turns Delete into Delete permanently (see `on_modifiers_changed`).
        for group in commands::row_menu_groups(language, &ctx, window.modifiers().shift) {
            for entry in group {
                let command = entry.id;
                let is_move = matches!(command, CommandId::MoveToFolder(_));
                let icon = commands::row_menu_icon(&command, &ctx);
                let icon_dot = commands::row_menu_icon_dot(&command, &ctx);
                let hint = commands::shortcut(&command).map(|(mac, other)| {
                    shortcuts::format_binding(shortcuts::primary_binding(mac, other))
                });
                let on_click = root.clone();
                let run = move |_: &gpui::ClickEvent, window: &mut Window, cx: &mut App| {
                    let _ = on_click.update(cx, |this, cx| {
                        this.run_row_menu_command(id, &command, window, cx)
                    });
                };
                items = match hint {
                    Some(hint) => items.entry_with_key_hint(entry.label, hint, run),
                    None => items.entry(entry.label, run),
                };
                if let Some(icon) = icon {
                    items = items.icon(icon).icon_dot(icon_dot);
                }
                if is_move {
                    let root = root.clone();
                    items = items.submenu(
                        menu.choosing_folder,
                        menu.move_entry_bounds.clone(),
                        move |hovered, _, cx| {
                            let _ = root.update(cx, |this, cx| {
                                this.hover_row_menu_folders(true, hovered, cx)
                            });
                        },
                    );
                }
            }
            items = items.separator();
        }
        let folders = menu
            .move_entry_bounds
            .get()
            .filter(|_| menu.choosing_folder)
            .map(|entry| {
                let (position, corner) =
                    ui::submenu_anchor(entry, window.viewport_size(), window.right_to_left());
                self.render_row_menu_folders(id, &ctx, position, corner, window, cx)
            });
        div()
            .absolute()
            .inset_0()
            .track_focus(&menu.focus)
            .on_key_down(cx.listener(|this, event: &gpui::KeyDownEvent, _, cx| {
                if event.keystroke.key == "escape" {
                    this.row_menu = None;
                    cx.notify();
                }
            }))
            .on_modifiers_changed(cx.listener(|_, _: &gpui::ModifiersChangedEvent, _, cx| {
                cx.notify();
            }))
            .child(Self::render_dropdown(
                "row-menu",
                menu.position,
                items,
                |this, event, window, cx| {
                    this.row_menu = None;
                    // As with a native menu, a right-click on another row moves it there.
                    if event.button == MouseButton::Right {
                        if let Some(id) = this.list_row_at(event.position) {
                            this.open_row_menu(id, event.position, window, cx);
                        }
                    }
                },
                cx,
            ))
            .children(folders)
            .into_any_element()
    }

    /// The folders what the menu of row `id` applies to can move to, as its submenu.
    fn render_row_menu_folders(
        &self,
        id: i64,
        ctx: &CommandContext,
        position: Point<Pixels>,
        corner: Corner,
        window: &Window,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        let root = cx.weak_entity();
        let (on_hover, back) = (root.clone(), root.clone());
        let items = self
            .move_menu_items(ctx, window, cx, move |path, cx| {
                let _ = root.update(cx, |this, cx| this.move_from_row_menu(id, path, cx));
            })
            .on_hover(move |hovered, _, cx| {
                let _ = on_hover.update(cx, |this, cx| {
                    this.hover_row_menu_folders(false, hovered, cx)
                });
            })
            .nested(move |_, cx| {
                let _ = back.update(cx, |this, cx| {
                    if let Some(menu) = &mut this.row_menu {
                        menu.choosing_folder = false;
                    }
                    cx.notify();
                });
            });
        deferred(
            anchored()
                .position(position)
                .anchor(corner)
                .snap_to_window_with_margin(px(8.0))
                .child(
                    div()
                        .debug_selector(|| "row-menu-folders".to_string())
                        .child(items),
                ),
        )
    }

    /// A Move menu: the folders of `ctx`, scrolling past a dozen, with Junk, Trash and
    /// Archive in a block of their own below them, always in view.
    fn move_menu_items(
        &self,
        ctx: &CommandContext,
        window: &Window,
        cx: &App,
        choose: impl Fn(&str, &mut App) + 'static,
    ) -> ui::ContextMenu {
        let (folders, fixed) = commands::split_move_targets(ctx.move_targets(cx.language()));
        let choose = Rc::new(choose);
        let mut items = ui::ContextMenu::new();
        if let Some(scrollbar) = self.move_menu_scrollbar.clone() {
            items = items.scroll_first_section(
                move_menu_visible_folders(window.viewport_size().height, fixed.len()),
                self.move_menu_scroll.clone(),
                scrollbar,
            );
        }
        let add = |items: ui::ContextMenu, (label, path): (SharedString, SharedString)| {
            let choose = choose.clone();
            let icon = mailbox_icon(db_seed::folder_kind_from_path(&path));
            items
                .entry(label, move |_, _, cx| choose(&path, cx))
                .icon(icon)
        };
        for target in folders {
            items = add(items, target);
        }
        items = items.separator();
        for target in fixed {
            items = add(items, target);
        }
        items
    }

    /// A Move menu starts from the top each time it opens.
    fn reset_move_menu_scroll(&self) {
        let open =
            self.move_menu.is_some() || self.row_menu.as_ref().is_some_and(|m| m.choosing_folder);
        if !open && self.move_menu_scroll.offset() != Point::default() {
            self.move_menu_scroll.set_offset(Point::default());
        }
    }

    /// Reply and Delete, centered at the right of a row while the mouse is on it.
    fn render_message_row_actions(
        &self,
        message_id: i64,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        let language = cx.language();
        h_flex()
            .absolute()
            .top_0()
            .bottom_0()
            .right_0()
            // Lined up with the date's right edge (the row's padding).
            .pr_3()
            .gap(px(ROW_ACTION_GAP))
            .items_center()
            .invisible()
            .group_hover(MESSAGE_ROW_GROUP, |style| style.visible())
            .child(Self::icon_button_with_tooltip(
                "row-reply",
                Key::ToolbarReply.tr(language),
                None,
                IconButton::new("row-reply-button", IconName::Reply)
                    .compact()
                    .size(IconSize::Small)
                    .color(Color::Muted)
                    .hover_color(Color::Default)
                    .on_click(cx.listener(move |this, _, window, cx| {
                        // Replying opens the message first, so its body gets
                        // fetched and the reader shows what is being answered.
                        this.select_message_row(message_id, window, cx);
                        this.reply_to_selected(ReplyKind::Reply, window, cx);
                    })),
            ))
            .child(Self::icon_button_with_tooltip(
                "row-delete",
                if self.showing_trash() {
                    Key::CommandDeletePermanent.tr(language)
                } else {
                    Key::CommandDelete.tr(language)
                },
                None,
                IconButton::new("row-delete-button", IconName::Trash)
                    .compact()
                    .size(IconSize::Small)
                    .color(Color::Muted)
                    .hover_color(Color::Danger)
                    .on_click(
                        cx.listener(move |this, event: &gpui::ClickEvent, window, cx| {
                            if event.modifiers().shift {
                                this.confirm_delete_forever(vec![message_id], window, cx);
                            } else {
                                this.delete_row_message(message_id, window, cx);
                            }
                        }),
                    ),
            ))
    }

    // ----- Reading pane ---------------------------------------------------

    /// Privacy affordance shown on the subject line: a red shield whose tooltip
    /// counts the remote images blocked in the message; clicking it offers to load
    /// them (for this message, this session) or always the sender's. A same-sized empty slot is
    /// reserved otherwise, so the header keeps its height.
    fn render_privacy_shield(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let slot = div().flex_shrink_0().size(px(20.0));
        if self.content_blocked_count == 0 {
            return slot.into_any_element();
        }
        let language = cx.language();
        slot.id("privacy-shield")
            .flex()
            .items_center()
            .justify_center()
            .cursor_pointer()
            .tooltip(Tooltip::text(
                Key::BlockedElements
                    .tr(language)
                    .replace("{}", &self.content_blocked_count.to_string()),
            ))
            .on_click(cx.listener(|this, event: &gpui::ClickEvent, _, cx| {
                this.shield_menu = Some(event.position());
                cx.notify();
            }))
            .child(
                Icon::new(IconName::Shield)
                    .size(IconSize::Small)
                    .color(Color::Error),
            )
            .into_any_element()
    }

    /// The reader's find bar: query field, "n of m" count, previous/next and
    /// close. Enter goes to the next match (Shift+Enter: previous), Escape
    /// closes it.
    fn render_find_bar(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let Some(bar) = &self.find_bar else {
            return div().into_any_element();
        };
        let language = cx.language();
        // The bar can stay open across a change of language.
        bar.input.update(cx, |input, _| {
            input.set_placeholder(Key::FindPlaceholder.tr(language));
        });
        let colors = cx.theme().colors();
        let status = if bar.input.read(cx).content().is_empty() {
            String::new()
        } else if bar.count == 0 {
            Key::FindNoMatches.tr(language).to_string()
        } else {
            Key::FindMatches
                .tr(language)
                .replacen("{}", &(bar.current + 1).to_string(), 1)
                .replacen("{}", &bar.count.to_string(), 1)
        };
        h_flex()
            .flex_shrink_0()
            .w_full()
            .px_6()
            .py_1p5()
            .gap_2()
            .items_center()
            .border_b_1()
            .border_color(colors.border)
            .on_key_down(cx.listener(|this, event: &KeyDownEvent, window, cx| {
                match event.keystroke.key.as_str() {
                    "enter" => {
                        let step = if event.keystroke.modifiers.shift {
                            -1
                        } else {
                            1
                        };
                        this.step_find(step, cx);
                        cx.stop_propagation();
                    }
                    "escape" => {
                        this.close_find_bar(window, cx);
                        cx.stop_propagation();
                    }
                    _ => {}
                }
            }))
            .child(
                h_flex()
                    .flex_1()
                    .max_w(px(320.0))
                    .h(px(28.0))
                    .px_2()
                    .gap_1p5()
                    .items_center()
                    .rounded_md()
                    .bg(colors.element_background)
                    .child(
                        Icon::new(IconName::Search)
                            .size(IconSize::Small)
                            .color(Color::Muted),
                    )
                    .child(div().flex_1().min_w_0().child(bar.input.clone())),
            )
            .child(
                Label::new(status)
                    .size(LabelSize::Small)
                    .color(Color::Muted),
            )
            .child(div().flex_1())
            .child(
                IconButton::new("find-previous", IconName::ChevronUp)
                    .on_click(cx.listener(|this, _, _, cx| this.step_find(-1, cx))),
            )
            .child(
                IconButton::new("find-next", IconName::ChevronDown)
                    .on_click(cx.listener(|this, _, _, cx| this.step_find(1, cx))),
            )
            .child(
                IconButton::new("find-close", IconName::Clear)
                    .on_click(cx.listener(|this, _, window, cx| this.close_find_bar(window, cx))),
            )
            .into_any_element()
    }

    /// The reader's context menu (secondary click): copy/select all for text,
    /// open/copy for links. Anchored at the click; any outside click closes it.
    fn render_reader_menu(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let Some((menu, view)) = self.reader_menu.as_ref().zip(self.reader_view.clone()) else {
            return div().into_any_element();
        };
        let language = cx.language();
        let root = cx.weak_entity();
        let close = move |cx: &mut App| {
            let _ = root.update(cx, |this, cx| {
                this.reader_menu = None;
                cx.notify();
            });
        };
        let hint = |source_mac: &str, source_other: &str| {
            crate::shortcuts::format_binding(crate::shortcuts::primary_binding(
                source_mac,
                source_other,
            ))
        };
        let mut items = ui::ContextMenu::new();
        if let Some(link) = menu.hit.link.clone().filter(|link| is_openable_link(link)) {
            let (open_link, copy_link) = (link.clone(), link);
            let (close_open, close_copy) = (close.clone(), close.clone());
            items = items
                .entry(Key::CtxOpenLink.tr(language), move |_, _, cx| {
                    cx.open_url(&open_link);
                    close_open(cx);
                })
                .entry(Key::CtxCopyLink.tr(language), move |_, _, cx| {
                    cx.write_to_clipboard(ClipboardItem::new_string(copy_link.clone()));
                    close_copy(cx);
                })
                .separator();
        }
        if menu.has_selection {
            let (view, close) = (view.clone(), close.clone());
            items = items.entry_with_key_hint(
                Key::CtxCopy.tr(language),
                hint("cmd-c", "ctrl-c"),
                move |_, _, cx| {
                    view.update(cx, |view, cx| view.copy_selection(cx));
                    close(cx);
                },
            );
        }
        let select_close = close.clone();
        items = items.entry_with_key_hint(
            Key::CtxSelectAll.tr(language),
            hint("cmd-a", "ctrl-a"),
            move |_, _, cx| {
                view.update(cx, |view, cx| view.select_all(cx));
                select_close(cx);
            },
        );
        div()
            .absolute()
            .inset_0()
            .occlude()
            .on_any_mouse_down(cx.listener(|this, _, _, cx| {
                this.reader_menu = None;
                cx.notify();
            }))
            .child(deferred(
                anchored()
                    .position(menu.position)
                    .anchor(ui::menu_corner(Corner::TopLeft, cx.right_to_left()))
                    .snap_to_window_with_margin(px(8.0))
                    .child(items),
            ))
            .into_any_element()
    }

    /// "To" / "Cc" lines under the sender (stored display-formatted).
    /// Who a message went to, as in Gmail: first names on one line, with everything
    /// on hover and all the details behind a chevron.
    /// Notes the pointer entering or leaving recipient `ix`. Leaving one only
    /// clears it if it is still the one marked, so moving straight to the next
    /// name doesn't lose that one.
    fn hover_recipient(&mut self, ix: usize, hovered: bool) {
        if hovered {
            self.hovered_recipient = Some(ix);
        } else if self.hovered_recipient == Some(ix) {
            self.hovered_recipient = None;
        }
    }

    fn render_recipients(
        &self,
        message: &MessageDetail,
        cx: &mut Context<Self>,
    ) -> Option<impl IntoElement> {
        let language = cx.language();
        let to = mail_core::parse_address_list(&message.to_addrs).unwrap_or_default();
        let cc = mail_core::parse_address_list(&message.cc_addrs).unwrap_or_default();
        let own_email = self
            .store
            .state()
            .accounts
            .iter()
            .find(|account| account.id == message.account_id)
            .map_or("", |account| account.email.as_str());
        let me = Key::ReaderMe.tr(language);
        let everyone = unique_recipients(to.iter().chain(&cc));
        let count = everyone.len();
        let names = everyone.into_iter().enumerate().map(|(ix, address)| {
            let separator = if ix + 1 < count { "," } else { "" };
            let label = format!("{}{separator}", short_recipient(address, own_email, me));
            // Lit up under the pointer: the address is in its tooltip.
            let color = if self.hovered_recipient == Some(ix) {
                Color::Default
            } else {
                Color::Muted
            };
            div()
                .id(("reader-recipient", ix))
                .cursor_default()
                .tooltip(Tooltip::text(address.display()))
                .on_hover(cx.listener(move |this, hovered: &bool, _, cx| {
                    this.hover_recipient(ix, *hovered);
                    cx.notify();
                }))
                .child(
                    Label::new(label)
                        .size(LabelSize::Small)
                        .color(color)
                        .single_line(),
                )
        });
        let id = message.id;
        let expanded = self.expanded_recipients == Some(id);
        // A header that doesn't parse is still shown as it came.
        let raw = (count == 0)
            .then(|| {
                [message.to_addrs.as_str(), message.cc_addrs.as_str()]
                    .into_iter()
                    .filter(|value| !value.trim().is_empty())
                    .collect::<Vec<_>>()
                    .join(", ")
            })
            .filter(|raw| !raw.is_empty());
        if count == 0 && raw.is_none() {
            return None;
        }
        let detail = |key: Key, list: &[Address]| {
            (!list.is_empty()).then(|| {
                Label::new(key.with(language, &mail_core::format_address_list(list)))
                    .size(LabelSize::Small)
                    .color(Color::Muted)
            })
        };
        Some(
            v_flex()
                .pl(px(40.0))
                .gap_1()
                .child(
                    h_flex()
                        .min_w_0()
                        .flex_wrap()
                        .gap_1()
                        .child(
                            Label::new(Key::ReaderSentTo.tr(language))
                                .size(LabelSize::Small)
                                .color(Color::Muted),
                        )
                        .children(names.collect::<Vec<_>>())
                        .children(raw.map(|raw| {
                            Label::new(raw)
                                .size(LabelSize::Small)
                                .color(Color::Muted)
                                .single_line()
                        }))
                        .when(count > 0, |el| {
                            el.child(
                                h_flex()
                                    .id("reader-recipients-toggle")
                                    .cursor_pointer()
                                    .tooltip(Tooltip::text(Key::ReaderShowDetails.tr(language)))
                                    .on_mouse_down(MouseButton::Left, |_, _, cx| {
                                        cx.stop_propagation()
                                    })
                                    .on_click(cx.listener(move |this, _, _, cx| {
                                        this.expanded_recipients =
                                            (this.expanded_recipients != Some(id)).then_some(id);
                                        cx.notify();
                                    }))
                                    .child(
                                        Icon::new(if expanded {
                                            IconName::ChevronUp
                                        } else {
                                            IconName::ChevronDown
                                        })
                                        .size(IconSize::XSmall)
                                        .color(Color::Muted),
                                    ),
                            )
                        }),
                )
                .when(expanded, |el| {
                    el.children(detail(Key::ReaderTo, &to))
                        .children(detail(Key::ReaderCc, &cc))
                }),
        )
    }

    /// Wrapping row of attachment chips under the reader header: icon by
    /// file family, file name and size. Clicking a chip opens its menu.
    fn render_attachments(&self, cx: &mut Context<Self>) -> Option<impl IntoElement> {
        if self.attachments.is_empty() {
            return None;
        }
        let colors = cx.theme().colors();
        let (chip_bg, chip_border, hover) = (
            colors.element_background,
            colors.border_variant,
            colors.element_hover,
        );
        let language = cx.language();
        Some(h_flex().pl(px(40.0)).flex_wrap().gap_2().children(
            self.attachments.iter().enumerate().map(|(ix, attachment)| {
                let family = attachments::file_family(&attachment.mime_type, &attachment.filename);
                let name = if attachment.filename.trim().is_empty() {
                    attachments::sanitize_filename("")
                } else {
                    attachment.filename.clone()
                };
                let menu_attachment = attachment.clone();
                h_flex()
                    .id(("attachment", ix))
                    .max_w(px(280.0))
                    .h(px(28.0))
                    .px_2()
                    .gap_1p5()
                    .items_center()
                    .rounded_md()
                    .border_1()
                    .border_color(chip_border)
                    .bg(chip_bg)
                    .hover(move |el| el.bg(hover))
                    .cursor_pointer()
                    .child(
                        Icon::new(family.icon())
                            .size(IconSize::Small)
                            .color(Color::Muted),
                    )
                    .child(
                        div()
                            .min_w_0()
                            .flex_shrink()
                            .overflow_hidden()
                            .child(Label::new(name).size(LabelSize::Small).single_line()),
                    )
                    .child(
                        div().flex_shrink_0().child(
                            Label::new(attachments::human_size(attachment.size, language))
                                .size(LabelSize::XSmall)
                                .color(Color::Muted),
                        ),
                    )
                    .child(
                        div().flex_shrink_0().child(
                            Icon::new(IconName::CaretDown)
                                .size(IconSize::XXSmall)
                                .color(Color::Muted),
                        ),
                    )
                    .on_click(cx.listener(move |this, event: &gpui::ClickEvent, _, cx| {
                        this.attachment_menu = Some(AttachmentMenu {
                            position: event.position(),
                            attachment: menu_attachment.clone(),
                        });
                        cx.notify();
                    }))
            }),
        ))
    }

    /// The attachment chip menu: Open, Save As…, Save to Downloads. Anchored
    /// at the click; any outside click closes it.
    fn render_attachment_menu(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let Some(menu) = self.attachment_menu.as_ref() else {
            return div().into_any_element();
        };
        let language = cx.language();
        let root = cx.weak_entity();
        let action = |run: fn(&mut RootView, AttachmentRow, &mut Context<RootView>)| {
            let (root, attachment) = (root.clone(), menu.attachment.clone());
            move |_: &gpui::ClickEvent, _: &mut Window, cx: &mut App| {
                let attachment = attachment.clone();
                let _ = root.update(cx, |this, cx| run(this, attachment, cx));
            }
        };
        let root = root.clone();
        let items = ui::ContextMenu::new()
            .entry(
                Key::AttachmentOpen.tr(language),
                action(Self::open_attachment),
            )
            .separator()
            .entry(
                Key::AttachmentSaveAs.tr(language),
                action(Self::save_attachment_as),
            )
            .entry(
                Key::AttachmentSaveToDownloads.tr(language),
                action(Self::save_attachment_to_downloads),
            )
            .on_close(move |_, cx| {
                let _ = root.update(cx, |this, cx| {
                    this.attachment_menu = None;
                    cx.notify();
                });
            });
        div()
            .absolute()
            .inset_0()
            .occlude()
            .on_any_mouse_down(cx.listener(|this, _, _, cx| {
                this.attachment_menu = None;
                cx.notify();
            }))
            .child(deferred(
                anchored()
                    .position(menu.position)
                    .anchor(ui::menu_corner(Corner::TopLeft, cx.right_to_left()))
                    .snap_to_window_with_margin(px(8.0))
                    .child(items),
            ))
            .into_any_element()
    }

    /// A dropdown over the window at `position`; a mouse-down outside it runs
    /// `on_outside`.
    fn render_dropdown(
        id: &'static str,
        position: Point<Pixels>,
        items: ui::ContextMenu,
        on_outside: impl Fn(&mut Self, &MouseDownEvent, &mut Window, &mut Context<Self>) + 'static,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        let on_outside = Rc::new(on_outside);
        let close = on_outside.clone();
        let root = cx.weak_entity();
        let items = items.on_close(move |window, cx| {
            let _ = root.update(cx, |this, cx| {
                close(this, &MouseDownEvent::default(), window, cx);
                cx.notify();
            });
        });
        // Accounts can have more folders than fit on screen.
        let menu = div()
            .id(id)
            .max_h(px(MENU_MAX_HEIGHT))
            .overflow_y_scroll()
            .occlude()
            .child(items);
        Self::render_menu_backdrop(
            position,
            Corner::TopLeft,
            menu,
            move |this, event, window, cx| on_outside(this, event, window, cx),
            cx,
        )
    }

    /// `menu` with its `corner` at `position`, over a backdrop that takes the clicks
    /// outside it.
    fn render_menu_backdrop(
        position: Point<Pixels>,
        corner: Corner,
        menu: impl IntoElement,
        on_outside: impl Fn(&mut Self, &MouseDownEvent, &mut Window, &mut Context<Self>) + 'static,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        div()
            .absolute()
            .inset_0()
            .occlude()
            .on_any_mouse_down(cx.listener(move |this, event, window, cx| {
                on_outside(this, event, window, cx);
                cx.notify();
            }))
            .child(deferred(
                anchored()
                    .position(position)
                    .anchor(ui::menu_corner(corner, cx.right_to_left()))
                    .snap_to_window_with_margin(px(8.0))
                    .child(menu),
            ))
    }

    /// The filter button's menu; the active filter carries a check mark.
    fn render_filter_menu(
        &self,
        position: Point<Pixels>,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        let language = cx.language();
        let root = cx.weak_entity();
        let mut items = ui::ContextMenu::new();
        for filter in ListFilter::OPTIONS {
            let root = root.clone();
            let choose = move |_: &gpui::ClickEvent, _: &mut Window, cx: &mut App| {
                let _ = root.update(cx, |this, cx| this.set_list_filter(filter, cx));
            };
            let label = filter.label().tr(language);
            items = if filter == self.list_filter {
                items.entry_with_key_hint(label, "✓", choose)
            } else {
                items.entry(label, choose)
            };
        }
        Self::render_dropdown(
            "filter-menu",
            position,
            items,
            |this, _, _, _| this.filter_menu = None,
            cx,
        )
    }

    /// The Move button's menu: the folders the selected message can go to.
    fn render_move_menu(
        &self,
        position: Point<Pixels>,
        window: &Window,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        let root = cx.weak_entity();
        let items = self.move_menu_items(&self.command_context(), window, cx, move |path, cx| {
            let _ = root.update(cx, |this, cx| {
                this.move_menu = None;
                this.move_message_to_folder(path, cx);
            });
        });
        let root = cx.weak_entity();
        let items = items.on_close(move |_, cx| {
            let _ = root.update(cx, |this, cx| {
                this.move_menu = None;
                cx.notify();
            });
        });
        Self::render_menu_backdrop(
            position,
            Corner::TopLeft,
            items,
            |this, _, _, _| this.move_menu = None,
            cx,
        )
    }

    /// Panel above the status bar listing unsent messages with Retry / Edit /
    /// Discard; a mouse-down outside closes it.
    fn render_unsent_panel(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let colors = cx.theme().colors();
        let language = cx.language();
        let root = cx.weak_entity();
        let action = |id: i64, run: fn(&mut RootView, i64, &mut Window, &mut Context<RootView>)| {
            let root = root.clone();
            move |_: &gpui::ClickEvent, window: &mut Window, cx: &mut App| {
                let _ = root.update(cx, |this, cx| run(this, id, window, cx));
            }
        };
        let rows = self
            .store
            .state()
            .unsent
            .iter()
            .enumerate()
            .map(|(ix, item)| {
                let subject = if item.subject.is_empty() {
                    Key::UnsentNoSubject.tr(language).to_string()
                } else {
                    item.subject.clone()
                };
                v_flex()
                    .px_2()
                    .py_1p5()
                    .gap_0p5()
                    .when(ix > 0, |el| el.border_t_1().border_color(colors.border))
                    .child(Label::new(subject).size(LabelSize::Small).single_line())
                    .child(
                        Label::new(Key::QuoteTo.with(language, &item.recipients))
                            .size(LabelSize::XSmall)
                            .color(Color::Muted)
                            .single_line(),
                    )
                    .when_some(item.error.clone(), |el, error| {
                        el.child(
                            Label::new(error)
                                .size(LabelSize::XSmall)
                                .color(Color::Error),
                        )
                    })
                    .when(item.maybe_sent, |el| {
                        el.child(
                            Label::new(Key::UnsentMaybeSent.tr(language))
                                .size(LabelSize::XSmall)
                                .color(Color::Warning),
                        )
                    })
                    .when_some(item.scheduled_at, |el, at| {
                        let when = dates::full_date(at, "", language);
                        el.child(
                            Label::new(Key::NoticeScheduled.tr(language).replace("{}", &when))
                                .size(LabelSize::XSmall)
                                .color(Color::Accent),
                        )
                    })
                    .when(item.retrying, |el| {
                        el.child(
                            Label::new(Key::UnsentRetrying.tr(language))
                                .size(LabelSize::XSmall)
                                .color(Color::Muted),
                        )
                    })
                    .child(
                        h_flex()
                            .pt_1()
                            .gap_1()
                            .justify_end()
                            .child(
                                Button::new(
                                    ("unsent-retry", ix),
                                    if item.scheduled_at.is_some() {
                                        Key::UnsentSendNow.tr(language)
                                    } else {
                                        Key::UnsentRetry.tr(language)
                                    },
                                )
                                .on_click(action(item.id, |this, id, _, cx| {
                                    this.retry_unsent(id, cx)
                                })),
                            )
                            .child(
                                Button::new(("unsent-edit", ix), Key::UnsentEdit.tr(language))
                                    .on_click(action(item.id, Self::edit_unsent)),
                            )
                            .child(
                                Button::new(
                                    ("unsent-discard", ix),
                                    Key::ComposeDiscardButton.tr(language),
                                )
                                .style(ui::ButtonStyle::Ghost)
                                .on_click(action(item.id, Self::discard_unsent)),
                            ),
                    )
            });
        div()
            .absolute()
            .inset_0()
            .occlude()
            .on_any_mouse_down(cx.listener(|this, _, _, cx| {
                this.unsent_panel_open = false;
                cx.notify();
            }))
            .child(
                v_flex()
                    .id("unsent-panel")
                    .occlude()
                    .absolute()
                    .right(px(8.0))
                    .bottom(px(28.0))
                    .w(px(380.0))
                    .max_h(px(420.0))
                    .overflow_y_scroll()
                    .p_1()
                    .bg(colors.elevated_surface_background)
                    .border_1()
                    .border_color(colors.border)
                    .rounded_md()
                    .shadow_lg()
                    .child(
                        div().px_2().py_1().child(
                            Label::new(Key::OutboxTitle.tr(language))
                                .size(LabelSize::Small)
                                .semibold(),
                        ),
                    )
                    .children(rows),
            )
    }

    /// Status bar text for the sync engine (or a recent note, which wins).
    fn sync_status_text(&self, language: Language) -> Option<SharedString> {
        if let Some(note) = &self.status_note {
            return Some(note.clone());
        }
        if let Some((_, error)) = self.account_start_errors.iter().next() {
            let _ = error;
            return Some(Key::StatusAuthFailed.tr(language).into());
        }
        if self.searching_servers() {
            return Some(Key::StatusSearchingServers.tr(language).into());
        }
        if self.search_incomplete() {
            return Some(Key::StatusSearchIncomplete.tr(language).into());
        }
        let status = self.mail.as_ref()?.overall();
        match status {
            OverallStatus::None => None,
            OverallStatus::Syncing => Some(Key::StatusSyncing.tr(language).into()),
            OverallStatus::UpToDate(at) => {
                Some(locale::status_updated_at(language, &dates::clock_time(at)).into())
            }
            OverallStatus::Offline(_) => Some(Key::StatusOffline.tr(language).into()),
            // Checked once more before it is believed (see `sign_in_alert`).
            OverallStatus::AuthFailed(account_id) if self.sign_in_alerts.rechecking(account_id) => {
                Some(Key::StatusSyncing.tr(language).into())
            }
            OverallStatus::AuthFailed(account_id) => {
                let email = self
                    .store
                    .state()
                    .accounts
                    .iter()
                    .find(|account| account.id == account_id)
                    .map(|account| account.email.as_str())
                    .unwrap_or_default();
                Some(Key::StatusAuthFailed.with(language, &email).into())
            }
            OverallStatus::Error(_) => Some(Key::StatusSyncError.tr(language).into()),
        }
    }

    /// Shown instead of the list and reader while no account exists.
    fn render_welcome(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let colors = cx.theme().colors();
        let language = cx.language();
        v_flex()
            .flex_1()
            .min_w_0()
            .h_full()
            .bg(colors.background)
            .items_center()
            .justify_center()
            .gap_3()
            .child(
                Icon::new(IconName::Account)
                    .size(IconSize::Medium)
                    .color(Color::Muted),
            )
            .child(
                Label::new(Key::WelcomeTitle.tr(language))
                    .size(LabelSize::Large)
                    .bold(),
            )
            .child(
                Label::new(Key::WelcomeBody.tr(language))
                    .size(LabelSize::Small)
                    .color(Color::Muted),
            )
            .child(
                Button::new("welcome-add-account", Key::AddAccount.tr(language))
                    .style(ui::ButtonStyle::Filled)
                    .on_click(cx.listener(|this, _, window, cx| {
                        this.open_settings_section(SettingsSection::Accounts, window, cx);
                    })),
            )
    }

    /// Asks, off the UI thread, whether the message shown has a verified brand
    /// logo (see `brand_logos`); the initial shows meanwhile, and stays if not.
    fn request_brand_logo(&mut self, cx: &mut Context<Self>) {
        let Some((id, email)) = self
            .reader_detail()
            .map(|message| (message.id, message.sender_email.clone()))
        else {
            return;
        };
        if !self.brand_logos.needs_request(id) {
            return;
        }
        self.brand_logos.request(id, &email, |incoming| {
            cx.spawn(async move |this, cx| {
                while let Ok((id, finding)) = incoming.recv().await {
                    let alive = this.update(cx, |this, cx| {
                        if this.brand_logos.receive(id, finding) {
                            cx.notify();
                        }
                    });
                    if alive.is_err() {
                        return;
                    }
                }
            })
            .detach();
        });
    }

    fn render_reader(&mut self, cx: &mut Context<Self>) -> impl IntoElement {
        self.request_brand_logo(cx);
        let reader_area_focus = self.ensure_reader_area_focus(cx);
        let colors = cx.theme().colors();
        let bg = colors.background;
        let border = colors.border;
        // The thumb must show on the page's color, not the app's.
        let thumb = if self.reader_white_background {
            let light = theme::Theme::light();
            let colors = light.colors();
            (colors.scrollbar_thumb, colors.scrollbar_thumb_hover)
        } else {
            (colors.scrollbar_thumb, colors.scrollbar_thumb_hover)
        };

        let Some(message) = self.reader_detail() else {
            let language = cx.language();
            return v_flex()
                .flex_1()
                .min_w_0()
                .h_full()
                .bg(bg)
                .items_center()
                .justify_center()
                .child(
                    div()
                        .text_size(ui::ui_text_size(10.0))
                        .text_color(colors.text_muted)
                        .child(Key::ReaderNoSelection.tr(language)),
                )
                .into_any_element();
        };

        let initial = message.sender.chars().next().unwrap_or('?');

        // Fixed header (does not scroll with the body, so it stays put while the
        // content scrolls vertically or horizontally).
        let header = v_flex()
            .flex_shrink_0()
            .w_full()
            .px_6()
            .py_2p5()
            .gap_2()
            .border_b_1()
            .border_color(border)
            .child(
                h_flex()
                    .w_full()
                    .gap_2()
                    .items_center()
                    .child(
                        div().flex_1().min_w_0().child(
                            Label::new(message.subject.clone())
                                .size(LabelSize::Large)
                                .bold()
                                .single_line(),
                        ),
                    )
                    // Last: the shield's slot is there even when empty.
                    .child(self.render_privacy_shield(cx))
                    .children(self.render_reader_zoom(cx)),
            )
            // The recipients line follows the sender's two lines with no gap, so the
            // three read as one block with even spacing.
            .child(
                v_flex()
                    .child(
                        h_flex()
                            .gap_2p5()
                            .items_center()
                            .child(
                                ui::Avatar::new(initial)
                                    .size(px(30.0))
                                    .logo(self.brand_logos.logo(message.id)),
                            )
                            .child(
                                v_flex()
                                    .flex_1()
                                    .min_w_0()
                                    .child(
                                        Label::new(message.sender.clone())
                                            .weight(FontWeight::SEMIBOLD)
                                            .single_line(),
                                    )
                                    .child(
                                        h_flex()
                                            .gap_2()
                                            .child(
                                                div().min_w_0().child(
                                                    Label::new(message.sender_email.clone())
                                                        .size(LabelSize::Small)
                                                        .color(Color::Muted)
                                                        .single_line(),
                                                ),
                                            )
                                            .children(self.render_unsubscribe(message, cx)),
                                    ),
                            )
                            .child(
                                Label::new(dates::full_date(
                                    message.date_ts,
                                    &message.received_at,
                                    cx.language(),
                                ))
                                .size(LabelSize::Small)
                                .color(Color::Muted),
                            ),
                    )
                    .children(self.render_recipients(message, cx)),
            )
            .children(self.render_attachments(cx));
        let conversation = self.render_conversation(cx);

        let loading_body = message.body_state == storage::BODY_STATE_HEADERS;
        // A quick background build keeps the previous page until the new one swaps in.
        let preparing = self.reader_preparing && self.reader_placeholder;
        let language = cx.language();
        // The body is rendered natively by `html_view` (scrolls on both axes;
        // laid out at the pane width).
        let scrollbars = self
            .reader_view
            .as_ref()
            .filter(|_| !loading_body && !preparing)
            .map(|view| view.read(cx).scroll_handle().clone())
            .into_iter()
            .flat_map(|handle| {
                let vertical = self
                    .reader_v_scrollbar
                    .clone()
                    .map(|state| Scrollbar::vertical(state, handle.clone()));
                let horizontal = self
                    .reader_h_scrollbar
                    .clone()
                    .map(|state| Scrollbar::horizontal(state, handle));
                vertical
                    .into_iter()
                    .chain(horizontal)
                    .map(move |bar| bar.always_visible().thumb_colors(thumb.0, thumb.1))
            })
            .collect::<Vec<_>>();
        let body_area = div()
            .relative()
            .flex_1()
            .min_h_0()
            .min_w_0()
            // A click in the body (to select its text) takes the focus from the
            // list: the message keeps its keys there. Not under a menu, which
            // leaves the focus in the body: its keys would act behind it.
            .track_focus(&reader_area_focus)
            .when(!self.menu_open(), |el| {
                el.key_context(shortcuts::MESSAGE_READER_CONTEXT)
            })
            .map(|el| Self::on_message_key_actions(el, cx))
            // Match the forced-white page so no themed background shows at
            // sub-pixel edges.
            .when(self.reader_white_background, |el| el.bg(gpui::white()))
            .when(loading_body || preparing, |el| {
                let text = if loading_body {
                    Key::ReaderLoadingBody
                } else {
                    Key::ReaderPreparingBody
                };
                el.flex().items_center().justify_center().child(
                    Label::new(text.tr(language))
                        .size(LabelSize::Small)
                        .color(Color::Muted),
                )
            })
            .when(!loading_body && !preparing, |el| {
                el.when_some(self.reader_view.clone(), |el, view| el.child(view))
            })
            // The page kept while the next message builds is the previous message's:
            // its links and text must not act under the new header.
            .when(self.reader_page_is_stale(), |el| {
                el.child(div().absolute().inset_0().occlude())
                    // Nor its keys: Copy and Select All would take the old text.
                    .capture_action(|_: &html_view::element::Copy, _, cx| cx.stop_propagation())
                    .capture_action(|_: &html_view::element::SelectAll, _, cx| {
                        cx.stop_propagation()
                    })
            })
            .children(scrollbars);

        let reader = v_flex()
            .flex_1()
            .min_w_0()
            .h_full()
            .bg(bg)
            .children(conversation)
            .child(header)
            .when(self.reader_notice.is_some(), |el| {
                el.child(self.render_reader_notice(cx))
            })
            .when(self.find_bar.is_some(), |el| {
                el.child(self.render_find_bar(cx))
            })
            .child(body_area);
        if self.multi_selection.is_empty() {
            return reader.into_any_element();
        }
        self.render_selection_stack(reader, cx).into_any_element()
    }

    /// The messages of the open conversation, oldest first; a click shows one.
    fn render_conversation(&self, cx: &mut Context<Self>) -> Option<impl IntoElement> {
        if self.open_conversation.is_empty() {
            return None;
        }
        let colors = cx.theme().colors();
        let (border, hover, selected) =
            (colors.border, colors.element_hover, colors.element_selected);
        let language = cx.language();
        let open = self.open_message_id();
        let rows = self.open_conversation.iter().map(|message| {
            let id = message.id;
            let is_open = open == Some(id);
            let weight = if message.unread {
                FontWeight::SEMIBOLD
            } else {
                FontWeight::NORMAL
            };
            let in_trash =
                storage::message_has_folder(&message.folders_csv, storage::system::TRASH);
            h_flex()
                .id(("conversation-message", id as u64))
                .group(CONVERSATION_ROW_GROUP)
                .w_full()
                .flex_shrink_0()
                .h(px(CONVERSATION_ROW_HEIGHT))
                .px_2()
                .gap_2()
                .rounded_md()
                .cursor_pointer()
                .when(is_open, |el| el.bg(selected))
                .when(!is_open, |el| el.hover(move |el| el.bg(hover)))
                .on_click(cx.listener(move |this, _, _, cx| {
                    this.open_conversation_message(id, cx);
                }))
                .child(
                    div().w(px(130.0)).flex_shrink_0().child(
                        Label::new(message.sender.clone())
                            .size(LabelSize::Small)
                            .weight(weight)
                            .single_line(),
                    ),
                )
                .child(
                    div().flex_1().min_w_0().child(
                        Label::new(message.preview.clone())
                            .size(LabelSize::Small)
                            .color(Color::Muted)
                            .single_line(),
                    ),
                )
                .when(message.has_attachment, |el| {
                    el.child(
                        Icon::new(IconName::Attachment)
                            .size(IconSize::XSmall)
                            .color(Color::Muted),
                    )
                })
                .child(
                    Label::new(dates::list_date(
                        message.date_ts,
                        &message.received_at,
                        language,
                    ))
                    .size(LabelSize::XSmall)
                    .color(Color::Muted),
                )
                .when(!in_trash, |el| {
                    el.child(
                        div()
                            .invisible()
                            .group_hover(CONVERSATION_ROW_GROUP, |style| style.visible())
                            .child(Self::icon_button_with_tooltip(
                                "conversation-delete",
                                Key::ConversationDeleteMessage.tr(language),
                                None,
                                IconButton::new("conversation-delete-button", IconName::Trash)
                                    .compact()
                                    .size(IconSize::XSmall)
                                    .color(Color::Muted)
                                    .hover_color(Color::Danger)
                                    .on_click(cx.listener(move |this, _, _, cx| {
                                        cx.stop_propagation();
                                        this.delete_from_conversation(id, cx);
                                    })),
                            )),
                    )
                })
        });
        Some(
            v_flex()
                .id("conversation")
                .flex_shrink_0()
                .w_full()
                .max_h(px(CONVERSATION_ROW_HEIGHT * CONVERSATION_ROWS_SHOWN))
                .overflow_y_scroll()
                .track_scroll(&self.conversation_scroll)
                .px_4()
                .py_1()
                .border_b_1()
                .border_color(border)
                .children(rows),
        )
    }

    /// Reader pane for a multiple selection, as in macOS Mail: the message on a
    /// sheet, the other selected messages as sheets askew behind it, and the
    /// actions that apply to all of them floating on its top edge. GPUI can't
    /// rotate text, so only the sheets behind are tilted.
    fn render_selection_stack(
        &self,
        reader: impl IntoElement,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        const ACTIONS_OVERLAP: f32 = 15.0;
        const SHADOW_OFFSET: f32 = 4.0;

        let colors = cx.theme().colors();
        let (bg, border, surface) = (colors.background, colors.border, colors.surface_background);
        // Stand out from the pane: the page's color, or a lighter surface on a dark
        // page.
        let sheet_fill = if self.reader_white_background {
            gpui::white()
        } else {
            colors.element_active
        };
        let sheet_edge = colors.text_disabled;
        let language = cx.language();
        let count = self.multi_selection.len();
        let in_trash = self.showing_trash();
        let movable = self.command_context().selection_movable();
        let bulk = self.bulk_selection().unwrap_or_default();
        let (has_unread, all_starred) = (bulk.has_unread, bulk.all_starred);
        let tilts: Vec<f32> = SHEET_TILTS.iter().copied().take(count - 1).collect();
        let sheets = canvas(
            |_, _, _| {},
            move |bounds, _, window, _| {
                let margin = point(
                    bounds.size.width * STACK_MARGIN,
                    bounds.size.height * STACK_MARGIN,
                );
                let sheet =
                    Bounds::from_corners(bounds.origin + margin, bounds.bottom_right() - margin);
                for degrees in tilts.into_iter().rev() {
                    let corners = sheet_corners(sheet, degrees);
                    let outline = |mut builder: PathBuilder, shift: f32| {
                        let at = |corner: Point<Pixels>| corner + point(px(shift), px(shift));
                        builder.move_to(at(corners[0]));
                        for corner in &corners[1..] {
                            builder.line_to(at(*corner));
                        }
                        builder.close();
                        builder.build()
                    };
                    if let Ok(path) = outline(PathBuilder::fill(), SHADOW_OFFSET) {
                        window.paint_path(path, gpui::black().opacity(0.25));
                    }
                    if let Ok(path) = outline(PathBuilder::fill(), 0.0) {
                        window.paint_path(path, sheet_fill);
                    }
                    if let Ok(path) = outline(PathBuilder::stroke(px(1.0)), 0.0) {
                        window.paint_path(path, sheet_edge);
                    }
                }
            },
        )
        .absolute()
        .size_full();

        let action = |id: &'static str,
                      icon: IconName,
                      label: Key,
                      run: fn(&mut Self, &mut Context<Self>),
                      cx: &mut Context<Self>| {
            Self::icon_button_with_tooltip(
                id,
                label.tr(language),
                None,
                IconButton::new(id, icon)
                    .size(IconSize::Small)
                    .on_click(cx.listener(move |this, _, _, cx| run(this, cx))),
            )
        };
        let actions = h_flex()
            .h(px(ACTIONS_OVERLAP * 2.0))
            .px_3()
            .gap_1()
            .occlude()
            .rounded_full()
            .border_1()
            .border_color(border)
            .bg(surface)
            .shadow_md()
            .child(
                div().pr_1().child(
                    Label::new(locale::messages_selected(language, self.selected_count()))
                        .size(LabelSize::Small)
                        .color(Color::Muted),
                ),
            )
            .when(in_trash, |el| {
                el.child(action(
                    "bulk-restore",
                    IconName::Inbox,
                    Key::CommandRestore,
                    Self::restore_message,
                    cx,
                ))
                .child(Self::icon_button_with_tooltip(
                    "bulk-delete-forever",
                    Key::CommandDeletePermanent.tr(language),
                    None,
                    IconButton::new("bulk-delete-forever", IconName::Trash)
                        .size(IconSize::Small)
                        .color(Color::Danger)
                        .on_click(cx.listener(|this, _, window, cx| {
                            this.confirm_delete_forever(this.selected_ids(), window, cx);
                        })),
                ))
            })
            .when(!in_trash, |el| {
                el.child(Self::icon_button_with_tooltip(
                    "bulk-trash",
                    Key::CommandDelete.tr(language),
                    None,
                    IconButton::new("bulk-trash", IconName::Trash)
                        .size(IconSize::Small)
                        .color(Color::Danger)
                        .on_click(cx.listener(|this, event: &gpui::ClickEvent, window, cx| {
                            if event.modifiers().shift {
                                this.confirm_delete_forever(this.selected_ids(), window, cx);
                            } else {
                                this.delete_message_to_trash(cx);
                            }
                        })),
                ))
                .when(movable, |el| {
                    el.child(action(
                        "bulk-archive",
                        IconName::Archive,
                        Key::CommandArchive,
                        Self::archive_message,
                        cx,
                    ))
                    .child(action(
                        "bulk-junk",
                        IconName::Junk,
                        Key::CommandMarkJunk,
                        Self::mark_message_junk,
                        cx,
                    ))
                })
                .child(action(
                    "bulk-star",
                    star_icon(all_starred),
                    if all_starred {
                        Key::CommandUnflag
                    } else {
                        Key::CommandFlag
                    },
                    Self::toggle_message_flag,
                    cx,
                ))
                .child(Self::icon_button_with_tooltip(
                    "bulk-read",
                    if has_unread {
                        Key::CommandMarkRead
                    } else {
                        Key::CommandMarkUnread
                    }
                    .tr(language),
                    None,
                    IconButton::new("bulk-read", IconName::Mail)
                        .size(IconSize::Small)
                        .dot(!has_unread)
                        .on_click(cx.listener(|this, _, _, cx| this.toggle_message_read(cx))),
                ))
                .when(movable, |el| {
                    el.child(Self::icon_button_with_tooltip(
                        "bulk-move",
                        Key::ToolbarMove.tr(language),
                        None,
                        IconButton::new("bulk-move", IconName::Folder)
                            .opens_menu()
                            .size(IconSize::Small)
                            .on_click(cx.listener(|this, event: &gpui::ClickEvent, _, cx| {
                                this.move_menu = Some(event.position());
                                cx.notify();
                            })),
                    ))
                })
            });

        div()
            .relative()
            .flex_1()
            .min_w_0()
            .h_full()
            .bg(bg)
            // In a tall, narrow pane the tilted corners must not reach the list.
            .overflow_hidden()
            .child(sheets)
            .child(
                v_flex()
                    .absolute()
                    .top(relative(STACK_MARGIN))
                    .bottom(relative(STACK_MARGIN))
                    .left(relative(STACK_MARGIN))
                    .right(relative(STACK_MARGIN))
                    .overflow_hidden()
                    .rounded_md()
                    .border_1()
                    .border_color(border)
                    .shadow_xl()
                    .child(reader),
            )
            .child(
                h_flex()
                    .absolute()
                    .top(relative(STACK_MARGIN))
                    .mt(px(-ACTIONS_OVERLAP))
                    .left_0()
                    .right_0()
                    .justify_center()
                    .child(actions),
            )
    }

    // ----- Status bar -----------------------------------------------------

    /// An update that needs the user (see `auto_update_ui::indicator`): restart
    /// to run it, or open Settings ▸ General for the rest.
    fn render_update_indicator(
        &self,
        language: Language,
        cx: &mut Context<Self>,
    ) -> Option<impl IntoElement> {
        let updater = crate::auto_update_ui::AutoUpdater::get(cx)?;
        let indicator = crate::auto_update_ui::indicator(updater.read(cx).status())?;
        Some(
            div()
                .id("update-status")
                .cursor_pointer()
                .child(
                    Label::new(indicator.label().tr(language))
                        .size(LabelSize::XSmall)
                        .color(Color::Accent),
                )
                .on_click(cx.listener(move |this, _, window, cx| match indicator {
                    crate::auto_update_ui::Indicator::Restart => {
                        crate::auto_update_ui::restart(cx);
                    }
                    _ => this.open_settings(window, cx),
                })),
        )
    }

    fn render_status_bar(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let update_indicator = self.render_update_indicator(cx.language(), cx);
        let colors = cx.theme().colors();
        let language = cx.language();
        let total_unread = self
            .store
            .state()
            .counts
            .global_unread(GlobalMailbox::Inbox);
        let total_messages = self
            .store
            .state()
            .counts
            .messages
            .unwrap_or(self.list_messages.len());
        let scheduled = self
            .store
            .state()
            .unsent
            .iter()
            .filter(|item| item.scheduled_at.is_some())
            .count();
        let failed = self.store.state().unsent.len() - scheduled;
        // A note just made is shown over everything; a lost sign-in over the sync state.
        let sign_in = self
            .status_note
            .is_none()
            .then(|| self.sign_in_status(language))
            .flatten();
        let sync_status = sign_in
            .is_none()
            .then(|| self.sync_status_text(language))
            .flatten();
        let left_status = if self.search_is_active(cx) {
            locale::status_search_counts(
                language,
                self.store.state().accounts.len(),
                self.list_messages.len(),
                total_messages,
            )
        } else {
            locale::status_counts(
                language,
                self.store.state().accounts.len(),
                self.mailbox_message_count(),
            )
        };
        h_flex()
            .relative()
            .h(px(24.0))
            .w_full()
            .flex_shrink_0()
            .px_3()
            .gap_2()
            .bg(colors.status_bar_background)
            .border_t_1()
            .border_color(colors.border)
            .justify_between()
            .child(
                Label::new(left_status)
                    .size(LabelSize::XSmall)
                    .color(Color::Muted),
            )
            .child(
                h_flex()
                    .gap_3()
                    .children(update_indicator)
                    .children(
                        [
                            (
                                failed > 0,
                                "unsent-status",
                                locale::status_unsent(language, failed),
                                Color::Warning,
                            ),
                            (
                                scheduled > 0,
                                "scheduled-status",
                                locale::status_scheduled(language, scheduled),
                                Color::Muted,
                            ),
                        ]
                        .into_iter()
                        .filter(|(shown, ..)| *shown)
                        .map(|(_, id, text, color)| {
                            div()
                                .id(id)
                                .cursor_pointer()
                                .child(Label::new(text).size(LabelSize::XSmall).color(color))
                                .on_click(cx.listener(|this, _, _, cx| {
                                    this.toggle_unsent_panel(cx);
                                }))
                        })
                        .collect::<Vec<_>>(),
                    )
                    // An account that lost its sign-in says so in red until it's fixed,
                    // and opens its dialog: trying the same again can't help.
                    .when_some(sign_in, |this, (account_id, text)| {
                        this.child(
                            h_flex()
                                .id("sign-in-status")
                                .debug_selector(|| "sign-in-status".into())
                                .gap_1()
                                .cursor_pointer()
                                .child(
                                    Icon::new(IconName::Warning)
                                        .size(IconSize::XSmall)
                                        .color(Color::Error),
                                )
                                .child(Label::new(text).size(LabelSize::XSmall).color(Color::Error))
                                .on_click(cx.listener(move |this, _, window, cx| {
                                    this.open_reconnect(account_id, window, cx)
                                })),
                        )
                    })
                    // Clicking it is "Get mail": offline, the quickest way to try again.
                    .when_some(sync_status, |this, text| {
                        this.child(
                            div()
                                .id("sync-status")
                                .cursor_pointer()
                                .child(Label::new(text).size(LabelSize::XSmall).color(Color::Muted))
                                .on_click(cx.listener(|this, _, _, cx| this.sync_now(cx))),
                        )
                    })
                    .child(
                        Label::new(locale::status_unread(language, total_unread))
                            .size(LabelSize::XSmall)
                            .color(Color::Muted),
                    ),
            )
            // Hovered link URL, centered over the bar (a chip-colored backing
            // keeps it legible above the side counters when it gets long).
            .when(!self.hovered_link.is_empty(), |this| {
                this.child(
                    div()
                        .absolute()
                        .inset_0()
                        .flex()
                        .items_center()
                        .justify_center()
                        .child(
                            div()
                                .max_w(px(560.0))
                                .px_2()
                                .bg(colors.status_bar_background)
                                .child(
                                    Label::new(self.hovered_link.clone())
                                        .size(LabelSize::XSmall)
                                        .color(Color::Muted)
                                        .single_line(),
                                ),
                        ),
                )
            })
    }
}

impl Render for RootView {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        // Until the window has settled at its final size (Windows maximize-on-open
        // is asynchronous; see `content_ready`), show only a full-size background.
        // Laying the real UI out against the not-yet-grown viewport would size it
        // to the small base bounds and leave the maximized window mostly empty.
        if !self.content_ready {
            return div()
                .size_full()
                .bg(cx.theme().colors().background)
                .into_any_element();
        }

        static FIRST_READY_FRAME: std::sync::OnceLock<()> = std::sync::OnceLock::new();
        if FIRST_READY_FRAME.set(()).is_ok() {
            crate::startup::log_milestone("first ready frame");
        }

        if window.is_window_active()
            && app_menus::active_menu_surface(cx) != app_menus::MenuSurface::Main
        {
            self.sync_app_menus(cx);
        }

        if self.onboarding_active() {
            return self.render_onboarding(window, cx);
        }

        if self.open_update_dialog(cx).is_some() {
            self.close_menus_under_dialog();
        }
        self.sync_row_menu(window, cx);
        self.reset_move_menu_scroll();
        // Make sure the scrollbar state entities exist before the panels render.
        self.ensure_scrollbar_states(cx);
        self.ensure_search_input(cx.language(), window, cx);
        self.sync_search_growth(window, cx);
        if self.command_palette_focus_pending {
            self.command_palette_focus_pending = false;
            if let Some(input) = self
                .command_palette
                .as_ref()
                .and_then(|palette| palette.input.clone())
            {
                let focus_handle = input.read(cx).focus_handle(cx);
                window.defer(cx, move |window, _| {
                    window.focus(&focus_handle);
                });
            }
        }
        if !self.search_is_compact() {
            self.search_force_expanded = false;
        }
        // Keep the reader document in sync with the selection and theme.
        self.sync_reader(window, cx);
        // After the reader is in sync: whether its page is drawn this frame.
        if let Some(focus) = self.misplaced_focus(window, cx) {
            window.defer(cx, move |window, _| window.focus(&focus));
        }

        let background = cx.theme().colors().background;
        let text = cx.theme().colors().text;
        let scrim = cx.theme().colors().elevated_surface_background;

        // Reconcile responsive state with the live window width before laying out.
        self.sync_layout(window.viewport_size().width);

        // Persist (debounced) the maximize state and, while *not* maximized, the
        // window position/size. When maximized we deliberately keep the previous
        // (restore) bounds so the full-screen frame is never persisted. Skipped
        // entirely until persistence is armed, so startup never overwrites the
        // saved layout.
        if self.persist_ready {
            let maximized = window.is_maximized();
            let mut changed = maximized != self.maximized;
            self.maximized = maximized;
            if let WindowBounds::Windowed(bounds) = window.window_bounds() {
                if maximized {
                    // Capture the maximized frame so we can reopen directly at it,
                    // while keeping the restore (non-maximized) bounds untouched.
                    if bounds.origin != self.max_origin || bounds.size != self.max_size {
                        self.max_origin = bounds.origin;
                        self.max_size = bounds.size;
                        changed = true;
                    }
                } else if bounds.origin != self.window_origin || bounds.size != self.window_size {
                    self.window_origin = bounds.origin;
                    self.window_size = bounds.size;
                    changed = true;
                }
            }
            if changed {
                self.request_save(cx);
            }
        }

        let docked_sidebar = self.show_sidebar && !self.narrow;
        let floating_sidebar = self.show_sidebar && self.narrow;

        let mut row = h_flex()
            .flex_1()
            .min_h_0()
            .w_full()
            .on_drag_move(
                cx.listener(|this, event: &DragMoveEvent<ResizeDrag>, _, cx| {
                    let ResizeDrag(handle) = *event.drag(cx);
                    let total = event.bounds.size.width;
                    let x = if cx.right_to_left() {
                        event.bounds.right() - event.event.position.x
                    } else {
                        event.event.position.x - event.bounds.left()
                    };
                    this.resize(handle, x, total);
                    this.request_save(cx);
                    cx.notify();
                }),
            );
        if docked_sidebar {
            row = row.child(self.cached_pane(PaneKind::Sidebar, cx));
        }
        row = if self.store.state().accounts.is_empty() {
            row.child(self.render_welcome(cx))
        } else {
            row.child(self.cached_pane(PaneKind::MessageList, cx))
                .child(self.render_reader(cx))
        };

        let body = if floating_sidebar {
            // Wrap the columns so the sidebar can float on top. The scrim and the
            // floating sidebar both occlude the mouse so hovering them never
            // reaches the columns beneath.
            v_flex()
                .relative()
                .flex_1()
                .min_h_0()
                .w_full()
                .child(row)
                .child(
                    div()
                        .id("sidebar-scrim")
                        .absolute()
                        .inset_0()
                        .occlude()
                        .bg(scrim.opacity(0.4))
                        .on_click(cx.listener(|this, _, _, cx| {
                            this.show_sidebar = false;
                            cx.notify();
                        })),
                )
                .child(
                    div()
                        .absolute()
                        .top_0()
                        .left_0()
                        .h_full()
                        .occlude()
                        .child(self.cached_pane(PaneKind::Sidebar, cx)),
                )
                .into_any_element()
        } else {
            row.into_any_element()
        };

        let content = v_flex()
            .size_full()
            .bg(background)
            .text_color(text)
            .font_family("Helvetica")
            .on_action(cx.listener(|this, _: &FindInMessage, window, cx| {
                this.open_find_bar(window, cx);
            }))
            .on_action(cx.listener(|this, _: &ToggleCommandPalette, window, cx| {
                this.toggle_command_palette(window, cx);
            }))
            .on_drag_move(|event: &DragMoveEvent<DraggedMessages>, window, cx| {
                let dragged = event.drag(cx).clone();
                dragged.update_cursor(event.event.position, window, cx);
            })
            .capture_action(cx.listener(|this, _: &FocusNext, _, cx| {
                if this.palette_traps_tab() {
                    cx.stop_propagation();
                }
            }))
            .capture_action(cx.listener(|this, _: &FocusPrevious, _, cx| {
                if this.palette_traps_tab() {
                    cx.stop_propagation();
                }
            }))
            .capture_any_mouse_down(cx.listener(|this, _: &MouseDownEvent, window, cx| {
                this.blur_search_if_focused(window, cx);
            }))
            .child(self.render_toolbar(window, cx))
            .child(body)
            .child(self.render_status_bar(cx))
            .when(self.reader_menu.is_some(), |el| {
                el.child(self.render_reader_menu(cx))
            })
            .when(self.reader_zoom_menu.is_some(), |el| {
                el.child(self.render_reader_zoom_menu(cx))
            })
            .when(self.attachment_menu.is_some(), |el| {
                el.child(self.render_attachment_menu(cx))
            })
            .when_some(self.filter_menu, |el, position| {
                el.child(self.render_filter_menu(position, cx))
            })
            .when_some(self.move_menu, |el, position| {
                el.child(self.render_move_menu(position, window, cx))
            })
            .when_some(self.shield_menu, |el, position| {
                el.child(self.render_shield_menu(position, cx))
            })
            .when(self.folder_menu.is_some(), |el| {
                el.child(self.render_folder_menu(cx))
            })
            .when(self.folder_dialog.is_some(), |el| {
                el.child(self.render_folder_dialog(cx))
            })
            .when(self.row_menu.is_some(), |el| {
                el.child(self.render_row_menu(window, cx))
            })
            .when_some(self.undo.notice(), |el, notice| {
                el.child(self.render_notice(notice, cx))
            })
            .when(self.unsent_panel_open, |el| {
                el.child(self.render_unsent_panel(cx))
            })
            .when(
                self.command_palette
                    .as_ref()
                    .is_some_and(|palette| palette.open),
                |el| {
                    if let Some((entries, selected_ix, input)) =
                        self.command_palette_render_args(cx)
                    {
                        el.child(command_palette_overlay::render_command_palette(
                            cx,
                            entries,
                            selected_ix,
                            input,
                        ))
                    } else {
                        el
                    }
                },
            )
            // Over everything: it waits for an answer.
            .children(self.open_update_dialog(cx))
            .into_any_element();

        // Linux CSD: wrap with shadow/resize chrome when the compositor granted
        // client-side decorations (requested in `main` via WindowOptions).
        crate::window_frame::wrap_client_decorations(content, window, cx.theme().colors().border)
    }
}

/// The command palette may only be opened while the main window is key.
pub(crate) fn can_open_command_palette(main_window_active: bool) -> bool {
    main_window_active
}

/// The question before deleting `count` messages for good: Delete Permanently in red
/// (the destructive level), Cancel. Answers with the index of the button.
fn ask_delete_forever(
    count: usize,
    window: &mut Window,
    cx: &mut App,
) -> impl std::future::Future<Output = Option<usize>> {
    let language = cx.language();
    let answer = window.prompt(
        ui::prompt::DESTRUCTIVE,
        &locale::delete_forever_confirm(language, count),
        None,
        &[
            gpui::PromptButton::new(Key::CommandDeletePermanent.tr(language)),
            gpui::PromptButton::cancel(Key::AccountCancel.tr(language)),
        ],
        cx,
    );
    async move { answer.await.ok() }
}

#[cfg(test)]
impl RootView {
    /// A view on an empty database, as on a first launch.
    fn dragged_messages_of(&self, id: i64) -> Option<DraggedMessages> {
        let message = self.list_messages.iter().find(|message| message.id == id)?;
        self.dragged_messages(message, self.selection_drag().as_ref())
    }

    pub(crate) fn status_note_for_tests(&self) -> Option<&SharedString> {
        self.status_note.as_ref()
    }

    pub(crate) fn compose_window_for_tests(&self) -> Option<WindowHandle<ComposeView>> {
        self.compose_windows.last().copied()
    }

    /// Drops the read signatures, as a failed read leaves them.
    pub(crate) fn forget_signatures_for_tests(&mut self) {
        self.store.forget_signatures();
    }

    /// Leaves an account as one whose password isn't in the keychain.
    pub(crate) fn fail_account_start_for_tests(&mut self, account_id: i64) {
        self.account_start_errors
            .insert(account_id, StartError::MissingSecret);
    }

    /// A mail service with no workers yet, so accounts can be started.
    pub(crate) fn run_mail_for_tests(&mut self) {
        let (service, _) = MailService::new(self.store.path().to_path_buf());
        self.mail = Some(service);
    }

    pub(crate) fn settings_window_for_tests(&self) -> Option<WindowHandle<SettingsView>> {
        self.settings_window
    }

    pub(crate) fn for_tests(path: &std::path::Path) -> Self {
        Self::new_with_database(Config::default(), path, false)
    }

    pub(crate) fn onboarding_view(&self) -> Option<Entity<crate::onboarding::OnboardingView>> {
        self.onboarding.clone()
    }

    pub(crate) fn persisted_onboarding_completed(&self) -> bool {
        self.current_config().onboarding_completed
    }

    pub(crate) fn persisted_light_theme(&self) -> bool {
        self.current_config().light_theme
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::commands::{self, CommandId};
    use crate::store::adapter::{
        folder_shows_unread, sidebar_ordered, unsent_item, visible_attachments,
    };
    use crate::store::state::UnsentItem;
    use tempfile::TempDir;

    fn test_view() -> (TempDir, RootView) {
        let dir = tempfile::tempdir().expect("tempdir");
        let path = dir.path().join("mail.db");
        let view = RootView::new_with_database(Config::default(), &path, true);
        (dir, view)
    }

    #[test]
    fn a_profile_with_mail_skips_the_setup_and_records_it() {
        let (_dir, view) = test_view();
        assert!(!view.onboarding_active());
        assert!(view.current_config().onboarding_completed);
    }

    #[test]
    fn an_empty_profile_starts_in_the_setup() {
        let dir = tempfile::tempdir().expect("tempdir");
        let view = RootView::for_tests(&dir.path().join("mail.db"));
        assert!(view.onboarding_active());
    }

    #[test]
    fn a_finished_setup_stays_finished_without_accounts() {
        let dir = tempfile::tempdir().expect("tempdir");
        let config = Config {
            onboarding_completed: true,
            ..Config::default()
        };
        let view = RootView::new_with_database(config, dir.path().join("mail.db"), false);
        assert!(!view.onboarding_active());
    }

    #[test]
    fn sidebar_starts_visible() {
        let (_dir, view) = test_view();
        assert!(view.show_sidebar);
    }

    fn job(html: &str, crashed: bool) -> ReaderJob {
        ReaderJob {
            message: 1,
            colors: DocumentColors {
                background: gpui::white(),
                text: gpui::black(),
                accent: gpui::black(),
            },
            body: MessageBody::Html(html.to_string().into()),
            remote: false,
            crashed,
            selection_color: [0, 0, 0, 255],
            width: 500.0,
        }
    }

    #[test]
    fn only_large_bodies_are_built_in_the_background() {
        assert!(!job("<p>small</p>", false).runs_in_background());
        let large = "x".repeat(BACKGROUND_BUILD_BYTES);
        assert!(job(&large, false).runs_in_background());
        let mut text = job("", false);
        text.body = MessageBody::Text(large.into());
        assert!(text.runs_in_background());
    }

    #[test]
    fn reader_documents_build_on_another_thread() {
        let built = std::thread::spawn(|| job("<p>Hello</p>", false).build())
            .join()
            .expect("worker");
        assert_eq!(built.notice, None);
        let mut document = built.document.into_inner();
        assert!(document.content_height() > 0.0);
        assert_eq!(document.find("hello"), 1);
    }

    #[test]
    fn a_message_too_costly_to_lay_out_is_built_as_plain_text() {
        let built = job(
            "<table><tr><td colspan=1000 rowspan=32767>Hi</table>",
            false,
        )
        .build();
        assert_eq!(built.notice, Some(ReaderNotice::Unrenderable));
    }

    #[test]
    fn too_deep_markup_is_built_as_plain_text() {
        let built = job(&"<i>".repeat(20_000), false).build();
        assert_eq!(built.notice, Some(ReaderNotice::Unrenderable));
    }

    #[test]
    fn long_text_is_clipped_at_a_line_with_a_notice() {
        assert_eq!(clipped_text("short"), None);
        let lines = "line\n".repeat(MAX_SHOWN_TEXT_BYTES / 4);
        let shown = clipped_text(&lines).unwrap();
        assert!(shown.len() <= MAX_SHOWN_TEXT_BYTES && shown.ends_with("line"));
        let word = "é".repeat(MAX_SHOWN_TEXT_BYTES);
        assert!(clipped_text(&word).unwrap().len() <= MAX_SHOWN_TEXT_BYTES);
        // A break far back isn't worth losing the rest.
        let long_line = format!("ok\n{}", "x".repeat(3 << 20));
        assert!(clipped_text(&long_line).unwrap().len() > MAX_SHOWN_TEXT_BYTES / 2);

        let built = ReaderJob {
            body: MessageBody::Text(lines.into()),
            ..job("", false)
        }
        .build();
        assert_eq!(built.notice, Some(ReaderNotice::Clipped));
    }

    #[test]
    fn large_html_text_opens_clipped_as_plain_text() {
        let built = job(&format!("<p>{}", "x".repeat(5 << 20)), false).build();
        assert_eq!(built.notice, Some(ReaderNotice::Unrenderable));
    }

    /// Selects the first formatted (HTML) message of the list and returns its id.
    fn select_formatted_message(
        view: &gpui::Entity<RootView>,
        ids: &[i64],
        cx: &mut gpui::VisualTestContext,
    ) -> i64 {
        let id = ids
            .iter()
            .copied()
            .find(|id| {
                view.update(cx, |view, cx| {
                    view.set_selection(vec![*id], cx);
                    view.selected_detail
                        .as_ref()
                        .is_some_and(|detail| detail.raw_format == "html")
                })
            })
            .expect("a formatted message");
        cx.run_until_parked();
        id
    }

    #[gpui::test]
    fn a_message_that_crashed_can_be_viewed_normally_and_stays_guarded(
        cx: &mut gpui::TestAppContext,
    ) {
        let dir = tempfile::tempdir().expect("tempdir");
        let (view, ids, cx) = row_menu_window(&dir, 0, cx);
        let id = select_formatted_message(&view, &ids, cx);
        view.update(cx, |view, cx| {
            view.crashed_messages.insert(id);
            view.last_reader_sig = None;
            cx.notify();
        });
        cx.run_until_parked();
        view.read_with(cx, |view, _| {
            assert_eq!(view.reader_notice, Some(ReaderNotice::Crashed));
            assert!(view.reader_mark.is_none());
            assert!(view.crash_guard.take_unfinished().is_empty());
        });

        view.update(cx, |view, cx| view.view_crashed_normally(cx));
        cx.run_until_parked();
        view.read_with(cx, |view, _| {
            assert_eq!(view.reader_notice, None);
            assert!(!view.crashed_messages.contains(&id));
            assert_eq!(view.reader_mark.as_ref().map(RenderMark::id), Some(id));
        });
    }

    #[gpui::test]
    fn a_formatted_message_that_rendered_leaves_no_marker_but_stays_guarded(
        cx: &mut gpui::TestAppContext,
    ) {
        let dir = tempfile::tempdir().expect("tempdir");
        let (view, ids, cx) = row_menu_window(&dir, 0, cx);
        let id = select_formatted_message(&view, &ids, cx);
        view.read_with(cx, |view, _| {
            assert_eq!(view.reader_mark.as_ref().map(RenderMark::id), Some(id));
        });
        // A kill now finds nothing: the render had finished.
        assert!(!dir.path().join("reader-render.guard").exists());
        // Quitting clears the guards whatever views are left.
        let guards = view.read_with(cx, |view, _| view.render_guards());
        assert_eq!(
            guards,
            [
                CrashGuard::beside(&dir.path().join("mail.db")),
                CrashGuard::beside_for_quotes(&dir.path().join("mail.db")),
            ]
        );
    }

    #[gpui::test]
    fn a_message_crashed_in_the_last_run_opens_as_text(cx: &mut gpui::TestAppContext) {
        let dir = tempfile::tempdir().expect("tempdir");
        let db = dir.path().join("mail.db");
        let ids = {
            let (view, ids, _) = row_menu_window(&dir, 0, cx);
            drop(view);
            ids
        };
        // The last run ended while it rendered message `ids[1]`.
        std::mem::forget(CrashGuard::beside(&db).begin(ids[1]));
        let view = RootView::new_with_database(Config::default(), &db, true);
        assert!(view.crashed_messages.contains(&ids[1]));
        CrashGuard::beside(&db).finish_all();
    }

    #[test]
    fn a_message_that_crashed_is_built_as_plain_text() {
        let built = job("<p>Hello</p><img src=\"https://a.test/x.png\">", true).build();
        assert_eq!(built.notice, Some(ReaderNotice::Crashed));
        assert_eq!(built.blocked_images, 0);
    }

    #[test]
    fn find_steps_wrap_around() {
        assert_eq!(step_match(0, 3, 1), 1);
        assert_eq!(step_match(2, 3, 1), 0);
        assert_eq!(step_match(0, 3, -1), 2);
        assert_eq!(step_match(0, 0, 1), 0);
    }

    #[test]
    fn reader_selection_is_opaque_on_light_pages_only() {
        let accent = gpui::rgb(0x0078d4).into();
        let on_white = reader_selection_color(accent, gpui::white());
        assert_eq!(on_white[3], 255);
        assert!(on_white[0] > 150 && on_white[2] > 220, "{on_white:?}");
        let on_dark = reader_selection_color(accent, gpui::black());
        assert_eq!(on_dark[3], 89);
    }

    #[test]
    fn command_palette_only_opens_when_main_window_is_focused() {
        assert!(can_open_command_palette(true));
        assert!(!can_open_command_palette(false));
    }

    #[test]
    fn command_palette_starts_closed() {
        let (_dir, view) = test_view();
        assert!(view
            .command_palette
            .as_ref()
            .is_none_or(|palette| !palette.open));
    }

    #[test]
    fn toggle_sidebar_flips_visibility() {
        let (_dir, mut view) = test_view();
        view.toggle_sidebar();
        assert!(!view.show_sidebar);
        view.toggle_sidebar();
        assert!(view.show_sidebar);
    }

    #[test]
    fn selecting_in_narrow_layout_dismisses_floating_sidebar() {
        let (_dir, mut view) = test_view();
        view.narrow = true;
        view.show_sidebar = true;
        view.apply_mailbox_selection(Selection::Global(GlobalMailbox::Sent));
        assert_eq!(
            view.selected_mailbox,
            Selection::Global(GlobalMailbox::Sent)
        );
        assert!(
            !view.show_sidebar,
            "narrow selection should close the sidebar"
        );
    }

    #[test]
    fn selecting_in_wide_layout_keeps_sidebar_open() {
        let (_dir, mut view) = test_view();
        view.narrow = false;
        view.show_sidebar = true;
        let account_id = view.store.state().accounts[0].id;
        let folder_path = view.store.state().folders[&account_id][0].path.clone();
        view.apply_mailbox_selection(Selection::Mailbox {
            account_id,
            folder_path: folder_path.clone(),
        });
        assert_eq!(
            view.selected_mailbox,
            Selection::Mailbox {
                account_id,
                folder_path,
            }
        );
        assert!(view.show_sidebar, "docked sidebar should stay open");
    }

    #[test]
    fn mailbox_change_clears_reader_selection() {
        let (_dir, mut view) = test_view();
        assert!(view.selected_message_id.is_some());
        view.clear_message_selection();
        view.apply_mailbox_selection(Selection::Global(GlobalMailbox::Sent));
        view.reload_message_list();
        assert!(view.selected_message_id.is_none());
        assert!(view.selected_detail.is_none());
    }

    #[test]
    fn default_selection_is_global_inbox() {
        let (_dir, view) = test_view();
        assert_eq!(
            view.selected_mailbox,
            Selection::Global(GlobalMailbox::Inbox)
        );
    }

    #[test]
    fn global_inbox_has_unread() {
        let (_dir, view) = test_view();
        assert!(view.global_unread(GlobalMailbox::Inbox) > 0);
    }

    /// A read that brings a mailbox's selection back keeps the rows it had selected,
    /// wherever new mail pushed them; other reads keep only what is selected now.
    #[test]
    fn a_restoring_read_keeps_what_the_mailbox_had_selected() {
        let (_dir, mut view) = test_view();
        view.remembered_selections.insert(
            view.selected_mailbox.clone(),
            RememberedSelection {
                ids: vec![-7],
                anchor: None,
                focus: None,
                limit: LIST_WINDOW,
            },
        );
        let keeps = |view: &RootView, restore| {
            view.list_request_restoring(restore)
                .expect("a mailbox")
                .keep
                .contains(&-7)
        };
        assert!(keeps(&view, true));
        assert!(!keeps(&view, false));
    }

    /// A sync reload's rows keep what the mailbox moved to had selected while that
    /// mailbox's own read is on its way, and only then.
    #[test]
    fn a_sync_reload_keeps_what_a_mailbox_on_its_way_had_selected() {
        let (_dir, mut view) = test_view();
        view.remembered_selections.insert(
            view.selected_mailbox.clone(),
            RememberedSelection {
                ids: vec![-7],
                anchor: None,
                focus: None,
                limit: LIST_WINDOW,
            },
        );
        let keeps = |view: &RootView| {
            view.sync_reload_request()
                .expect("a mailbox")
                .keep
                .contains(&-7)
        };
        assert!(!keeps(&view), "nothing on its way");
        view.pending_list = Some(PendingList {
            token: 1,
            restore: true,
            superseded: false,
        });
        assert!(keeps(&view));
        view.pending_list = Some(PendingList {
            token: 1,
            restore: true,
            superseded: true,
        });
        assert!(!keeps(&view), "its selection already came back");
        view.pending_list = Some(PendingList {
            token: 1,
            restore: false,
            superseded: false,
        });
        assert!(!keeps(&view), "more rows of the same mailbox");
    }

    #[test]
    fn global_flagged_counts_flagged_folder() {
        let (_dir, view) = test_view();
        let flagged = view
            .store
            .database()
            .global_unread(storage::system::FLAGGED)
            .unwrap();
        assert_eq!(view.global_unread(GlobalMailbox::Flagged), flagged);
        assert!(flagged > 0);
    }

    #[test]
    fn global_drafts_and_sent_have_no_unread() {
        let (_dir, view) = test_view();
        assert_eq!(view.global_unread(GlobalMailbox::Drafts), 0);
        assert_eq!(view.global_unread(GlobalMailbox::Sent), 0);
    }

    #[test]
    fn accounts_start_expanded() {
        let (_dir, view) = test_view();
        for idx in 0..view.store.state().accounts.len() {
            assert!(!view.is_account_collapsed(idx));
        }
    }

    #[test]
    fn toggle_account_collapses_and_expands() {
        let (_dir, mut view) = test_view();
        let collapsing = view.toggle_account(1);
        assert!(collapsing.collapsing);
        assert!(view.is_account_collapsed(1));
        // Other accounts are unaffected.
        assert!(!view.is_account_collapsed(0));
        let expanding = view.toggle_account(1);
        assert!(!expanding.collapsing);
        assert!(!view.is_account_collapsed(1));
    }

    #[test]
    fn toggle_account_hands_out_unique_tokens() {
        let (_dir, mut view) = test_view();
        let first = view.toggle_account(0).token;
        let second = view.toggle_account(0).token;
        assert_ne!(first, second);
    }

    #[test]
    fn collapsing_account_stays_visible_until_finalized() {
        let (_dir, mut view) = test_view();
        let anim = view.toggle_account(2);
        // Mid-collapse the list is still rendered so it can animate out.
        assert!(view.is_account_collapsed(2));
        assert!(view.account_list_visible(2));
        // Once the animation finalizes the list is gone.
        assert!(view.clear_fold(2, anim.token));
        assert!(!view.account_list_visible(2));
    }

    #[test]
    fn clear_fold_ignores_stale_token() {
        let (_dir, mut view) = test_view();
        let stale = view.toggle_account(0).token;
        // A second toggle supersedes the first, bumping the token.
        let _current = view.toggle_account(0);
        assert!(!view.clear_fold(0, stale));
        // The current animation is untouched and still in flight.
        assert!(view.fold_anim.contains_key(&0));
    }

    #[test]
    fn expanded_account_is_visible_without_animation() {
        let (_dir, view) = test_view();
        assert!(view.account_list_visible(0));
    }

    #[test]
    fn narrow_window_auto_collapses_sidebar() {
        let (_dir, mut view) = test_view();
        view.sync_layout(px(800.0));
        assert!(view.narrow);
        assert!(!view.show_sidebar);
    }

    #[test]
    fn resizing_while_narrow_recollapses_floating_sidebar() {
        let (_dir, mut view) = test_view();
        view.sync_layout(px(850.0));
        // User reopens the sidebar as a floating overlay.
        view.show_sidebar = true;
        // Any resize while still narrow collapses it again.
        view.sync_layout(px(840.0));
        assert!(view.narrow);
        assert!(!view.show_sidebar);
    }

    #[test]
    fn floating_sidebar_stays_open_without_resize() {
        let (_dir, mut view) = test_view();
        view.sync_layout(px(850.0));
        view.show_sidebar = true;
        // Re-render at the same width (e.g. from an unrelated notify) keeps it.
        view.sync_layout(px(850.0));
        assert!(view.show_sidebar);
    }

    #[test]
    fn widening_window_restores_sidebar() {
        let (_dir, mut view) = test_view();
        view.sync_layout(px(800.0));
        assert!(!view.show_sidebar);
        view.sync_layout(px(1200.0));
        assert!(!view.narrow);
        assert!(view.show_sidebar);
    }

    #[test]
    fn resize_respects_sidebar_minimum() {
        let (_dir, mut view) = test_view();
        view.sync_layout(px(1400.0));
        view.resize(ResizeHandle::Sidebar, px(50.0), px(1400.0));
        assert_eq!(view.sidebar_width, px(SIDEBAR_MIN_WIDTH));
    }

    #[test]
    fn resize_respects_list_minimum() {
        let (_dir, mut view) = test_view();
        view.sync_layout(px(1400.0));
        // Drag the list/reader divider far to the left (x near the sidebar edge).
        view.resize(
            ResizeHandle::List,
            view.sidebar_width + px(10.0),
            px(1400.0),
        );
        assert_eq!(view.list_width, px(LIST_MIN_WIDTH));
    }

    #[test]
    fn resize_keeps_reader_minimum() {
        let total = px(1400.0);
        let (_dir, mut view) = test_view();
        view.sync_layout(total);
        // Try to make the list fill the whole row; the reader floor must hold.
        view.resize(ResizeHandle::List, total, total);
        let reader = total - view.sidebar_width - view.list_width;
        assert!(reader >= px(READER_MIN_WIDTH));
    }

    /// Dragging either divider hard to the right must never grow a column past
    /// the point where the reader would drop below `READER_MIN_WIDTH`. Once that
    /// floor is reached the divider is locked, so the reader (and the window
    /// controls riding above it) can't be pushed off-screen.
    #[test]
    fn resize_locks_panels_once_reader_minimum_is_reached() {
        let total = px(1400.0);
        let (_dir, mut view) = test_view();
        view.sync_layout(total);

        // Grow the list as far right as the cursor can go.
        view.resize(ResizeHandle::List, total * 2.0, total);
        // Then try to grow the sidebar past the list, and hammer both again.
        view.resize(ResizeHandle::Sidebar, total * 2.0, total);
        view.resize(ResizeHandle::List, total * 2.0, total);
        view.resize(ResizeHandle::Sidebar, total * 2.0, total);

        let used = view.sidebar_width + view.list_width;
        assert!(
            used <= total - px(READER_MIN_WIDTH),
            "sidebar+list ({used:?}) left the reader below its {READER_MIN_WIDTH}px floor",
        );
    }

    #[test]
    fn search_collapses_when_reader_segment_is_narrow() {
        let (_dir, mut view) = test_view();
        // Just-docked layout (at the narrow breakpoint): the sidebar and list eat
        // most of the row, leaving the reader's toolbar segment below the collapse
        // threshold, so the search field turns into an icon. Holds on every
        // platform (the Windows caption-button reserve only makes it narrower).
        view.sync_layout(px(NARROW_BREAKPOINT));
        assert!(view.search_is_compact());
    }

    #[test]
    fn search_expands_on_wide_reader_segment() {
        let (_dir, mut view) = test_view();
        // Wide docked layout leaves the reader segment well above the threshold.
        view.sync_layout(px(1600.0));
        assert!(!view.search_is_compact());
    }

    #[test]
    fn all_action_groups_show_on_wide_window() {
        let (_dir, mut view) = test_view();
        view.sync_layout(px(1600.0));
        assert_eq!(view.visible_action_groups(), 3);
    }

    #[test]
    fn the_search_field_only_grows_into_spare_room() {
        let (_dir, mut view) = test_view();
        view.narrow = false;
        view.show_sidebar = true;
        view.window_width = px(3000.0);
        assert_eq!(view.search_growth_room(), SEARCH_FIELD_GROWTH);

        // Just enough for the buttons and the field at rest: nothing spare.
        view.window_width -= view.reader_segment_width()
            - px(TOOLBAR_FIXED_OVERHEAD + SEARCH_FIELD_WIDTH + ACTIONS_3_WIDTH);
        assert_eq!(view.visible_action_groups(), 3);
        assert_eq!(view.search_growth_room(), 0.0);
        // A little more: half of it, on the field's side of the centered buttons.
        view.window_width += px(30.0);
        assert_eq!(view.search_growth_room(), 15.0);
    }

    #[test]
    fn the_search_field_changes_width_gradually() {
        let started = Instant::now();
        let growth = SearchGrowth {
            from: 220.0,
            to: 320.0,
            started,
            token: 0,
        };
        assert_eq!(growth.width_at(started), 220.0);
        let halfway = growth.width_at(started + SEARCH_GROW_DURATION / 2);
        assert!(halfway > 220.0 && halfway < 320.0, "{halfway}");
        assert_eq!(growth.width_at(started + SEARCH_GROW_DURATION), 320.0);
        assert_eq!(growth.width_at(started + SEARCH_GROW_DURATION * 2), 320.0);
    }

    #[gpui::test]
    fn the_search_field_grows_with_the_focus_and_shrinks_back(cx: &mut gpui::TestAppContext) {
        let dir = tempfile::tempdir().expect("tempdir");
        let (view, _, cx) = row_menu_window(&dir, 0, cx);
        let target = |view: &gpui::Entity<RootView>, cx: &mut gpui::VisualTestContext| {
            view.read_with(cx, |view, _| view.search_growth.map(|g| g.to))
        };
        assert_eq!(target(&view, cx), None, "at rest, nothing has moved");
        view.update_in(cx, |view, window, cx| view.focus_search_input(window, cx));
        cx.run_until_parked();
        let room = view.read_with(cx, |view, _| view.search_growth_room());
        assert!(room > 0.0, "the test window has room");
        assert_eq!(target(&view, cx), Some(SEARCH_FIELD_WIDTH + room));
        // The toolbar still lays it out at rest, so nothing beside it moves.
        let slot = cx.debug_bounds("search-slot").expect("the slot");
        assert_eq!(slot.size.width, px(SEARCH_FIELD_WIDTH));
        let field = cx.debug_bounds("search-field").expect("the field");
        assert_eq!(field.right(), slot.right());

        view.update_in(cx, |view, window, cx| {
            view.blur_search_if_focused(window, cx)
        });
        cx.run_until_parked();
        assert_eq!(target(&view, cx), Some(SEARCH_FIELD_WIDTH));

        // Text keeps it wide without the focus, until it is gone.
        view.update(cx, |view, cx| {
            let input = view.search_input.clone().unwrap();
            input.update(cx, |input, cx| input.set_content("someone", cx));
        });
        cx.run_until_parked();
        assert_eq!(target(&view, cx), Some(SEARCH_FIELD_WIDTH + room));
        view.update(cx, |view, cx| view.clear_search(cx));
        cx.run_until_parked();
        assert_eq!(target(&view, cx), Some(SEARCH_FIELD_WIDTH));
    }

    #[test]
    fn action_groups_drop_as_reader_segment_shrinks() {
        let (_dir, mut view) = test_view();
        view.narrow = false;
        view.show_sidebar = true;
        view.sidebar_width = px(SIDEBAR_MIN_WIDTH);
        view.list_width = px(LIST_MIN_WIDTH);

        // Reader segment = window - 250 - 350. Shrinking it drops groups, but the
        // search button must always remain (groups never reach a negative count).
        view.window_width = px(1100.0);
        let wide = view.visible_action_groups();
        view.window_width = px(820.0);
        let narrow = view.visible_action_groups();
        assert!(narrow < wide);
    }

    #[test]
    fn action_groups_vanish_but_search_survives_when_tiny() {
        let (_dir, mut view) = test_view();
        view.narrow = true;
        view.show_sidebar = false;
        // Artificially tiny reader segment: every action group is dropped.
        view.window_width = px(400.0);
        assert_eq!(view.visible_action_groups(), 0);
        // The search button is independent of the groups and stays visible.
        assert!(view.search_is_compact());
    }

    #[test]
    fn sync_layout_shrinks_columns_to_fit() {
        let (_dir, mut view) = test_view();
        // Wide (docked) window so the sidebar keeps its column; an oversized list
        // must shrink to preserve the reader's minimum width.
        view.preferred_list_width = px(900.0);
        view.sync_layout(px(1400.0));
        let reader = px(1400.0) - view.sidebar_width - view.list_width;
        assert!(reader >= px(READER_MIN_WIDTH));
        assert!(view.list_width >= px(LIST_MIN_WIDTH));
        assert!(view.list_width < px(900.0));
    }

    #[test]
    fn a_smaller_window_or_zoom_does_not_cost_the_chosen_widths() {
        let (_dir, mut view) = test_view();
        view.preferred_sidebar_width = px(300.0);
        view.preferred_list_width = px(900.0);
        view.sync_layout(px(1536.0));
        assert_eq!(view.list_width, px(1536.0 - 300.0 - READER_MIN_WIDTH));
        assert_eq!(view.current_config().list_width, 900.0);

        view.sync_layout(px(1920.0));
        assert_eq!(view.sidebar_width, px(300.0));
        assert_eq!(view.list_width, px(900.0));
    }

    #[test]
    fn dragging_a_divider_chooses_the_width() {
        let (_dir, mut view) = test_view();
        view.narrow = false;
        view.show_sidebar = true;
        view.resize(ResizeHandle::Sidebar, px(300.0), px(1920.0));
        view.resize(ResizeHandle::List, px(800.0), px(1920.0));
        assert_eq!(view.preferred_sidebar_width, px(300.0));
        assert_eq!(view.preferred_list_width, px(500.0));
    }

    #[test]
    fn search_force_expanded_overrides_compact_layout() {
        let (_dir, mut view) = test_view();
        view.sync_layout(px(NARROW_BREAKPOINT));
        assert!(view.search_is_compact());
        assert!(!view.show_search_expanded());
        view.prepare_search_focus();
        assert!(view.show_search_expanded());
    }

    #[test]
    fn search_debounce_token_invalidates_previous_timer() {
        let (_dir, mut view) = test_view();
        let first = view.next_search_debounce_token();
        assert!(view.search_debounce_token_current(first));

        let second = view.next_search_debounce_token();
        assert!(!view.search_debounce_token_current(first));
        assert!(view.search_debounce_token_current(second));
    }

    #[test]
    fn search_clear_shows_in_expanded_field_only_with_text_on_wide_toolbar() {
        let (_dir, mut view) = test_view();
        view.sync_layout(px(1600.0));
        assert!(!view.show_search_clear_in_field_for_query(""));
        assert!(view.show_search_clear_in_field_for_query("hello"));
    }

    #[test]
    fn search_clear_always_shows_in_force_expanded_compact_field() {
        let (_dir, mut view) = test_view();
        view.sync_layout(px(NARROW_BREAKPOINT));
        view.search_force_expanded = true;
        assert!(view.show_search_clear_in_field_for_query(""));
    }

    #[test]
    fn search_collapses_after_blur_only_when_compact_expanded_and_empty() {
        let (_dir, mut view) = test_view();
        view.sync_layout(px(NARROW_BREAKPOINT));
        view.search_force_expanded = true;
        assert!(view.should_collapse_search_after_blur(""));
        assert!(!view.should_collapse_search_after_blur("hello"));

        view.sync_layout(px(1600.0));
        view.search_force_expanded = true;
        assert!(!view.should_collapse_search_after_blur(""));
    }

    #[test]
    fn trash_folder_shows_no_unread_count() {
        assert!(!folder_shows_unread(storage::system::TRASH));
        assert!(folder_shows_unread(storage::system::INBOX));
        assert!(folder_shows_unread(storage::system::JUNK));
    }

    #[test]
    fn only_a_hovered_row_makes_room_for_its_buttons() {
        assert_eq!(row_actions_room(false), px(0.0));
        assert_eq!(row_actions_room(true), px(40.0));
    }

    #[test]
    fn toolbar_star_matches_the_list_when_set() {
        assert_eq!(star_icon(true), IconName::StarFilled);
        assert_eq!(star_color(true), Color::Warning);
        assert_eq!(star_icon(false), IconName::Star);
        assert_eq!(star_color(false), Color::Default);
    }

    #[test]
    fn trashed_mail_leaves_starred_and_comes_back_when_restored() {
        let (_dir, view) = test_view();
        let flagged = storage::system::FLAGGED;
        let query = MailListQuery::GlobalSystemFolder(flagged.to_string());
        let id = view
            .list_messages
            .iter()
            .find(|message| message.unread)
            .map(|message| message.id)
            .expect("an unread message");
        mail_actions::set_starred(view.store.database(), id, true).unwrap();
        let unread = view.store.database().global_unread(flagged).unwrap();
        let listed = |view: &RootView| {
            view.store
                .database()
                .list_messages(&query)
                .unwrap()
                .iter()
                .any(|message| message.id == id)
        };
        assert!(listed(&view));

        mail_actions::trash(view.store.database(), id).unwrap();
        assert!(!listed(&view));
        assert_eq!(
            view.store.database().global_unread(flagged).unwrap(),
            unread - 1
        );
        assert_eq!(
            view.store
                .database()
                .message_count_for_query(&query)
                .unwrap(),
            view.store.database().list_messages(&query).unwrap().len()
        );

        mail_actions::restore_from_trash(view.store.database(), id).unwrap();
        assert!(listed(&view));
    }

    #[test]
    fn rows_of_what_the_user_wrote_name_the_recipients() {
        let row = |folders: &str, to: &str| MessageListItem {
            sender: "Me".into(),
            to_addrs: to.into(),
            folders_csv: folders.into(),
            ..Default::default()
        };
        let title = |row: &MessageListItem| row_title(row, "me@x.test", Language::English);
        let both = "Ann Lee <ann@x.test>, me@x.test";
        assert_eq!(title(&row(",sys:sent,", both)), "To: Ann, me");
        assert_eq!(title(&row(",sys:drafts,", both)), "To: Ann, me");
        // Mail to oneself, in the Inbox too, and a draft to nobody yet.
        assert_eq!(title(&row(",sys:inbox,sys:sent,", both)), "Me");
        assert_eq!(title(&row(",sys:drafts,", "")), "Me");
        assert_eq!(title(&row(",sys:inbox,", both)), "Me");
    }

    #[test]
    fn recipients_go_by_first_name_address_or_me() {
        let named = Address::new(Some("Paulo Mello"), "paulo@x.test");
        assert_eq!(short_recipient(&named, "me@x.test", "mim"), "Paulo");
        let nameless = Address::new(None::<String>, "fabio@x.test");
        assert_eq!(
            short_recipient(&nameless, "me@x.test", "mim"),
            "fabio@x.test"
        );
        let own = Address::new(Some("Belizário Ribeiro"), "ME@x.test");
        assert_eq!(short_recipient(&own, "me@x.test", "mim"), "mim");
    }

    #[test]
    fn recipients_in_both_to_and_cc_show_once() {
        let to = [Address::new(Some("Ann"), "a@x.test")];
        let cc = [
            Address::new(None::<String>, "A@X.test"),
            Address::new(Some("Bob"), "b@x.test"),
        ];
        let everyone = unique_recipients(to.iter().chain(&cc));
        assert_eq!(everyone.len(), 2);
        assert_eq!(everyone[0].name.as_deref(), Some("Ann"));
    }

    #[test]
    fn the_drag_cursor_is_the_closed_hand_or_hidden_for_a_painted_one() {
        assert_eq!(drag_cursor(false), CursorStyle::ClosedHand);
        assert_eq!(drag_cursor(true), CursorStyle::None);
    }

    /// A row and the app's root listener, as they are wired in the real views.
    struct DragHost {
        dragged: DraggedMessages,
        subtitle: SharedString,
        list: Bounds<Pixels>,
    }

    /// An area of the list that a test's pointer doesn't leave.
    fn whole_screen() -> Bounds<Pixels> {
        Bounds::new(
            point(px(-10000.0), px(-10000.0)),
            size(px(20000.0), px(20000.0)),
        )
    }

    impl Render for DragHost {
        fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
            let subtitle = self.subtitle.clone();
            let list = self.list;
            div()
                .size_full()
                .on_drag_move(|event: &DragMoveEvent<DraggedMessages>, window, cx| {
                    let dragged = event.drag(cx).clone();
                    dragged.update_cursor(event.event.position, window, cx);
                })
                .child(div().id("row").w(px(300.0)).h(px(60.0)).on_drag(
                    self.dragged.clone(),
                    move |dragged, grab, window, cx| {
                        dragged.progress.start(window.mouse_position(), list);
                        let progress = dragged.progress.clone();
                        let subtitle = subtitle.clone();
                        cx.new(|_| DragPreview {
                            progress,
                            grab,
                            width: px(200.0),
                            title: "Ann".into(),
                            subtitle,
                            draws_hand: false,
                        })
                    },
                ))
        }
    }

    #[gpui::test]
    fn dragging_past_the_threshold_sets_the_cursor_and_places_the_card(
        cx: &mut gpui::TestAppContext,
    ) {
        cx.update(|cx| theme::init(theme::Appearance::Dark, cx));
        let dragged = DraggedMessages {
            row_id: 1,
            ids: vec![1],
            account_id: Some(1),
            progress: Rc::default(),
        };
        let (_, cx) = cx.add_window_view(|_, _| DragHost {
            dragged,
            subtitle: "Hello".into(),
            list: whole_screen(),
        });
        cx.run_until_parked();
        let held = Some(MouseButton::Left);
        cx.simulate_mouse_down(
            point(px(50.0), px(30.0)),
            MouseButton::Left,
            Default::default(),
        );

        // A short drag: GPUI has started it, but it doesn't count yet.
        cx.simulate_mouse_move(point(px(60.0), px(30.0)), held, Default::default());
        cx.run_until_parked();
        assert!(cx.update(|_, cx| cx.has_active_drag()));
        assert_eq!(cx.update(|_, cx| cx.active_drag_cursor_style()), None);
        assert_eq!(cx.debug_bounds("drag-card"), None);

        // Past the threshold, and back: it keeps counting.
        let far = point(px(400.0), px(300.0));
        cx.simulate_mouse_move(far, held, Default::default());
        cx.run_until_parked();
        assert_eq!(
            cx.update(|_, cx| cx.active_drag_cursor_style()),
            Some(drag_cursor(DRAG_DRAWS_HAND))
        );
        let card = cx.debug_bounds("drag-card").expect("the card shows");
        assert_eq!(card.origin, pointer_inset(far));

        let back = point(px(70.0), px(40.0));
        cx.simulate_mouse_move(back, held, Default::default());
        cx.run_until_parked();
        assert_eq!(
            cx.update(|_, cx| cx.active_drag_cursor_style()),
            Some(drag_cursor(DRAG_DRAWS_HAND))
        );
        assert_eq!(
            cx.debug_bounds("drag-card").expect("still shows").origin,
            pointer_inset(back)
        );
    }

    /// Where the card's corner belongs for a pointer at `pointer`.
    fn pointer_inset(pointer: Point<Pixels>) -> Point<Pixels> {
        point(pointer.x - px(12.0), pointer.y - px(4.0))
    }

    #[gpui::test]
    fn the_card_of_several_messages_centers_its_title_below_the_pointer(
        cx: &mut gpui::TestAppContext,
    ) {
        cx.update(|cx| theme::init(theme::Appearance::Dark, cx));
        let dragged = DraggedMessages {
            row_id: 1,
            ids: vec![1, 2],
            account_id: Some(1),
            progress: Rc::default(),
        };
        let (_, cx) = cx.add_window_view(|_, _| DragHost {
            dragged,
            subtitle: SharedString::default(),
            list: whole_screen(),
        });
        cx.run_until_parked();
        let start = point(px(50.0), px(20.0));
        let pointer = point(px(300.0), px(200.0));
        cx.simulate_mouse_down(start, MouseButton::Left, Default::default());
        cx.simulate_mouse_move(
            start + point(px(5.0), px(5.0)),
            MouseButton::Left,
            Default::default(),
        );
        cx.simulate_mouse_move(pointer, MouseButton::Left, Default::default());
        cx.run_until_parked();
        let card = cx.debug_bounds("drag-card").expect("the card shows");
        let title = cx.debug_bounds("drag-card-title").expect("the title");
        assert_eq!(title.center().y, card.center().y);
        assert!(
            title.top() > pointer.y,
            "{title:?} starts below the pointer"
        );
        cx.simulate_mouse_up(pointer, MouseButton::Left, Default::default());
    }

    #[test]
    fn the_pointer_sits_inside_the_top_left_corner_of_the_drag_card() {
        let grab = point(px(40.0), px(10.0));
        assert_eq!(drag_card_origin(grab), pointer_inset(grab));
    }

    #[test]
    fn a_drag_counts_only_past_the_threshold() {
        let origin = point(px(100.0), px(100.0));
        assert!(!drag_counts(origin, point(px(100.0), px(100.0))));
        assert!(!drag_counts(origin, point(px(150.0), px(100.0))));
        assert!(!drag_counts(origin, point(px(130.0), px(130.0))));
        assert!(drag_counts(origin, point(px(151.0), px(100.0))));
        assert!(drag_counts(origin, point(px(100.0), px(-1.0))));
    }

    #[test]
    fn dropping_needs_the_distance_a_folder_of_the_account_and_a_valid_target() {
        let far = point(px(300.0), px(0.0));
        let near = point(px(50.0), px(0.0));
        let started = || {
            let progress = DragProgress::default();
            progress.start(point(px(0.0), px(0.0)), whole_screen());
            DraggedMessages {
                row_id: 1,
                ids: vec![1],
                account_id: Some(7),
                progress: Rc::new(progress),
            }
        };
        let folder = storage::system::ARCHIVE;
        assert!(!started().can_drop_on(7, folder, near));
        assert!(started().can_drop_on(7, folder, far));
        assert!(!started().can_drop_on(8, folder, far));
        assert!(!started().can_drop_on(7, storage::system::SENT, far));
        assert!(!started().can_drop_on(7, storage::system::DRAFTS, far));

        let not_started = DraggedMessages {
            progress: Rc::default(),
            ..started()
        };
        assert!(!not_started.can_drop_on(7, folder, far));
        let across_accounts = DraggedMessages {
            account_id: None,
            ..started()
        };
        assert!(!across_accounts.can_drop_on(7, folder, far));
    }

    #[test]
    fn leaving_the_list_counts_however_short_the_drag_and_for_good() {
        let list = Bounds::new(point(px(100.0), px(100.0)), size(px(300.0), px(400.0)));
        let start = point(px(101.0), px(200.0));
        let progress = DragProgress::default();
        progress.start(start, list);
        assert!(!progress.counts_at(point(px(110.0), px(200.0))));
        // 2 px away, but past the list's left edge.
        assert!(progress.counts_at(point(px(99.0), px(200.0))));
        assert!(progress.counts_at(start));
    }

    #[gpui::test]
    fn the_card_shows_as_soon_as_the_pointer_leaves_the_list(cx: &mut gpui::TestAppContext) {
        cx.update(|cx| theme::init(theme::Appearance::Dark, cx));
        let dragged = DraggedMessages {
            row_id: 1,
            ids: vec![1],
            account_id: Some(1),
            progress: Rc::default(),
        };
        let (_, cx) = cx.add_window_view(|_, _| DragHost {
            dragged,
            subtitle: "Hello".into(),
            list: Bounds::new(point(px(0.0), px(0.0)), size(px(300.0), px(60.0))),
        });
        cx.run_until_parked();
        let held = Some(MouseButton::Left);
        cx.simulate_mouse_down(
            point(px(50.0), px(50.0)),
            MouseButton::Left,
            Default::default(),
        );
        cx.simulate_mouse_move(point(px(50.0), px(55.0)), held, Default::default());
        cx.run_until_parked();
        assert_eq!(cx.debug_bounds("drag-card"), None);
        // Just 20 px from where it started.
        cx.simulate_mouse_move(point(px(50.0), px(70.0)), held, Default::default());
        cx.run_until_parked();
        assert!(cx.debug_bounds("drag-card").is_some());
    }

    #[test]
    fn past_the_threshold_a_drag_counts_even_back_near_its_start() {
        let progress = DragProgress::default();
        progress.start(point(px(0.0), px(0.0)), whole_screen());
        assert!(!progress.counts_at(point(px(50.0), px(0.0))));
        assert!(progress.counts_at(point(px(150.0), px(0.0))));
        assert!(progress.counts_at(point(px(10.0), px(0.0))));
        // A new drag starts over.
        progress.start(point(px(0.0), px(0.0)), whole_screen());
        assert!(!progress.counts_at(point(px(10.0), px(0.0))));
    }

    #[test]
    fn letting_go_before_a_drag_counts_is_a_click_on_that_row() {
        let (_dir, view) = test_view();
        let ids = view.list_ids();
        let dragged = view.dragged_messages_of(ids[0]).unwrap();
        dragged
            .progress
            .start(point(px(10.0), px(10.0)), whole_screen());
        let near = point(px(14.0), px(10.0));
        assert!(dragged.is_click_on(ids[0], near));
        assert!(!dragged.is_click_on(ids[1], near));
        assert!(!dragged.is_click_on(ids[0], point(px(300.0), px(10.0))));
        // Once it counted, coming back doesn't make it a click.
        assert!(!dragged.is_click_on(ids[0], near));
    }

    #[test]
    fn dragging_a_selected_row_takes_the_selection_along() {
        let (_dir, mut view) = test_view();
        let ids = view.list_ids();
        view.apply_selection(ids[..2].to_vec());
        assert_eq!(view.dragged_messages_of(ids[0]).unwrap().ids, ids[..2]);
        assert_eq!(view.dragged_messages_of(ids[2]).unwrap().ids, [ids[2]]);
        assert!(view
            .dragged_messages_of(ids[2])
            .unwrap()
            .account_id
            .is_some());
    }

    #[test]
    fn window_classes_are_distinct() {
        assert_eq!(MAIN_WINDOW_APP_ID, "com.bgmail.main");
        assert_eq!(SETTINGS_WINDOW_APP_ID, "com.bgmail.settings");
        assert_eq!(COMPOSE_WINDOW_APP_ID, "com.bgmail.newmail");
    }

    #[test]
    fn clicks_select_one_toggle_or_take_the_range() {
        let list = [1, 2, 3, 4, 5];
        assert_eq!(
            clicked_selection(&list, &[1, 2], Some(1), 4, false, false),
            vec![4]
        );
        assert_eq!(
            clicked_selection(&list, &[1], Some(1), 3, false, true),
            vec![1, 3]
        );
        assert_eq!(
            clicked_selection(&list, &[1, 3], Some(1), 3, false, true),
            vec![1]
        );
        assert_eq!(
            clicked_selection(&list, &[2], Some(2), 4, true, false),
            vec![2, 3, 4]
        );
        assert_eq!(
            clicked_selection(&list, &[4], Some(4), 2, true, false),
            vec![2, 3, 4]
        );
        // The anchor left the list: only the clicked row.
        assert_eq!(
            clicked_selection(&list, &[], Some(99), 2, true, false),
            vec![2]
        );
    }

    #[test]
    fn multiple_selection_leaves_the_reader_empty_until_one_row_remains() {
        let (_dir, mut view) = test_view();
        let ids = view.list_ids();
        assert!(ids.len() >= 3);
        assert!(view.apply_selection(vec![ids[0]]));
        assert_eq!(view.selected_message_id, Some(ids[0]));

        assert!(!view.apply_selection(vec![ids[0], ids[1]]));
        assert_eq!(view.selected_message_id, None);
        assert!(view.row_is_selected(ids[1]));
        assert!(view.command_context().bulk.is_some());
        assert_eq!(view.selected_detail, None);
        assert_eq!(view.reader_detail().map(|d| d.id), Some(ids[0]));
        view.selection_focus = Some(ids[1]);
        view.reload_multi_preview();
        assert_eq!(view.reader_detail().map(|d| d.id), Some(ids[1]));
        assert!(view.command_context().message_detail.is_none());

        view.multi_selection = vec![ids[0], -1];
        view.prune_multi_selection();
        assert!(view.multi_selection.is_empty());
        assert_eq!(view.selected_message_id, Some(ids[0]));
    }

    #[test]
    fn a_multiple_selection_that_left_the_list_leaves_the_reader_empty() {
        let (_dir, mut view) = test_view();
        let ids = view.list_ids();
        view.apply_selection(vec![ids[0], ids[1]]);
        assert!(view.reader_detail().is_some());

        view.list_messages.clear();
        assert!(!view.prune_multi_selection());
        assert!(view.multi_selection.is_empty());
        assert!(view.reader_detail().is_none());
        assert!(view.attachments.is_empty());
    }

    #[test]
    fn a_plain_selection_survives_pruning_an_empty_multiple_one() {
        let (_dir, mut view) = test_view();
        let ids = view.list_ids();
        view.apply_selection(vec![ids[0]]);
        assert!(!view.prune_multi_selection());
        assert_eq!(view.selected_message_id, Some(ids[0]));
    }

    #[test]
    fn a_multiple_selection_down_to_one_row_counts_as_collapsed() {
        let (_dir, mut view) = test_view();
        let ids = view.list_ids();
        view.apply_selection(vec![ids[0], ids[1]]);
        view.list_messages.retain(|message| message.id == ids[1]);
        assert!(view.prune_multi_selection());
        assert_eq!(view.selected_message_id, Some(ids[1]));
    }

    /// A window on an account that can send, with no other data.
    fn sending_window<'a>(
        dir: &TempDir,
        cx: &'a mut gpui::TestAppContext,
    ) -> (Entity<RootView>, i64, &'a mut gpui::VisualTestContext) {
        cx.update(|cx| {
            theme::init(theme::Appearance::Dark, cx);
            locale::init(Language::default(), cx);
        });
        let path = dir.path().join("mail.db");
        let account = storage::Database::open(&path)
            .unwrap()
            .create_account("Me", "me@x.test", storage::PROVIDER_IMAP, "{}")
            .unwrap();
        let (view, cx) =
            cx.add_window_view(|_, _| RootView::new_with_database(Config::default(), &path, false));
        (view, account, cx)
    }

    /// A window whose account runs (as far as statuses go) under a sync engine.
    fn sign_in_window<'a>(
        dir: &TempDir,
        config_json: &str,
        cx: &'a mut gpui::TestAppContext,
    ) -> (Entity<RootView>, i64, &'a mut gpui::VisualTestContext) {
        let (view, accounts, cx) = sign_in_window_of(dir, &["me@x.test"], config_json, cx);
        (view, accounts[0], cx)
    }

    /// A main window over IMAP accounts of `emails`, a mail service with no workers.
    fn sign_in_window_of<'a>(
        dir: &TempDir,
        emails: &[&str],
        config_json: &str,
        cx: &'a mut gpui::TestAppContext,
    ) -> (Entity<RootView>, Vec<i64>, &'a mut gpui::VisualTestContext) {
        cx.update(|cx| {
            theme::init(theme::Appearance::Dark, cx);
            locale::init(Language::default(), cx);
            ui::bind_keys(cx);
        });
        let path = dir.path().join("mail.db");
        let db = storage::Database::open(&path).unwrap();
        let accounts = emails
            .iter()
            .map(|email| {
                db.create_account("Me", email, storage::PROVIDER_IMAP, config_json)
                    .unwrap()
            })
            .collect();
        drop(db);
        let (view, cx) =
            cx.add_window_view(|_, _| RootView::new_with_database(Config::default(), &path, false));
        view.update(cx, |view, cx| {
            view.mark_content_ready(cx);
            let (service, _) = MailService::new(view.store.path().to_path_buf());
            view.mail = Some(service);
        });
        (view, accounts, cx)
    }

    fn send_status(
        view: &Entity<RootView>,
        account_id: i64,
        status: AccountStatus,
        cx: &mut gpui::VisualTestContext,
    ) {
        view.update(cx, |view, cx| {
            // No worker runs here: the status is kept by hand, as a running one's would be.
            view.mail
                .as_mut()
                .unwrap()
                .set_status_for_tests(account_id, status.clone());
            view.on_sync_event(SyncEvent::Status { account_id, status }, cx);
        });
        cx.run_until_parked();
    }

    fn refused() -> AccountStatus {
        AccountStatus::AuthFailed {
            error: "invalid credentials".into(),
        }
    }

    /// The account the settings window shows the reconnect panel of, if it is open.
    fn reconnect_shown(view: &Entity<RootView>, cx: &mut gpui::VisualTestContext) -> Option<i64> {
        let handle = view.read_with(cx, |view, _| view.settings_window_for_tests())?;
        handle
            .update(cx, |settings, _, _| settings.reconnect_account())
            .ok()
            .flatten()
    }

    #[gpui::test]
    fn a_lost_sign_in_opens_its_reconnect_panel_once_a_second_refusal_confirms_it(
        cx: &mut gpui::TestAppContext,
    ) {
        let dir = tempfile::tempdir().unwrap();
        let (view, account, cx) = sign_in_window(&dir, "{}", cx);
        let english = Language::English;

        // A first refusal may be the server's moment: nothing is said, it's tried again.
        send_status(&view, account, refused(), cx);
        assert_eq!(reconnect_shown(&view, cx), None);
        view.read_with(cx, |view, _| {
            assert!(view.settings_window_for_tests().is_none());
            assert!(view.sign_in_status(english).is_none());
            let stored = &view.store.state().accounts[0];
            assert_eq!(view.account_health(stored), AccountHealth::Syncing);
            assert_eq!(
                view.sync_status_text(english).unwrap(),
                Key::StatusSyncing.tr(english)
            );
        });

        // Refused again: Settings opens on the account, and the status bar says it.
        send_status(&view, account, AccountStatus::Connecting, cx);
        send_status(&view, account, refused(), cx);
        assert_eq!(reconnect_shown(&view, cx), Some(account));
        view.read_with(cx, |view, _| {
            let (id, text) = view.sign_in_status(english).unwrap();
            assert_eq!(id, account);
            assert!(text.contains("me@x.test"), "{text}");
            let stored = &view.store.state().accounts[0];
            assert_eq!(view.account_health(stored), AccountHealth::SignInFailed);
            assert_eq!(
                view.sign_in_refusal(account).as_deref(),
                Some("invalid credentials")
            );
        });

        // Closed ("Later"): the same refusal doesn't open it again.
        let handle = view.read_with(cx, |view, _| view.settings_window_for_tests().unwrap());
        handle
            .update(cx, |settings, _, cx| settings.close_reconnect_for_tests(cx))
            .unwrap();
        send_status(&view, account, refused(), cx);
        assert_eq!(reconnect_shown(&view, cx), None);

        // Tried again and refused again: it asks again.
        send_status(&view, account, AccountStatus::Connecting, cx);
        send_status(&view, account, refused(), cx);
        assert_eq!(reconnect_shown(&view, cx), Some(account));

        // Signed in: the status bar is back to normal.
        send_status(&view, account, AccountStatus::Idle { last_sync: 1 }, cx);
        view.read_with(cx, |view, _| {
            assert!(view.sign_in_status(english).is_none());
            assert_eq!(view.sign_in_refusal(account), None);
        });
    }

    #[gpui::test]
    fn a_passing_refusal_is_tried_again_and_says_nothing(cx: &mut gpui::TestAppContext) {
        let dir = tempfile::tempdir().unwrap();
        let (view, account, cx) = sign_in_window(&dir, "{}", cx);
        send_status(&view, account, refused(), cx);
        cx.executor().advance_clock(sign_in_alert::RECHECK_DELAY);
        cx.run_until_parked();
        send_status(&view, account, AccountStatus::Connecting, cx);
        send_status(&view, account, AccountStatus::Idle { last_sync: 1 }, cx);
        view.read_with(cx, |view, _| {
            assert!(view.settings_window_for_tests().is_none());
            assert!(view.sign_in_status(Language::English).is_none());
            let stored = &view.store.state().accounts[0];
            assert_eq!(view.account_health(stored), AccountHealth::UpToDate);
        });
    }

    #[gpui::test]
    fn a_missing_password_asks_for_it_at_once(cx: &mut gpui::TestAppContext) {
        let dir = tempfile::tempdir().unwrap();
        let (view, account, cx) = sign_in_window(&dir, "{}", cx);
        // Nothing came out of the keychain: the start fails and asks, with no check.
        view.update(cx, |view, cx| {
            view.start_account_with_secret(account, "{}", None, cx);
        });
        cx.run_until_parked();
        assert_eq!(reconnect_shown(&view, cx), Some(account));
        view.read_with(cx, |view, _| {
            let stored = &view.store.state().accounts[0];
            assert!(view.account_needs_sign_in(stored));
        });
    }

    #[gpui::test]
    fn accounts_that_lost_their_sign_in_are_asked_about_one_at_a_time(
        cx: &mut gpui::TestAppContext,
    ) {
        let dir = tempfile::tempdir().unwrap();
        let (view, accounts, cx) = sign_in_window_of(&dir, &["a@x.test", "b@x.test"], "{}", cx);
        let (first, second) = (accounts[0], accounts[1]);
        view.update(cx, |view, cx| {
            view.fail_account_start_for_tests(first);
            view.ask_sign_in(cx);
        });
        cx.run_until_parked();
        assert_eq!(reconnect_shown(&view, cx), Some(first));

        // The second loses it while the first's panel is up: it waits its turn, also
        // while the first tries its new password (the panel shows how that went).
        view.update(cx, |view, cx| {
            view.fail_account_start_for_tests(second);
            view.ask_sign_in(cx);
        });
        cx.run_until_parked();
        assert_eq!(reconnect_shown(&view, cx), Some(first));
        view.update(cx, |view, _| {
            view.account_start_errors.remove(&first);
        });
        send_status(&view, first, AccountStatus::Connecting, cx);
        assert_eq!(reconnect_shown(&view, cx), Some(first));

        // Putting the first off brings the second up.
        let settings = view
            .read_with(cx, |view, _| view.settings_window_for_tests())
            .unwrap();
        settings
            .update(cx, |settings, _, cx| settings.close_reconnect_for_tests(cx))
            .unwrap();
        cx.run_until_parked();
        assert_eq!(reconnect_shown(&view, cx), Some(second));

        // Closing the window puts it off too: nothing else waits, nothing opens again.
        view.update(cx, |view, cx| view.close_settings_window(cx));
        cx.run_until_parked();
        view.read_with(cx, |view, _| {
            assert!(view.settings_window_for_tests().is_none())
        });
    }

    #[gpui::test]
    fn closing_the_settings_window_brings_up_the_next_account(cx: &mut gpui::TestAppContext) {
        let dir = tempfile::tempdir().unwrap();
        let (view, accounts, cx) = sign_in_window_of(&dir, &["a@x.test", "b@x.test"], "{}", cx);
        // Both fail at once (the keychain gave nothing): one window, on the first.
        view.update(cx, |view, cx| {
            view.start_account_with_secret(accounts[0], "{}", None, cx);
            view.start_account_with_secret(accounts[1], "{}", None, cx);
        });
        cx.run_until_parked();
        assert_eq!(
            cx.windows().len(),
            2,
            "the main window and one settings window"
        );
        assert_eq!(reconnect_shown(&view, cx), Some(accounts[0]));
        view.update(cx, |view, cx| view.close_settings_window(cx));
        cx.run_until_parked();
        assert_eq!(reconnect_shown(&view, cx), Some(accounts[1]));
    }

    #[gpui::test]
    fn removing_the_account_shown_brings_up_the_next(cx: &mut gpui::TestAppContext) {
        let dir = tempfile::tempdir().unwrap();
        let (view, accounts, cx) = sign_in_window_of(&dir, &["a@x.test", "b@x.test"], "{}", cx);
        view.update(cx, |view, cx| {
            view.start_account_with_secret(accounts[0], "{}", None, cx);
            view.start_account_with_secret(accounts[1], "{}", None, cx);
        });
        cx.run_until_parked();
        assert_eq!(reconnect_shown(&view, cx), Some(accounts[0]));
        view.update(cx, |view, cx| view.remove_account(accounts[0], cx));
        cx.run_until_parked();
        assert_eq!(reconnect_shown(&view, cx), Some(accounts[1]));
    }

    #[gpui::test]
    fn the_sidebar_and_status_bar_open_the_reconnect_panel(cx: &mut gpui::TestAppContext) {
        let dir = tempfile::tempdir().unwrap();
        let (view, account, cx) = sign_in_window(&dir, "{}", cx);
        send_status(&view, account, refused(), cx);
        send_status(&view, account, refused(), cx);
        assert_eq!(reconnect_shown(&view, cx), Some(account));
        view.update(cx, |view, cx| view.close_settings_window(cx));
        cx.run_until_parked();
        assert_eq!(reconnect_shown(&view, cx), None, "asked once per refusal");

        // The sidebar's warning opens it, and doesn't fold the account behind it.
        let warning: &'static str = format!("account-sign-in-{account}").leak();
        let bounds = cx.debug_bounds(warning).expect("the sidebar's warning");
        cx.simulate_click(bounds.center(), Default::default());
        cx.run_until_parked();
        assert_eq!(reconnect_shown(&view, cx), Some(account));
        view.read_with(cx, |view, _| assert!(view.collapsed_accounts.is_empty()));
        view.update(cx, |view, cx| view.close_settings_window(cx));
        cx.run_until_parked();

        // So does the status bar's, in place of "Get mail".
        let bounds = cx
            .debug_bounds("sign-in-status")
            .expect("the status bar's warning");
        cx.simulate_click(bounds.center(), Default::default());
        cx.run_until_parked();
        assert_eq!(reconnect_shown(&view, cx), Some(account));
    }

    #[gpui::test]
    fn removing_an_account_forgets_its_refusals(cx: &mut gpui::TestAppContext) {
        let dir = tempfile::tempdir().unwrap();
        let (view, account, cx) = sign_in_window(&dir, "{}", cx);
        send_status(&view, account, refused(), cx);
        send_status(&view, account, refused(), cx);
        view.update(cx, |view, cx| view.remove_account(account, cx));
        cx.run_until_parked();
        view.read_with(cx, |view, _| {
            assert!(view.sign_in_status(Language::English).is_none());
            assert!(!view
                .sign_in_alerts
                .needs_user(account, AccountHealth::SignInFailed, false));
        });
    }

    #[gpui::test]
    fn the_update_dialog_is_modal_until_put_off(cx: &mut gpui::TestAppContext) {
        use crate::auto_update_ui::AutoUpdater;
        use auto_update::{Install, Package, Prepared, Status};

        let dir = tempfile::tempdir().unwrap();
        let (view, _, cx) = sending_window(&dir, cx);
        // Windows draws the UI only once the window has settled (`content_ready`).
        view.update(cx, |view, cx| view.mark_content_ready(cx));
        let prepared = Prepared {
            version: "9.0.0".into(),
            install: Install::Package(Package::Pacman),
            file: "/u/f".into(),
        };
        let updater = cx.update(|_, cx| {
            cx.new(|_| AutoUpdater::for_tests(Status::ReadyToInstall(prepared.clone()), false))
        });
        // A menu open as it comes up would be drawn, and clicked, above it.
        view.update(cx, |view, _| {
            view.filter_menu = Some(point(px(10.0), px(10.0)))
        });
        view.update_in(cx, |view, window, cx| {
            view.attach_update_dialog(updater.clone(), window, cx)
        });
        cx.run_until_parked();
        view.read_with(cx, |view, cx| {
            assert!(view.dialog_open(cx));
            assert!(view.filter_menu.is_none(), "closed under the dialog");
        });
        // Modal: the palette stays shut behind it.
        view.update_in(cx, |view, window, cx| {
            view.toggle_command_palette(window, cx)
        });
        view.read_with(cx, |view, _| assert!(!view.command_palette_is_open()));

        // It has the keyboard: Escape puts the update off, which the status bar keeps.
        cx.simulate_keystrokes("escape");
        cx.run_until_parked();
        view.read_with(cx, |view, cx| assert!(!view.dialog_open(cx)));
        updater.read_with(cx, |updater, _| {
            assert!(updater.prompt().is_none());
            assert!(crate::auto_update_ui::indicator(updater.status()).is_some());
        });

        // Closed by the update moving on (installed from Settings), it gives the
        // keyboard back, and comes back afresh.
        let fresh = AutoUpdater::for_tests(Status::ReadyToInstall(prepared.clone()), false);
        let updater = cx.update(|_, cx| cx.new(|_| fresh));
        view.update_in(cx, |view, window, cx| {
            view.attach_update_dialog(updater.clone(), window, cx)
        });
        cx.run_until_parked();
        let dialog = view.read_with(cx, |view, _| view.update_dialog.clone().unwrap());
        assert!(cx.update(|window, cx| dialog.read(cx).has_keyboard_for_tests(window)));
        let installing = Status::Installing {
            version: "9.0.0".into(),
        };
        updater.update(cx, |updater, cx| {
            updater.set_status_for_tests(installing, cx)
        });
        cx.run_until_parked();
        view.read_with(cx, |view, cx| assert!(!view.dialog_open(cx)));
        assert!(!cx.update(|window, cx| dialog.read(cx).has_keyboard_for_tests(window)));
        let ready = Status::ReadyToInstall(prepared);
        updater.update(cx, |updater, cx| updater.set_status_for_tests(ready, cx));
        cx.run_until_parked();
        assert!(cx.update(|window, cx| dialog.read(cx).has_keyboard_for_tests(window)));
    }

    #[gpui::test]
    fn a_quit_asked_while_held_mail_goes_out_joins_it(cx: &mut gpui::TestAppContext) {
        let dir = tempfile::tempdir().unwrap();
        let (view, _, cx) = sending_window(&dir, cx);
        let ran = Rc::new(Cell::new(0));
        let step = |ran: &Rc<Cell<i32>>, bit: i32| -> crate::BeforeQuit {
            let ran = ran.clone();
            Box::new(move |_| ran.set(ran.get() | bit))
        };
        view.update(cx, |view, cx| {
            // A quit (e.g. the relaunch into an update) waits for held mail.
            view.queue_before_quit(Some(step(&ran, 1)));
            view.quit_pending = true;
            // Quitting again (Ctrl+Q, Restart now) doesn't go around it, and joins it.
            view.queue_before_quit(Some(step(&ran, 2)));
            assert!(!view.may_quit(cx));
            view.queue_before_quit(None);
        });
        let then = view.update(cx, |view, _| {
            view.quit_pending = false;
            view.take_before_quit()
        });
        cx.update(|_, cx| then.expect("kept")(cx));
        assert_eq!(ran.get(), 3, "both ran");
        // With no quit on its way, a new one replaces what an abandoned one left.
        view.update(cx, |view, _| {
            view.queue_before_quit(Some(step(&ran, 4)));
            view.queue_before_quit(None);
            assert!(view.take_before_quit().is_none());
        });
    }

    #[gpui::test]
    fn the_update_dialog_takes_the_password_as_typed(cx: &mut gpui::TestAppContext) {
        use crate::auto_update_ui::{AutoUpdater, Prompt};
        use auto_update::{Install, Package, Prepared, Status};

        let dir = tempfile::tempdir().unwrap();
        let (view, _, cx) = sending_window(&dir, cx);
        // Windows draws the UI only once the window has settled (`content_ready`).
        view.update(cx, |view, cx| view.mark_content_ready(cx));
        let prepared = Prepared {
            version: "9.0.0".into(),
            install: Install::Package(Package::Pacman),
            file: "/u/f".into(),
        };
        let status = Status::NeedsPassword {
            prepared,
            wrong: false,
        };
        let updater = cx.update(|_, cx| cx.new(|_| AutoUpdater::for_tests(status, true)));
        view.update_in(cx, |view, window, cx| {
            view.attach_update_dialog(updater.clone(), window, cx)
        });
        cx.run_until_parked();
        // The field has the keyboard: typing doesn't reach the window behind.
        cx.simulate_input("secret");
        let dialog = view.read_with(cx, |view, _| view.update_dialog.clone().unwrap());
        let typed = dialog.read_with(cx, |dialog, cx| dialog.password_for_tests(cx));
        assert_eq!(typed.as_deref(), Some("secret"));
        updater.read_with(cx, |updater, _| {
            assert!(matches!(updater.prompt(), Some(Prompt::Password { .. })));
        });
    }

    /// A window whose Inbox has the thread "a" (three unread messages, the newest
    /// last), and a message alone older than it; Sent has the user's answer in "a".
    fn conversation_window<'a>(
        dir: &TempDir,
        cx: &'a mut gpui::TestAppContext,
    ) -> (Entity<RootView>, [i64; 5], &'a mut gpui::VisualTestContext) {
        let (view, account, cx) = sending_window(dir, cx);
        let ids = view.update(cx, |view, _| {
            let folder = |path, role: &str| {
                view.store
                    .database()
                    .upsert_remote_folder(account, path, "", role, Some(role))
                    .unwrap()
            };
            let inbox = folder(storage::system::INBOX, "inbox");
            let sent = folder(storage::system::SENT, "sent");
            folder(storage::system::TRASH, "trash");
            let put = |folder, uid, thread: &str, sender: &str| {
                thread_message(view, account, (folder, uid), thread, sender)
            };
            [
                put(inbox, 1, "b", "Shop"),
                put(inbox, 2, "a", "Ana Lima"),
                put(inbox, 3, "a", "Bob Ray"),
                put(sent, 4, "a", "Me"),
                put(inbox, 5, "a", "Ana Lima"),
            ]
        });
        view.update(cx, |view, _| view.reload_from_database());
        (view, ids, cx)
    }

    /// Stores a message of `thread` at `place` (folder and uid, which dates it too).
    fn thread_message(
        view: &RootView,
        account: i64,
        (folder, uid): (i64, u32),
        thread: &str,
        sender: &str,
    ) -> i64 {
        let message = storage::NewRemoteMessage {
            sender: sender.into(),
            sender_email: format!("{}@x.test", sender.to_lowercase().replace(' ', ".")),
            subject: thread.into(),
            message_id_hdr: Some(format!("{uid}@x")),
            thread_id: Some(thread.into()),
            date_ts: i64::from(uid),
            unread: sender != "Me",
            ..Default::default()
        };
        view.store
            .database()
            .insert_remote_message(account, folder, uid, &message)
            .unwrap()
    }

    #[gpui::test]
    fn a_conversation_is_one_row_and_opens_whole(cx: &mut gpui::TestAppContext) {
        let dir = tempfile::tempdir().expect("tempdir");
        let (view, [alone, first, second, sent, last], cx) = conversation_window(&dir, cx);
        view.update(cx, |view, cx| {
            assert_eq!(view.list_ids(), [last, alone]);
            assert_eq!(view.conversations.count(last), 3);
            view.select_only(last);
            view.on_message_selection_changed(cx);
            let open: Vec<i64> = view.open_conversation.iter().map(|m| m.id).collect();
            assert_eq!(open, [first, second, sent, last]);
            assert_eq!(view.open_message_id(), Some(last));
            view.open_conversation_message(sent, cx);
            assert_eq!(view.open_message_id(), Some(sent));
            assert_eq!(view.selected_message_id, Some(last), "the row stays");
        });
        cx.run_until_parked();
        // Once read, all of it is.
        cx.executor().advance_clock(MARK_READ_DELAY);
        cx.run_until_parked();
        view.update(cx, |view, cx| {
            assert!(!view.list_messages[0].unread);
            for id in [first, second, last] {
                assert!(
                    !view
                        .store
                        .database()
                        .get_message(id)
                        .unwrap()
                        .unwrap()
                        .unread
                );
            }
            // And unread again, all of it.
            view.toggle_message_read(cx);
        });
        cx.run_until_parked();
        view.update(cx, |view, cx| {
            assert!(view.list_messages[0].unread);
            assert!(view.command_context().message_unread());
            assert!(
                view.store
                    .database()
                    .get_message(first)
                    .unwrap()
                    .unwrap()
                    .unread
            );
            view.select_only(alone);
            view.on_message_selection_changed(cx);
            assert!(view.open_conversation.is_empty(), "nothing to choose from");
        });
    }

    #[gpui::test]
    fn what_is_being_read_stays_when_the_conversation_grows(cx: &mut gpui::TestAppContext) {
        let dir = tempfile::tempdir().expect("tempdir");
        let (view, [alone, .., last], cx) = conversation_window(&dir, cx);
        view.update(cx, |view, cx| {
            view.select_only(last);
            view.on_message_selection_changed(cx);
            let account = view.store.state().accounts[0].id;
            let folders = view.store.database().list_folders(account).unwrap();
            let inbox = folders.iter().find(|f| f.path == storage::system::INBOX);
            let inbox = inbox.expect("inbox").id;
            let newest = thread_message(view, account, (inbox, 9), "a", "Bob Ray");
            view.reload_from_database();
            assert_eq!(view.list_ids(), [newest, alone]);
            assert_eq!(view.selected_message_id, Some(newest));
            assert_eq!(view.open_message_id(), Some(last));
            assert_eq!(view.open_conversation.len(), 5);
            // A notification about any of it opens that one.
            view.clear_message_selection();
            view.open_from_notification(Some(last), cx);
            assert_eq!(view.open_message_id(), Some(last));
            assert_eq!(view.selected_message_id, Some(newest));
            // Ungrouped, what is open is its own row.
            view.set_conversation_view(false, cx);
            assert_eq!(view.list_messages.len(), 5);
            assert_eq!(view.selected_message_id, Some(last));
            assert!(view.open_conversation.is_empty());
        });
    }

    #[gpui::test]
    fn deleting_a_conversation_takes_its_messages_of_the_folder_and_opens_the_next(
        cx: &mut gpui::TestAppContext,
    ) {
        let dir = tempfile::tempdir().expect("tempdir");
        let (view, [alone, first, second, sent, last], cx) = conversation_window(&dir, cx);
        view.update(cx, |view, cx| {
            view.select_only(last);
            view.on_message_selection_changed(cx);
            view.delete_message_to_trash(cx);
            assert_eq!(view.selected_message_id, Some(alone));
        });
        cx.run_until_parked();
        view.update_in(cx, |view, window, cx| {
            assert_eq!(view.list_ids(), [alone]);
            for id in [first, second, last] {
                assert_eq!(view.store.database().message_is_in_trash(id), Ok(true));
            }
            assert_eq!(view.store.database().message_is_in_trash(sent), Ok(false));
            view.undo_last(window, cx);
        });
        cx.run_until_parked();
        view.read_with(cx, |view, _| assert_eq!(view.list_ids(), [last, alone]));
    }

    #[gpui::test]
    fn one_message_of_a_conversation_can_be_deleted(cx: &mut gpui::TestAppContext) {
        let dir = tempfile::tempdir().expect("tempdir");
        let (view, [alone, first, second, _, last], cx) = conversation_window(&dir, cx);
        view.update(cx, |view, cx| {
            view.select_only(last);
            view.on_message_selection_changed(cx);
            view.open_conversation_message(first, cx);
            view.delete_from_conversation(first, cx);
            assert_eq!(view.open_message_id(), Some(last), "the row's own message");
            // The row's own: the next newest takes its place.
            view.delete_from_conversation(last, cx);
            assert_eq!(view.list_ids(), [second, alone]);
            assert_eq!(view.selected_message_id, Some(second));
            assert_eq!(view.store.database().message_is_in_trash(second), Ok(false));
        });
        cx.run_until_parked();
    }

    #[gpui::test]
    fn archiving_a_conversation_leaves_the_keys_on_the_row_after_it(cx: &mut gpui::TestAppContext) {
        let dir = tempfile::tempdir().expect("tempdir");
        let (view, [alone, .., last], cx) = conversation_window(&dir, cx);
        view.update(cx, |view, cx| {
            let account = view.store.state().accounts[0].id;
            view.store
                .database()
                .upsert_remote_folder(
                    account,
                    storage::system::ARCHIVE,
                    "",
                    "Archive",
                    Some("archive"),
                )
                .unwrap();
            view.select_only(last);
            view.on_message_selection_changed(cx);
            view.archive_message(cx);
        });
        cx.run_until_parked();
        view.update(cx, |view, _| {
            assert_eq!(view.list_ids(), [alone]);
            assert_eq!(view.selected_message_id, None);
            assert_eq!(view.selection_focus, Some(alone));
        });
    }

    #[gpui::test]
    fn reporting_a_conversation_as_spam_mutes_only_the_row_reported(cx: &mut gpui::TestAppContext) {
        let dir = tempfile::tempdir().expect("tempdir");
        let (view, [alone, .., last], cx) = conversation_window(&dir, cx);
        view.update(cx, |view, cx| {
            let account = view.store.state().accounts[0].id;
            view.store
                .database()
                .upsert_remote_folder(account, storage::system::JUNK, "", "Junk", Some("junk"))
                .unwrap();
            view.select_only(last);
            view.on_message_selection_changed(cx);
            view.mark_message_junk(cx);
        });
        cx.run_until_parked();
        view.update(cx, |view, _| {
            assert_eq!(view.list_ids(), [alone]);
            let muted: Vec<&str> = view
                .notify_senders()
                .iter()
                .map(|sender| sender.email.as_str())
                .collect();
            assert_eq!(muted, ["ana.lima@x.test"], "not Bob, who also wrote");
        });
    }

    #[gpui::test]
    fn search_and_drafts_list_each_message(cx: &mut gpui::TestAppContext) {
        let dir = tempfile::tempdir().expect("tempdir");
        let (view, _, cx) = conversation_window(&dir, cx);
        view.update(cx, |view, _| {
            view.last_search_query = "x.test".into();
            view.reload_message_list();
            assert_eq!(view.list_messages.len(), 5);
            assert!(!view.conversations.is_several(view.list_messages[0].id));
        });
    }

    fn draft_to(recipient: &str) -> Draft {
        Draft {
            from: Address::new(None::<String>, "me@x.test"),
            to: vec![Address::new(None::<String>, recipient)],
            subject: "Hi".into(),
            ..Default::default()
        }
    }

    #[gpui::test]
    fn a_sent_message_is_held_and_its_send_can_be_undone(cx: &mut gpui::TestAppContext) {
        let dir = tempfile::tempdir().expect("tempdir");
        let (view, account, cx) = sending_window(&dir, cx);
        view.update_in(cx, |view, window, cx| {
            // Junk had muted the person written to: writing lifts that.
            let source = storage::JunkSource {
                account_id: account,
                message_id: 1,
                header: None,
            };
            view.store
                .database()
                .mute_sender_from_junk("a@x.test", source, 1)
                .unwrap();
            view.store.refresh_senders();
            view.send_draft(account, draft_to("a@x.test"), None, None, None, cx)
                .unwrap();
            assert!(view.notify_senders().is_empty());
            assert!(view.store.database().wrote_to("a@x.test").unwrap());
            let now = dates::now_unix();
            assert!(view
                .store
                .database()
                .due_outgoing(account, now)
                .unwrap()
                .is_empty());
            assert_eq!(
                view.store
                    .database()
                    .due_outgoing(account, now + 6)
                    .unwrap()
                    .len(),
                1
            );
            assert!(view.store.state().unsent.is_empty(), "held, not scheduled");
            assert!(view.undo.notice().unwrap().can_undo);
            view.undo_last(window, cx);
            assert_eq!(view.store.database().outbox_count().unwrap(), 0);
            assert!(!view.compose_windows.is_empty(), "back to writing it");
            assert!(view.undo.is_empty());
        });
    }

    #[gpui::test]
    fn the_time_to_undo_a_send_runs_out(cx: &mut gpui::TestAppContext) {
        let dir = tempfile::tempdir().expect("tempdir");
        let (view, account, cx) = sending_window(&dir, cx);
        view.update(cx, |view, cx| {
            view.send_draft(account, draft_to("a@x.test"), None, None, None, cx)
                .unwrap();
        });
        cx.executor().advance_clock(Duration::from_secs(6));
        cx.run_until_parked();
        view.update_in(cx, |view, window, cx| {
            assert!(view.undo.is_empty() && view.undo.notice().is_none());
            // Already on its way: said so, rather than opened for editing.
            let id = view.store.database().outbox(account).unwrap()[0].id;
            view.store.database().claim_outgoing(id, 1).unwrap();
            view.undo.push(UndoStep::Queued(id));
            view.undo_last(window, cx);
            assert!(view.compose_windows.is_empty());
            assert!(!view.undo.notice().unwrap().can_undo);

            view.set_undo_send_secs(0, cx);
            view.send_draft(account, draft_to("b@x.test"), None, None, None, cx)
                .unwrap();
            assert_eq!(
                view.store
                    .database()
                    .due_outgoing(account, dates::now_unix())
                    .unwrap()
                    .len(),
                1
            );
            assert!(view.undo.is_empty());
            view.set_undo_send_secs(99, cx);
            assert_eq!(view.undo_send_secs, MAX_UNDO_SEND_SECS);
        });
    }

    #[gpui::test]
    fn a_scheduled_message_is_listed_and_can_go_now(cx: &mut gpui::TestAppContext) {
        let dir = tempfile::tempdir().expect("tempdir");
        let (view, account, cx) = sending_window(&dir, cx);
        view.update(cx, |view, cx| {
            let at = dates::now_unix() + 3600;
            view.send_draft(account, draft_to("a@x.test"), None, None, Some(at), cx)
                .unwrap();
            let item = view.store.state().unsent[0].clone();
            assert_eq!((item.scheduled_at, item.retrying), (Some(at), false));
            assert_eq!(item.subject, "Hi");
            assert!(view.held_mail_is_out(cx), "quitting leaves it for its time");
            view.retry_unsent(item.id, cx);
            assert!(view.store.state().unsent.is_empty());
            assert_eq!(
                view.store
                    .database()
                    .due_outgoing(account, dates::now_unix())
                    .unwrap()
                    .len(),
                1
            );
        });
    }

    #[gpui::test]
    fn a_folder_is_marked_read_and_the_trash_emptied(cx: &mut gpui::TestAppContext) {
        let dir = tempfile::tempdir().expect("tempdir");
        cx.update(|cx| {
            theme::init(theme::Appearance::Dark, cx);
            locale::init(Language::default(), cx);
        });
        let path = dir.path().join("mail.db");
        let (view, cx) =
            cx.add_window_view(|_, _| RootView::new_with_database(Config::default(), &path, true));
        let menu = |path: &str| FolderMenu {
            position: Point::default(),
            account_id: None,
            path: path.into(),
            name: "".into(),
            has_unread: false,
            has_messages: false,
        };
        let inbox = menu(storage::system::INBOX).query();
        let trash = menu(storage::system::TRASH).query();
        let ids = view.read_with(cx, |view, _| view.list_ids());
        view.update(cx, |view, cx| {
            assert!(
                view.store
                    .database()
                    .global_unread(storage::system::INBOX)
                    .unwrap()
                    > 0
            );
            let inbox_path = storage::system::INBOX.to_string();
            view.open_folder_menu(Point::default(), None, inbox_path, "".into(), cx);
            let menu = view.folder_menu.take().unwrap();
            assert!(menu.has_unread && menu.has_messages);
            view.mark_all_read(&inbox, cx);
            for id in &ids[..2] {
                mail_actions::trash(view.store.database(), *id).unwrap();
            }
        });
        cx.run_until_parked();
        let kept = view.update_in(cx, |view, window, cx| {
            assert_eq!(
                view.store.database().global_unread(storage::system::INBOX),
                Ok(0)
            );
            view.confirm_empty_folder(trash.clone(), window, cx);
            view.store.database().list_messages(&inbox).unwrap().len()
        });
        cx.simulate_prompt_answer(Key::CommandDeletePermanent.tr(Language::default()));
        cx.run_until_parked();
        view.read_with(cx, |view, _| {
            assert!(view
                .store
                .database()
                .list_messages(&trash)
                .unwrap()
                .is_empty());
            assert_eq!(
                view.store.database().list_messages(&inbox).unwrap().len(),
                kept
            );
            assert!(view.undo.is_empty(), "gone for good");
        });
    }

    #[gpui::test]
    fn what_moves_while_the_question_is_open_is_not_deleted(cx: &mut gpui::TestAppContext) {
        let dir = tempfile::tempdir().expect("tempdir");
        cx.update(|cx| {
            theme::init(theme::Appearance::Dark, cx);
            locale::init(Language::default(), cx);
        });
        let path = dir.path().join("mail.db");
        let (view, cx) =
            cx.add_window_view(|_, _| RootView::new_with_database(Config::default(), &path, true));
        let members = view.update_in(cx, |view, window, cx| {
            let row = view.list_ids()[0];
            let members = view.conversations.messages_of(&[row]);
            view.confirm_delete_forever(vec![row], window, cx);
            // Another client moves it meanwhile.
            for id in &members {
                mail_actions::trash(view.store.database(), *id).unwrap();
            }
            members
        });
        cx.simulate_prompt_answer(Key::CommandDeletePermanent.tr(Language::default()));
        cx.run_until_parked();
        view.read_with(cx, |view, _| {
            for id in &members {
                assert!(view.store.database().message_is_in_trash(*id).unwrap());
            }
        });
    }

    #[gpui::test]
    fn deleting_for_good_from_the_inbox_skips_the_trash(cx: &mut gpui::TestAppContext) {
        let dir = tempfile::tempdir().expect("tempdir");
        cx.update(|cx| {
            theme::init(theme::Appearance::Dark, cx);
            locale::init(Language::default(), cx);
        });
        let path = dir.path().join("mail.db");
        let (view, cx) =
            cx.add_window_view(|_, _| RootView::new_with_database(Config::default(), &path, true));
        let (row, members) = view.update_in(cx, |view, window, cx| {
            let row = view.list_ids()[0];
            let members = view.conversations.messages_of(&[row]);
            view.select_only(row);
            view.on_message_selection_changed(cx);
            assert!(commands::command_enabled(
                &CommandId::MessageDeletePermanent,
                &view.command_context()
            ));
            view.execute_command(&CommandId::MessageDeletePermanent, window, cx);
            (row, members)
        });
        cx.simulate_prompt_answer(Key::CommandDeletePermanent.tr(Language::default()));
        cx.run_until_parked();
        view.read_with(cx, |view, _| {
            // Rows deleted, not moved: nothing waits in the Trash.
            for id in &members {
                let message = view.store.database().get_message(*id).unwrap();
                assert!(message.is_none(), "{id} gone");
            }
            assert!(!view.list_ids().contains(&row));
            assert!(view.undo.is_empty(), "gone for good");
        });
    }

    /// Where the app draws its own dialog (Linux), the red button of the question is
    /// clicked: Cancel keeps the message, Delete Permanently deletes it.
    #[cfg(not(any(target_os = "macos", target_os = "windows")))]
    #[gpui::test]
    fn clicking_the_red_button_deletes_for_good(cx: &mut gpui::TestAppContext) {
        let dir = tempfile::tempdir().expect("tempdir");
        cx.update(|cx| {
            theme::init(theme::Appearance::Dark, cx);
            locale::init(Language::default(), cx);
            ui::prompt::init(cx);
        });
        let path = dir.path().join("mail.db");
        let (view, cx) =
            cx.add_window_view(|_, _| RootView::new_with_database(Config::default(), &path, true));
        let ask = |cx: &mut gpui::VisualTestContext| {
            view.update_in(cx, |view, window, cx| {
                let row = view.list_ids()[0];
                view.confirm_delete_forever(vec![row], window, cx);
                view.conversations.messages_of(&[row])
            })
        };
        let bounds = |cx: &mut gpui::VisualTestContext, selector: &'static str| {
            cx.run_until_parked();
            cx.debug_bounds(selector).expect("the dialog is drawn")
        };
        let click = |cx: &mut gpui::VisualTestContext, at: gpui::Bounds<Pixels>| {
            cx.simulate_click(at.center(), gpui::Modifiers::none());
            cx.run_until_parked();
        };

        let kept = ask(cx);
        let cancel = bounds(cx, "prompt-action-1");
        click(cx, cancel);
        // Cancel closed the dialog: Enter, which would answer Delete Permanently,
        // reaches nothing (the main window binds no Enter).
        cx.simulate_keystrokes("enter");
        cx.run_until_parked();
        view.read_with(cx, |view, _| {
            for id in &kept {
                assert!(view.store.database().get_message(*id).unwrap().is_some());
            }
        });

        let members = ask(cx);
        assert_eq!(members, kept);
        let delete = bounds(cx, "prompt-action-0");
        click(cx, delete);
        view.read_with(cx, |view, _| {
            for id in &members {
                assert!(view.store.database().get_message(*id).unwrap().is_none());
            }
        });
    }

    /// Opens in the reader a message with the source `raw`.
    fn open_source(view: &mut RootView, account: i64, raw: &[u8]) -> i64 {
        let folder = view
            .store
            .database()
            .upsert_remote_folder(account, storage::system::INBOX, "", "INBOX", None)
            .unwrap();
        let message = storage::NewRemoteMessage {
            sender: "Shop".into(),
            sender_email: "News@Shop.test".into(),
            subject: "Sale".into(),
            ..Default::default()
        };
        let id = view
            .store
            .database()
            .insert_remote_message(account, folder, 1, &message)
            .unwrap();
        view.store
            .database()
            .store_body(id, raw, "b", "text", "b", "b", &[])
            .unwrap();
        view.reload_message_list();
        view.selected_message_id = Some(id);
        view.reload_selected_detail();
        id
    }

    #[gpui::test]
    fn leaving_a_list_by_mail_sends_what_it_asks(cx: &mut gpui::TestAppContext) {
        let dir = tempfile::tempdir().expect("tempdir");
        let (view, account, cx) = sending_window(&dir, cx);
        let raw = b"List-Unsubscribe: <mailto:out@shop.test?subject=stop>\r\n\r\nb";
        let id = view.update_in(cx, |view, window, cx| {
            let id = open_source(view, account, raw);
            view.confirm_unsubscribe(window, cx);
            id
        });
        cx.simulate_prompt_answer(Key::CommandUnsubscribe.tr(Language::default()));
        cx.run_until_parked();
        view.update(cx, |view, _| {
            let row = view.store.database().outbox(account).unwrap().remove(0);
            assert_eq!(row.recipients, ["out@shop.test"]);
            assert!(String::from_utf8_lossy(&row.raw).contains("Subject: stop"));
            assert!(view.unsubscribed.contains(&id));
            // Other mail offers nothing.
            open_source(view, account, b"Subject: s\r\n\r\nb");
            assert!(view.reader_unsubscribe.is_empty());
        });
    }

    #[gpui::test]
    fn a_senders_images_can_always_load(cx: &mut gpui::TestAppContext) {
        let dir = tempfile::tempdir().expect("tempdir");
        let (view, account, cx) = sending_window(&dir, cx);
        view.update(cx, |view, cx| {
            open_source(view, account, b"Subject: s\r\n\r\nb");
            let detail = view.selected_detail.clone().unwrap();
            assert!(!view.remote_allowed_for(&detail));
            view.set_image_sender("news@shop.test", true, cx);
            assert!(view.remote_allowed_for(&detail));
            assert_eq!(view.image_senders(), ["news@shop.test"]);
            view.set_image_sender("news@shop.test", false, cx);
            assert!(!view.remote_allowed_for(&detail));
        });
    }

    #[gpui::test]
    fn the_source_is_shown_and_saved(cx: &mut gpui::TestAppContext) {
        let dir = tempfile::tempdir().expect("tempdir");
        let (view, account, cx) = sending_window(&dir, cx);
        let raw = b"Subject: s\r\n\r\nb";
        view.update(cx, |view, cx| {
            open_source(view, account, raw);
            view.view_source(cx);
            view.save_message(cx);
        });
        cx.run_until_parked();
        assert_eq!(cx.windows().len(), 2);
        let saved = dir.path().join("saved.eml");
        cx.simulate_new_path_selection(|_| Some(saved.clone()));
        cx.run_until_parked();
        assert_eq!(std::fs::read(saved).unwrap(), raw);
        view.update(cx, |view, cx| {
            view.store
                .database()
                .delete_message(view.selected_message_id.unwrap())
                .unwrap();
            assert_eq!(view.selected_source(cx), None);
            assert!(view.status_note.is_some());
        });
    }

    #[gpui::test]
    fn moves_are_undone_one_after_the_other(cx: &mut gpui::TestAppContext) {
        let dir = tempfile::tempdir().expect("tempdir");
        cx.update(|cx| {
            theme::init(theme::Appearance::Dark, cx);
            locale::init(Language::default(), cx);
        });
        let path = dir.path().join("mail.db");
        let (view, cx) =
            cx.add_window_view(|_, _| RootView::new_with_database(Config::default(), &path, true));
        let ids = view.read_with(cx, |view, _| view.list_ids()[..3].to_vec());
        let places = view.read_with(cx, |view, _| {
            let place = |id: &i64| view.store.database().message_place(*id).unwrap();
            ids.iter().map(place).collect::<Vec<_>>()
        });
        view.update(cx, |view, cx| {
            assert!(!view.command_context().can_undo);
            view.run_action_on_message(ids[0], cx, mail_actions::trash);
            let notice = view.undo.notice().unwrap().text.clone();
            assert_eq!(
                notice,
                locale::moved_notice(Language::default(), 1, "Trash")
            );
            view.apply_selection(ids[1..].to_vec());
            view.apply_action_to_selection(mail_actions::archive, cx);
        });
        cx.run_until_parked();
        for (undone, left) in [(1..3, 1), (0..1, 0)] {
            view.update_in(cx, |view, window, cx| {
                view.execute_command(&CommandId::Undo, window, cx)
            });
            cx.run_until_parked();
            view.read_with(cx, |view, _| {
                for ix in undone {
                    assert_eq!(
                        view.store.database().message_place(ids[ix]).unwrap(),
                        places[ix]
                    );
                    assert!(view.list_ids().contains(&ids[ix]));
                }
                assert_eq!(view.undo.is_empty(), left == 0);
            });
        }
        // Reading, starring and deleting for good are no moves.
        view.update(cx, |view, cx| {
            view.run_action_on_message(ids[0], cx, |db, id| {
                mail_actions::set_starred(db, id, true)
            });
            view.run_action_on_message(ids[0], cx, mail_actions::delete_permanently);
            assert!(view.undo.is_empty());
        });
    }

    #[gpui::test]
    fn editing_a_message_still_being_retried_stops_it_first(cx: &mut gpui::TestAppContext) {
        let dir = tempfile::tempdir().expect("tempdir");
        cx.update(|cx| {
            theme::init(theme::Appearance::Dark, cx);
            locale::init(Language::default(), cx);
        });
        let path = dir.path().join("mail.db");
        let (view, cx) =
            cx.add_window_view(|_, _| RootView::new_with_database(Config::default(), &path, true));
        view.update_in(cx, |view, window, cx| {
            let account = view.store.state().accounts[0].id;
            let id = view
                .store
                .database()
                .enqueue_outgoing(
                    account,
                    "a@x.com",
                    &["b@x.com".into()],
                    b"Subject: s\r\n\r\nb",
                    None,
                )
                .unwrap();
            view.store
                .database()
                .defer_outgoing(id, "connect", 9_999_999_999)
                .unwrap();
            view.refresh_unsent();
            assert!(view.store.state().unsent[0].retrying);

            view.edit_unsent(id, window, cx);
            let row = view.store.database().outgoing(id).unwrap().unwrap();
            assert_eq!(row.state, OutgoingState::Failed);
            assert!(!view.compose_windows.is_empty());
        });
    }

    #[gpui::test]
    fn an_unsent_message_being_edited_is_left_alone(cx: &mut gpui::TestAppContext) {
        let dir = tempfile::tempdir().expect("tempdir");
        cx.update(|cx| {
            theme::init(theme::Appearance::Dark, cx);
            locale::init(Language::default(), cx);
        });
        let path = dir.path().join("mail.db");
        let (view, cx) =
            cx.add_window_view(|_, _| RootView::new_with_database(Config::default(), &path, true));
        let raw: &[u8] = b"Subject: s\r\n\r\nb";
        let ids = view.update_in(cx, |view, window, cx| {
            let account = view.store.state().accounts[0].id;
            let queue = || {
                let id = view
                    .store
                    .database()
                    .enqueue_outgoing(account, "a@x.com", &["b@x.com".into()], raw, None)
                    .unwrap();
                view.store
                    .database()
                    .defer_outgoing(id, "connect", 9_999_999_999)
                    .unwrap();
                id
            };
            let ids = (queue(), queue());
            view.edit_unsent(ids.0, window, cx);
            ids
        });
        cx.run_until_parked();
        view.update_in(cx, |view, window, cx| {
            // Retrying what compose holds would send both versions.
            view.retry_unsent(ids.0, cx);
            let row = view.store.database().outgoing(ids.0).unwrap().unwrap();
            assert_eq!(row.state, OutgoingState::Failed);
            assert_eq!(
                view.status_note.as_ref().map(|note| note.as_ref()),
                Some(Key::UnsentBeingEdited.tr(Language::default()))
            );

            // Another one opens beside it, and asking again brings its window back.
            view.edit_unsent(ids.1, window, cx);
            view.edit_unsent(ids.0, window, cx);
            assert_eq!(view.compose_windows.len(), 2);
            let row = view.store.database().outgoing(ids.1).unwrap().unwrap();
            assert_eq!(row.state, OutgoingState::Failed);
        });
    }

    #[test]
    fn a_search_is_not_held_to_the_rules_of_the_folder_it_started_from() {
        let (_dir, mut view) = test_view();
        view.apply_mailbox_selection(Selection::Global(GlobalMailbox::Sent));
        assert!(view.showing_sent());
        view.last_search_query = "x".into();
        assert!(!view.showing_sent());
        assert!(!view.showing_trash());

        let ids = view.list_ids();
        view.multi_selection = vec![ids[0], ids[1]];
        view.list_messages[0].folders_csv = ",sys:trash,".into();
        view.list_messages[1].folders_csv = ",sys:inbox,".into();
        assert!(!view.showing_trash());
        view.list_messages[1].folders_csv = ",sys:trash,".into();
        assert!(view.showing_trash());
    }

    #[gpui::test]
    fn the_unsent_list_notices_a_stuck_message_by_itself(cx: &mut gpui::TestAppContext) {
        let dir = tempfile::tempdir().expect("tempdir");
        cx.update(|cx| {
            theme::init(theme::Appearance::Dark, cx);
            locale::init(Language::default(), cx);
        });
        let path = dir.path().join("mail.db");
        let view = cx.new(|_| RootView::new_with_database(Config::default(), &path, true));
        view.update(cx, |view, cx| {
            view.watch_unsent(cx);
            let id = view
                .store
                .database()
                .enqueue_outgoing(
                    view.store.state().accounts[0].id,
                    "a@x.com",
                    &["b@x.com".into()],
                    b"r",
                    None,
                )
                .unwrap();
            view.store
                .database()
                .defer_outgoing(id, "connect", 9_999_999_999)
                .unwrap();
            assert!(view.store.state().unsent.is_empty());
        });
        cx.executor().advance_clock(UNSENT_REFRESH);
        cx.run_until_parked();
        view.read_with(cx, |view, _| assert_eq!(view.store.state().unsent.len(), 1));
    }

    #[gpui::test]
    fn the_find_bar_only_searches_again_when_the_text_changes(cx: &mut gpui::TestAppContext) {
        let dir = tempfile::tempdir().expect("tempdir");
        cx.update(|cx| {
            theme::init(theme::Appearance::Dark, cx);
            locale::init(Language::default(), cx);
            html_view::init(cx);
        });
        let path = dir.path().join("mail.db");
        let (view, cx) =
            cx.add_window_view(|_, _| RootView::new_with_database(Config::default(), &path, true));
        view.update_in(cx, |view, window, cx| {
            view.selected_message_id = Some(view.list_ids()[0]);
            view.reload_selected_detail();
            view.mark_content_ready(cx);
            view.open_find_bar(window, cx);
        });
        cx.run_until_parked();
        view.update(cx, |view, _| view.find_bar.as_mut().unwrap().current = 3);
        let input = view.read_with(cx, |view, _| view.find_bar.as_ref().unwrap().input.clone());
        // A move of the caret only notifies.
        input.update(cx, |_, cx| cx.notify());
        cx.run_until_parked();
        view.read_with(cx, |view, _| {
            assert!(view.reader_view.is_some(), "or `run_find` proves nothing");
            assert_eq!(view.find_bar.as_ref().unwrap().current, 3);
        });
        input.update(cx, |_, cx| cx.emit(TextInputEvent::Changed));
        cx.run_until_parked();
        view.read_with(cx, |view, _| {
            assert_eq!(view.find_bar.as_ref().unwrap().current, 0);
        });
    }

    #[gpui::test]
    fn each_message_has_its_own_page_zoom(cx: &mut gpui::TestAppContext) {
        let dir = tempfile::tempdir().expect("tempdir");
        cx.update(|cx| {
            theme::init(theme::Appearance::Dark, cx);
            locale::init(Language::default(), cx);
            html_view::init(cx);
        });
        let path = dir.path().join("mail.db");
        let (view, cx) =
            cx.add_window_view(|_, _| RootView::new_with_database(Config::default(), &path, true));
        let open = |id: i64, cx: &mut gpui::VisualTestContext| {
            view.update(cx, |view, cx| {
                view.selected_message_id = Some(id);
                view.reload_selected_detail();
                view.mark_content_ready(cx);
                cx.notify();
            });
            cx.run_until_parked();
        };
        let ids = view.read_with(cx, |view, _| view.list_ids());
        open(ids[0], cx);
        let reader = view.read_with(cx, |view, _| view.reader_view.clone().unwrap());

        reader.update(cx, |reader, cx| reader.zoom_by(3, cx));
        cx.run_until_parked();
        view.update(cx, |view, cx| {
            assert_eq!(view.reader_zoom_of(ids[0]), 1.5);
            assert!(view.render_reader_zoom(cx).is_some(), "says it is zoomed");
        });

        open(ids[1], cx);
        reader.read_with(cx, |reader, _| assert_eq!(reader.zoom(), 1.0));
        view.update(cx, |view, cx| {
            assert_eq!(view.reader_zoom_of(ids[1]), 1.0);
            assert!(view.render_reader_zoom(cx).is_none());
        });

        // Coming back finds it as it was left.
        open(ids[0], cx);
        reader.read_with(cx, |reader, _| assert_eq!(reader.zoom(), 1.5));

        // Zooming back to 100% by hand is the same as never having zoomed.
        reader.update(cx, |reader, cx| reader.zoom_by(-3, cx));
        cx.run_until_parked();
        view.read_with(cx, |view, _| assert!(view.reader_zooms.is_empty()));
        reader.update(cx, |reader, cx| reader.zoom_by(3, cx));
        cx.run_until_parked();

        view.update(cx, |view, cx| view.set_reader_zoom(1.0, cx));
        cx.run_until_parked();
        reader.read_with(cx, |reader, _| assert_eq!(reader.zoom(), 1.0));
        view.update(cx, |view, cx| {
            assert!(view.reader_zooms.is_empty());
            assert!(view.render_reader_zoom(cx).is_none());

            // With the view already at 100% (it is on another message, say), the
            // message still goes back.
            view.reader_zooms.insert(ids[0], 2.0);
            view.set_reader_zoom(1.0, cx);
            assert!(view.reader_zooms.is_empty());

            // The popover's steps follow the same levels and stop at the end.
            view.step_reader_zoom(1, cx);
            assert_eq!(view.reader_zoom_of(ids[0]), 1.1);
            view.step_reader_zoom(-1, cx);
            assert!(view.reader_zooms.is_empty(), "back at 100%");
            view.set_reader_zoom(5.0, cx);
            view.step_reader_zoom(1, cx);
            assert_eq!(view.reader_zoom_of(ids[0]), 5.0);
        });
        reader.read_with(cx, |reader, _| assert_eq!(reader.zoom(), 5.0));

        // Its icon stays while the popover is open, even back at 100%, and the
        // popover goes when another message opens.
        view.update_in(cx, |view, window, cx| {
            view.open_reader_zoom_menu(point(px(10.0), px(10.0)), window, cx);
            view.set_reader_zoom(1.0, cx);
            assert!(view.reader_zoom_menu.is_some());
            assert!(view.render_reader_zoom(cx).is_some());
        });
        open(ids[1], cx);
        view.read_with(cx, |view, _| assert!(view.reader_zoom_menu.is_none()));

        // Escape closes it too.
        view.update_in(cx, |view, window, cx| {
            view.open_reader_zoom_menu(point(px(10.0), px(10.0)), window, cx);
        });
        cx.run_until_parked();
        cx.simulate_keystrokes("escape");
        cx.run_until_parked();
        view.read_with(cx, |view, _| assert!(view.reader_zoom_menu.is_none()));

        // The selection moved, but the view still holds the message before it: a wheel
        // step belongs to that one, and a step of the popover waits for the new document.
        view.update(cx, |view, _| {
            view.selected_message_id = Some(ids[0]);
            view.reload_selected_detail();
            view.last_reader_sig = None;
        });
        reader.update(cx, |reader, cx| reader.zoom_by(1, cx));
        view.update(cx, |view, cx| {
            assert_eq!(view.reader_zoom_of(ids[1]), 1.1);
            assert_eq!(view.reader_zoom_of(ids[0]), 1.0);
            // As while the new document builds (the wheel's frame already brought it).
            view.reader_document = Some(ids[1]);
            view.last_reader_sig = None;
            let before = reader.read(cx).zoom();
            view.set_reader_zoom(2.0, cx);
            assert_eq!(view.reader_zoom_of(ids[0]), 2.0);
            assert_eq!(view.reader_zoom_of(ids[1]), 1.1);
            assert_eq!(reader.read(cx).zoom(), before, "still the previous message");
        });
        cx.run_until_parked();
        reader.read_with(cx, |reader, _| assert_eq!(reader.zoom(), 2.0));
    }

    #[test]
    fn the_zoom_button_shows_which_way_the_page_is_zoomed() {
        assert_eq!(reader_zoom_icon(0.9), IconName::ZoomOut);
        assert_eq!(reader_zoom_icon(1.1), IconName::ZoomIn);
        // Stepping through 100% with the popover open.
        assert_eq!(reader_zoom_icon(1.0), IconName::ZoomIn);
    }

    #[test]
    fn only_100_percent_is_the_actual_size() {
        assert!(is_actual_size(1.0));
        assert!(!is_actual_size(1.1));
        assert!(!is_actual_size(0.9));
    }

    #[gpui::test]
    fn an_action_with_no_folder_to_go_to_says_so(cx: &mut gpui::TestAppContext) {
        let dir = tempfile::tempdir().expect("tempdir");
        cx.update(|cx| {
            theme::init(theme::Appearance::Dark, cx);
            locale::init(Language::default(), cx);
        });
        let path = dir.path().join("mail.db");
        let view = cx.new(|_| RootView::new_with_database(Config::default(), &path, true));
        view.update(cx, |view, cx| {
            let id = view.list_ids()[0];
            view.run_action_on_message(id, cx, |_, _| {
                Ok(ActionOutcome {
                    no_destination: true,
                    ..Default::default()
                })
            });
            assert_eq!(
                view.status_note.as_ref().map(|note| note.as_ref()),
                Some(Key::StatusNoDestination.tr(Language::default()))
            );
        });
    }

    #[gpui::test]
    fn forwarding_waits_for_the_body(cx: &mut gpui::TestAppContext) {
        let dir = tempfile::tempdir().expect("tempdir");
        cx.update(|cx| {
            theme::init(theme::Appearance::Dark, cx);
            locale::init(Language::default(), cx);
        });
        let path = dir.path().join("mail.db");
        let (view, cx) =
            cx.add_window_view(|_, _| RootView::new_with_database(Config::default(), &path, true));
        view.update_in(cx, |view, window, cx| {
            let id = view.list_ids()[0];
            let mut detail = view.store.database().get_message(id).unwrap().unwrap();
            detail.body_state = storage::BODY_STATE_HEADERS;
            view.selected_message_id = Some(id);
            view.selected_detail = Some(detail);
            view.reply_to_selected(ReplyKind::Forward, window, cx);
            assert!(view.compose_windows.is_empty());
            assert_eq!(
                view.status_note.as_ref().map(|note| note.as_ref()),
                Some(Key::StatusForwardNeedsBody.tr(Language::default()))
            );
        });
    }

    #[test]
    fn a_forward_carries_what_the_reader_lists() {
        let raw = b"From: a@b.c\r\nContent-Type: multipart/related; boundary=X\r\n\r\n--X\r\n\
            Content-Type: text/html\r\n\r\n<img src=\"cid:big@x\">\r\n--X\r\n\
            Content-Type: image/png\r\nContent-ID: <big@x>\r\n\
            Content-Transfer-Encoding: base64\r\n\r\nAQID\r\n--X--\r\n";
        let parsed = mail_core::parse_message(raw).unwrap();
        assert!(forwarded_attachments(raw, &parsed, &[], false).is_empty());
        let row = AttachmentRow {
            id: 1,
            message_id: 1,
            part_index: parsed.attachments[0].index as u32,
            filename: "a.png".into(),
            mime_type: "image/png".into(),
            size: 3,
            content_id: Some("big@x".into()),
            inline: false,
        };
        assert_eq!(forwarded_attachments(raw, &parsed, &[row], false).len(), 1);
    }

    #[test]
    fn a_forward_keeps_a_text_attachment_exactly_as_it_was() {
        let mut raw = b"From: a@b.c\r\nContent-Type: multipart/mixed; boundary=X\r\n\r\n--X\r\nContent-Type: text/plain\r\n\r\nHi\r\n--X\r\nContent-Type: text/csv; charset=iso-8859-1; name=a.csv\r\nContent-Disposition: attachment; filename=a.csv\r\nContent-Transfer-Encoding: 8bit\r\n\r\n".to_vec();
        raw.extend_from_slice(b"S\xe3o\r\n--X--\r\n");
        let parsed = mail_core::parse_message(&raw).unwrap();
        let forwarded = forwarded_attachments(&raw, &parsed, &[], false);
        assert_eq!(forwarded[0].mime_type, "text/csv; charset=iso-8859-1");
        assert!(forwarded[0].data.starts_with(b"S\xe3o"));

        let draft = mail_core::Draft {
            from: Address::new(None::<String>, "a@b.c"),
            to: vec![Address::new(None::<String>, "c@d.e")],
            attachments: forwarded,
            ..Default::default()
        };
        let sent = mail_core::build_message(&draft, "id@b.c", 0);
        let reparsed = mail_core::parse_message(&sent).unwrap();
        let info = &reparsed.attachments[0];
        assert_eq!(info.charset.as_deref(), Some("iso-8859-1"));
        assert!(mail_core::attachment_content(&sent, info.index)
            .unwrap()
            .starts_with(b"S\xe3o"));
    }

    #[test]
    fn removing_an_account_keeps_a_secret_another_one_logs_in_with() {
        let (_dir, view) = test_view();
        let config = |email: &str, username: &str| AccountConfig {
            email: email.into(),
            username: username.into(),
            imap: mail_core::ServerConfig {
                host: "imap.x.test".into(),
                ..Default::default()
            },
            ..Default::default()
        };
        let shared = config("me@x.test", "me@x.test");
        let other = config("other@x.test", "other@x.test");
        view.store
            .database()
            .create_account("A", "me@x.test", "imap", &shared.to_json())
            .unwrap();
        assert!(view
            .store
            .secret_in_use(&config("alias@x.test", "me@x.test")));
        assert!(!view.store.secret_in_use(&other));
    }

    #[gpui::test]
    fn a_secret_that_cant_be_kept_is_refused(cx: &mut gpui::TestAppContext) {
        let dir = tempfile::tempdir().expect("tempdir");
        cx.update(|cx| {
            theme::init(theme::Appearance::Dark, cx);
            locale::init(Language::default(), cx);
        });
        let path = dir.path().join("mail.db");
        // Unseeded: drawn sample mail would start the brand-logo thread, whose own
        // `Database::open` migrates the file and so brings the dropped `meta` back (empty,
        // a readable profile) whenever it opens after the drop, as under a loaded machine.
        let (view, cx) =
            cx.add_window_view(|_, _| RootView::new_with_database(Config::default(), &path, false));
        view.update(cx, |view, cx| {
            view.store
                .database()
                .conn()
                .execute_batch("DROP TABLE meta;")
                .unwrap();
            let before = view.store.database().list_accounts().unwrap().len();
            let config = AccountConfig {
                email: "me@x.test".into(),
                username: "me@x.test".into(),
                ..Default::default()
            };
            let added = view.add_remote_account("A", "", config.clone(), "secret".into(), cx);
            assert_eq!(
                added,
                Err(Key::AccountErrSecretNotKept.tr(Language::default()).into())
            );
            assert_eq!(view.store.database().list_accounts().unwrap().len(), before);
            // Nor is a new password of an account there: it says so instead.
            let id = view
                .store
                .database()
                .create_account("A", "me@x.test", "imap", &config.to_json())
                .unwrap();
            view.reload_from_database();
            let updated = view.update_account_secret(id, "new".into(), cx);
            assert_eq!(
                updated,
                Err(Key::AccountErrSecretNotKept.tr(Language::default()).into())
            );
        });
    }

    #[test]
    fn the_same_account_in_two_profiles_has_two_secrets() {
        let (_dir, view) = test_view();
        let (_other_dir, other) = test_view();
        let config = AccountConfig::default();
        let key = view.secret_key(&config).unwrap();
        assert_eq!(view.secret_key(&config), Some(key.clone()));
        assert_ne!(other.secret_key(&config), Some(key.clone()));
        // Read once: a later failed read still finds it.
        view.store
            .database()
            .conn()
            .execute_batch("DROP TABLE meta;")
            .unwrap();
        assert_eq!(view.secret_key(&config), Some(key));
        // Never read: no key, rather than one that may be another profile's.
        let (_third_dir, third) = test_view();
        third
            .store
            .database()
            .conn()
            .execute_batch("DROP TABLE meta;")
            .unwrap();
        assert_eq!(third.secret_key(&config), None);
    }

    #[test]
    fn a_search_returning_to_a_removed_account_goes_to_the_inbox() {
        let (_dir, mut view) = test_view();
        view.pre_search_mailbox = Some(Selection::Mailbox {
            account_id: 42,
            folder_path: storage::system::SENT.into(),
        });
        view.forget_removed_account_mailboxes(42);
        assert!(matches!(
            view.pre_search_mailbox,
            Some(Selection::Global(GlobalMailbox::Inbox))
        ));
    }

    #[test]
    fn stored_references_are_read_in_both_forms() {
        assert_eq!(stored_references("a@x b@x"), ["a@x", "b@x"]);
        assert_eq!(stored_references("a b@x\nc@x\n"), ["a b@x", "c@x"]);
        assert!(stored_references("").is_empty());
    }

    #[test]
    fn a_reply_without_the_body_still_follows_reply_to() {
        let (_dir, view) = test_view();
        let id = view.list_ids()[0];
        let mut detail = view.store.database().get_message(id).unwrap().unwrap();
        detail.reply_to = "Support <support@example.com>".into();
        detail.to_addrs = "ok@example.com, not an address".into();
        let parsed = parsed_from_detail(&detail);
        assert_eq!(parsed.reply_to[0].email, "support@example.com");
        assert_eq!(parsed.to.len(), 1);
        assert_eq!(parsed.to[0].email, "ok@example.com");
    }

    #[test]
    fn previewing_a_multiple_selection_keeps_messages_unread() {
        let (_dir, mut view) = test_view();
        let unread: Vec<i64> = view
            .list_messages
            .iter()
            .filter(|message| message.unread)
            .map(|message| message.id)
            .take(2)
            .collect();
        view.apply_selection(unread.clone());
        assert!(view.reader_detail().is_some());
        for id in unread {
            assert!(
                view.store
                    .database()
                    .get_message(id)
                    .unwrap()
                    .unwrap()
                    .unread
            );
        }
        view.clear_message_selection();
        assert!(view.reader_detail().is_none());
    }

    fn bulk_view(
        dir: &TempDir,
        cx: &mut gpui::TestAppContext,
    ) -> (gpui::Entity<RootView>, Vec<i64>) {
        cx.update(|cx| {
            theme::init(theme::Appearance::Dark, cx);
            locale::init(Language::default(), cx);
        });
        let path = dir.path().join("mail.db");
        let view = cx.new(|_| RootView::new_with_database(Config::default(), &path, true));
        let ids = view.read_with(cx, |view, _| view.list_ids()[..2].to_vec());
        view.update(cx, |view, _| view.apply_selection(ids.clone()));
        (view, ids)
    }

    #[gpui::test]
    fn bulk_toggles_keep_the_selection_and_cover_every_row(cx: &mut gpui::TestAppContext) {
        let dir = tempfile::tempdir().expect("tempdir");
        let (view, ids) = bulk_view(&dir, cx);
        let starred = view.read_with(cx, |view, _| !view.bulk_selection().unwrap().all_starred);
        assert!(starred);
        view.update(cx, |view, cx| {
            view.apply_action_keeping_selection(
                move |db, id| mail_actions::set_starred(db, id, starred),
                cx,
            );
        });
        cx.run_until_parked();
        view.read_with(cx, |view, _| {
            assert_eq!(view.multi_selection, ids);
            assert!(view.bulk_selection().unwrap().all_starred);
        });

        view.update(cx, |view, cx| {
            view.apply_action_keeping_selection(|db, id| mail_actions::set_read(db, id, true), cx);
        });
        cx.run_until_parked();
        view.read_with(cx, |view, _| {
            assert!(!view.bulk_selection().unwrap().has_unread);
            for id in &ids {
                let detail = view.store.database().get_message(*id).unwrap().unwrap();
                assert!(detail.starred && !detail.unread);
            }
        });
    }

    #[gpui::test]
    fn bulk_restore_brings_trashed_rows_back(cx: &mut gpui::TestAppContext) {
        let dir = tempfile::tempdir().expect("tempdir");
        let (view, ids) = bulk_view(&dir, cx);
        view.update(cx, |view, cx| {
            view.apply_action_to_selection(mail_actions::trash, cx);
        });
        cx.run_until_parked();
        view.update(cx, |view, cx| {
            view.apply_selection(ids.clone());
            view.apply_action_to_selection(mail_actions::restore_from_trash, cx);
        });
        cx.run_until_parked();
        view.read_with(cx, |view, _| {
            for id in &ids {
                assert_eq!(view.store.database().message_is_in_trash(*id), Ok(false));
            }
        });
    }

    #[test]
    fn sheets_turn_around_their_center() {
        let bounds = Bounds::new(point(px(0.0), px(0.0)), size(px(100.0), px(50.0)));
        assert_eq!(sheet_corners(bounds, 0.0)[2], point(px(100.0), px(50.0)));
        let [a, _, c, _] = sheet_corners(bounds, 2.0);
        assert!((f32::from(a.x + c.x) - 100.0).abs() < 0.01);
        assert!((f32::from(a.y + c.y) - 50.0).abs() < 0.01);
        assert!(f32::from(a.y) < 0.0 || f32::from(a.x) > 0.0);
    }

    #[test]
    fn shift_arrow_grows_and_shrinks_from_the_anchor() {
        let (_dir, mut view) = test_view();
        let ids = view.list_ids();
        view.selected_message_id = Some(ids[1]);
        assert_eq!(view.extended_selection(1), Some(ids[1..=2].to_vec()));
        assert_eq!(view.extended_selection(-1), Some(vec![ids[1]]));
        assert_eq!(view.extended_selection(-1), Some(ids[0..=1].to_vec()));
    }

    #[gpui::test]
    fn bulk_action_reaches_every_row_and_clears_the_selection(cx: &mut gpui::TestAppContext) {
        let dir = tempfile::tempdir().expect("tempdir");
        let (view, chosen) = bulk_view(&dir, cx);
        view.update(cx, |view, cx| {
            view.apply_action_to_selection(mail_actions::trash, cx);
            // Gone at once, even with the disk work still ahead.
            assert!(view.multi_selection.is_empty());
            assert_eq!(view.selected_message_id, None);
            assert!(!view.list_messages.iter().any(|m| chosen.contains(&m.id)));
        });
        cx.run_until_parked();
        view.read_with(cx, |view, _| {
            for id in &chosen {
                assert_eq!(view.store.database().message_is_in_trash(*id), Ok(true));
                assert!(!view.list_messages.iter().any(|m| m.id == *id));
            }
        });
    }

    /// The account and Inbox folder of the first account of a test window.
    fn first_inbox(view: &gpui::Entity<RootView>, cx: &mut gpui::VisualTestContext) -> (i64, i64) {
        view.read_with(cx, |view, _| {
            let account = view.store.state().accounts[0].id;
            let inbox = view.store.state().folders[&account]
                .iter()
                .find(|folder| folder.path == storage::system::INBOX)
                .expect("an Inbox")
                .id;
            (account, inbox)
        })
    }

    /// Mail the sync engine adds, on a connection of its own; the newest of all.
    fn engine_adds_mail(dir: &TempDir, account: i64, inbox: i64, uid: u32) -> i64 {
        let engine = storage::Database::open(dir.path().join("mail.db")).unwrap();
        let message = storage::NewRemoteMessage {
            subject: format!("Fresh {uid}"),
            date_ts: 4_000_000_000 + i64::from(uid),
            ..Default::default()
        };
        engine
            .insert_remote_message(account, inbox, uid, &message)
            .unwrap()
    }

    /// `count` messages the sync engine adds to the Inbox, newer than the sample's,
    /// oldest first; the list read again.
    fn engine_adds_many(
        view: &gpui::Entity<RootView>,
        dir: &TempDir,
        count: u32,
        cx: &mut gpui::VisualTestContext,
    ) -> Vec<i64> {
        let (account, inbox) = first_inbox(view, cx);
        let engine = storage::Database::open(dir.path().join("mail.db")).unwrap();
        let ids = (1..=count)
            .map(|uid| {
                let message = storage::NewRemoteMessage {
                    subject: format!("Many {uid}"),
                    date_ts: 3_000_000_000 + i64::from(uid),
                    ..Default::default()
                };
                engine
                    .insert_remote_message(account, inbox, 20_000 + uid, &message)
                    .unwrap()
            })
            .collect();
        view.update(cx, |view, _| view.reload_message_list());
        ids
    }

    /// A mailbox's list holds only its newest rows, and reads on once the user scrolls
    /// within a screen of their end, off the UI thread, until the mailbox has no more.
    #[gpui::test]
    fn a_list_holds_the_newest_rows_and_reads_on_near_their_end(cx: &mut gpui::TestAppContext) {
        let dir = tempfile::tempdir().expect("tempdir");
        let (view, _, cx) = row_menu_window(&dir, 0, cx);
        view.update(cx, |view, cx| view.set_selection(Vec::new(), cx));
        engine_adds_many(&view, &dir, 150, cx);
        view.update(cx, |view, cx| {
            assert_eq!(view.list_limit, LIST_WINDOW);
            assert_eq!(view.list_ids().len(), LIST_WINDOW, "not the whole Inbox");
            assert!(view.list_more);
            // Far from the end: nothing to read.
            view.grow_list_near_end(0..20, cx);
            assert_eq!(view.list_limit, LIST_WINDOW);
            assert!(view.pending_list.is_none());
            // Within a screen of it: three screens more.
            view.grow_list_near_end(70..90, cx);
            assert_eq!(view.list_limit, LIST_WINDOW + 3 * 20);
            assert!(view.pending_list.is_some());
            assert_eq!(view.list_ids().len(), LIST_WINDOW, "until the rows come");
        });
        cx.run_until_parked();
        view.update(cx, |view, cx| {
            assert_eq!(view.list_ids().len(), LIST_WINDOW + 60);
            let (shown, read_here) = list_as_read_here(view);
            assert_eq!(shown, read_here);
            assert!(view.list_more);
            let len = view.list_ids().len();
            view.grow_list_near_end(len - 10..len, cx);
        });
        cx.run_until_parked();
        view.read_with(cx, |view, _| {
            assert!(!view.list_more, "the whole Inbox is in");
            let query = view.list_query().expect("a mailbox");
            let all = view.store.list_messages(&query).unwrap().len();
            assert!(view.list_ids().len() <= all);
            assert!(view.list_ids().len() > LIST_WINDOW + 60);
        });
    }

    /// A conversation acts on all of itself in the mailbox, also on its messages past
    /// the rows the list holds.
    #[gpui::test]
    fn a_conversation_acts_past_the_rows_the_list_holds(cx: &mut gpui::TestAppContext) {
        let dir = tempfile::tempdir().expect("tempdir");
        let (view, _, cx) = row_menu_window(&dir, 0, cx);
        view.update(cx, |view, cx| view.set_selection(Vec::new(), cx));
        let ids = engine_adds_many(&view, &dir, 150, cx);
        let (newest, middle, oldest) = (ids[149], ids[120], ids[0]);
        let engine = storage::Database::open(dir.path().join("mail.db")).unwrap();
        for id in [newest, middle, oldest] {
            engine
                .conn()
                .execute("UPDATE messages SET thread_id = 'deep' WHERE id = ?1", [id])
                .unwrap();
        }
        view.update(cx, |view, cx| {
            view.conversation_view = true;
            view.reload_message_list();
            assert!(view.conversations.is_several(newest));
            assert!(
                !view.conversations.messages_of(&[newest]).contains(&oldest),
                "past the window"
            );
            view.run_on_conversations(&[newest], mail_actions::trash, cx);
        });
        cx.run_until_parked();
        view.read_with(cx, |view, _| {
            for id in [newest, middle, oldest] {
                assert_eq!(view.store.database().message_is_in_trash(id), Ok(true));
            }
            assert_eq!(view.store.database().message_is_in_trash(ids[1]), Ok(false));
        });
    }

    /// An answer stored after the rows were read never showed: acting on its
    /// conversation's row leaves it, as Select All does.
    #[gpui::test]
    fn a_conversation_action_leaves_mail_stored_since_the_list_was_read(
        cx: &mut gpui::TestAppContext,
    ) {
        let dir = tempfile::tempdir().expect("tempdir");
        let (view, _, cx) = row_menu_window(&dir, 0, cx);
        view.update(cx, |view, cx| view.set_selection(Vec::new(), cx));
        let ids = engine_adds_many(&view, &dir, 150, cx);
        let (newest, oldest) = (ids[149], ids[0]);
        let engine = storage::Database::open(dir.path().join("mail.db")).unwrap();
        for id in [newest, oldest] {
            engine
                .conn()
                .execute("UPDATE messages SET thread_id = 'lone' WHERE id = ?1", [id])
                .unwrap();
        }
        view.update(cx, |view, _| {
            view.conversation_view = true;
            view.reload_message_list();
        });
        // Stored now, older than the rows held: past the list, and never shown.
        let (account, inbox) = first_inbox(&view, cx);
        let unseen = engine
            .insert_remote_message(
                account,
                inbox,
                99_999,
                &storage::NewRemoteMessage {
                    subject: "Unseen".into(),
                    thread_id: Some("lone".into()),
                    date_ts: 1,
                    ..Default::default()
                },
            )
            .unwrap();
        view.update(cx, |view, cx| {
            let past = view.conversation_past_the_list(newest).expect("past it");
            assert!(past.contains(&oldest));
            assert!(!past.contains(&unseen), "it never showed");
            view.run_action_on_message(newest, cx, mail_actions::trash);
        });
        cx.run_until_parked();
        view.read_with(cx, |view, _| {
            for id in [newest, oldest] {
                assert_eq!(view.store.database().message_is_in_trash(id), Ok(true));
            }
            assert_eq!(view.store.database().message_is_in_trash(unseen), Ok(false));
        });
    }

    /// Select All of a unified mailbox also takes rows past those held, of any account:
    /// it moves only where every account can, whatever account the rows held are of.
    #[gpui::test]
    fn select_all_of_a_unified_mailbox_moves_only_where_every_account_can(
        cx: &mut gpui::TestAppContext,
    ) {
        let dir = tempfile::tempdir().expect("tempdir");
        let (view, _, cx) = row_menu_window(&dir, 0, cx);
        engine_adds_many(&view, &dir, 150, cx);
        let (account, _) = first_inbox(&view, cx);
        view.update(cx, |view, cx| {
            // A folder only the account of the rows held has: theirs can move there,
            // the whole mailbox's can't.
            view.store
                .database()
                .upsert_remote_folder(account, "user:Only here", "Only here", "Only here", None)
                .unwrap();
            view.store.refresh_accounts();
            let accounts = view.store.state().accounts.len();
            assert!(accounts > 1, "the sample has several accounts");
            let held: HashSet<i64> = view
                .list_messages
                .iter()
                .map(|message| message.account_id)
                .collect();
            assert_eq!(held.len(), 1, "the rows held are one account's");
            view.select_all(cx);
            assert!(view.all_selected.is_some());
            let bulk = view.bulk_selection().expect("a selection");
            assert_eq!(bulk.account_ids.len(), accounts);
            assert_eq!(view.selection_drag().and_then(|drag| drag.account_id), None);
            // The menu bar's Move To offers what the whole mailbox can go to.
            let language = cx.language();
            let whole = app_menus::build_menus(&view.shortcut_context(), language);
            assert!(app_menus::installed_menus_are(cx, &whole));
            // The rows held alone are one account's again.
            let rows = view.list_ids();
            view.set_selection(rows, cx);
            assert!(view.all_selected.is_none());
            assert_eq!(view.bulk_selection().expect("rows").account_ids.len(), 1);
            assert!(
                !app_menus::installed_menus_are(cx, &whole),
                "one account's rows move to that account's folders"
            );
            assert!(view
                .selection_drag()
                .is_some_and(|drag| drag.account_id.is_some()));
        });
    }

    /// A row alone among the rows held acts as its whole conversation when the rest of
    /// it is past them.
    #[gpui::test]
    fn a_lone_row_acts_on_its_conversation_past_the_list(cx: &mut gpui::TestAppContext) {
        let dir = tempfile::tempdir().expect("tempdir");
        let (view, _, cx) = row_menu_window(&dir, 0, cx);
        view.update(cx, |view, cx| view.set_selection(Vec::new(), cx));
        let ids = engine_adds_many(&view, &dir, 150, cx);
        let (newest, oldest) = (ids[149], ids[0]);
        let engine = storage::Database::open(dir.path().join("mail.db")).unwrap();
        for id in [newest, oldest] {
            engine
                .conn()
                .execute("UPDATE messages SET thread_id = 'lone' WHERE id = ?1", [id])
                .unwrap();
        }
        view.update(cx, |view, cx| {
            view.conversation_view = true;
            view.reload_message_list();
            assert!(
                !view.conversations.is_several(newest),
                "alone in the window"
            );
            view.run_action_on_message(newest, cx, mail_actions::trash);
        });
        cx.run_until_parked();
        view.read_with(cx, |view, _| {
            for id in [newest, oldest] {
                assert_eq!(view.store.database().message_is_in_trash(id), Ok(true));
            }
        });
    }

    /// While the rows of the mailbox moved to are on their way, a row still shown is the
    /// previous mailbox's: it never reaches its thread in the next one.
    #[gpui::test]
    fn a_row_of_the_previous_mailbox_stays_itself_while_rows_come(cx: &mut gpui::TestAppContext) {
        let dir = tempfile::tempdir().expect("tempdir");
        let (view, _, cx) = row_menu_window(&dir, 0, cx);
        view.update(cx, |view, cx| view.set_selection(Vec::new(), cx));
        let ids = engine_adds_many(&view, &dir, 150, cx);
        let (newest, oldest) = (ids[149], ids[0]);
        let engine = storage::Database::open(dir.path().join("mail.db")).unwrap();
        for id in [newest, oldest] {
            engine
                .conn()
                .execute("UPDATE messages SET thread_id = 'lone' WHERE id = ?1", [id])
                .unwrap();
        }
        let (account_id, _) = first_inbox(&view, cx);
        view.update(cx, |view, cx| {
            view.conversation_view = true;
            view.reload_message_list();
            assert!(view.conversation_goes_on_past_the_list(newest));
            as_large_store(view);
            view.select_mailbox(
                Selection::Mailbox {
                    account_id,
                    folder_path: storage::system::INBOX.into(),
                },
                cx,
            );
            assert!(view.mailbox_rows_coming());
            assert!(view.list_ids().contains(&newest), "the previous rows show");
            assert!(!view.conversation_goes_on_past_the_list(newest));
        });
        cx.run_until_parked();
        view.read_with(cx, |view, _| assert!(!view.mailbox_rows_coming()));
    }

    /// A notification of a message older than the rows the list holds still opens it.
    #[gpui::test]
    fn a_notification_opens_a_message_past_the_rows_the_list_holds(cx: &mut gpui::TestAppContext) {
        let dir = tempfile::tempdir().expect("tempdir");
        let (view, _, cx) = row_menu_window(&dir, 0, cx);
        let ids = engine_adds_many(&view, &dir, 150, cx);
        view.update(cx, |view, cx| {
            view.reload_message_list();
            assert!(!view.list_ids().contains(&ids[0]), "past the window");
            view.open_from_notification(Some(ids[0]), cx);
            assert_eq!(view.open_message_id(), Some(ids[0]));
        });
    }

    /// Emptying a Trash lets go of what is selected there, whatever the list shows.
    #[test]
    fn a_folder_query_tells_what_it_lists() {
        let trash = format!(",{},", storage::system::TRASH);
        let starred_trash = format!(",{},{},", storage::system::TRASH, storage::system::FLAGGED);
        let account_trash = MailListQuery::AccountFolder {
            account_id: 1,
            folder_path: storage::system::TRASH.into(),
        };
        assert!(query_lists(&account_trash, 1, &trash));
        assert!(!query_lists(&account_trash, 2, &trash));
        let inbox = MailListQuery::GlobalSystemFolder(storage::system::INBOX.into());
        assert!(!query_lists(&inbox, 1, &trash));
        let starred = MailListQuery::GlobalSystemFolder(storage::system::FLAGGED.into());
        assert!(
            !query_lists(&starred, 1, &starred_trash),
            "Starred leaves out the Trash"
        );
        let all = MailListQuery::GlobalSystemFolder(storage::system::TRASH.into());
        assert!(query_lists(&all, 2, &starred_trash));
        assert!(!query_lists(&MailListQuery::Search("x".into()), 1, &trash));
    }

    /// Scrolling the drawn list to the end of the rows it holds reads more: the list's
    /// layout asks for them.
    #[gpui::test]
    fn scrolling_to_the_end_of_the_rows_reads_more(cx: &mut gpui::TestAppContext) {
        let dir = tempfile::tempdir().expect("tempdir");
        let (view, _, cx) = row_menu_window(&dir, 0, cx);
        engine_adds_many(&view, &dir, 150, cx);
        view.update(cx, |view, cx| {
            let last = view.list_ids().len() - 1;
            view.list_scroll.scroll_to_item(last, ScrollStrategy::Top);
            cx.notify();
        });
        cx.run_until_parked();
        view.read_with(cx, |view, _| {
            assert!(view.list_limit > LIST_WINDOW, "the layout asked for more");
            assert!(view.list_ids().len() > LIST_WINDOW);
        });
    }

    /// Select All takes the whole mailbox, not only the rows held: they read on
    /// selected, the count is the mailbox's, and an action reaches all of it.
    #[gpui::test]
    fn select_all_takes_the_whole_mailbox(cx: &mut gpui::TestAppContext) {
        let dir = tempfile::tempdir().expect("tempdir");
        let (view, _, cx) = row_menu_window(&dir, 0, cx);
        engine_adds_many(&view, &dir, 150, cx);
        let query = view.update(cx, |view, cx| {
            let query = view.list_query().expect("a mailbox");
            let total = view.store.message_count(&query);
            assert_eq!(view.list_total, Some(total), "the status bar's count");
            view.select_all(cx);
            assert!(view.all_selected.is_some());
            assert_eq!(view.selected_count(), total);
            view.grow_list_near_end(90..100, cx);
            query
        });
        cx.run_until_parked();
        view.update(cx, |view, cx| {
            assert!(view.list_ids().len() > LIST_WINDOW);
            assert_eq!(view.multi_selection, view.list_ids(), "read on selected");
            view.apply_action_to_selection(mail_actions::trash, cx);
            assert!(view.all_selected.is_none());
        });
        cx.run_until_parked();
        view.read_with(cx, |view, _| {
            assert!(!view.store.has_messages(&query, None), "all of it went");
        });
    }

    /// Another filter after Select All keeps the rows selected, as rows: an action is on
    /// them, not on what the new filter lists of the mailbox, and the count is theirs.
    #[gpui::test]
    fn another_filter_ends_select_all(cx: &mut gpui::TestAppContext) {
        let dir = tempfile::tempdir().expect("tempdir");
        let (view, _, cx) = row_menu_window(&dir, 0, cx);
        engine_adds_many(&view, &dir, 150, cx);
        view.update(cx, |view, cx| {
            view.select_all(cx);
            assert!(view.all_selected.is_some());
            view.set_list_filter(ListFilter::Unread, cx);
            assert!(view.all_selected.is_none());
            assert!(view.all_selected_query().is_none());
            assert!(view.multi_selection.len() > 1, "the rows stay selected");
            assert_eq!(view.selected_count(), view.multi_selection.len());
        });
    }

    /// Select All left with one row (the others left the list) is that row alone.
    #[gpui::test]
    fn select_all_down_to_one_row_ends(cx: &mut gpui::TestAppContext) {
        let dir = tempfile::tempdir().expect("tempdir");
        let (view, _, cx) = row_menu_window(&dir, 0, cx);
        engine_adds_many(&view, &dir, 150, cx);
        view.update(cx, |view, cx| {
            view.select_all(cx);
            assert!(view.all_selected.is_some());
            let first = view.list_ids()[0];
            view.list_messages.retain(|message| message.id == first);
            assert!(view.prune_multi_selection(), "one row left");
            assert!(view.all_selected.is_none());
            assert!(view.all_selected_query().is_none());
        });
    }

    /// An action under a filter that changes what it narrows by ends Select All: the
    /// rows held stay selected, counted as themselves, and the next action is on them.
    #[gpui::test]
    fn select_all_under_a_filter_ends_after_an_action(cx: &mut gpui::TestAppContext) {
        let dir = tempfile::tempdir().expect("tempdir");
        let (view, _, cx) = row_menu_window(&dir, 0, cx);
        engine_adds_many(&view, &dir, 150, cx);
        view.update(cx, |view, cx| {
            view.store
                .database()
                .conn()
                .execute("UPDATE messages SET unread = 1", [])
                .unwrap();
            view.set_list_filter(ListFilter::Unread, cx);
            view.select_all(cx);
            assert!(view.all_selected.is_some());
            view.apply_action_keeping_selection(|db, id| mail_actions::set_read(db, id, true), cx);
            assert!(view.all_selected.is_none());
            assert!(view.multi_selection.len() > 1, "the rows stay selected");
            assert_eq!(view.selected_count(), view.multi_selection.len());
        });
        cx.run_until_parked();
        view.read_with(cx, |view, _| {
            let query = view.list_query().expect("a mailbox");
            assert!(
                !view
                    .store
                    .has_messages(&query, Some(storage::ListFlag::Unread)),
                "all of it was marked read"
            );
        });
    }

    /// Without a filter, Select All goes on after an action that keeps the selection.
    #[gpui::test]
    fn select_all_outlives_an_action_without_a_filter(cx: &mut gpui::TestAppContext) {
        let dir = tempfile::tempdir().expect("tempdir");
        let (view, _, cx) = row_menu_window(&dir, 0, cx);
        engine_adds_many(&view, &dir, 150, cx);
        view.update(cx, |view, cx| {
            view.select_all(cx);
            view.apply_action_keeping_selection(|db, id| mail_actions::set_read(db, id, true), cx);
            assert!(view.all_selected.is_some());
        });
    }

    /// While an account is being removed, Select All takes the rows shown, and removing
    /// one ends a Select All already made: the mailbox's ids still hold its mail.
    #[gpui::test]
    fn select_all_leaves_an_account_being_removed(cx: &mut gpui::TestAppContext) {
        let dir = tempfile::tempdir().expect("tempdir");
        let (view, _, cx) = row_menu_window(&dir, 0, cx);
        engine_adds_many(&view, &dir, 150, cx);
        view.update(cx, |view, cx| {
            view.select_all(cx);
            assert!(view.all_selected.is_some());
            // An account none of the rows held is of: they all stay listed.
            let held = view.list_messages[0].account_id;
            let other = view
                .store
                .state()
                .accounts
                .iter()
                .map(|account| account.id)
                .find(|id| *id != held)
                .expect("the sample has several accounts");
            view.remove_account(other, cx);
            assert!(view.multi_selection.len() > 1, "the rows held stay");
            assert!(view.all_selected.is_none(), "ended by the removal");
            view.select_all(cx);
            assert!(view.list_more);
            assert!(view.all_selected.is_none(), "only the rows shown");
        });
    }

    /// Select All under a filter reaches the rows listed whatever the filter too (the
    /// open message, which no longer matches it): they show selected and are counted.
    #[gpui::test]
    fn select_all_under_a_filter_reaches_the_rows_kept_outside_it(cx: &mut gpui::TestAppContext) {
        let dir = tempfile::tempdir().expect("tempdir");
        let (view, ids, cx) = row_menu_window(&dir, 0, cx);
        let many = engine_adds_many(&view, &dir, 150, cx);
        let engine = storage::Database::open(dir.path().join("mail.db")).unwrap();
        let star = |id: i64, starred: bool| {
            engine
                .conn()
                .execute(
                    "UPDATE messages SET starred = ?1 WHERE id = ?2",
                    rusqlite::params![starred, id],
                )
                .unwrap()
        };
        for id in &many {
            star(*id, true);
        }
        let open = ids[0];
        star(open, false);
        view.update(cx, |view, cx| {
            view.select_only(open);
            view.on_message_selection_changed(cx);
            view.set_list_filter(ListFilter::Starred, cx);
            assert!(view.list_ids().contains(&open), "kept while open");
            view.select_all(cx);
            assert!(view.all_selected.is_some());
            view.apply_action_to_selection(mail_actions::trash, cx);
        });
        cx.run_until_parked();
        view.read_with(cx, |view, _| {
            let db = view.store.database();
            assert_eq!(db.message_is_in_trash(open), Ok(true), "the kept row");
            assert_eq!(
                db.message_is_in_trash(many[0]),
                Ok(true),
                "past the rows held"
            );
        });
    }

    /// Select All while the rows of the mailbox moved to are still on their way selects
    /// the rows shown, not the whole of a mailbox the user hasn't seen yet.
    #[gpui::test]
    fn select_all_before_a_mailbox_shows_takes_only_the_rows_shown(cx: &mut gpui::TestAppContext) {
        let dir = tempfile::tempdir().expect("tempdir");
        let (view, _, cx) = row_menu_window(&dir, 0, cx);
        engine_adds_many(&view, &dir, 150, cx);
        view.update(cx, |view, cx| {
            assert!(view.list_more);
            as_large_store(view);
            view.select_mailbox(Selection::Global(GlobalMailbox::Sent), cx);
            assert!(view.pending_list.is_some());
            view.select_all(cx);
            assert!(view.all_selected.is_none());
        });
        cx.run_until_parked();
    }

    /// Moving on to one row (the arrows, a click, the next unread) ends Select All: an
    /// action on that row, or the count a prompt asks about, is the row's alone.
    #[gpui::test]
    fn one_row_chosen_after_select_all_is_that_row_alone(cx: &mut gpui::TestAppContext) {
        let dir = tempfile::tempdir().expect("tempdir");
        let (view, _, cx) = row_menu_window(&dir, 0, cx);
        engine_adds_many(&view, &dir, 150, cx);
        view.update(cx, |view, cx| {
            view.select_all(cx);
            assert!(view.all_selected.is_some());
            let row = view.list_ids()[1];
            view.select_only(row);
            assert!(view.all_selected.is_none());
            assert!(view.all_selected_query().is_none());
        });
    }

    /// Rows read before the selection came back to a row they don't hold (kept past the
    /// window or the filter) don't show: they would drop it, and the reader with it.
    #[gpui::test]
    fn rows_read_before_the_selection_kept_a_row_dont_show(cx: &mut gpui::TestAppContext) {
        let dir = tempfile::tempdir().expect("tempdir");
        let (view, _, cx) = row_menu_window(&dir, 0, cx);
        let ids = engine_adds_many(&view, &dir, 150, cx);
        view.update(cx, |view, _| {
            view.reload_message_list();
            assert!(!view.list_ids().contains(&ids[0]), "past the window");
            let before = view.list_request().expect("a mailbox");
            assert!(view.list_shows(&before));
            view.select_only(ids[0]);
            assert!(
                !view.list_shows(&before),
                "read without the row now selected"
            );
            let now = view.list_request().expect("a mailbox");
            assert!(now.keep.contains(&ids[0]));
            assert!(view.list_shows(&now));
        });
    }

    /// The next unread message past the rows held stays listed when a sync reload
    /// read before it was chosen comes in.
    #[gpui::test]
    fn the_next_unread_past_the_list_outlives_an_older_reload(cx: &mut gpui::TestAppContext) {
        let dir = tempfile::tempdir().expect("tempdir");
        let (view, _, cx) = row_menu_window(&dir, 0, cx);
        let ids = engine_adds_many(&view, &dir, 150, cx);
        view.update(cx, |view, cx| {
            let db = view.store.database();
            db.conn()
                .execute("UPDATE messages SET unread = 0", [])
                .unwrap();
            db.set_message_unread(ids[0], true).unwrap();
            view.reload_message_list();
            assert!(!view.list_ids().contains(&ids[0]), "past the rows held");
            view.set_selection(vec![view.list_ids()[0]], cx);
            let before = view.store.snapshot_reader().read(None).unwrap();
            view.select_next_unread(cx);
            assert_eq!(view.selected_ids(), vec![ids[0]]);
            assert!(
                !view.store.is_current(&before),
                "a reload read before it would drop it"
            );
        });
    }

    /// Opening a conversation reads all of it, also its messages past the rows held.
    #[gpui::test]
    fn opening_a_conversation_reads_it_past_the_rows_held(cx: &mut gpui::TestAppContext) {
        let dir = tempfile::tempdir().expect("tempdir");
        let (view, _, cx) = row_menu_window(&dir, 0, cx);
        view.update(cx, |view, cx| view.set_selection(Vec::new(), cx));
        let ids = engine_adds_many(&view, &dir, 150, cx);
        let (newest, oldest) = (ids[149], ids[0]);
        let engine = storage::Database::open(dir.path().join("mail.db")).unwrap();
        for id in [newest, oldest] {
            engine
                .conn()
                .execute(
                    "UPDATE messages SET thread_id = 'read', unread = 1 WHERE id = ?1",
                    [id],
                )
                .unwrap();
        }
        view.update(cx, |view, cx| {
            view.conversation_view = true;
            view.reload_message_list();
            assert!(!view.list_ids().contains(&oldest), "past the window");
            view.select_only(newest);
            view.on_message_selection_changed(cx);
            view.finish_pending_read(newest, cx);
            for id in [newest, oldest] {
                let message = view.store.message(id).expect("still here");
                assert!(!message.unread, "{id} read");
            }
        });
    }

    /// A conversation whose rows held are all read still waits to be read when it has
    /// unread mail past them: opening it reads that too.
    #[gpui::test]
    fn a_read_row_waits_for_its_unread_mail_past_the_rows_held(cx: &mut gpui::TestAppContext) {
        let dir = tempfile::tempdir().expect("tempdir");
        let (view, _, cx) = row_menu_window(&dir, 0, cx);
        view.update(cx, |view, cx| view.set_selection(Vec::new(), cx));
        let ids = engine_adds_many(&view, &dir, 150, cx);
        let (newest, oldest) = (ids[149], ids[0]);
        let engine = storage::Database::open(dir.path().join("mail.db")).unwrap();
        engine
            .conn()
            .execute("UPDATE messages SET unread = 0", [])
            .unwrap();
        for (id, unread) in [(newest, 0), (oldest, 1)] {
            engine
                .conn()
                .execute(
                    "UPDATE messages SET thread_id = 'past', unread = ?2 WHERE id = ?1",
                    [id, unread],
                )
                .unwrap();
        }
        view.update(cx, |view, cx| {
            view.conversation_view = true;
            view.reload_message_list();
            assert!(!view.list_ids().contains(&oldest), "past the window");
            view.select_only(newest);
            view.on_message_selection_changed(cx);
            assert!(
                view.pending_read
                    .as_ref()
                    .is_some_and(|(id, _)| *id == newest),
                "its unread mail past the rows makes it wait"
            );
        });
        cx.executor().advance_clock(MARK_READ_DELAY);
        cx.run_until_parked();
        view.read_with(cx, |view, _| {
            assert!(!view.store.message(oldest).expect("still here").unread);
        });
    }

    /// An action on all of a mailbox listed by conversation acts as its rows do: the
    /// newest of each conversation as itself, the rest as the rest of it.
    #[test]
    fn a_whole_mailbox_acts_through_its_conversation_rows() {
        let message = |id: i64, thread: Option<&str>, unread: bool| MessageListItem {
            id,
            account_id: 1,
            thread_id: thread.map(str::to_string),
            unread,
            ..Default::default()
        };
        let messages = vec![
            message(5, Some("a"), true),
            message(4, None, false),
            message(3, Some("a"), false),
            message(2, Some("b"), true),
            message(1, Some("a"), true),
        ];
        let (ids, rows) = mailbox_action_targets(messages.clone(), ListFilter::All);
        assert_eq!(ids, [5, 4, 3, 2, 1]);
        assert_eq!(rows, HashSet::from([5, 4, 2]));
        let (ids, rows) = mailbox_action_targets(messages, ListFilter::Unread);
        assert_eq!(ids, [5, 2, 1], "as the filter narrows the list");
        assert_eq!(rows, HashSet::from([5, 2]));
    }

    /// The status bar counts messages: a conversation's every message listed, and the
    /// mailbox's total when the list holds only part of it.
    #[gpui::test]
    fn the_mailbox_count_is_of_messages(cx: &mut gpui::TestAppContext) {
        let dir = tempfile::tempdir().expect("tempdir");
        let (view, _, cx) = row_menu_window(&dir, 0, cx);
        let ids = engine_adds_many(&view, &dir, 3, cx);
        let engine = storage::Database::open(dir.path().join("mail.db")).unwrap();
        for id in &ids[..2] {
            engine
                .conn()
                .execute("UPDATE messages SET thread_id = 'two' WHERE id = ?1", [id])
                .unwrap();
        }
        view.update(cx, |view, _| {
            view.conversation_view = true;
            view.reload_message_list();
            let query = view.list_query().expect("a mailbox");
            let messages = view.store.message_count(&query);
            assert!(view.list_ids().len() < messages, "two in one row");
            assert_eq!(view.mailbox_message_count(), messages);
        });
        let (account, inbox) = first_inbox(&view, cx);
        for uid in 1..=150 {
            let message = storage::NewRemoteMessage {
                date_ts: 3_500_000_000 + i64::from(uid),
                ..Default::default()
            };
            engine
                .insert_remote_message(account, inbox, 40_000 + uid, &message)
                .unwrap();
        }
        view.update(cx, |view, _| {
            view.reload_message_list();
            let query = view.list_query().expect("a mailbox");
            assert!(view.list_more);
            assert_eq!(
                view.mailbox_message_count(),
                view.store.message_count(&query)
            );
        });
    }

    /// Mail that comes after Select All isn't part of it, as in Thunderbird: it shows
    /// unselected and the action leaves it be.
    #[gpui::test]
    fn mail_come_after_select_all_isnt_part_of_it(cx: &mut gpui::TestAppContext) {
        let dir = tempfile::tempdir().expect("tempdir");
        let (view, _, cx) = row_menu_window(&dir, 0, cx);
        engine_adds_many(&view, &dir, 150, cx);
        view.update(cx, |view, cx| view.select_all(cx));
        let (account, inbox) = first_inbox(&view, cx);
        let fresh = engine_adds_mail(&dir, account, inbox, 9_900);
        view.update(cx, |view, cx| {
            view.reload_message_list();
            assert_eq!(view.list_ids()[0], fresh);
            assert!(!view.multi_selection.contains(&fresh));
            assert!(view.multi_selection.len() > 1);
            view.apply_action_to_selection(mail_actions::trash, cx);
        });
        cx.run_until_parked();
        view.read_with(cx, |view, _| {
            assert_eq!(view.store.database().message_is_in_trash(fresh), Ok(false));
            assert_eq!(view.list_ids(), vec![fresh], "the rest went");
        });
    }

    /// Mail stored after the list's rows were read (its sync reload still on the way)
    /// never showed, nor is it counted: Select All made before it shows doesn't take it.
    #[gpui::test]
    fn select_all_stops_at_the_mail_the_list_read(cx: &mut gpui::TestAppContext) {
        let dir = tempfile::tempdir().expect("tempdir");
        let (view, _, cx) = row_menu_window(&dir, 0, cx);
        engine_adds_many(&view, &dir, 150, cx);
        let (account, inbox) = first_inbox(&view, cx);
        let unseen = engine_adds_mail(&dir, account, inbox, 9_901);
        view.update(cx, |view, cx| {
            assert!(!view.list_ids().contains(&unseen), "not read yet");
            view.select_all(cx);
            let all = view.all_selected.expect("the whole mailbox");
            assert!(all.upto < unseen);
            view.apply_action_to_selection(mail_actions::trash, cx);
        });
        cx.run_until_parked();
        view.read_with(cx, |view, _| {
            assert_eq!(view.store.database().message_is_in_trash(unseen), Ok(false));
        });
    }

    /// During a search the selection is the rows selected among the results: the
    /// count says so, as an action takes only those, not the mailbox Select All took.
    #[gpui::test]
    fn a_search_counts_the_rows_selected_not_the_mailbox(cx: &mut gpui::TestAppContext) {
        let dir = tempfile::tempdir().expect("tempdir");
        let (view, _, cx) = row_menu_window(&dir, 0, cx);
        engine_adds_many(&view, &dir, 150, cx);
        view.update(cx, |view, cx| {
            view.select_all(cx);
            assert!(view.all_selected.is_some());
            view.last_search_query = "Many".into();
            view.reload_list_rows();
            assert!(view.list_query().is_none(), "a search");
            assert!(view.all_selected_query().is_none());
            assert_eq!(view.selected_count(), view.multi_selection.len());
        });
    }

    /// A conversation answered after Select All stays selected: its earlier messages
    /// are still part of it.
    #[gpui::test]
    fn a_conversation_answered_after_select_all_stays_selected(cx: &mut gpui::TestAppContext) {
        let dir = tempfile::tempdir().expect("tempdir");
        let (view, _, cx) = row_menu_window(&dir, 0, cx);
        let ids = engine_adds_many(&view, &dir, 150, cx);
        let (account, inbox) = first_inbox(&view, cx);
        let engine = storage::Database::open(dir.path().join("mail.db")).unwrap();
        let set_thread = |id: i64| {
            engine
                .conn()
                .execute(
                    "UPDATE messages SET thread_id = 'answered' WHERE id = ?1",
                    [id],
                )
                .unwrap()
        };
        set_thread(ids[149]);
        view.update(cx, |view, cx| {
            view.conversation_view = true;
            view.reload_message_list();
            view.select_all(cx);
            assert!(view.all_selected.is_some());
        });
        let reply = engine_adds_mail(&dir, account, inbox, 9_901);
        set_thread(reply);
        view.update(cx, |view, _| {
            view.reload_message_list();
            assert_eq!(
                view.list_ids()[0],
                reply,
                "the reply heads the conversation"
            );
            assert!(view.multi_selection.contains(&reply));
        });
    }

    /// Next Unread goes on past the rows the list holds before going round to the top.
    #[gpui::test]
    fn the_next_unread_can_be_past_the_rows_held(cx: &mut gpui::TestAppContext) {
        let dir = tempfile::tempdir().expect("tempdir");
        let (view, ids, cx) = row_menu_window(&dir, 0, cx);
        engine_adds_many(&view, &dir, 150, cx);
        let oldest = view.update(cx, |view, cx| {
            let query = view.list_query().expect("a mailbox");
            let db = view.store.database();
            db.conn()
                .execute("UPDATE messages SET unread = 0", [])
                .unwrap();
            let oldest = *db.message_ids(&query, None).unwrap().last().unwrap();
            db.set_message_unread(oldest, true).unwrap();
            view.reload_message_list();
            assert!(!view.list_ids().contains(&oldest), "past the rows held");
            view.set_selection(vec![view.list_ids()[0]], cx);
            view.select_next_unread(cx);
            oldest
        });
        view.read_with(cx, |view, _| {
            assert_eq!(view.selected_ids(), vec![oldest]);
            assert!(view.list_ids().contains(&oldest));
        });
        let _ = ids;
    }

    /// From a row kept past the window, the next unread is below it: not the unread
    /// rows skipped between the window and it.
    #[gpui::test]
    fn the_next_unread_past_the_rows_held_is_below_the_current_row(cx: &mut gpui::TestAppContext) {
        let dir = tempfile::tempdir().expect("tempdir");
        let (view, _, cx) = row_menu_window(&dir, 0, cx);
        engine_adds_many(&view, &dir, 150, cx);
        let (skipped, below) = view.update(cx, |view, cx| {
            let query = view.list_query().expect("a mailbox");
            let db = view.store.database();
            db.conn()
                .execute("UPDATE messages SET unread = 0", [])
                .unwrap();
            let ids = db.message_ids(&query, None).unwrap();
            let (skipped, current, below) = (ids[120], ids[140], ids[145]);
            db.set_message_unread(skipped, true).unwrap();
            db.set_message_unread(below, true).unwrap();
            view.select_only(current);
            view.reload_message_list();
            assert!(view.list_ids().contains(&current), "kept listed");
            assert!(!view.list_ids().contains(&skipped), "past the rows held");
            view.select_next_unread(cx);
            (skipped, below)
        });
        view.read_with(cx, |view, _| {
            assert_eq!(view.selected_ids(), vec![below]);
            assert_ne!(view.selected_ids(), vec![skipped]);
        });
    }

    /// The next unread past the rows held may be in the conversation of a row that is
    /// held: that row is selected, with it open.
    #[gpui::test]
    fn the_next_unread_past_the_rows_held_opens_in_its_conversation(cx: &mut gpui::TestAppContext) {
        let dir = tempfile::tempdir().expect("tempdir");
        let (view, _, cx) = row_menu_window(&dir, 0, cx);
        let ids = engine_adds_many(&view, &dir, 150, cx);
        let (newest, oldest) = (ids[149], ids[0]);
        view.update(cx, |view, cx| {
            let db = view.store.database();
            db.conn()
                .execute("UPDATE messages SET unread = 0", [])
                .unwrap();
            db.set_message_unread(oldest, true).unwrap();
            for id in [newest, oldest] {
                db.conn()
                    .execute("UPDATE messages SET thread_id = 'late' WHERE id = ?1", [id])
                    .unwrap();
            }
            view.conversation_view = true;
            view.reload_message_list();
            assert_eq!(view.list_ids()[0], newest);
            assert!(
                !view.conversations.is_several(newest),
                "alone among the rows held"
            );
            view.set_selection(vec![newest], cx);
            view.select_next_unread(cx);
            assert_eq!(
                view.selected_message_id,
                Some(newest),
                "its conversation's row"
            );
            assert_eq!(view.open_message_id(), Some(oldest));
            // A reload keeps it: the selection is a row of the list.
            view.reload_message_list();
            assert_eq!(view.selected_message_id, Some(newest));
        });
    }

    /// Deleting the open row whose conversation goes on past the rows held takes it out
    /// of the list at once and opens the next row, as for any conversation.
    #[gpui::test]
    fn deleting_a_lone_row_of_a_longer_conversation_opens_the_next(cx: &mut gpui::TestAppContext) {
        let dir = tempfile::tempdir().expect("tempdir");
        let (view, _, cx) = row_menu_window(&dir, 0, cx);
        let ids = engine_adds_many(&view, &dir, 150, cx);
        let (newest, oldest) = (ids[149], ids[0]);
        let engine = storage::Database::open(dir.path().join("mail.db")).unwrap();
        for id in [newest, oldest] {
            engine
                .conn()
                .execute("UPDATE messages SET thread_id = 'lone' WHERE id = ?1", [id])
                .unwrap();
        }
        let next = view.update(cx, |view, cx| {
            view.conversation_view = true;
            view.reload_message_list();
            assert_eq!(view.list_ids()[0], newest);
            view.set_selection(vec![newest], cx);
            let next = view.list_ids()[1];
            view.delete_message(newest, cx, mail_actions::trash);
            assert!(!view.list_ids().contains(&newest), "it leaves the list now");
            assert_eq!(view.selected_message_id, Some(next));
            next
        });
        cx.run_until_parked();
        view.read_with(cx, |view, _| {
            assert_eq!(view.selected_message_id, Some(next));
            for id in [newest, oldest] {
                assert_eq!(view.store.database().message_is_in_trash(id), Ok(true));
            }
        });
    }

    /// Moving to a mailbox while a bulk action runs shows its rows at once; the
    /// action's reload brings them up to date when it ends.
    #[gpui::test]
    fn a_mailbox_shows_while_a_bulk_action_runs(cx: &mut gpui::TestAppContext) {
        let dir = tempfile::tempdir().expect("tempdir");
        let (view, ids, cx) = row_menu_window(&dir, 0, cx);
        view.update(cx, |view, cx| {
            as_large_store(view);
            view.store.begin_local_work();
            view.select_mailbox(Selection::Global(GlobalMailbox::Sent), cx);
        });
        cx.run_until_parked();
        view.update(cx, |view, _| {
            assert!(view.pending_list.is_none(), "not waiting for the action");
            assert_ne!(view.list_ids(), ids, "the Sent's rows");
            view.store.end_local_work();
            let (shown, read_here) = list_as_read_here(view);
            assert_eq!(shown, read_here);
        });
    }

    /// Coming back to a mailbox reads as many rows as it held when the user left, so
    /// what it had selected far down comes back; with nothing selected, it starts over.
    #[gpui::test]
    fn coming_back_reads_as_far_as_the_selection(cx: &mut gpui::TestAppContext) {
        let dir = tempfile::tempdir().expect("tempdir");
        let (view, _, cx) = row_menu_window(&dir, 0, cx);
        engine_adds_many(&view, &dir, 150, cx);
        view.update(cx, |view, cx| view.grow_list_near_end(90..100, cx));
        cx.run_until_parked();
        let deep = view.update(cx, |view, cx| {
            let deep = *view.list_ids().last().expect("rows");
            view.set_selection(vec![deep], cx);
            view.select_mailbox(Selection::Global(GlobalMailbox::Sent), cx);
            assert_eq!(view.list_limit, LIST_WINDOW);
            view.select_mailbox(Selection::Global(GlobalMailbox::Inbox), cx);
            assert_eq!(view.list_limit, LIST_WINDOW + 30);
            deep
        });
        cx.run_until_parked();
        view.update(cx, |view, cx| {
            assert_eq!(view.selected_ids(), vec![deep]);
            view.set_selection(Vec::new(), cx);
            view.select_mailbox(Selection::Global(GlobalMailbox::Sent), cx);
            view.select_mailbox(Selection::Global(GlobalMailbox::Inbox), cx);
            assert_eq!(view.list_limit, LIST_WINDOW, "nothing to come back to");
        });
    }

    /// A filter reads the mailbox's newest rows that pass it; what is selected stays
    /// listed through it and after it, however far down it is.
    #[gpui::test]
    fn the_selection_stays_listed_through_a_filter(cx: &mut gpui::TestAppContext) {
        let dir = tempfile::tempdir().expect("tempdir");
        let (view, _, cx) = row_menu_window(&dir, 0, cx);
        engine_adds_many(&view, &dir, 150, cx);
        view.update(cx, |view, cx| view.grow_list_near_end(90..100, cx));
        cx.run_until_parked();
        view.update(cx, |view, cx| {
            let deep = *view.list_ids().last().expect("rows");
            view.set_selection(vec![deep], cx);
            view.set_list_filter(ListFilter::Starred, cx);
            assert_eq!(view.list_limit, LIST_WINDOW);
            assert!(view.list_ids().contains(&deep), "kept while selected");
            view.set_list_filter(ListFilter::All, cx);
            assert!(view.list_ids().contains(&deep));
            assert_eq!(view.selected_ids(), vec![deep]);
        });
    }

    #[gpui::test]
    fn mail_the_engine_adds_shows_after_a_background_reload(cx: &mut gpui::TestAppContext) {
        let dir = tempfile::tempdir().expect("tempdir");
        let (view, _, cx) = row_menu_window(&dir, 0, cx);
        let (account, inbox) = first_inbox(&view, cx);
        let fresh = engine_adds_mail(&dir, account, inbox, 9001);
        let changed = SyncEvent::MailboxChanged {
            account_id: account,
        };
        view.update(cx, |view, cx| view.on_sync_event(changed.clone(), cx));
        view.update(cx, |view, cx| view.on_sync_event(changed, cx));
        view.read_with(cx, |view, _| {
            assert_eq!(view.reload, SyncReload::Waiting, "one reload per burst");
            assert!(
                !view.list_ids().contains(&fresh),
                "not before the burst settles"
            );
        });
        cx.executor().advance_clock(SYNC_RELOAD_DELAY);
        cx.run_until_parked();
        view.read_with(cx, |view, _| {
            assert_eq!(view.reload, SyncReload::Idle);
            assert_eq!(view.list_ids().first(), Some(&fresh));
        });
    }

    #[gpui::test]
    fn an_event_during_a_background_read_reads_again(cx: &mut gpui::TestAppContext) {
        let dir = tempfile::tempdir().expect("tempdir");
        let (view, _, cx) = row_menu_window(&dir, 0, cx);
        view.update(cx, |view, cx| {
            view.reload = SyncReload::Reading;
            view.schedule_reload(cx);
            assert_eq!(view.reload, SyncReload::ReadingThenAgain);
            view.schedule_reload(cx);
            assert_eq!(view.reload, SyncReload::ReadingThenAgain);
        });
    }

    /// A snapshot read before the user changed mail (here, marking a message read)
    /// isn't shown: it would bring the message back unread. Another read is asked for.
    #[gpui::test]
    fn a_background_read_older_than_a_change_is_read_again(cx: &mut gpui::TestAppContext) {
        let dir = tempfile::tempdir().expect("tempdir");
        let (view, _, cx) = row_menu_window(&dir, 0, cx);
        let query = view.read_with(cx, |view, _| view.list_request());
        let id = view.read_with(cx, |view, _| view.list_ids()[0]);
        view.update(cx, |view, _| {
            view.store.database().set_message_unread(id, true).unwrap();
            view.reload_message_list();
        });
        let snapshot = view.read_with(cx, |view, _| {
            view.store.snapshot_reader().read(query.as_ref())
        });
        view.update(cx, |view, cx| {
            view.store.database().set_message_unread(id, false).unwrap();
            view.reload_message_list();
            assert!(view.finish_sync_reload(snapshot, query, cx), "read again");
            let row = view.list_messages.iter().find(|m| m.id == id).unwrap();
            assert!(!row.unread, "the stale rows weren't shown");
        });
    }

    /// Moving around the list (another mailbox, a filter) changes no mail: the counts
    /// aren't read again, and a background read in flight still applies.
    #[gpui::test]
    fn navigating_the_list_keeps_a_background_read_current(cx: &mut gpui::TestAppContext) {
        let dir = tempfile::tempdir().expect("tempdir");
        let (view, _, cx) = row_menu_window(&dir, 0, cx);
        let snapshot = view.read_with(cx, |view, _| view.store.snapshot_reader().read(None));
        let snapshot = snapshot.expect("a snapshot");
        view.update(cx, |view, cx| {
            view.select_mailbox(Selection::Global(GlobalMailbox::Sent), cx);
            view.set_list_filter(ListFilter::Unread, cx);
            view.set_list_filter(ListFilter::All, cx);
            assert!(view.store.is_current(&snapshot));
            view.reload_message_list();
            assert!(!view.store.is_current(&snapshot), "a mail change is");
        });
    }

    /// A bulk action takes its rows out of the list at once and writes off the UI
    /// thread: a background read that started before it would bring them back.
    #[gpui::test]
    fn a_background_read_older_than_a_bulk_action_is_read_again(cx: &mut gpui::TestAppContext) {
        let dir = tempfile::tempdir().expect("tempdir");
        let (view, _, cx) = row_menu_window(&dir, 0, cx);
        let query = view.read_with(cx, |view, _| view.list_request());
        let snapshot = view.read_with(cx, |view, _| {
            view.store.snapshot_reader().read(query.as_ref())
        });
        view.update(cx, |view, cx| {
            let inbox = query.clone().expect("a mailbox");
            view.mark_all_read(&inbox.query, cx);
            assert!(view.finish_sync_reload(snapshot, query, cx), "read again");
        });
        cx.run_until_parked();
    }

    /// A folder the server renamed while a background read was in flight stays
    /// open under its new name: the read, which may list the old name, is dropped.
    #[gpui::test]
    fn a_remote_rename_during_a_background_read_keeps_the_folder_open(
        cx: &mut gpui::TestAppContext,
    ) {
        let dir = tempfile::tempdir().expect("tempdir");
        let (view, _, cx) = row_menu_window(&dir, 0, cx);
        let (account, _) = first_inbox(&view, cx);
        let (old_path, new_path) = (
            storage::user_folder_path("Old"),
            storage::user_folder_path("New"),
        );
        let (snapshot, query) = view.update(cx, |view, _| {
            let folder = view
                .store
                .database()
                .upsert_remote_folder(account, &old_path, "Old", "Old", None)
                .unwrap();
            view.reload_from_database();
            view.selected_mailbox = Selection::Mailbox {
                account_id: account,
                folder_path: old_path.clone(),
            };
            let query = view.list_request();
            let snapshot = view.store.snapshot_reader().read(query.as_ref());
            view.store
                .database()
                .conn()
                .execute(
                    "UPDATE folders SET path = ?1, display_name = 'New' WHERE id = ?2",
                    rusqlite::params![new_path, folder],
                )
                .unwrap();
            (snapshot, query)
        });
        view.update(cx, |view, cx| {
            let renamed = SyncEvent::FolderRenamed {
                account_id: account,
                old_path: old_path.clone(),
                new_path: new_path.clone(),
            };
            view.on_sync_event(renamed, cx);
            assert!(view.finish_sync_reload(snapshot, query, cx), "read again");
            let open = Selection::Mailbox {
                account_id: account,
                folder_path: new_path.clone(),
            };
            assert_eq!(view.selected_mailbox, open);
        });
    }

    /// Rows read for a mailbox the user has left aren't shown: the list is read
    /// again for where the user went.
    #[gpui::test]
    fn a_background_read_for_another_mailbox_is_not_shown(cx: &mut gpui::TestAppContext) {
        let dir = tempfile::tempdir().expect("tempdir");
        let (view, _, cx) = row_menu_window(&dir, 0, cx);
        let (account, inbox) = first_inbox(&view, cx);
        let inbox_query = view.read_with(cx, |view, _| view.list_request());
        assert!(inbox_query.is_some());
        let snapshot = view.read_with(cx, |view, _| {
            view.store.snapshot_reader().read(inbox_query.as_ref())
        });
        let fresh = engine_adds_mail(&dir, account, inbox, 9002);
        view.update(cx, |view, cx| {
            view.selected_mailbox = Selection::Global(GlobalMailbox::Sent);
            view.finish_sync_reload(snapshot, inbox_query, cx);
            assert!(!view.list_ids().contains(&fresh));
            let sent = view
                .store
                .list_messages(&mail_list_query(
                    &Selection::Global(GlobalMailbox::Sent),
                    "",
                ))
                .unwrap();
            assert_eq!(view.list_ids().len(), sent.len());
        });
    }

    /// A background build keeps the previous page for a moment, and only a slow one
    /// shows the placeholder; a build replaced by another never does.
    #[gpui::test]
    fn the_placeholder_waits_for_slow_builds_only(cx: &mut gpui::TestAppContext) {
        let dir = tempfile::tempdir().expect("tempdir");
        let (view, _, cx) = row_menu_window(&dir, 0, cx);
        let start = |view: &gpui::Entity<RootView>, cx: &mut gpui::VisualTestContext| {
            view.update(cx, |view, cx| {
                view.reader_preparing = true;
                view.reader_placeholder = false;
                view.reader_build_token += 1;
                view.reader_placeholder_token = view.reader_build_token;
                view.show_placeholder_later(view.reader_build_token, cx);
            })
        };
        let placeholder = |view: &gpui::Entity<RootView>, cx: &mut gpui::VisualTestContext| {
            view.read_with(cx, |view, _| view.reader_placeholder)
        };
        start(&view, cx);
        cx.executor().advance_clock(PREPARING_PLACEHOLDER_DELAY / 2);
        assert!(
            !placeholder(&view, cx),
            "a quick build swaps pages directly"
        );
        assert!(
            view.read_with(cx, |view, _| view.reader_page_is_stale()),
            "the page kept meanwhile takes no clicks"
        );
        cx.executor().advance_clock(PREPARING_PLACEHOLDER_DELAY);
        assert!(placeholder(&view, cx), "a slow one says it is preparing");
        assert!(!view.read_with(cx, |view, _| view.reader_page_is_stale()));

        // Replaced by a message built at once: nothing prepares any more.
        start(&view, cx);
        view.update(cx, |view, _| {
            view.reader_build_token += 1;
            view.reader_preparing = false;
        });
        cx.executor().advance_clock(PREPARING_PLACEHOLDER_DELAY * 2);
        assert!(!placeholder(&view, cx), "a replaced build shows nothing");

        // Replaced by another background build: the page has been kept since the
        // first, whose deadline holds, so arrowing on never keeps it for good.
        start(&view, cx);
        cx.executor().advance_clock(PREPARING_PLACEHOLDER_DELAY / 2);
        view.update(cx, |view, _| view.reader_build_token += 1);
        cx.executor()
            .advance_clock(PREPARING_PLACEHOLDER_DELAY * 2 / 3);
        assert!(
            placeholder(&view, cx),
            "the wait counts from the first build"
        );
    }

    /// Makes the store count as large: lists are read off the UI thread.
    fn as_large_store(view: &mut RootView) {
        view.store.state_mut().counts.messages = Some(crate::store::BACKGROUND_LIST_MESSAGES);
    }

    /// The rows the list shows, and those it shows read in place, which they must be.
    fn list_as_read_here(view: &mut RootView) -> (Vec<i64>, Vec<i64>) {
        let shown = view.list_ids();
        view.reload_list_rows();
        (shown, view.list_ids())
    }

    /// In a large store a mailbox the user moves to is read off the UI thread: the
    /// sidebar moves at once, the previous rows stay until the new ones come, and what
    /// the mailbox had selected comes back with them.
    #[gpui::test]
    fn a_large_store_lists_a_mailbox_off_the_ui_thread(cx: &mut gpui::TestAppContext) {
        let dir = tempfile::tempdir().expect("tempdir");
        let (view, ids, cx) = row_menu_window(&dir, 0, cx);
        let sent = Selection::Global(GlobalMailbox::Sent);
        view.update(cx, |view, cx| {
            as_large_store(view);
            view.select_mailbox(sent.clone(), cx);
            assert_eq!(view.selected_mailbox, sent, "the sidebar moves at once");
            assert_eq!(
                view.list_ids(),
                ids,
                "the rows stay until the new ones come"
            );
            assert!(view.pending_list.is_some());
        });
        cx.run_until_parked();
        view.update(cx, |view, _| {
            assert!(view.pending_list.is_none());
            let (shown, read_here) = list_as_read_here(view);
            assert_ne!(shown, ids);
            assert_eq!(shown, read_here);
        });

        view.update(cx, |view, cx| {
            view.select_mailbox(Selection::Global(GlobalMailbox::Inbox), cx)
        });
        cx.run_until_parked();
        view.read_with(cx, |view, _| {
            assert_eq!(view.list_ids(), ids);
            assert_eq!(view.selected_ids(), vec![ids[0]], "its selection came back");
        });
    }

    /// A mailbox left before its rows come doesn't show them; a read the mail changed
    /// under is read again.
    #[gpui::test]
    fn only_current_rows_of_the_mailbox_shown_come_in(cx: &mut gpui::TestAppContext) {
        let dir = tempfile::tempdir().expect("tempdir");
        let (view, _, cx) = row_menu_window(&dir, 0, cx);
        view.update(cx, |view, cx| {
            as_large_store(view);
            view.select_mailbox(Selection::Global(GlobalMailbox::Sent), cx);
            view.select_mailbox(Selection::Global(GlobalMailbox::Drafts), cx);
        });
        cx.run_until_parked();
        view.update(cx, |view, _| {
            assert_eq!(
                view.selected_mailbox,
                Selection::Global(GlobalMailbox::Drafts)
            );
            let (shown, read_here) = list_as_read_here(view);
            assert_eq!(shown, read_here, "the Drafts, not the Sent");
        });

        view.update(cx, |view, cx| {
            view.select_mailbox(Selection::Global(GlobalMailbox::Sent), cx);
            // The mail changes while the rows are read: those read are stale.
            view.store.refresh_counts();
            as_large_store(view);
        });
        cx.run_until_parked();
        view.update(cx, |view, _| {
            assert!(view.pending_list.is_none(), "read again, and shown");
            let (shown, read_here) = list_as_read_here(view);
            assert_eq!(shown, read_here);
            assert_eq!(
                view.selected_mailbox,
                Selection::Global(GlobalMailbox::Sent)
            );
        });
    }

    /// The list read here while a large mailbox's rows are on their way (a filter, a
    /// search) still brings back what the mailbox had selected, at once.
    #[gpui::test]
    fn a_list_read_here_meanwhile_still_restores_the_mailbox(cx: &mut gpui::TestAppContext) {
        let dir = tempfile::tempdir().expect("tempdir");
        let (view, ids, cx) = row_menu_window(&dir, 0, cx);
        view.update(cx, |view, cx| {
            as_large_store(view);
            view.select_mailbox(Selection::Global(GlobalMailbox::Sent), cx);
        });
        cx.run_until_parked();
        view.update(cx, |view, cx| {
            view.select_mailbox(Selection::Global(GlobalMailbox::Inbox), cx);
            view.reload_list_rows();
            assert_eq!(view.list_ids(), ids);
            assert_eq!(view.selected_ids(), vec![ids[0]], "its selection came back");
            assert!(view.pending_list.is_some_and(|pending| pending.superseded));
        });
        cx.run_until_parked();
        view.read_with(cx, |view, _| {
            assert!(view.pending_list.is_none());
            assert_eq!(view.list_ids(), ids);
            assert_eq!(view.selected_ids(), vec![ids[0]]);
        });
    }

    /// A superseded read whose mailbox's selection came back in place, replaced by
    /// another background read (a sync reload's) before its end, still starts the read
    /// wait it owed: the restored message gets marked read.
    #[gpui::test]
    fn a_replaced_superseded_read_still_starts_the_read_wait(cx: &mut gpui::TestAppContext) {
        let dir = tempfile::tempdir().expect("tempdir");
        let (view, ids, cx) = row_menu_window(&dir, 0, cx);
        view.update(cx, |view, cx| {
            mail_actions::set_read(view.store.database(), ids[0], false).unwrap();
            as_large_store(view);
            view.select_mailbox(Selection::Global(GlobalMailbox::Sent), cx);
        });
        cx.run_until_parked();
        view.update(cx, |view, cx| {
            view.select_mailbox(Selection::Global(GlobalMailbox::Inbox), cx);
            view.reload_list_rows();
            assert_eq!(view.selected_ids(), vec![ids[0]], "its selection came back");
            assert!(view.pending_read.is_none(), "owed to the read's end");
            let query = view.list_request().expect("a mailbox");
            view.read_list_in_background(query, false, cx);
            assert_eq!(
                view.pending_read.as_ref().map(|(id, _)| *id),
                Some(ids[0]),
                "the replaced read's end won't come: started now"
            );
        });
        cx.run_until_parked();
    }

    /// Rows read for a query the list has since moved off, with nothing read for the new
    /// one (a folder renamed on the server), are read again for it.
    #[gpui::test]
    fn a_background_read_follows_the_query_the_list_moved_to(cx: &mut gpui::TestAppContext) {
        let dir = tempfile::tempdir().expect("tempdir");
        let (view, _, cx) = row_menu_window(&dir, 0, cx);
        view.update(cx, |view, cx| {
            as_large_store(view);
            view.select_mailbox(Selection::Global(GlobalMailbox::Sent), cx);
            view.selected_mailbox = Selection::Global(GlobalMailbox::Drafts);
        });
        cx.run_until_parked();
        view.update(cx, |view, _| {
            assert!(view.pending_list.is_none());
            let (shown, read_here) = list_as_read_here(view);
            assert_eq!(shown, read_here, "the Drafts, not the Sent");
        });
    }

    /// A row chosen while a large mailbox's rows are on their way stays chosen when they
    /// come: what the mailbox had selected before doesn't replace it.
    #[gpui::test]
    fn a_row_chosen_while_the_rows_come_stays_chosen(cx: &mut gpui::TestAppContext) {
        let dir = tempfile::tempdir().expect("tempdir");
        let (view, ids, cx) = row_menu_window(&dir, 0, cx);
        view.update(cx, |view, cx| {
            as_large_store(view);
            view.select_mailbox(Selection::Global(GlobalMailbox::Sent), cx);
        });
        cx.run_until_parked();
        view.update(cx, |view, cx| {
            view.select_mailbox(Selection::Global(GlobalMailbox::Inbox), cx);
            assert!(view.pending_list.is_some());
            view.set_selection(vec![ids[1]], cx);
        });
        cx.run_until_parked();
        view.read_with(cx, |view, _| {
            assert_eq!(view.list_ids(), ids);
            assert_eq!(view.selected_ids(), vec![ids[1]], "not the Inbox's ids[0]");
        });
    }

    /// A mailbox left before its rows came keeps what it had selected: the rows that
    /// showed meanwhile were another mailbox's, and nothing of it was chosen.
    #[gpui::test]
    fn a_mailbox_left_before_its_rows_come_keeps_its_selection(cx: &mut gpui::TestAppContext) {
        let dir = tempfile::tempdir().expect("tempdir");
        let (view, ids, cx) = row_menu_window(&dir, 0, cx);
        view.update(cx, |view, cx| {
            as_large_store(view);
            view.select_mailbox(Selection::Global(GlobalMailbox::Sent), cx);
        });
        cx.run_until_parked();
        view.update(cx, |view, cx| {
            view.select_mailbox(Selection::Global(GlobalMailbox::Inbox), cx);
            assert!(view.pending_list.is_some());
            view.select_mailbox(Selection::Global(GlobalMailbox::Drafts), cx);
        });
        cx.run_until_parked();
        view.update(cx, |view, cx| {
            view.select_mailbox(Selection::Global(GlobalMailbox::Inbox), cx)
        });
        cx.run_until_parked();
        view.read_with(cx, |view, _| {
            assert_eq!(view.list_ids(), ids);
            assert_eq!(view.selected_ids(), vec![ids[0]], "its selection came back");
        });
    }

    /// A search started while a large mailbox's rows are on their way lists its results
    /// with nothing selected, and the mailbox's selection comes back when it ends.
    #[gpui::test]
    fn a_search_meanwhile_leaves_the_mailbox_selection_for_after(cx: &mut gpui::TestAppContext) {
        let dir = tempfile::tempdir().expect("tempdir");
        let (view, ids, cx) = row_menu_window(&dir, 0, cx);
        view.update(cx, |view, cx| {
            as_large_store(view);
            view.select_mailbox(Selection::Global(GlobalMailbox::Sent), cx);
        });
        cx.run_until_parked();
        view.update(cx, |view, cx| {
            view.select_mailbox(Selection::Global(GlobalMailbox::Inbox), cx);
            view.remember_selection();
            view.last_search_query = "a".into();
            view.reload_list_rows();
            assert!(view.selected_ids().is_empty(), "nothing in the results");
            view.last_search_query.clear();
            view.reload_list_rows();
            view.restore_selection_after_search();
            assert_eq!(view.selected_ids(), vec![ids[0]], "back with the Inbox");
        });
    }

    /// A notification opens its message even when a large store would read the Inbox
    /// off the UI thread: the message is found among the Inbox's rows, and what the
    /// Inbox had selected doesn't replace it.
    #[gpui::test]
    fn a_notification_in_a_large_store_opens_its_message(cx: &mut gpui::TestAppContext) {
        let dir = tempfile::tempdir().expect("tempdir");
        let (view, ids, cx) = row_menu_window(&dir, 0, cx);
        let (account, _) = first_inbox(&view, cx);
        let shown = view.update(cx, |view, cx| {
            as_large_store(view);
            view.select_mailbox(
                Selection::Mailbox {
                    account_id: account,
                    folder_path: storage::system::INBOX.into(),
                },
                cx,
            );
            assert!(view.pending_list.is_some());
            view.list_ids()
        });
        cx.run_until_parked();
        let id = view.read_with(cx, |view, _| {
            *view
                .list_ids()
                .iter()
                .find(|id| **id != ids[0] && ids.contains(id))
                .expect("another message of the Inbox")
        });
        assert_eq!(shown, ids, "the unified Inbox's rows showed meanwhile");
        view.update(cx, |view, cx| {
            view.open_from_notification(Some(id), cx);
            assert!(
                view.pending_list.is_some_and(|pending| pending.superseded),
                "read here"
            );
            assert_eq!(view.open_message_id(), Some(id));
        });
        cx.run_until_parked();
        view.read_with(cx, |view, _| {
            assert_eq!(
                view.selected_mailbox,
                Selection::Global(GlobalMailbox::Inbox)
            );
            assert_eq!(view.open_message_id(), Some(id));
        });
    }

    /// A frame where only the reader changes (here, it redraws as it would while
    /// scrolling) reuses the sidebar and the list as they were drawn; a change of the
    /// main view draws them again.
    #[gpui::test]
    fn the_columns_are_reused_while_only_the_reader_changes(cx: &mut gpui::TestAppContext) {
        let dir = tempfile::tempdir().expect("tempdir");
        let (view, ids, cx) = row_menu_window(&dir, 0, cx);
        let renders = |view: &gpui::Entity<RootView>, cx: &mut gpui::VisualTestContext| {
            view.read_with(cx, |view, cx| {
                let count = |pane: &Option<Entity<Pane>>| {
                    pane.as_ref()
                        .map(|pane| pane.read(cx).renders)
                        .expect("drawn")
                };
                (count(&view.sidebar_pane), count(&view.list_pane))
            })
        };
        let before = renders(&view, cx);
        let reader = view
            .read_with(cx, |view, _| view.reader_view.clone())
            .expect("the open message's page");
        for _ in 0..3 {
            reader.update(cx, |_, cx| cx.notify());
            cx.run_until_parked();
        }
        assert_eq!(renders(&view, cx), before, "the columns are reused");

        view.update(cx, |view, cx| view.set_selection(vec![ids[1]], cx));
        cx.run_until_parked();
        let after = renders(&view, cx);
        assert!(after.0 > before.0, "the sidebar draws again");
        assert!(after.1 > before.1, "the list draws again");
    }

    /// The page kept while the next message builds is the previous message's: Copy
    /// doesn't take its text, and works again once the new page is in.
    #[gpui::test]
    fn the_page_kept_while_building_takes_no_copy(cx: &mut gpui::TestAppContext) {
        let dir = tempfile::tempdir().expect("tempdir");
        let (view, _, cx) = row_menu_window(&dir, 0, cx);
        let reader = view
            .read_with(cx, |view, _| view.reader_view.clone())
            .expect("the open message's page");
        reader.update_in(cx, |reader, window, cx| {
            window.focus(&reader.focus_handle(cx));
            reader.select_all(cx);
        });
        let copied =
            |view: &gpui::Entity<RootView>, stale: bool, cx: &mut gpui::VisualTestContext| {
                view.update(cx, |view, cx| {
                    view.reader_preparing = stale;
                    view.reader_placeholder = false;
                    cx.notify();
                });
                cx.run_until_parked();
                cx.write_to_clipboard(gpui::ClipboardItem::new_string(String::new()));
                cx.dispatch_action(html_view::element::Copy);
                cx.read_from_clipboard()
                    .and_then(|item| item.text())
                    .unwrap_or_default()
            };
        assert_eq!(copied(&view, true, cx), "", "the old page's text stays put");
        assert!(
            !copied(&view, false, cx).is_empty(),
            "the page in place copies"
        );
    }

    /// The find bar doesn't search the page kept while the next message builds: it
    /// would select and scroll the previous message's text under the new header.
    #[gpui::test]
    fn the_find_bar_skips_the_page_kept_while_building(cx: &mut gpui::TestAppContext) {
        let dir = tempfile::tempdir().expect("tempdir");
        let (view, _, cx) = row_menu_window(&dir, 0, cx);
        view.update_in(cx, |view, window, cx| view.open_find_bar(window, cx));
        cx.run_until_parked();
        let reader = view
            .read_with(cx, |view, _| view.reader_view.clone())
            .expect("the open message's page");
        let find =
            |view: &gpui::Entity<RootView>, stale: bool, cx: &mut gpui::VisualTestContext| {
                view.update(cx, |view, cx| {
                    view.reader_preparing = stale;
                    view.reader_placeholder = false;
                    let input = view.find_bar.as_ref().unwrap().input.clone();
                    input.update(cx, |input, cx| input.set_content("e", cx));
                    view.run_find(cx);
                    view.step_find(1, cx);
                    view.find_bar.as_ref().unwrap().count
                })
            };
        assert_eq!(find(&view, true, cx), 0, "nothing found on the old page");
        assert!(!reader.read_with(cx, |reader, _| reader.has_selection()));
        assert!(find(&view, false, cx) > 0, "the page in place is searched");
        assert!(reader.read_with(cx, |reader, _| reader.has_selection()));
    }

    /// A page no longer on screen (nothing was open) isn't kept while the next
    /// message builds: the placeholder shows at once, not an older message's page.
    #[gpui::test]
    fn a_page_no_longer_shown_is_not_kept_while_the_next_builds(cx: &mut gpui::TestAppContext) {
        let dir = tempfile::tempdir().expect("tempdir");
        let (view, _, cx) = row_menu_window(&dir, 0, cx);
        view.update(cx, |view, cx| {
            assert!(view.reader_document.is_some(), "a message is open");
            view.clear_message_selection();
            cx.notify();
        });
        cx.run_until_parked();
        let (account, inbox) = first_inbox(&view, cx);
        view.update(cx, |view, cx| {
            assert_eq!(view.reader_document, None);
            let id = long_message(view, account, inbox, 9003);
            view.selected_message_id = Some(id);
            view.reload_selected_detail();
            cx.notify();
        });
        view.read_with(cx, |view, _| {
            assert!(view.reader_preparing, "built in the background");
            assert!(
                !view.reader_page_is_stale(),
                "no older page under its header"
            );
        });
        cx.run_until_parked();
    }

    /// A message whose body is built in the background, in `inbox`.
    fn long_message(view: &RootView, account: i64, inbox: i64, uid: u32) -> i64 {
        let message = storage::NewRemoteMessage {
            subject: "Long".into(),
            ..Default::default()
        };
        let id = view
            .store
            .database()
            .insert_remote_message(account, inbox, uid, &message)
            .unwrap();
        let body = "word ".repeat(BACKGROUND_BUILD_BYTES / 4);
        view.store
            .database()
            .store_body(id, b"raw", &body, "text", &body, "word", &[])
            .unwrap();
        id
    }

    /// A page the placeholder already replaced (a slow build) isn't brought back for
    /// the next message: the placeholder stays, not an older message's page.
    #[gpui::test]
    fn a_page_the_placeholder_replaced_is_not_kept_for_the_next_build(
        cx: &mut gpui::TestAppContext,
    ) {
        let dir = tempfile::tempdir().expect("tempdir");
        let (view, _, cx) = row_menu_window(&dir, 0, cx);
        let (account, inbox) = first_inbox(&view, cx);
        view.update(cx, |view, cx| {
            assert!(
                view.reader_document.is_some(),
                "a message's page is in the view"
            );
            // The build of the message selected since took long: the placeholder shows.
            view.reader_preparing = true;
            view.reader_placeholder = true;
            let id = long_message(view, account, inbox, 9004);
            view.selected_message_id = Some(id);
            view.reload_selected_detail();
            cx.notify();
        });
        view.read_with(cx, |view, _| {
            assert!(view.reader_preparing, "built in the background");
            assert!(
                !view.reader_page_is_stale(),
                "the page the placeholder replaced stays gone"
            );
        });
        cx.run_until_parked();
    }

    /// A build replacing one that still keeps the previous page doesn't start the wait
    /// for the placeholder over: it counts from the first.
    #[gpui::test]
    fn a_build_replacing_a_pending_one_keeps_its_deadline(cx: &mut gpui::TestAppContext) {
        let dir = tempfile::tempdir().expect("tempdir");
        let (view, _, cx) = row_menu_window(&dir, 0, cx);
        let (account, inbox) = first_inbox(&view, cx);
        view.update(cx, |view, cx| {
            assert!(view.reader_document.is_some(), "a page is on screen");
            let first = long_message(view, account, inbox, 9005);
            view.selected_message_id = Some(first);
            view.reload_selected_detail();
            cx.notify();
        });
        let waiting_since = view.read_with(cx, |view, _| {
            assert!(view.reader_page_is_stale(), "the page is kept meanwhile");
            assert_eq!(view.reader_placeholder_token, view.reader_build_token);
            view.reader_placeholder_token
        });
        view.update(cx, |view, cx| {
            let second = long_message(view, account, inbox, 9006);
            view.selected_message_id = Some(second);
            view.reload_selected_detail();
            cx.notify();
        });
        view.read_with(cx, |view, _| {
            assert!(view.reader_build_token > waiting_since, "a new build");
            assert_eq!(
                view.reader_placeholder_token, waiting_since,
                "the wait didn't start over"
            );
        });
        cx.run_until_parked();
    }

    /// The database is read on events only: frames draw from the store's snapshot,
    /// with a message open in the reader and the sidebar's counts showing.
    #[gpui::test]
    fn drawing_reads_no_database(cx: &mut gpui::TestAppContext) {
        let dir = tempfile::tempdir().expect("tempdir");
        let (view, _, cx) = row_menu_window(&dir, 0, cx);
        let accesses = |view: &gpui::Entity<RootView>, cx: &mut gpui::VisualTestContext| {
            view.read_with(cx, |view, _| view.store.accesses())
        };
        let before = accesses(&view, cx);
        for _ in 0..5 {
            view.update(cx, |_, cx| cx.notify());
            cx.run_until_parked();
        }
        assert_eq!(accesses(&view, cx), before, "a frame used the database");
        // An event does read it.
        view.update(cx, |view, _| view.reload_from_database());
        assert!(accesses(&view, cx) > before);
    }

    /// A window on the sample mailbox, with `selected` open.
    fn row_menu_window<'a>(
        dir: &TempDir,
        selected: usize,
        cx: &'a mut gpui::TestAppContext,
    ) -> (
        gpui::Entity<RootView>,
        Vec<i64>,
        &'a mut gpui::VisualTestContext,
    ) {
        cx.update(|cx| {
            theme::init(theme::Appearance::Dark, cx);
            locale::init(Language::default(), cx);
            ui::bind_keys(cx);
            html_view::init(cx);
            shortcuts::bind_app_shortcuts(cx);
        });
        let path = dir.path().join("mail.db");
        let (view, cx) =
            cx.add_window_view(|_, _| RootView::new_with_database(Config::default(), &path, true));
        view.update_in(cx, |_, window, _| window.activate_window());
        view.update(cx, |view, cx| view.mark_content_ready(cx));
        cx.run_until_parked();
        let ids = view.update(cx, |view, cx| {
            let ids = view.list_ids();
            view.set_selection(vec![ids[selected]], cx);
            ids
        });
        cx.run_until_parked();
        (view, ids, cx)
    }

    /// Right-clicks the first row of the list.
    fn right_click_first_row(view: &gpui::Entity<RootView>, cx: &mut gpui::VisualTestContext) {
        let position = view.update(cx, |view, _| {
            point(view.sidebar_width + view.list_width / 2.0, px(80.0))
        });
        cx.simulate_mouse_down(position, MouseButton::Right, Default::default());
        cx.simulate_mouse_up(position, MouseButton::Right, Default::default());
        cx.run_until_parked();
    }

    #[gpui::test]
    fn arabic_mirrors_the_window(cx: &mut gpui::TestAppContext) {
        let dir = tempfile::tempdir().expect("tempdir");
        let (view, _, cx) = row_menu_window(&dir, 0, cx);
        let inbox = |cx: &mut gpui::VisualTestContext| {
            cx.debug_bounds("sidebar-global-0").expect("the inbox")
        };
        let before = inbox(cx);
        view.update(cx, |view, cx| view.set_language(Language::Arabic, cx));
        cx.run_until_parked();
        let after = inbox(cx);
        let width = cx.update(|window, _| window.viewport_size().width);
        assert_eq!(after.size, before.size);
        assert_eq!(after.right(), width - before.left());
    }

    #[gpui::test]
    fn the_keyboard_opens_the_menus_of_a_row_and_the_next_unread(cx: &mut gpui::TestAppContext) {
        let dir = tempfile::tempdir().expect("tempdir");
        let (view, ids, cx) = row_menu_window(&dir, 1, cx);
        cx.update(|_, cx| shortcuts::bind_app_shortcuts(cx));
        view.update_in(cx, |view, window, cx| {
            for row in view.list_ids() {
                view.store
                    .database()
                    .set_message_unread(row, row == ids[0])
                    .unwrap();
            }
            view.reload_message_list();
            let list = view.ensure_list_focus(cx);
            window.focus(&list);
            assert_eq!(next_unread(&view.list_messages, Some(ids[1])), Some(ids[0]));
            assert_eq!(next_unread(&view.list_messages, Some(ids[0])), None);
            assert_eq!(next_unread(&view.list_messages, None), Some(ids[0]));
            let (id, position) = view.keyed_row().expect("the selected row");
            assert_eq!(id, ids[1]);
            assert_eq!(view.list_row_at(position), Some(id));
        });
        cx.run_until_parked();
        cx.simulate_keystrokes("v");
        cx.run_until_parked();
        assert!(view.read_with(cx, |view, _| view.move_menu.is_some()));
        cx.simulate_keystrokes("escape");
        cx.run_until_parked();
        assert!(view.read_with(cx, |view, _| view.move_menu.is_none()));
        cx.simulate_keystrokes("shift-f10");
        cx.run_until_parked();
        view.read_with(cx, |view, _| {
            assert_eq!(view.row_menu.as_ref().map(|menu| menu.id), Some(ids[1]));
        });
        cx.simulate_keystrokes("escape");
        cx.run_until_parked();
        cx.simulate_keystrokes("n");
        cx.run_until_parked();
        view.read_with(cx, |view, _| {
            assert_eq!(view.selected_message_id, Some(ids[0]))
        });
    }

    /// Counts the `MessageDelete` actions the keys dispatch (the app's handler lives
    /// in `main`).
    fn count_deletes(cx: &mut gpui::VisualTestContext) -> Rc<std::cell::Cell<usize>> {
        let deleted = Rc::new(std::cell::Cell::new(0));
        let counter = deleted.clone();
        cx.update(|_, cx| {
            cx.on_action(move |_: &crate::actions::MessageDelete, _| counter.set(counter.get() + 1))
        });
        deleted
    }

    /// A click in the open message's body takes the focus from the list (to select
    /// its text): the message keeps its keys there, while the arrows scroll the body.
    #[gpui::test]
    fn the_open_message_keeps_its_keys_once_its_body_has_the_focus(cx: &mut gpui::TestAppContext) {
        let dir = tempfile::tempdir().expect("tempdir");
        let (view, ids, cx) = row_menu_window(&dir, 1, cx);
        let deleted = count_deletes(cx);
        let reader = view
            .read_with(cx, |view, _| view.reader_view.clone())
            .expect("the open message's page");
        reader.update_in(cx, |reader, window, cx| {
            window.focus(&reader.focus_handle(cx));
        });
        cx.run_until_parked();
        cx.simulate_keystrokes("delete");
        assert_eq!(
            deleted.get(),
            1,
            "Delete takes the open message to the Trash"
        );
        cx.simulate_keystrokes("down");
        cx.run_until_parked();
        view.read_with(cx, |view, _| {
            assert_eq!(view.selected_message_id, Some(ids[1]), "the arrows scroll");
        });
        cx.simulate_keystrokes("v");
        cx.run_until_parked();
        assert!(view.read_with(cx, |view, _| view.move_menu.is_some()));
        cx.simulate_keystrokes("escape");
        cx.run_until_parked();
        reader.update_in(cx, |reader, window, cx| {
            window.focus(&reader.focus_handle(cx));
        });
        cx.simulate_keystrokes("j");
        cx.run_until_parked();
        view.read_with(cx, |view, _| {
            assert_eq!(view.selected_message_id, Some(ids[2]));
        });
    }

    /// A notification click leaves the keyboard on the list, at its message: Delete
    /// takes it away even when the search field had the focus before.
    #[gpui::test]
    fn a_notification_click_gives_the_keyboard_to_its_message(cx: &mut gpui::TestAppContext) {
        let dir = tempfile::tempdir().expect("tempdir");
        let (view, ids, cx) = row_menu_window(&dir, 1, cx);
        let deleted = count_deletes(cx);
        view.update_in(cx, |view, window, cx| view.focus_search_input(window, cx));
        cx.run_until_parked();
        view.update_in(cx, |view, window, cx| {
            assert!(!view.list_focus.as_ref().unwrap().is_focused(window));
            view.notification_clicked(Some(ids[0]), window, cx);
            assert_eq!(view.selected_message_id, Some(ids[0]));
            assert!(view.list_focus.as_ref().unwrap().is_focused(window));
        });
        cx.run_until_parked();
        cx.simulate_keystrokes("delete");
        assert_eq!(deleted.get(), 1);
    }

    /// A message no longer in the Inbox leaves the keyboard where it was: on the list,
    /// Delete would take the message still selected, not the one notified.
    #[gpui::test]
    fn a_notification_of_a_message_gone_leaves_the_keyboard_alone(cx: &mut gpui::TestAppContext) {
        let dir = tempfile::tempdir().expect("tempdir");
        let (view, ids, cx) = row_menu_window(&dir, 1, cx);
        view.update_in(cx, |view, window, cx| view.focus_search_input(window, cx));
        cx.run_until_parked();
        view.update_in(cx, |view, window, cx| {
            let search = window.focused(cx).expect("the search field");
            view.notification_clicked(Some(-1), window, cx);
            assert_eq!(view.selected_message_id, Some(ids[1]));
            assert!(search.is_focused(window));
        });
    }

    /// A dialog keeps the keyboard through a notification click: what is typed there
    /// must not move through the messages behind it. So does anything else over the
    /// mail view, such as a prompt drawn in the window (Linux).
    #[gpui::test]
    fn a_notification_click_leaves_the_keyboard_to_a_dialog(cx: &mut gpui::TestAppContext) {
        let dir = tempfile::tempdir().expect("tempdir");
        let (view, ids, cx) = row_menu_window(&dir, 1, cx);
        view.update_in(cx, |view, window, cx| {
            let account = view.store.state().accounts[0].id;
            let kind = FolderDialogKind::Create { parent_path: None };
            view.open_folder_dialog(account, kind, None, "", window, cx);
        });
        cx.run_until_parked();
        view.update_in(cx, |view, window, cx| {
            let dialog = window.focused(cx).expect("the dialog's field");
            view.notification_clicked(Some(ids[0]), window, cx);
            assert!(dialog.is_focused(window));
            assert!(!view.list_focus.as_ref().unwrap().is_focused(window));
            view.folder_dialog = None;
            // Standing in for an in-window prompt: a focus that isn't the mail view's.
            let prompt = cx.focus_handle();
            window.focus(&prompt);
            view.notification_clicked(Some(ids[2]), window, cx);
            assert!(prompt.is_focused(window));
        });
        // So does the unsent panel, which leaves the focus where it was.
        view.update_in(cx, |view, window, cx| view.focus_search_input(window, cx));
        cx.run_until_parked();
        view.update_in(cx, |view, window, cx| {
            let search = window.focused(cx).expect("the search field");
            view.unsent_panel_open = true;
            view.notification_clicked(Some(ids[0]), window, cx);
            assert!(search.is_focused(window));
        });
    }

    /// A row menu open over the message already open leaves the screen on its
    /// notification's click: closed, the window draws again (nothing else would ask,
    /// the message being open already), lest the menu stay up and take clicks.
    #[gpui::test]
    fn a_notification_click_takes_a_row_menu_off_the_screen(cx: &mut gpui::TestAppContext) {
        let dir = tempfile::tempdir().expect("tempdir");
        let (view, ids, cx) = row_menu_window(&dir, 0, cx);
        right_click_first_row(&view, cx);
        let notified = Rc::new(std::cell::Cell::new(false));
        let seen = notified.clone();
        let _observing = cx.update(|_, cx| cx.observe(&view, move |_, _| seen.set(true)));
        view.update_in(cx, |view, window, cx| {
            view.notification_clicked(Some(ids[0]), window, cx);
        });
        assert!(notified.get(), "drawn again");
        cx.run_until_parked();
        view.update_in(cx, |view, window, _| {
            assert!(view.row_menu.is_none());
            assert!(view.list_focus.as_ref().unwrap().is_focused(window));
        });
    }

    /// The menus were about what was shown before: a notification click closes them
    /// and takes the keyboard from where they would have given it back (the zoom
    /// popover's would otherwise return it to the search field afterwards).
    #[gpui::test]
    fn a_notification_click_closes_the_menus_and_takes_the_keyboard(cx: &mut gpui::TestAppContext) {
        let dir = tempfile::tempdir().expect("tempdir");
        let (view, ids, cx) = row_menu_window(&dir, 1, cx);
        view.update_in(cx, |view, window, cx| view.focus_search_input(window, cx));
        cx.run_until_parked();
        view.update_in(cx, |view, window, cx| {
            view.move_menu = Some(point(px(400.), px(300.)));
            view.open_reader_zoom_menu(point(px(400.), px(100.)), window, cx);
            view.notification_clicked(Some(ids[0]), window, cx);
            assert!(view.move_menu.is_none() && view.reader_zoom_menu.is_none());
        });
        cx.run_until_parked();
        view.update_in(cx, |view, window, _| {
            assert_eq!(view.selected_message_id, Some(ids[0]));
            assert!(view.list_focus.as_ref().unwrap().is_focused(window));
        });
    }

    /// The reader's right-click menu, like the other menus, leaves the focus in the
    /// body: its keys must not act on the message behind the menu.
    #[gpui::test]
    fn the_bodys_keys_rest_while_a_menu_is_open(cx: &mut gpui::TestAppContext) {
        let dir = tempfile::tempdir().expect("tempdir");
        let (view, _, cx) = row_menu_window(&dir, 1, cx);
        let deleted = count_deletes(cx);
        let reader = view
            .read_with(cx, |view, _| view.reader_view.clone())
            .expect("the open message's page");
        reader.update_in(cx, |reader, window, cx| {
            window.focus(&reader.focus_handle(cx));
        });
        view.update(cx, |view, cx| {
            view.reader_menu = Some(ReaderMenu {
                position: point(px(400.), px(300.)),
                hit: Default::default(),
                has_selection: false,
            });
            cx.notify();
        });
        cx.run_until_parked();
        cx.simulate_keystrokes("delete");
        assert_eq!(deleted.get(), 0);
        view.update(cx, |view, cx| {
            view.reader_menu = None;
            view.move_menu = Some(point(px(400.), px(300.)));
            cx.notify();
        });
        cx.run_until_parked();
        cx.simulate_keystrokes("delete");
        assert_eq!(deleted.get(), 0);
    }

    /// The page leaving the screen with the keyboard (j or Delete from it, onto a
    /// message whose body still downloads): undrawn, it would take every key, so the
    /// body area holds the keyboard and gives it back to the page once drawn again,
    /// its arrows scrolling rather than changing message. With no message left, the
    /// list takes it.
    #[gpui::test]
    fn the_body_keeps_the_keyboard_while_its_page_is_not_drawn(cx: &mut gpui::TestAppContext) {
        let dir = tempfile::tempdir().expect("tempdir");
        let (view, ids, cx) = row_menu_window(&dir, 1, cx);
        let deleted = count_deletes(cx);
        let reader = view
            .read_with(cx, |view, _| view.reader_view.clone())
            .expect("the open message's page");
        reader.update_in(cx, |reader, window, cx| {
            window.focus(&reader.focus_handle(cx));
        });
        cx.run_until_parked();
        let downloaded = view.update(cx, |view, cx| {
            let detail = view.selected_detail.as_mut().expect("open");
            let downloaded = detail.body_state;
            detail.body_state = storage::BODY_STATE_HEADERS;
            cx.notify();
            downloaded
        });
        cx.run_until_parked();
        view.update_in(cx, |view, window, _| {
            assert!(view.reader_area_focus.as_ref().unwrap().is_focused(window));
        });
        cx.simulate_keystrokes("delete");
        assert_eq!(deleted.get(), 1);
        view.update(cx, |view, cx| {
            view.selected_detail.as_mut().expect("open").body_state = downloaded;
            cx.notify();
        });
        cx.run_until_parked();
        reader.update_in(cx, |reader, window, cx| {
            assert!(reader.focus_handle(cx).is_focused(window));
        });
        cx.simulate_keystrokes("down");
        cx.run_until_parked();
        view.read_with(cx, |view, _| {
            assert_eq!(view.selected_message_id, Some(ids[1]), "the arrows scroll");
        });
        // No message left, from the page or from the body area: the list takes it.
        for hidden in [false, true] {
            view.update_in(cx, |view, window, cx| {
                view.set_selection(vec![ids[1]], cx);
                let detail = view.selected_detail.as_mut().expect("open");
                if hidden {
                    detail.body_state = storage::BODY_STATE_HEADERS;
                    window.focus(&view.ensure_reader_area_focus(cx));
                } else {
                    window.focus(&reader.read(cx).focus_handle(cx));
                }
                cx.notify();
            });
            cx.run_until_parked();
            view.update(cx, |view, cx| {
                view.clear_message_selection();
                cx.notify();
            });
            cx.run_until_parked();
            view.update_in(cx, |view, window, _| {
                assert!(
                    view.list_focus.as_ref().unwrap().is_focused(window),
                    "{hidden}"
                );
            });
        }
    }

    #[gpui::test]
    fn right_clicking_a_row_leaves_the_selection_and_escape_closes_the_menu(
        cx: &mut gpui::TestAppContext,
    ) {
        let dir = tempfile::tempdir().expect("tempdir");
        let (view, ids, cx) = row_menu_window(&dir, 1, cx);
        view.update(cx, |view, _| {
            view.store
                .database()
                .set_message_unread(ids[0], true)
                .unwrap();
            view.reload_message_list();
        });
        right_click_first_row(&view, cx);
        view.update_in(cx, |view, window, _| {
            let menu = view.row_menu.as_ref().expect("the menu opened");
            assert_eq!(menu.id, ids[0]);
            assert!(menu.focus.is_focused(window));
            assert_eq!(view.selected_message_id, Some(ids[1]));
            assert!(view.list_messages[0].unread);
        });
        assert!(cx.debug_bounds("context-menu-entry-0").is_some());

        // The list's keys don't reach it while the menu is open.
        cx.simulate_keystrokes("down");
        cx.run_until_parked();
        view.read_with(cx, |view, _| {
            assert_eq!(view.selected_message_id, Some(ids[1]));
        });

        cx.simulate_keystrokes("escape");
        cx.run_until_parked();
        view.update_in(cx, |view, window, _| {
            assert!(view.row_menu.is_none());
            assert!(view.list_focus.as_ref().unwrap().is_focused(window));
        });

        // With the menu closed, that same key does move the selection.
        cx.simulate_keystrokes("down");
        cx.run_until_parked();
        view.read_with(cx, |view, _| {
            assert_eq!(view.selected_message_id, Some(ids[2]));
        });
    }

    #[gpui::test]
    fn losing_the_focus_closes_the_row_menu(cx: &mut gpui::TestAppContext) {
        let dir = tempfile::tempdir().expect("tempdir");
        let (view, _, cx) = row_menu_window(&dir, 1, cx);
        right_click_first_row(&view, cx);
        view.update_in(cx, |view, window, cx| {
            assert!(view.row_menu.is_some());
            view.focus_search_input(window, cx);
            cx.notify();
        });
        cx.run_until_parked();
        view.read_with(cx, |view, _| assert!(view.row_menu.is_none()));
    }

    #[gpui::test]
    fn the_folder_list_closes_once_the_row_cannot_move(cx: &mut gpui::TestAppContext) {
        let dir = tempfile::tempdir().expect("tempdir");
        let (view, ids, cx) = row_menu_window(&dir, 0, cx);
        let row = ids[1];
        view.update_in(cx, |view, window, cx| {
            view.open_row_menu(row, point(px(10.0), px(10.0)), window, cx);
            view.run_row_menu_command(
                row,
                &CommandId::MoveToFolder(SharedString::default()),
                window,
                cx,
            );
            // A search still lists it, but in the Trash it can't be moved.
            view.store.database().move_message_to_trash(row).unwrap();
            view.list_messages
                .iter_mut()
                .find(|m| m.id == row)
                .unwrap()
                .folders_csv = format!(",{},", storage::system::TRASH);
            view.move_from_row_menu(row, storage::system::ARCHIVE, cx);
            assert_eq!(view.store.database().message_is_in_trash(row), Ok(true));

            view.open_row_menu(row, point(px(10.0), px(10.0)), window, cx);
            view.row_menu.as_mut().unwrap().choosing_folder = true;
            cx.notify();
        });
        cx.run_until_parked();
        // Nowhere to go: the folders close, and the rest of the menu still works.
        view.read_with(cx, |view, _| {
            assert!(!view.row_menu.as_ref().unwrap().choosing_folder)
        });
    }

    #[gpui::test]
    fn printing_waits_for_the_body(cx: &mut gpui::TestAppContext) {
        let dir = tempfile::tempdir().expect("tempdir");
        let (view, _) = view_with_row_selected(&dir, Some(0), cx);
        view.update(cx, |view, cx| {
            view.selected_detail.as_mut().unwrap().body_state = storage::BODY_STATE_HEADERS;
            view.print_message(cx);
            let note = view.status_note_for_tests().map(|note| note.to_string());
            assert_eq!(
                note.as_deref(),
                Some(Key::StatusPrintNeedsBody.tr(Language::default()))
            );
        });
    }

    #[gpui::test]
    fn a_click_outside_closes_the_row_menu_without_acting(cx: &mut gpui::TestAppContext) {
        let dir = tempfile::tempdir().expect("tempdir");
        let (view, ids, cx) = row_menu_window(&dir, 1, cx);
        right_click_first_row(&view, cx);
        cx.simulate_click(point(px(900.0), px(500.0)), Default::default());
        cx.run_until_parked();
        view.update_in(cx, |view, window, _| {
            assert!(view.row_menu.is_none());
            assert_eq!(view.selected_message_id, Some(ids[1]));
            assert!(view.list_focus.as_ref().unwrap().is_focused(window));
        });
    }

    #[gpui::test]
    fn a_menu_entry_acts_on_the_row_clicked(cx: &mut gpui::TestAppContext) {
        let dir = tempfile::tempdir().expect("tempdir");
        let (view, ids, cx) = row_menu_window(&dir, 1, cx);
        let starred = |view: &RootView, id: i64| {
            view.list_messages
                .iter()
                .find(|m| m.id == id)
                .unwrap()
                .starred
        };
        let before = view.read_with(cx, |view, _| [starred(view, ids[0]), starred(view, ids[1])]);
        right_click_first_row(&view, cx);
        // Reply all, Reply, Forward, separator, Archive, Delete, Read, Star.
        let star = cx.debug_bounds("context-menu-entry-7").expect("Star entry");
        cx.simulate_click(star.center(), Default::default());
        cx.run_until_parked();
        view.read_with(cx, |view, _| {
            assert!(view.row_menu.is_none());
            assert_eq!(view.selected_message_id, Some(ids[1]));
            assert_eq!(starred(view, ids[0]), !before[0]);
            assert_eq!(starred(view, ids[1]), before[1]);
        });
    }

    #[gpui::test]
    fn holding_shift_turns_the_menus_delete_into_delete_permanently(cx: &mut gpui::TestAppContext) {
        let dir = tempfile::tempdir().expect("tempdir");
        let (view, ids, cx) = row_menu_window(&dir, 1, cx);
        let members = view.read_with(cx, |view, _| view.conversations.messages_of(&ids[..1]));
        right_click_first_row(&view, cx);
        cx.simulate_modifiers_change(gpui::Modifiers::shift());
        cx.run_until_parked();
        // Reply all, Reply, Forward, separator, Archive, Delete permanently.
        let delete = cx
            .debug_bounds("context-menu-entry-5")
            .expect("Delete entry");
        cx.simulate_click(delete.center(), gpui::Modifiers::shift());
        cx.run_until_parked();
        cx.simulate_prompt_answer(Key::CommandDeletePermanent.tr(Language::default()));
        cx.run_until_parked();
        view.read_with(cx, |view, _| {
            for id in &members {
                let message = view.store.database().get_message(*id).unwrap();
                assert!(message.is_none(), "{id} deleted, not trashed");
            }
            assert_eq!(view.selected_message_id, Some(ids[1]));
        });
    }

    #[gpui::test]
    fn the_row_menu_only_targets_the_selection_from_inside_it(cx: &mut gpui::TestAppContext) {
        let dir = tempfile::tempdir().expect("tempdir");
        let (view, ids) = bulk_view(&dir, cx);
        let outside = view.read_with(cx, |view, _| view.list_ids()[2]);
        view.read_with(cx, |view, _| {
            assert!(view.row_menu_context(ids[1]).unwrap().bulk.is_some());
            let ctx = view.row_menu_context(outside).unwrap();
            assert!(ctx.bulk.is_none());
            assert_eq!(ctx.selected_message_id, Some(outside));
            assert_eq!(ctx.message_detail.unwrap().id, outside);
            assert!(view.row_menu_context(-1).is_none());
        });
    }

    #[gpui::test]
    fn menu_actions_outside_the_selection_leave_it_alone(cx: &mut gpui::TestAppContext) {
        let dir = tempfile::tempdir().expect("tempdir");
        let (view, ids, cx) = row_menu_window(&dir, 0, cx);
        let (selected, row) = (ids[0], ids[1]);
        view.update_in(cx, |view, window, cx| {
            let read_before = view
                .list_messages
                .iter()
                .find(|m| m.id == row)
                .unwrap()
                .unread;
            view.run_row_menu_command(row, &CommandId::MessageToggleRead, window, cx);
            let read_after = view
                .list_messages
                .iter()
                .find(|m| m.id == row)
                .unwrap()
                .unread;
            assert_ne!(read_before, read_after);

            view.run_row_menu_command(row, &CommandId::MessageArchive, window, cx);
            assert!(!view.list_ids().contains(&row));
            assert_eq!(view.selected_message_id, Some(selected));

            let next = view.list_ids()[1];
            view.run_row_menu_command(next, &CommandId::MessageDelete, window, cx);
            assert_eq!(view.store.database().message_is_in_trash(next), Ok(true));
            assert_eq!(view.selected_message_id, Some(selected));
        });
    }

    #[gpui::test]
    fn menu_actions_inside_a_selection_cover_every_row(cx: &mut gpui::TestAppContext) {
        let dir = tempfile::tempdir().expect("tempdir");
        let (view, ids, cx) = row_menu_window(&dir, 0, cx);
        view.update_in(cx, |view, window, cx| {
            view.apply_selection(ids[..2].to_vec());
            view.run_row_menu_command(ids[1], &CommandId::MessageDelete, window, cx);
        });
        cx.run_until_parked();
        view.read_with(cx, |view, _| {
            assert_eq!(view.store.database().message_is_in_trash(ids[0]), Ok(true));
            assert_eq!(view.store.database().message_is_in_trash(ids[1]), Ok(true));
        });
    }

    #[gpui::test]
    fn replying_from_the_menu_opens_the_row(cx: &mut gpui::TestAppContext) {
        let dir = tempfile::tempdir().expect("tempdir");
        let (view, ids, cx) = row_menu_window(&dir, 0, cx);
        view.update_in(cx, |view, window, cx| {
            view.apply_selection(vec![ids[2], ids[3]]);
            view.run_row_menu_command(ids[1], &CommandId::MessageReply, window, cx);
            assert_eq!(view.selected_message_id, Some(ids[1]));
            assert!(view.multi_selection.is_empty());
            assert!(view.compose_window_for_tests().is_some());
        });
    }

    #[gpui::test]
    fn move_in_the_menu_lists_the_folders_and_moves_the_row(cx: &mut gpui::TestAppContext) {
        let dir = tempfile::tempdir().expect("tempdir");
        let (view, ids, cx) = row_menu_window(&dir, 0, cx);
        let row = ids[1];
        view.update_in(cx, |view, window, cx| {
            view.open_row_menu(row, point(px(10.0), px(10.0)), window, cx);
            let move_to = CommandId::MoveToFolder(SharedString::default());
            view.run_row_menu_command(row, &move_to, window, cx);
            assert!(view.row_menu.as_ref().unwrap().choosing_folder);
            let ctx = view.row_menu_context(row).unwrap();
            let (_, path) = ctx
                .move_targets(Language::default())
                .into_iter()
                .find(|(_, path)| path.as_ref() == storage::system::ARCHIVE)
                .expect("Archive is a target");
            view.move_from_row_menu(row, &path, cx);
            assert!(view.row_menu.is_none());
            assert!(!view.list_ids().contains(&row));
            assert_eq!(view.selected_message_id, Some(ids[0]));
        });
    }

    #[gpui::test]
    fn the_row_menu_closes_when_its_row_leaves_the_list(cx: &mut gpui::TestAppContext) {
        let dir = tempfile::tempdir().expect("tempdir");
        let (view, ids, cx) = row_menu_window(&dir, 0, cx);
        view.update_in(cx, |view, window, cx| {
            view.open_row_menu(ids[1], point(px(10.0), px(10.0)), window, cx);
            view.reload_message_list();
            cx.notify();
        });
        cx.run_until_parked();
        view.update(cx, |view, cx| {
            assert!(view.row_menu.is_some());
            view.store.database().move_message_to_trash(ids[1]).unwrap();
            view.reload_message_list();
            cx.notify();
        });
        cx.run_until_parked();
        view.read_with(cx, |view, _| assert!(view.row_menu.is_none()));
    }

    #[gpui::test]
    fn a_shortcut_behind_the_row_menu_acts_on_its_row(cx: &mut gpui::TestAppContext) {
        let dir = tempfile::tempdir().expect("tempdir");
        let (view, ids, cx) = row_menu_window(&dir, 1, cx);
        let at = point(px(10.0), px(10.0));
        view.update_in(cx, |view, window, cx| {
            view.open_row_menu(ids[0], at, window, cx);
            assert_eq!(view.shortcut_context().selected_message_id, Some(ids[0]));
            view.execute_command(&CommandId::MessageArchive, window, cx);
            assert!(view.row_menu.is_none());
            assert!(!view.list_ids().contains(&ids[0]));
            assert!(view.list_ids().contains(&ids[1]));
            assert_eq!(view.selected_message_id, Some(ids[1]));

            view.open_row_menu(ids[2], at, window, cx);
            view.request_delete(false, window, cx);
            assert!(view.row_menu.is_none());
            assert_eq!(view.store.database().message_is_in_trash(ids[2]), Ok(true));
            assert_eq!(view.store.database().message_is_in_trash(ids[1]), Ok(false));

            // With the menu closed, they act on the selection again.
            assert_eq!(view.shortcut_context().selected_message_id, Some(ids[1]));
            view.request_delete(false, window, cx);
            assert_eq!(view.store.database().message_is_in_trash(ids[1]), Ok(true));
        });
    }

    #[gpui::test]
    fn a_shortcut_works_on_the_row_menu_with_nothing_selected(cx: &mut gpui::TestAppContext) {
        let dir = tempfile::tempdir().expect("tempdir");
        let (view, ids, cx) = row_menu_window(&dir, 1, cx);
        view.update_in(cx, |view, window, cx| {
            view.clear_message_selection();
            assert!(!commands::command_enabled(
                &CommandId::MessageArchive,
                &view.shortcut_context()
            ));
            view.open_row_menu(ids[0], point(px(10.0), px(10.0)), window, cx);
            assert!(commands::command_enabled(
                &CommandId::MessageArchive,
                &view.shortcut_context()
            ));
        });
    }

    #[gpui::test]
    fn the_menu_bar_move_behind_the_row_menu_moves_its_row(cx: &mut gpui::TestAppContext) {
        let dir = tempfile::tempdir().expect("tempdir");
        let (view, ids, cx) = row_menu_window(&dir, 1, cx);
        view.update_in(cx, |view, window, cx| {
            view.open_row_menu(ids[0], point(px(10.0), px(10.0)), window, cx);
            let path = SharedString::from(storage::system::ARCHIVE);
            view.execute_command(&CommandId::MoveToFolder(path), window, cx);
            assert!(view.row_menu.is_none());
            assert!(!view.list_ids().contains(&ids[0]));
            assert!(view.list_ids().contains(&ids[1]));
        });
    }

    #[gpui::test]
    fn an_action_on_a_row_that_stays_leaves_the_keys_on_it(cx: &mut gpui::TestAppContext) {
        let dir = tempfile::tempdir().expect("tempdir");
        let (view, ids, cx) = row_menu_window(&dir, 0, cx);
        view.update_in(cx, |view, window, cx| {
            view.apply_selection(vec![ids[0], ids[3]]);
            view.selection_focus = Some(ids[2]);
            view.selection_anchor = Some(ids[2]);
            view.run_row_menu_command(ids[2], &CommandId::MessageToggleFlag, window, cx);
            assert_eq!(view.selection_focus, Some(ids[2]));
            assert_eq!(view.selection_anchor, Some(ids[2]));
        });
    }

    #[gpui::test]
    fn removing_the_keys_row_with_another_message_open_moves_them_to_it(
        cx: &mut gpui::TestAppContext,
    ) {
        let dir = tempfile::tempdir().expect("tempdir");
        let (view, ids, cx) = row_menu_window(&dir, 0, cx);
        view.update_in(cx, |view, window, cx| {
            // What Ctrl-clicking the second row off a selection of two leaves.
            view.selection_focus = Some(ids[1]);
            view.selection_anchor = Some(ids[1]);
            view.run_row_menu_command(ids[1], &CommandId::MessageArchive, window, cx);
            assert_eq!(view.selected_message_id, Some(ids[0]));
            assert_eq!(view.selection_focus, Some(ids[0]));
            assert_eq!(view.selection_anchor, Some(ids[0]));
        });
    }

    #[gpui::test]
    fn the_focus_goes_to_the_list_once_the_reader_has_emptied(cx: &mut gpui::TestAppContext) {
        let dir = tempfile::tempdir().expect("tempdir");
        let (view, _, cx) = row_menu_window(&dir, 1, cx);
        let in_the_reader = view.update_in(cx, |_, window, cx| {
            let focus = cx.focus_handle();
            window.focus(&focus);
            focus
        });
        cx.run_until_parked();
        right_click_first_row(&view, cx);
        view.update(cx, |view, _| view.clear_message_selection());
        cx.simulate_keystrokes("escape");
        cx.run_until_parked();
        view.update_in(cx, |view, window, _| {
            assert!(!in_the_reader.is_focused(window));
            assert!(view.list_focus.as_ref().unwrap().is_focused(window));
        });
    }

    #[gpui::test]
    fn an_action_from_the_menu_sends_the_focus_to_the_list(cx: &mut gpui::TestAppContext) {
        let dir = tempfile::tempdir().expect("tempdir");
        let (view, ids, cx) = row_menu_window(&dir, 1, cx);
        let elsewhere = view.update_in(cx, |_, window, cx| {
            let focus = cx.focus_handle();
            window.focus(&focus);
            focus
        });
        cx.run_until_parked();
        right_click_first_row(&view, cx);
        view.update_in(cx, |view, window, cx| {
            view.run_row_menu_command(ids[0], &CommandId::MessageToggleFlag, window, cx);
        });
        cx.run_until_parked();
        view.update_in(cx, |view, window, _| {
            assert!(!elsewhere.is_focused(window));
            assert!(view.list_focus.as_ref().unwrap().is_focused(window));
        });
    }

    #[gpui::test]
    fn removing_the_anchor_row_moves_the_anchor_to_the_keys(cx: &mut gpui::TestAppContext) {
        let dir = tempfile::tempdir().expect("tempdir");
        let (view, ids, cx) = row_menu_window(&dir, 0, cx);
        view.update_in(cx, |view, window, cx| {
            view.apply_selection(vec![ids[2], ids[3]]);
            view.selection_anchor = Some(ids[1]);
            view.selection_focus = Some(ids[3]);
            view.run_row_menu_command(ids[1], &CommandId::MessageArchive, window, cx);
            assert_eq!(view.selection_anchor, Some(ids[3]));
            assert_eq!(view.selection_focus, Some(ids[3]));
        });
    }

    #[gpui::test]
    fn removing_the_open_row_leaves_no_stale_anchor(cx: &mut gpui::TestAppContext) {
        let dir = tempfile::tempdir().expect("tempdir");
        let (view, ids, cx) = row_menu_window(&dir, 0, cx);
        view.update_in(cx, |view, window, cx| {
            view.selection_anchor = Some(ids[0]);
            view.selection_focus = Some(ids[0]);
            view.run_row_menu_command(ids[0], &CommandId::MessageArchive, window, cx);
            assert_eq!(view.selection_focus, Some(ids[1]));
            assert_eq!(view.selection_anchor, Some(ids[1]));
        });
    }

    #[gpui::test]
    fn the_row_under_the_pointer_is_found_while_scrolled(cx: &mut gpui::TestAppContext) {
        let dir = tempfile::tempdir().expect("tempdir");
        let (view, ids, cx) = row_menu_window(&dir, 0, cx);
        view.read_with(cx, |view, _| {
            let scroll = view.list_scroll.0.borrow();
            let bounds = scroll.base_handle.bounds();
            let x = bounds.left() + px(10.0);
            let inset = px(MESSAGE_LIST_INSET_Y);
            let contents = scroll.last_item_size.expect("laid out").contents.height;
            let row = (contents - inset) / view.list_messages.len() as f32;
            let first = point(x, bounds.top() + inset + px(1.0));
            let second = point(x, bounds.top() + inset + row + px(1.0));
            scroll.base_handle.set_offset(point(px(0.0), px(0.0)));
            drop(scroll);
            // The padding above the first row is no row.
            assert_eq!(view.list_row_at(point(x, bounds.top() + px(1.0))), None);
            assert_eq!(view.list_row_at(first), Some(ids[0]));
            assert_eq!(view.list_row_at(second), Some(ids[1]));
            // Outside the list, or past its last row, there is no row.
            assert_eq!(view.list_row_at(point(px(1.0), first.y)), None);
            let scroll = view.list_scroll.0.borrow();
            scroll.base_handle.set_offset(point(px(0.0), -contents));
            drop(scroll);
            assert_eq!(view.list_row_at(first), None);

            let scroll = view.list_scroll.0.borrow();
            scroll.base_handle.set_offset(point(px(0.0), -row));
            drop(scroll);
            assert_eq!(view.list_row_at(first), Some(ids[1]));
            let scroll = view.list_scroll.0.borrow();
            scroll.base_handle.set_offset(point(px(0.0), px(0.0)));
        });
    }

    #[gpui::test]
    fn right_clicking_elsewhere_only_closes_the_row_menu(cx: &mut gpui::TestAppContext) {
        let dir = tempfile::tempdir().expect("tempdir");
        let (view, _, cx) = row_menu_window(&dir, 1, cx);
        right_click_first_row(&view, cx);
        let reader = point(px(900.0), px(400.0));
        cx.simulate_mouse_down(reader, MouseButton::Right, Default::default());
        cx.simulate_mouse_up(reader, MouseButton::Right, Default::default());
        cx.run_until_parked();
        view.read_with(cx, |view, _| assert!(view.row_menu.is_none()));
    }

    #[gpui::test]
    fn a_notification_click_opens_its_message_in_the_unified_inbox(cx: &mut gpui::TestAppContext) {
        let dir = tempfile::tempdir().expect("tempdir");
        let (view, _) = bulk_view(&dir, cx);
        view.update(cx, |view, cx| {
            let inbox = Selection::Global(GlobalMailbox::Inbox);
            assert_eq!(view.selected_mailbox, inbox);
            let target = view.list_messages.last().expect("inbox mail").id;
            // Somewhere else, under a filter that may hide it.
            let (folder, _) = a_folder_with_mail(view);
            switch_mailbox(view, folder);
            view.list_filter = ListFilter::Starred;
            assert!(view.open_from_notification(Some(target), cx));
            assert_eq!(view.selected_mailbox, inbox);
            assert_eq!(view.selected_message_id, Some(target));
            assert!(view.multi_selection.is_empty());
            assert!(view.list_messages.iter().any(|m| m.id == target));
            // A summary, or a message no longer there, shows the Inbox as it is.
            assert!(!view.open_from_notification(None, cx));
            assert_eq!(view.selected_message_id, Some(target));
            assert!(!view.open_from_notification(Some(-1), cx));
            assert_eq!(view.selected_message_id, Some(target));
        });
    }

    #[gpui::test]
    fn a_notification_click_on_the_open_message_does_not_reload_it(cx: &mut gpui::TestAppContext) {
        let dir = tempfile::tempdir().expect("tempdir");
        let (view, ids) = view_with_row_selected(&dir, Some(0), cx);
        view.update(cx, |view, cx| {
            view.selected_detail.as_mut().expect("open").subject = "not reloaded".into();
            view.open_from_notification(Some(ids[0]), cx);
            let detail = view.selected_detail.as_ref().expect("still open");
            assert_eq!(detail.subject, "not reloaded");
        });
    }

    #[test]
    fn a_recipient_left_behind_does_not_unmark_the_next_one() {
        let (_dir, mut view) = test_view();
        view.hover_recipient(0, true);
        assert_eq!(view.hovered_recipient, Some(0));
        // Straight onto the next name: it may enter before the first one leaves.
        view.hover_recipient(1, true);
        view.hover_recipient(0, false);
        assert_eq!(view.hovered_recipient, Some(1));
        view.hover_recipient(1, false);
        assert_eq!(view.hovered_recipient, None);
    }

    #[gpui::test]
    fn clicking_the_open_row_again_does_not_reload_it(cx: &mut gpui::TestAppContext) {
        let dir = tempfile::tempdir().expect("tempdir");
        let (view, ids, cx) = row_menu_window(&dir, 0, cx);
        view.update_in(cx, |view, window, cx| {
            view.click_message_row(ids[0], Default::default(), window, cx);
            // A reload would read the subject back from the database.
            view.selected_detail.as_mut().expect("open").subject = "not reloaded".into();
            view.click_message_row(ids[0], Default::default(), window, cx);
            let detail = view.selected_detail.as_ref().expect("still open");
            assert_eq!(detail.subject, "not reloaded");
            // Another row still opens.
            view.click_message_row(ids[1], Default::default(), window, cx);
            assert_eq!(view.selected_message_id, Some(ids[1]));
        });
    }

    #[gpui::test]
    fn right_clicking_another_row_moves_the_menu_there(cx: &mut gpui::TestAppContext) {
        let dir = tempfile::tempdir().expect("tempdir");
        let (view, ids, cx) = row_menu_window(&dir, 1, cx);
        let elsewhere = view.update_in(cx, |_, window, cx| {
            let focus = cx.focus_handle();
            window.focus(&focus);
            focus
        });
        cx.run_until_parked();
        right_click_first_row(&view, cx);
        let row_height = view.read_with(cx, |view, _| {
            let sizes = view.list_scroll.0.borrow().last_item_size;
            let contents = sizes.expect("the list was laid out").contents.height;
            (contents - px(MESSAGE_LIST_INSET_Y)) / view.list_messages.len() as f32
        });
        let position = view.update(cx, |view, _| {
            // To the left of the menu, which opened under the first click.
            point(view.sidebar_width + px(20.0), px(80.0) + row_height)
        });
        cx.simulate_mouse_down(position, MouseButton::Right, Default::default());
        cx.simulate_mouse_up(position, MouseButton::Right, Default::default());
        cx.run_until_parked();
        view.read_with(cx, |view, _| {
            assert_eq!(view.row_menu.as_ref().expect("reopened").id, ids[1]);
            assert_eq!(view.selected_message_id, Some(ids[1]));
        });
        // A left click on a row only closes it, and the focus goes back past both menus.
        cx.simulate_click(position, Default::default());
        cx.run_until_parked();
        view.update_in(cx, |view, window, _| {
            assert!(view.row_menu.is_none());
            assert_eq!(view.selected_message_id, Some(ids[1]));
            assert!(elsewhere.is_focused(window));
        });
    }

    #[gpui::test]
    fn a_left_click_on_a_row_behind_the_menu_does_not_select_it(cx: &mut gpui::TestAppContext) {
        let dir = tempfile::tempdir().expect("tempdir");
        let (view, ids, cx) = row_menu_window(&dir, 1, cx);
        right_click_first_row(&view, cx);
        // To the left of the menu, which opened under the click.
        let position = view.update(cx, |view, _| point(view.sidebar_width + px(20.0), px(80.0)));
        cx.simulate_click(position, Default::default());
        cx.run_until_parked();
        view.read_with(cx, |view, _| {
            assert!(view.row_menu.is_none());
            assert_eq!(view.selected_message_id, Some(ids[1]));
        });
    }

    #[gpui::test]
    fn the_app_menus_follow_the_row_menu_target(cx: &mut gpui::TestAppContext) {
        let dir = tempfile::tempdir().expect("tempdir");
        let (view, ids, cx) = row_menu_window(&dir, 1, cx);
        view.update_in(cx, |view, window, cx| {
            view.store
                .database()
                .set_message_unread(ids[0], true)
                .unwrap();
            view.store
                .database()
                .set_message_unread(ids[1], false)
                .unwrap();
            view.reload_message_list();
            assert!(!view.shortcut_context().message_unread());
            view.open_row_menu(ids[0], point(px(10.0), px(10.0)), window, cx);
            assert!(view.shortcut_context().message_unread());
        });
    }

    #[gpui::test]
    fn a_row_menu_opened_on_a_background_window_stays_open(cx: &mut gpui::TestAppContext) {
        let dir = tempfile::tempdir().expect("tempdir");
        let (view, ids, cx) = row_menu_window(&dir, 1, cx);
        cx.deactivate_window();
        view.update_in(cx, |view, window, cx| {
            view.open_row_menu(ids[0], point(px(10.0), px(10.0)), window, cx);
        });
        cx.run_until_parked();
        view.read_with(cx, |view, _| assert!(view.row_menu.is_some()));
    }

    #[gpui::test]
    fn removing_the_keys_row_outside_a_multiple_selection_keeps_them_on_it(
        cx: &mut gpui::TestAppContext,
    ) {
        let dir = tempfile::tempdir().expect("tempdir");
        let (view, ids, cx) = row_menu_window(&dir, 0, cx);
        view.update_in(cx, |view, window, cx| {
            view.apply_selection(vec![ids[0], ids[3]]);
            view.selection_focus = Some(ids[2]);
            view.selection_anchor = Some(ids[2]);
            let preview = view.multi_preview.as_ref().map(|detail| detail.id);
            view.run_row_menu_command(ids[2], &CommandId::MessageArchive, window, cx);
            assert_eq!(view.selection_focus, Some(ids[0]));
            assert_eq!(view.multi_selection, vec![ids[0], ids[3]]);
            assert_eq!(view.multi_preview.as_ref().map(|d| d.id), preview);
            assert_eq!(view.selection_anchor, Some(ids[0]));
        });
    }

    #[gpui::test]
    fn commands_not_on_messages_still_run_behind_the_row_menu(cx: &mut gpui::TestAppContext) {
        let dir = tempfile::tempdir().expect("tempdir");
        let (view, ids, cx) = row_menu_window(&dir, 1, cx);
        view.update_in(cx, |view, window, cx| {
            let sidebar = view.show_sidebar;
            view.open_row_menu(ids[0], point(px(10.0), px(10.0)), window, cx);
            view.execute_command(&CommandId::ToggleSidebar, window, cx);
            assert!(view.row_menu.is_none());
            assert_ne!(view.show_sidebar, sidebar);
        });
    }

    /// Reply all, Reply, Forward, separator, Archive, Delete, Read, Star, separator, Move.
    const MOVE_ENTRY: &str = "context-menu-entry-9";

    #[gpui::test]
    fn hovering_move_opens_the_folders_and_a_click_moves_the_row(cx: &mut gpui::TestAppContext) {
        let dir = tempfile::tempdir().expect("tempdir");
        let (view, ids, cx) = row_menu_window(&dir, 1, cx);
        right_click_first_row(&view, cx);
        assert!(cx.debug_bounds("row-menu-folders").is_none());

        let entry = cx.debug_bounds(MOVE_ENTRY).expect("Move entry");
        cx.simulate_mouse_move(entry.center(), None, Default::default());
        cx.run_until_parked();
        let folders = cx.debug_bounds("row-menu-folders").expect("the folders");
        assert!(folders.left() >= entry.right());
        view.read_with(cx, |view, _| {
            assert_eq!(view.selected_message_id, Some(ids[1]))
        });

        // First entry of the folders.
        let folder = folders.origin + point(px(30.0), px(14.0));
        cx.simulate_mouse_move(folder, None, Default::default());
        cx.simulate_click(folder, Default::default());
        cx.run_until_parked();
        view.read_with(cx, |view, _| {
            assert!(view.row_menu.is_none());
            assert!(!view.list_ids().contains(&ids[0]));
            assert_eq!(view.selected_message_id, Some(ids[1]));
        });
    }

    /// The first row, unread and open but for the wait, with another row selected before.
    fn open_unread_row(
        view: &gpui::Entity<RootView>,
        ids: &[i64],
        cx: &mut gpui::VisualTestContext,
    ) -> i64 {
        view.update(cx, |view, cx| {
            view.store
                .database()
                .set_message_unread(ids[0], true)
                .unwrap();
            view.store
                .database()
                .set_message_unread(ids[1], true)
                .unwrap();
            view.reload_message_list();
            view.clear_message_selection();
            view.pending_read = None;
            view.set_selection(vec![ids[0]], cx);
        });
        ids[0]
    }

    fn is_unread(view: &gpui::Entity<RootView>, id: i64, cx: &mut gpui::VisualTestContext) -> bool {
        view.read_with(cx, |view, _| {
            view.store
                .database()
                .get_message(id)
                .unwrap()
                .unwrap()
                .unread
        })
    }

    #[gpui::test]
    fn a_message_becomes_read_only_after_staying_open(cx: &mut gpui::TestAppContext) {
        let dir = tempfile::tempdir().expect("tempdir");
        let (view, ids, cx) = row_menu_window(&dir, 1, cx);
        let id = open_unread_row(&view, &ids, cx);
        cx.executor()
            .advance_clock(MARK_READ_DELAY - Duration::from_millis(1));
        cx.run_until_parked();
        assert!(is_unread(&view, id, cx));
        view.read_with(cx, |view, _| {
            assert!(view.list_messages.iter().any(|m| m.id == id && m.unread))
        });

        cx.executor().advance_clock(Duration::from_millis(1));
        cx.run_until_parked();
        assert!(!is_unread(&view, id, cx));
        view.read_with(cx, |view, _| {
            assert!(view.list_messages.iter().any(|m| m.id == id && !m.unread));
            assert!(!view.selected_detail.as_ref().unwrap().unread);
        });
    }

    #[gpui::test]
    fn a_quick_look_leaves_a_message_unread(cx: &mut gpui::TestAppContext) {
        let dir = tempfile::tempdir().expect("tempdir");
        let (view, ids, cx) = row_menu_window(&dir, 1, cx);
        let id = open_unread_row(&view, &ids, cx);
        cx.executor().advance_clock(Duration::from_millis(1000));
        view.update(cx, |view, cx| view.set_selection(vec![ids[1]], cx));
        cx.executor()
            .advance_clock(MARK_READ_DELAY - Duration::from_millis(1));
        cx.run_until_parked();
        assert!(
            is_unread(&view, id, cx),
            "it was left before the wait ended"
        );
        assert!(is_unread(&view, ids[1], cx), "this one's wait is not over");
        cx.executor().advance_clock(Duration::from_millis(1));
        cx.run_until_parked();
        assert!(is_unread(&view, id, cx));
        assert!(!is_unread(&view, ids[1], cx));

        // Nothing open: a message left that way stays unread too.
        let id = open_unread_row(&view, &ids, cx);
        view.update(cx, |view, _| view.clear_message_selection());
        cx.executor().advance_clock(MARK_READ_DELAY);
        cx.run_until_parked();
        assert!(is_unread(&view, id, cx));
    }

    #[gpui::test]
    fn coming_back_to_a_message_starts_its_wait_over(cx: &mut gpui::TestAppContext) {
        let dir = tempfile::tempdir().expect("tempdir");
        let (view, ids, cx) = row_menu_window(&dir, 1, cx);
        let id = open_unread_row(&view, &ids, cx);
        view.update(cx, |view, cx| {
            view.store
                .database()
                .set_message_unread(ids[1], false)
                .unwrap();
            view.set_selection(vec![ids[1]], cx);
        });
        cx.executor()
            .advance_clock(MARK_READ_DELAY - Duration::from_millis(100));
        view.update(cx, |view, cx| view.set_selection(vec![id], cx));
        cx.executor().advance_clock(Duration::from_millis(200));
        cx.run_until_parked();
        assert!(is_unread(&view, id, cx), "open for just 100 ms");
        cx.executor().advance_clock(MARK_READ_DELAY);
        cx.run_until_parked();
        assert!(!is_unread(&view, id, cx));
    }

    #[gpui::test]
    fn a_message_brought_back_on_screen_waits_like_one_just_opened(cx: &mut gpui::TestAppContext) {
        let dir = tempfile::tempdir().expect("tempdir");
        let (view, ids, cx) = row_menu_window(&dir, 1, cx);
        let id = open_unread_row(&view, &ids, cx);
        view.update(cx, |view, cx| {
            // Off to another mailbox and back, before the wait is over.
            view.select_mailbox(Selection::Global(GlobalMailbox::Sent), cx);
            view.select_mailbox(Selection::Global(GlobalMailbox::Inbox), cx);
            assert_eq!(view.selected_message_id, Some(id));
        });
        cx.executor().advance_clock(MARK_READ_DELAY);
        cx.run_until_parked();
        assert!(!is_unread(&view, id, cx));
    }

    #[gpui::test]
    fn deleting_the_folder_a_search_started_from_keeps_the_results(cx: &mut gpui::TestAppContext) {
        let dir = tempfile::tempdir().expect("tempdir");
        let (view, _, cx) = row_menu_window(&dir, 0, cx);
        view.update(cx, |view, cx| {
            let (account, path, _) = view_with_custom_folder(view);
            let shown = Selection::Mailbox {
                account_id: account,
                folder_path: path.clone(),
            };
            view.selected_mailbox = shown.clone();
            view.pre_search_mailbox = Some(shown);
            view.last_search_query = "x".to_string();
            view.delete_folder(account, &path, cx);
            assert_eq!(view.last_search_query, "x");
            let inbox = Selection::Global(GlobalMailbox::Inbox);
            assert_eq!(view.selected_mailbox, inbox);
            assert_eq!(view.pre_search_mailbox, Some(inbox));
        });
    }

    #[gpui::test]
    fn what_the_user_marked_unread_stays_so_when_it_comes_back(cx: &mut gpui::TestAppContext) {
        let dir = tempfile::tempdir().expect("tempdir");
        let (view, ids, cx) = row_menu_window(&dir, 1, cx);
        let id = open_unread_row(&view, &ids, cx);
        view.update(cx, |view, cx| {
            view.toggle_message_read(cx);
            view.toggle_message_read(cx);
            view.select_mailbox(Selection::Global(GlobalMailbox::Sent), cx);
            view.select_mailbox(Selection::Global(GlobalMailbox::Inbox), cx);
            assert_eq!(view.selected_message_id, Some(id));
        });
        cx.executor().advance_clock(MARK_READ_DELAY);
        cx.run_until_parked();
        assert!(is_unread(&view, id, cx));

        // Opened again, it is read like any other.
        view.update(cx, |view, cx| {
            view.set_selection(vec![ids[1]], cx);
            view.set_selection(vec![id], cx);
        });
        cx.executor().advance_clock(MARK_READ_DELAY);
        cx.run_until_parked();
        assert!(!is_unread(&view, id, cx));
    }

    #[test]
    fn a_mailbox_stays_open_while_a_folder_change_is_on_its_way() {
        let (_dir, mut view) = test_view();
        let account = view.store.state().accounts[0].id;
        let shown = Selection::Mailbox {
            account_id: account,
            folder_path: "user:Gone".to_string(),
        };
        view.selected_mailbox = shown.clone();
        let op = view
            .store
            .database()
            .enqueue_op(account, mail_sync::plan::FOLDER_OP_KIND, None, "{}")
            .unwrap();
        view.reload_from_database();
        assert_eq!(view.selected_mailbox, shown);
        view.store.database().complete_op(op).unwrap();
        view.reload_from_database();
        assert_eq!(
            view.selected_mailbox,
            Selection::Global(GlobalMailbox::Inbox)
        );
    }

    #[gpui::test]
    fn a_dialog_stops_the_shortcuts_behind_it(cx: &mut gpui::TestAppContext) {
        let dir = tempfile::tempdir().expect("tempdir");
        let (view, ids, cx) = row_menu_window(&dir, 0, cx);
        view.update_in(cx, |view, window, cx| {
            let account = view.store.state().accounts[0].id;
            let kind = FolderDialogKind::Create { parent_path: None };
            view.open_folder_dialog(account, kind, None, "", window, cx);
            view.execute_command(&CommandId::MessageArchive, window, cx);
            view.open_find_bar(window, cx);
            assert!(view.list_ids().contains(&ids[0]));
            assert!(view.find_bar.is_none());
        });
    }

    #[gpui::test]
    fn choosing_unread_during_the_wait_sticks(cx: &mut gpui::TestAppContext) {
        let dir = tempfile::tempdir().expect("tempdir");
        let (view, ids, cx) = row_menu_window(&dir, 1, cx);
        let id = open_unread_row(&view, &ids, cx);
        view.update(cx, |view, cx| {
            // Read, then unread again.
            view.toggle_message_read(cx);
            view.toggle_message_read(cx);
        });
        cx.executor().advance_clock(MARK_READ_DELAY);
        cx.run_until_parked();
        assert!(is_unread(&view, id, cx));
    }

    #[test]
    fn a_move_menu_shows_a_dozen_folders_or_what_fits() {
        assert_eq!(move_menu_visible_folders(px(1000.0), 3), 12);
        assert_eq!(move_menu_visible_folders(px(300.0), 3), 6);
        assert_eq!(move_menu_visible_folders(px(100.0), 3), 3);
    }

    #[gpui::test]
    fn a_move_menu_opens_at_its_top(cx: &mut gpui::TestAppContext) {
        let dir = tempfile::tempdir().expect("tempdir");
        let (view, _, cx) = row_menu_window(&dir, 1, cx);
        let down = point(px(0.0), px(-40.0));
        view.update(cx, |view, _| {
            view.move_menu = Some(point(px(10.0), px(10.0)));
            view.move_menu_scroll.set_offset(down);
            view.reset_move_menu_scroll();
            assert_eq!(view.move_menu_scroll.offset(), down, "still open");
            view.move_menu = None;
            view.reset_move_menu_scroll();
            assert_eq!(view.move_menu_scroll.offset(), Point::default());
        });
    }

    #[gpui::test]
    fn the_folders_close_after_the_mouse_leaves_them(cx: &mut gpui::TestAppContext) {
        let dir = tempfile::tempdir().expect("tempdir");
        let (view, _, cx) = row_menu_window(&dir, 1, cx);
        right_click_first_row(&view, cx);
        let entry = cx.debug_bounds(MOVE_ENTRY).expect("Move entry");
        let linger = ROW_MENU_FOLDERS_LINGER + Duration::from_millis(1);
        cx.simulate_mouse_move(entry.center(), None, Default::default());
        cx.run_until_parked();
        let folders = cx.debug_bounds("row-menu-folders").expect("the folders");
        let open = |view: &gpui::Entity<RootView>, cx: &mut gpui::VisualTestContext| {
            view.read_with(cx, |view, _| {
                view.row_menu.as_ref().unwrap().choosing_folder
            })
        };

        // Crossing another entry on the way to the folders doesn't close them.
        let star = cx.debug_bounds("context-menu-entry-7").expect("Star entry");
        cx.simulate_mouse_move(star.center(), None, Default::default());
        cx.run_until_parked();
        assert!(open(&view, cx));
        cx.simulate_mouse_move(folders.center(), None, Default::default());
        cx.executor().advance_clock(linger);
        cx.run_until_parked();
        assert!(open(&view, cx), "the mouse reached them");

        // Back on the menu, past the wait, they go, and the menu stays.
        cx.simulate_mouse_move(star.center(), None, Default::default());
        cx.executor().advance_clock(linger);
        cx.run_until_parked();
        assert!(!open(&view, cx));
    }

    #[gpui::test]
    fn the_tokens_a_provider_gives_are_kept_while_there_is_an_account(
        cx: &mut gpui::TestAppContext,
    ) {
        let dir = tempfile::tempdir().expect("tempdir");
        let (view, _, cx) = row_menu_window(&dir, 1, cx);
        let (tokens, rotated) = async_channel::unbounded::<String>();
        view.update(cx, |view, cx| {
            let config = AccountConfig::default().to_json();
            view.keep_refresh_tokens(view.store.state().accounts[0].id, "{", rotated.clone(), cx);
            view.keep_refresh_tokens(view.store.state().accounts[0].id, &config, rotated, cx);
        });
        tokens.try_send("new".into()).unwrap();
        cx.run_until_parked();
        assert!(tokens.is_empty() && !tokens.is_closed());
        view.update(cx, |view, _| view.store.state_mut().accounts.clear());
        tokens.try_send("after the removal".into()).unwrap();
        cx.run_until_parked();
        assert!(tokens.is_empty());
    }

    #[gpui::test]
    fn a_filter_acts_on_the_inbox_when_asked(cx: &mut gpui::TestAppContext) {
        let dir = tempfile::tempdir().expect("tempdir");
        let (view, ids, cx) = row_menu_window(&dir, 2, cx);
        view.update_in(cx, |view, window, cx| {
            let row = view.list_messages.iter().find(|m| m.id == ids[0]).unwrap();
            let filter = MailFilter {
                from: row.sender_email.clone(),
                move_to: Some(storage::system::TRASH.into()),
                ..Default::default()
            };
            assert!(view.save_filter(&filter, cx));
            assert_eq!(view.filters().len(), 1);
            view.apply_filter_to_inbox(filter, cx);
            view.open_row_menu(ids[1], point(px(10.0), px(10.0)), window, cx);
            view.run_row_menu_command(ids[1], &CommandId::MessageFilterLike, window, cx);
        });
        cx.run_until_parked();
        view.update(cx, |view, cx| {
            assert!(!view.list_ids().contains(&ids[0]));
            let id = view.filters()[0].id;
            view.delete_filter(id, cx);
            assert!(view.filters().is_empty());
            assert_eq!(view.filter_folders(None, Language::English).len(), 3);
            let account = view.store.state().accounts[0].id;
            let folders = view.filter_folders(Some(account), Language::English);
            assert!(!folders.is_empty());
            assert!(folders
                .iter()
                .all(|(_, path)| path != storage::system::INBOX));
            // The settings window opened on a filter by the other message's sender.
            assert!(view.settings_window.is_some());
        });
    }

    #[gpui::test]
    fn the_row_menu_mutes_a_sender_then_always_notifies_them(cx: &mut gpui::TestAppContext) {
        let dir = tempfile::tempdir().expect("tempdir");
        let (view, ids, cx) = row_menu_window(&dir, 1, cx);
        view.update_in(cx, |view, window, cx| {
            let row = view.list_messages.iter().find(|m| m.id == ids[0]).unwrap();
            let email = row.sender_email.trim().to_lowercase();
            let id = CommandId::MessageToggleSenderAlerts;
            let muted = |view: &RootView| view.row_menu_context(ids[0]).unwrap().sender_muted;
            assert!(!muted(view));

            view.open_row_menu(ids[0], point(px(10.0), px(10.0)), window, cx);
            view.run_row_menu_command(ids[0], &id, window, cx);
            assert!(view.row_menu.is_none());
            assert!(muted(view));
            assert_eq!(
                view.notify_senders(),
                [NotifySender {
                    email: email.clone(),
                    rule: SenderRule::Muted,
                    automatic: false,
                    muted_at: 0,
                }]
            );

            // Muted, the same entry always notifies them, which Junk can't undo.
            view.run_row_menu_command(ids[0], &id, window, cx);
            assert!(!muted(view));
            assert_eq!(view.notify_senders()[0].rule, SenderRule::Allowed);
            assert!(!view
                .store
                .database()
                .mute_sender_from_junk(
                    &email,
                    storage::JunkSource {
                        account_id: view.list_messages[0].account_id,
                        message_id: ids[0],
                        header: None,
                    },
                    1
                )
                .unwrap());

            assert!(view.set_sender_rule(&email, None, cx));
            assert!(view.notify_senders().is_empty());

            // A mute the sync engine wrote shows after the reload that follows its sync.
            view.store
                .database()
                .mute_sender_from_junk(
                    &email,
                    storage::JunkSource {
                        account_id: view.list_messages[0].account_id,
                        message_id: ids[0],
                        header: None,
                    },
                    1,
                )
                .unwrap();
            assert!(!muted(view), "rendering reads no database");
            assert!(view.store.refresh_senders());
            assert!(muted(view));
            assert!(!view.store.refresh_senders(), "nothing new");
        });
    }

    #[gpui::test]
    fn find_from_sender_searches_for_the_address_of_the_row(cx: &mut gpui::TestAppContext) {
        let dir = tempfile::tempdir().expect("tempdir");
        let (view, ids, cx) = row_menu_window(&dir, 1, cx);
        view.update_in(cx, |view, window, cx| {
            let email = |view: &RootView, id: i64| {
                let row = view.list_messages.iter().find(|m| m.id == id).unwrap();
                row.sender_email.clone()
            };
            let (wanted, other) = (
                email(view, ids[0]),
                ids.iter()
                    .copied()
                    .find(|id| email(view, *id) != email(view, ids[0])),
            );
            view.open_row_menu(ids[0], point(px(10.0), px(10.0)), window, cx);
            view.run_row_menu_command(ids[0], &CommandId::MessageFindFromSender, window, cx);
            assert!(view.row_menu.is_none());
            assert_eq!(view.search_query(cx), wanted);
            assert_eq!(view.last_search_query, wanted);
            assert!(view.list_ids().contains(&ids[0]));
            assert!(!view.list_ids().contains(&other.expect("another sender")));
        });
        cx.run_until_parked();
        view.update_in(cx, |view, window, cx| {
            assert!(view.search_input_focused(window, cx));
            let input = view.search_input.as_ref().unwrap().read(cx);
            assert_eq!(
                input.selected_range(),
                input.content().len()..input.content().len()
            );

            // Clearing it goes back to what was listed and selected.
            view.clear_search(cx);
            assert_eq!(view.selected_message_id, Some(ids[1]));
        });
    }

    #[gpui::test]
    fn a_shortcut_reaches_the_row_menu_through_the_app_handler(cx: &mut gpui::TestAppContext) {
        let dir = tempfile::tempdir().expect("tempdir");
        let (view, ids, cx) = row_menu_window(&dir, 1, cx);
        let handle = view
            .update_in(cx, |_, window, _| window.window_handle())
            .downcast::<RootView>()
            .expect("the root view");
        cx.update(|_, cx| cx.set_global(crate::MainWindow(handle)));
        view.update_in(cx, |view, window, cx| {
            // Nothing selected: only the menu's row makes the command available.
            view.clear_message_selection();
            view.open_row_menu(ids[0], point(px(10.0), px(10.0)), window, cx);
        });
        cx.update(|_, cx| crate::schedule_message_command(CommandId::MessageArchive, cx));
        cx.run_until_parked();
        view.read_with(cx, |view, _| {
            assert!(view.row_menu.is_none());
            assert!(!view.list_ids().contains(&ids[0]));
        });
    }

    #[gpui::test]
    fn the_search_field_is_not_what_the_row_menu_gives_the_focus_back_to(
        cx: &mut gpui::TestAppContext,
    ) {
        let dir = tempfile::tempdir().expect("tempdir");
        let (view, _, cx) = row_menu_window(&dir, 1, cx);
        view.update_in(cx, |view, window, cx| view.focus_search_input(window, cx));
        cx.run_until_parked();
        right_click_first_row(&view, cx);
        view.read_with(cx, |view, _| {
            let (_, before) = view.row_menu_focus_return.as_ref().expect("opened");
            assert!(before.is_none(), "a click takes the focus off the search");
        });
    }

    #[gpui::test]
    fn the_row_menu_closes_when_the_window_loses_the_foreground(cx: &mut gpui::TestAppContext) {
        let dir = tempfile::tempdir().expect("tempdir");
        let (view, _, cx) = row_menu_window(&dir, 1, cx);
        right_click_first_row(&view, cx);
        view.read_with(cx, |view, _| assert!(view.row_menu.is_some()));
        cx.deactivate_window();
        cx.run_until_parked();
        view.read_with(cx, |view, _| assert!(view.row_menu.is_none()));
    }

    #[gpui::test]
    fn removing_the_row_the_keys_are_on_moves_them_to_the_next(cx: &mut gpui::TestAppContext) {
        let dir = tempfile::tempdir().expect("tempdir");
        let (view, ids, cx) = row_menu_window(&dir, 0, cx);
        view.update_in(cx, |view, window, cx| {
            // Archiving the open message leaves the keys on the row after it.
            view.archive_message(cx);
            assert_eq!(view.selected_message_id, None);
            assert_eq!(view.selection_focus, Some(ids[1]));
            // That row isn't selected, but it is where the keys are.
            view.run_row_menu_command(ids[1], &CommandId::MessageArchive, window, cx);
            assert_eq!(view.selection_focus, Some(ids[2]));
        });
    }

    #[gpui::test]
    fn closing_the_row_menu_gives_the_focus_back(cx: &mut gpui::TestAppContext) {
        let dir = tempfile::tempdir().expect("tempdir");
        let (view, _, cx) = row_menu_window(&dir, 1, cx);
        let elsewhere = view.update_in(cx, |_, window, cx| {
            let focus = cx.focus_handle();
            window.focus(&focus);
            focus
        });
        right_click_first_row(&view, cx);
        cx.simulate_keystrokes("escape");
        cx.run_until_parked();
        view.update_in(cx, |view, window, _| {
            assert!(view.row_menu.is_none());
            assert!(elsewhere.is_focused(window));
        });
    }

    #[gpui::test]
    fn an_action_on_another_row_leaves_the_reader_as_it_is(cx: &mut gpui::TestAppContext) {
        let dir = tempfile::tempdir().expect("tempdir");
        let (view, ids, cx) = row_menu_window(&dir, 0, cx);
        view.update_in(cx, |view, window, cx| {
            assert!(view.last_reader_sig.is_some(), "the reader was built");
            view.run_row_menu_command(ids[1], &CommandId::MessageToggleFlag, window, cx);
            assert!(view.last_reader_sig.is_some());
            view.run_row_menu_command(ids[0], &CommandId::MessageToggleFlag, window, cx);
            assert!(view.last_reader_sig.is_none(), "the open message changed");
        });
    }

    #[test]
    fn a_row_stands_in_for_its_detail_without_a_body() {
        let (_dir, view) = test_view();
        let row = &view.list_messages[0];
        let detail = detail_of_row(row);
        assert_eq!(detail.id, row.id);
        assert_eq!(detail.account_id, row.account_id);
        assert_eq!(detail.unread, row.unread);
        assert_eq!(detail.starred, row.starred);
        assert_eq!(detail.folders_csv, row.folders_csv);
        assert!(detail.raw_content.is_empty());
    }

    #[gpui::test]
    fn a_click_below_the_last_row_keeps_the_selection(cx: &mut gpui::TestAppContext) {
        let dir = tempfile::tempdir().expect("tempdir");
        cx.update(|cx| {
            theme::init(theme::Appearance::Dark, cx);
            locale::init(Language::default(), cx);
            ui::bind_keys(cx);
            html_view::init(cx);
        });
        let path = dir.path().join("mail.db");
        let (view, cx) =
            cx.add_window_view(|_, _| RootView::new_with_database(Config::default(), &path, true));
        view.update(cx, |view, cx| view.mark_content_ready(cx));
        cx.run_until_parked();

        // The inbox fills the window: cut the list so there is room below its rows.
        let (ids, below_the_rows) = view.update_in(cx, |view, window, cx| {
            view.list_messages.truncate(2);
            let ids = view.list_ids();
            view.set_selection(vec![ids[0]], cx);
            let x = view.sidebar_width + view.list_width / 2.0;
            let y = window.viewport_size().height - px(40.0);
            view.focus_search_input(window, cx);
            (ids, point(x, y))
        });
        cx.run_until_parked();
        let selected = Some(ids[0]);

        cx.simulate_click(below_the_rows, Default::default());
        cx.run_until_parked();
        view.update_in(cx, |view, window, _| {
            assert_eq!(view.selected_message_id, selected);
            assert!(view.selected_detail.is_some());
            // Also proves the click landed on the list column, not somewhere else.
            assert!(view.list_focus.as_ref().unwrap().is_focused(window));
        });

        view.update(cx, |view, cx| view.set_selection(vec![ids[0], ids[1]], cx));
        cx.run_until_parked();
        cx.simulate_click(below_the_rows, Default::default());
        cx.run_until_parked();
        view.read_with(cx, |view, _| {
            assert_eq!(view.multi_selection, vec![ids[0], ids[1]]);
            assert!(view.multi_preview.is_some());
        });
    }

    #[test]
    fn an_arrow_out_of_a_multiple_selection_survives_the_next_reload() {
        let (_dir, mut view) = test_view();
        let ids = view.list_ids();
        view.apply_selection(vec![ids[0], ids[1]]);
        assert!(view.multi_preview.is_some());
        view.select_only(ids[2]);
        assert!(view.multi_preview.is_none());
        view.reload_message_list();
        assert_eq!(view.selected_message_id, Some(ids[2]));
    }

    #[test]
    fn filter_narrows_the_list_but_keeps_the_open_message() {
        let (_dir, mut view) = test_view();
        let all = view.list_messages.len();
        let read = view
            .list_messages
            .iter()
            .find(|m| !m.unread)
            .map(|m| m.id)
            .expect("a read message");
        view.clear_message_selection();
        view.list_filter = ListFilter::Unread;
        view.reload_message_list();
        assert!(view.list_messages.len() < all);
        assert!(view.list_messages.iter().all(|m| m.unread));

        view.selected_message_id = Some(read);
        view.reload_message_list();
        assert!(view.list_messages.iter().any(|m| m.id == read));

        view.selected_message_id = None;
        view.list_filter = ListFilter::All;
        view.reload_message_list();
        assert_eq!(view.list_messages.len(), all);
    }

    #[test]
    fn row_action_on_another_message_keeps_the_selection() {
        let (_dir, mut view) = test_view();
        let selected = view.selected_message_id.expect("seed selects a message");
        let other = view
            .list_messages
            .iter()
            .map(|message| message.id)
            .find(|id| *id != selected)
            .expect("seed has more messages");
        view.apply_message_action(other, mail_actions::trash)
            .unwrap();
        assert_eq!(view.selected_message_id, Some(selected));
        assert!(view.list_messages.iter().all(|m| m.id != other));
        assert!(view.store.database().message_is_in_trash(other).unwrap());
    }

    #[test]
    fn removing_the_selected_message_leaves_nothing_open() {
        let (_dir, mut view) = test_view();
        let selected = view.selected_message_id.expect("seed selects a message");
        let position = view
            .list_messages
            .iter()
            .position(|m| m.id == selected)
            .unwrap();
        let neighbor = view.list_messages[position + 1].id;
        view.store
            .database()
            .set_message_unread(neighbor, true)
            .unwrap();
        view.reload_message_list();

        view.apply_message_action(selected, mail_actions::trash)
            .unwrap();

        assert_eq!(view.selected_message_id, None);
        assert!(view.selected_detail.is_none());
        assert!(
            view.store
                .database()
                .get_message(neighbor)
                .unwrap()
                .unwrap()
                .unread
        );
    }

    #[test]
    fn the_row_after_a_removal_is_the_next_one_or_else_the_previous() {
        let list = [1, 2, 3, 4, 5];
        assert_eq!(row_after_removal(&list, &[2]), Some(3));
        assert_eq!(row_after_removal(&list, &[5]), Some(4));
        assert_eq!(row_after_removal(&list, &[2, 3]), Some(4));
        assert_eq!(row_after_removal(&list, &[2, 4]), Some(3));
        assert_eq!(row_after_removal(&list, &[4, 5]), Some(3));
        assert_eq!(row_after_removal(&list, &[1, 2, 3, 4, 5]), None);
        assert_eq!(row_after_removal(&list, &[9]), None);
        assert_eq!(row_after_removal(&[], &[1]), None);
    }

    #[test]
    fn a_run_of_selected_rows_is_rounded_only_at_its_ends() {
        use RowFill::{None as Empty, Selected as Sel};
        use RowSeparator::{Plain, Selected};
        let edges = |p, f, n| {
            let e = row_edges(p, f, Some(n));
            (e.round_top, e.round_bottom, e.separator)
        };
        // A lone selected row: a pill, no line under it.
        assert_eq!(edges(Empty, Sel, Empty), (true, true, None));
        // First, middle and last of a run: the selection's line inside, none at the end.
        assert_eq!(edges(Empty, Sel, Sel), (true, false, Some(Selected)));
        assert_eq!(edges(Sel, Sel, Sel), (false, false, Some(Selected)));
        assert_eq!(edges(Sel, Sel, Empty), (false, true, None));
        // Unselected rows stay rounded; the one above a run drops its line.
        assert_eq!(edges(Empty, Empty, Empty), (true, true, Some(Plain)));
        assert_eq!(edges(Sel, Empty, Sel), (true, true, None));
    }

    #[test]
    fn the_last_row_never_has_a_separator() {
        use RowFill::{None as Empty, Selected as Sel};
        assert_eq!(row_edges(Empty, Empty, None).separator, None);
        let last_selected = row_edges(Sel, Sel, None);
        assert_eq!(last_selected.separator, None);
        assert!(last_selected.round_bottom);
    }

    #[test]
    fn a_hovered_row_drops_the_lines_around_it_like_a_selected_one() {
        use RowFill::{Hover, None as Empty, Selected as Sel};
        // The row above a hovered one loses its line, as above a selection.
        assert_eq!(row_edges(Empty, Empty, Some(Hover)).separator, None);
        // The hovered row has none under it and keeps every corner.
        let hovered = row_edges(Sel, Hover, Some(Sel));
        assert_eq!((hovered.round_top, hovered.round_bottom), (true, true));
        assert_eq!(hovered.separator, None);
        // A selected row next to a hovered one ends its run there.
        assert!(row_edges(Empty, Sel, Some(Hover)).round_bottom);
        assert_eq!(row_edges(Empty, Sel, Some(Hover)).separator, None);
    }

    #[test]
    fn row_fill_prefers_selection_then_hover_then_the_menu_target() {
        let (_dir, mut view) = test_view();
        view.selected_message_id = Some(1);
        view.hovered_row = Some(1);
        assert_eq!(view.row_fill(1), RowFill::Selected);
        view.hovered_row = Some(2);
        assert_eq!(view.row_fill(2), RowFill::Hover);
        assert_eq!(view.row_fill(3), RowFill::None);
    }

    /// A view with row `index` of its list as the only selected message.
    fn view_with_row_selected(
        dir: &TempDir,
        index: Option<usize>,
        cx: &mut gpui::TestAppContext,
    ) -> (gpui::Entity<RootView>, Vec<i64>) {
        let (view, _) = bulk_view(dir, cx);
        let ids = view.update(cx, |view, _| {
            view.clear_message_selection();
            let ids = view.list_ids();
            let row = index.unwrap_or(ids.len() - 1);
            view.select_only(ids[row]);
            view.reload_selected_detail();
            ids
        });
        (view, ids)
    }

    #[gpui::test]
    fn deleting_the_open_message_opens_the_next_one(cx: &mut gpui::TestAppContext) {
        let dir = tempfile::tempdir().expect("tempdir");
        let (view, ids) = view_with_row_selected(&dir, Some(0), cx);
        view.update(cx, |view, cx| {
            view.store
                .database()
                .set_message_unread(ids[1], true)
                .unwrap();
            view.delete_message_to_trash(cx);
            assert_eq!(view.selected_message_id, Some(ids[1]));
            assert_eq!(view.selection_focus, Some(ids[1]));
            let detail = view.selected_detail.as_ref().expect("it is open");
            assert_eq!(detail.id, ids[1]);
            assert!(detail.unread, "it has only just opened");
            assert_eq!(view.store.database().message_is_in_trash(ids[0]), Ok(true));
        });
        cx.executor().advance_clock(MARK_READ_DELAY);
        cx.run_until_parked();
        view.read_with(cx, |view, _| {
            assert!(!view.selected_detail.as_ref().unwrap().unread);
        });
    }

    #[gpui::test]
    fn deleting_the_last_row_opens_the_previous_one(cx: &mut gpui::TestAppContext) {
        let dir = tempfile::tempdir().expect("tempdir");
        let (view, ids) = view_with_row_selected(&dir, None, cx);
        view.update(cx, |view, cx| {
            view.delete_message_to_trash(cx);
            assert_eq!(view.selected_message_id, Some(ids[ids.len() - 2]));
        });
    }

    #[gpui::test]
    fn deleting_every_row_leaves_nothing_open(cx: &mut gpui::TestAppContext) {
        let dir = tempfile::tempdir().expect("tempdir");
        let (view, ids) = view_with_row_selected(&dir, Some(0), cx);
        view.update(cx, |view, cx| {
            for _ in &ids {
                view.delete_message_to_trash(cx);
            }
            assert!(view.list_messages.is_empty());
            assert_eq!(view.selected_message_id, None);
            assert!(view.selected_detail.is_none());
        });
    }

    #[gpui::test]
    fn a_delete_that_fails_keeps_the_message_open(cx: &mut gpui::TestAppContext) {
        let dir = tempfile::tempdir().expect("tempdir");
        let (view, ids) = view_with_row_selected(&dir, Some(0), cx);
        view.update(cx, |view, cx| {
            view.delete_message(ids[0], cx, |_, _| Err(rusqlite::Error::InvalidQuery));
            assert_eq!(view.selected_message_id, Some(ids[0]));
        });
    }

    #[gpui::test]
    fn deleting_another_row_keeps_the_open_message(cx: &mut gpui::TestAppContext) {
        let dir = tempfile::tempdir().expect("tempdir");
        let (view, ids) = view_with_row_selected(&dir, Some(0), cx);
        view.update(cx, |view, cx| {
            view.delete_message(ids[1], cx, mail_actions::trash);
            assert_eq!(view.selected_message_id, Some(ids[0]));
            assert!(!view.list_ids().contains(&ids[1]));
        });
    }

    #[gpui::test]
    fn deleting_a_row_with_nothing_open_opens_nothing(cx: &mut gpui::TestAppContext) {
        let dir = tempfile::tempdir().expect("tempdir");
        let (view, ids) = view_with_row_selected(&dir, Some(0), cx);
        view.update(cx, |view, cx| {
            view.clear_message_selection();
            view.delete_message(ids[0], cx, mail_actions::trash);
            assert_eq!(view.selected_message_id, None);
        });
    }

    #[gpui::test]
    fn deleting_a_multiple_selection_opens_the_row_after_it(cx: &mut gpui::TestAppContext) {
        let dir = tempfile::tempdir().expect("tempdir");
        let (view, chosen) = bulk_view(&dir, cx);
        let next = view.read_with(cx, |view, _| view.list_ids()[2]);
        view.update(cx, |view, cx| {
            view.delete_message_to_trash(cx);
            assert!(view.multi_selection.is_empty());
            assert_eq!(view.selected_message_id, Some(next));
        });
        cx.run_until_parked();
        view.read_with(cx, |view, _| {
            assert_eq!(view.selected_message_id, Some(next));
            for id in &chosen {
                assert_eq!(view.store.database().message_is_in_trash(*id), Ok(true));
            }
        });
    }

    #[gpui::test]
    fn archiving_the_open_message_still_leaves_nothing_open(cx: &mut gpui::TestAppContext) {
        let dir = tempfile::tempdir().expect("tempdir");
        let (view, _) = view_with_row_selected(&dir, Some(0), cx);
        view.update(cx, |view, cx| {
            view.archive_message(cx);
            assert_eq!(view.selected_message_id, None);
        });
    }

    #[test]
    fn the_arrow_keys_carry_on_from_the_row_that_took_the_place() {
        for step in [1, -1] {
            let (_dir, mut view) = test_view();
            let selected = view.selected_message_id.expect("seed selects a message");
            let position = view
                .list_messages
                .iter()
                .position(|m| m.id == selected)
                .unwrap();
            let neighbor = view.list_messages[position + 1].id;
            view.apply_message_action(selected, mail_actions::trash)
                .unwrap();
            assert!(view.select_adjacent_message(step));
            assert_eq!(view.selected_message_id, Some(neighbor));
        }
    }

    #[test]
    fn removing_the_last_row_leaves_the_keys_on_the_new_last_one() {
        let (_dir, mut view) = test_view();
        let last = view.list_messages.last().unwrap().id;
        view.selected_message_id = Some(last);
        view.reload_selected_detail();
        view.apply_message_action(last, mail_actions::trash)
            .unwrap();
        assert_eq!(view.selected_message_id, None);
        assert_eq!(
            view.selection_focus,
            view.list_messages.last().map(|m| m.id)
        );
    }

    #[test]
    fn a_row_action_with_nothing_selected_selects_nothing() {
        let (_dir, mut view) = test_view();
        let other = view.list_messages[0].id;
        view.clear_message_selection();
        view.apply_message_action(other, mail_actions::trash)
            .unwrap();
        assert_eq!(view.selected_message_id, None);
        assert!(view.selected_detail.is_none());
    }

    #[test]
    fn a_row_action_leaves_a_multiple_selection_alone() {
        let (_dir, mut view) = test_view();
        let ids = view.list_ids();
        view.apply_selection(ids[1..3].to_vec());
        view.apply_message_action(ids[0], mail_actions::trash)
            .unwrap();
        assert_eq!(view.selected_message_id, None);
        assert_eq!(view.multi_selection, ids[1..3]);
    }

    #[test]
    fn row_delete_refuses_a_message_already_in_trash() {
        let (_dir, view) = test_view();
        let id = view.selected_message_id.expect("seed selects a message");
        assert!(view.row_can_be_trashed(id));
        view.store.database().move_message_to_trash(id).unwrap();
        assert!(!view.row_can_be_trashed(id));
    }

    #[test]
    fn nothing_listed_in_sent_can_be_dragged() {
        let (_dir, mut view) = test_view();
        let id = view.selected_message_id.unwrap();
        assert!(view.dragged_messages_of(id).is_some());
        view.apply_mailbox_selection(Selection::Global(GlobalMailbox::Sent));
        assert!(view.dragged_messages_of(id).is_none());
    }

    #[test]
    fn a_sent_row_keeps_its_selection_from_being_dragged() {
        let (_dir, mut view) = test_view();
        let ids: Vec<i64> = view.list_messages.iter().take(2).map(|m| m.id).collect();
        view.multi_selection = ids.clone();
        assert!(view.dragged_messages_of(ids[0]).is_some());
        view.list_messages[1].folders_csv = ",sys:sent,".into();
        assert!(view.dragged_messages_of(ids[0]).is_none());
        assert!(view
            .command_context()
            .bulk
            .is_some_and(|bulk| bulk.any_sent_only));
    }

    #[gpui::test]
    fn archive_junk_and_move_leave_sent_mail_where_it_is(cx: &mut gpui::TestAppContext) {
        cx.update(|cx| {
            theme::init(theme::Appearance::Dark, cx);
            locale::init(Language::default(), cx);
        });
        let dir = tempfile::tempdir().expect("tempdir");
        let path = dir.path().join("mail.db");
        let view = cx.new(|_| RootView::new_with_database(Config::default(), &path, true));
        view.update(cx, |view, cx| {
            let id = view.selected_message_id.expect("seeded mail");
            let before = view
                .store
                .database()
                .get_message(id)
                .unwrap()
                .unwrap()
                .folders_csv;
            // The sample data has no sent mail: only what the rule reads says so.
            view.selected_detail.as_mut().unwrap().folders_csv = ",sys:sent,".into();

            view.archive_message(cx);
            view.mark_message_junk(cx);
            view.move_message_to_folder(storage::system::ARCHIVE, cx);

            let after = view
                .store
                .database()
                .get_message(id)
                .unwrap()
                .unwrap()
                .folders_csv;
            assert_eq!(before, after);
        });
    }

    #[gpui::test]
    fn archive_still_moves_received_mail(cx: &mut gpui::TestAppContext) {
        cx.update(|cx| {
            theme::init(theme::Appearance::Dark, cx);
            locale::init(Language::default(), cx);
        });
        let dir = tempfile::tempdir().expect("tempdir");
        let path = dir.path().join("mail.db");
        let view = cx.new(|_| RootView::new_with_database(Config::default(), &path, true));
        view.update(cx, |view, cx| {
            let id = view.selected_message_id.expect("seeded mail");
            let before = view
                .store
                .database()
                .get_message(id)
                .unwrap()
                .unwrap()
                .folders_csv;
            view.archive_message(cx);
            let after = view
                .store
                .database()
                .get_message(id)
                .unwrap()
                .unwrap()
                .folders_csv;
            assert_ne!(before, after);
        });
    }

    /// A view on the seeded mail with a message selected in the Inbox and the user gone
    /// to another mailbox, through the path the sidebar takes.
    fn switch_mailbox(view: &mut RootView, selection: Selection) {
        view.remember_selection();
        view.clear_message_selection();
        view.apply_mailbox_selection(selection);
        view.reload_message_list();
        view.restore_selection();
    }

    fn a_folder_with_mail(view: &RootView) -> (Selection, Vec<i64>) {
        view.store
            .state()
            .accounts
            .iter()
            .map(|account| Selection::Mailbox {
                account_id: account.id,
                folder_path: storage::system::INBOX.into(),
            })
            .find_map(|selection| {
                let query = mail_list_query(&selection, "");
                let ids: Vec<i64> = view
                    .store
                    .database()
                    .list_messages(&query)
                    .unwrap_or_default()
                    .iter()
                    .map(|m| m.id)
                    .collect();
                (ids.len() >= 2).then_some((selection, ids))
            })
            .expect("seeded mail")
    }

    #[test]
    fn each_mailbox_gets_its_selected_message_back() {
        let (_dir, mut view) = test_view();
        let global = Selection::Global(GlobalMailbox::Inbox);
        let global_id = view.list_messages[1].id;
        view.selected_message_id = Some(global_id);
        view.reload_selected_detail();

        let (folder, ids) = a_folder_with_mail(&view);
        switch_mailbox(&mut view, folder.clone());
        // Nothing was selected here yet.
        assert_eq!(view.selected_message_id, None);
        view.selected_message_id = Some(ids[1]);
        view.reload_selected_detail();

        switch_mailbox(&mut view, global.clone());
        assert_eq!(view.selected_message_id, Some(global_id));
        assert_eq!(view.selected_detail.as_ref().map(|d| d.id), Some(global_id));

        switch_mailbox(&mut view, folder);
        assert_eq!(view.selected_message_id, Some(ids[1]));
    }

    #[test]
    fn leaving_with_nothing_selected_stays_that_way() {
        let (_dir, mut view) = test_view();
        let global = Selection::Global(GlobalMailbox::Inbox);
        let (folder, _) = a_folder_with_mail(&view);
        switch_mailbox(&mut view, folder.clone());
        switch_mailbox(&mut view, global.clone());
        assert!(view.selected_message_id.is_some());

        view.clear_message_selection();
        switch_mailbox(&mut view, folder);
        switch_mailbox(&mut view, global);
        assert_eq!(view.selected_message_id, None);
    }

    #[test]
    fn a_selected_message_that_left_the_mailbox_is_not_restored() {
        let (_dir, mut view) = test_view();
        let id = view.list_messages[1].id;
        view.selected_message_id = Some(id);
        view.reload_selected_detail();
        let (folder, _) = a_folder_with_mail(&view);
        switch_mailbox(&mut view, folder);
        view.store.database().move_message_to_trash(id).unwrap();

        switch_mailbox(&mut view, Selection::Global(GlobalMailbox::Inbox));
        assert_eq!(view.selected_message_id, None);
        assert!(view.selected_detail.is_none());
    }

    #[test]
    fn coming_back_does_not_mark_a_message_read() {
        let (_dir, mut view) = test_view();
        let id = view.list_messages[1].id;
        view.store.database().set_message_unread(id, true).unwrap();
        view.selected_message_id = Some(id);
        view.reload_selected_detail();
        let (folder, _) = a_folder_with_mail(&view);
        switch_mailbox(&mut view, folder);

        switch_mailbox(&mut view, Selection::Global(GlobalMailbox::Inbox));
        assert_eq!(view.selected_message_id, Some(id));
        assert!(
            view.store
                .database()
                .get_message(id)
                .unwrap()
                .unwrap()
                .unread
        );
    }

    #[test]
    fn a_multiple_selection_comes_back_too() {
        let (_dir, mut view) = test_view();
        let ids = view.list_ids();
        view.apply_selection(ids[..3].to_vec());
        view.selection_focus = Some(ids[2]);
        let (folder, _) = a_folder_with_mail(&view);
        switch_mailbox(&mut view, folder);
        assert!(view.multi_selection.is_empty());

        switch_mailbox(&mut view, Selection::Global(GlobalMailbox::Inbox));
        assert_eq!(view.multi_selection, ids[..3]);
        assert_eq!(view.selection_focus, Some(ids[2]));
        assert_eq!(view.multi_preview.as_ref().map(|d| d.id), Some(ids[2]));
    }

    #[gpui::test]
    fn the_sidebar_path_restores_the_selection(cx: &mut gpui::TestAppContext) {
        cx.update(|cx| {
            theme::init(theme::Appearance::Dark, cx);
            locale::init(Language::default(), cx);
        });
        let dir = tempfile::tempdir().expect("tempdir");
        let path = dir.path().join("mail.db");
        let view = cx.new(|_| RootView::new_with_database(Config::default(), &path, true));
        view.update(cx, |view, cx| {
            let id = view.selected_message_id.expect("seeded mail");
            let (folder, _) = a_folder_with_mail(view);
            view.select_mailbox(folder, cx);
            view.select_mailbox(Selection::Global(GlobalMailbox::Inbox), cx);
            assert_eq!(view.selected_message_id, Some(id));
        });
    }

    #[gpui::test]
    fn choosing_a_language_applies_and_remembers_it(cx: &mut gpui::TestAppContext) {
        cx.update(|cx| {
            theme::init(theme::Appearance::Dark, cx);
            locale::init(Language::default(), cx);
        });
        let dir = tempfile::tempdir().expect("tempdir");
        let path = dir.path().join("mail.db");
        let view = cx.new(|_| RootView::new_with_database(Config::default(), &path, true));
        view.update(cx, |view, cx| {
            view.set_language(Language::Portuguese, cx);
            assert_eq!(cx.language(), Language::Portuguese);
            assert_eq!(view.current_config().language(), Language::Portuguese);
        });
    }

    #[gpui::test]
    fn the_saved_language_is_kept_by_later_saves(cx: &mut gpui::TestAppContext) {
        cx.update(|cx| {
            theme::init(theme::Appearance::Dark, cx);
            locale::init(Language::default(), cx);
        });
        let dir = tempfile::tempdir().expect("tempdir");
        let file = dir.path().join("config.json");
        let path = dir.path().join("mail.db");
        let view = cx.new(|_| RootView::new_with_database(Config::default(), &path, true));
        view.update(cx, |view, cx| {
            view.config_file = Some(file.clone());
            view.enable_persistence();
            view.set_language(Language::Portuguese, cx);
        });
        cx.executor().advance_clock(Duration::from_secs(1));
        cx.run_until_parked();
        assert_eq!(
            config::load_from(file.clone()).language(),
            Language::Portuguese
        );

        view.update(cx, |view, cx| {
            view.set_appearance(theme::Appearance::Light, cx);
        });
        cx.executor().advance_clock(Duration::from_secs(1));
        cx.run_until_parked();
        let saved = config::load_from(file);
        assert!(saved.light_theme);
        assert_eq!(saved.language(), Language::Portuguese);
    }

    #[gpui::test]
    fn an_attachment_that_runs_code_is_not_opened(cx: &mut gpui::TestAppContext) {
        cx.update(|cx| {
            theme::init(theme::Appearance::Dark, cx);
            locale::init(Language::default(), cx);
        });
        let dir = tempfile::tempdir().expect("tempdir");
        let path = dir.path().join("mail.db");
        let view = cx.new(|_| RootView::new_with_database(Config::default(), &path, true));
        view.update(cx, |view, cx| {
            view.open_attachment(
                AttachmentRow {
                    id: 1,
                    message_id: 1,
                    filename: "invoice.pdf.exe".into(),
                    mime_type: "application/octet-stream".into(),
                    size: 1,
                    part_index: 0,
                    content_id: None,
                    inline: false,
                },
                cx,
            );
            assert_eq!(
                view.status_note_for_tests().map(|note| note.as_ref()),
                Some(Key::StatusAttachmentRunsCode.tr(Language::default()))
            );
        });
    }

    #[gpui::test]
    fn zooming_changes_the_window_and_is_remembered(cx: &mut gpui::TestAppContext) {
        cx.update(|cx| {
            theme::init(theme::Appearance::Dark, cx);
            locale::init(Language::default(), cx);
        });
        let dir = tempfile::tempdir().expect("tempdir");
        let path = dir.path().join("mail.db");
        let (view, cx) =
            cx.add_window_view(|_, _| RootView::new_with_database(Config::default(), &path, true));
        view.update_in(cx, |view, window, cx| {
            view.zoom_app(1, window, cx);
            assert_eq!(window.content_scale(), 1.1);
            assert_eq!(view.current_config().ui_scale, 1.1);
            view.zoom_app(-1, window, cx);
            view.zoom_app(-1, window, cx);
            assert_eq!(window.content_scale(), 0.9);
            view.zoom_app(0, window, cx);
            assert_eq!(window.content_scale(), 1.0);
            assert_eq!(view.current_config().ui_scale, 1.0);
        });
    }

    #[test]
    fn a_search_gives_the_selection_back() {
        let (_dir, mut view) = test_view();
        let ids = view.list_ids();
        view.apply_selection(vec![ids[0]]);
        view.remember_selection();
        view.clear_message_selection();

        // Nothing was opened meanwhile: what the mailbox showed comes back.
        view.restore_selection_after_search();
        assert_eq!(view.selected_message_id, Some(ids[0]));

        // A result the user opened stays.
        view.apply_selection(vec![ids[1]]);
        view.restore_selection_after_search();
        assert_eq!(view.selected_message_id, Some(ids[1]));
    }

    #[test]
    fn showing_sent_follows_the_mailbox_selection() {
        let (_dir, mut view) = test_view();
        assert!(!view.showing_sent());
        view.apply_mailbox_selection(Selection::Global(GlobalMailbox::Sent));
        assert!(view.showing_sent());
        view.apply_mailbox_selection(Selection::Mailbox {
            account_id: 1,
            folder_path: storage::system::SENT.into(),
        });
        assert!(view.showing_sent());
    }

    #[test]
    fn showing_trash_follows_the_mailbox_selection() {
        let (_dir, mut view) = test_view();
        assert!(!view.showing_trash());
        view.apply_mailbox_selection(Selection::Mailbox {
            account_id: 1,
            folder_path: storage::system::TRASH.into(),
        });
        assert!(view.showing_trash());
    }

    #[test]
    fn palette_traps_tab_only_while_open() {
        let (_dir, mut view) = test_view();
        assert!(!view.palette_traps_tab());
        view.command_palette = Some(CommandPaletteState {
            open: true,
            ..Default::default()
        });
        assert!(view.palette_traps_tab());
        view.command_palette.as_mut().unwrap().open = false;
        assert!(!view.palette_traps_tab());
    }

    #[test]
    fn move_to_trash_updates_folder_membership() {
        let (_dir, mut view) = test_view();
        let id = view.selected_message_id.expect("seed selects a message");
        view.store.database().move_message_to_trash(id).unwrap();
        view.reload_message_list();
        let csv = view
            .store
            .database()
            .get_message(id)
            .unwrap()
            .expect("message")
            .folders_csv;
        assert!(csv.contains(storage::system::TRASH));
    }

    #[gpui::test]
    fn the_list_is_called_search_for_as_long_as_there_is_one(cx: &mut gpui::TestAppContext) {
        let dir = tempfile::tempdir().expect("tempdir");
        let (view, ids, cx) = row_menu_window(&dir, 1, cx);
        let title = |view: &gpui::Entity<RootView>, cx: &mut gpui::VisualTestContext| {
            view.read_with(cx, |view, _| view.list_title(Language::Portuguese))
        };
        let inbox = title(&view, cx);
        assert_ne!(inbox.as_ref(), "Pesquisa");

        // Typing in the field, once the wait for more typing is over.
        view.update_in(cx, |view, window, cx| view.focus_search_input(window, cx));
        cx.run_until_parked();
        cx.simulate_input("a");
        cx.executor()
            .advance_clock(Duration::from_millis(SEARCH_DEBOUNCE_MS));
        cx.run_until_parked();
        assert_eq!(title(&view, cx).as_ref(), "Pesquisa");
        // Losing the focus doesn't end it.
        view.update_in(cx, |view, window, cx| {
            view.blur_search_if_focused(window, cx)
        });
        cx.run_until_parked();
        assert_eq!(title(&view, cx).as_ref(), "Pesquisa");
        view.update(cx, |view, cx| view.clear_search(cx));
        assert_eq!(title(&view, cx), inbox);

        // Through the menu of a row.
        view.update_in(cx, |view, window, cx| {
            view.open_row_menu(ids[0], point(px(10.0), px(10.0)), window, cx);
            view.run_row_menu_command(ids[0], &CommandId::MessageFindFromSender, window, cx);
        });
        cx.run_until_parked();
        assert_eq!(title(&view, cx).as_ref(), "Pesquisa");
    }

    /// A view with mail in a folder of the user's, and one message of it known.
    fn view_with_custom_folder(view: &mut RootView) -> (i64, String, i64) {
        let row = view.list_messages[0].clone();
        let account = row.account_id;
        let path = storage::user_folder_path("Minha Pasta!");
        view.store
            .database()
            .upsert_remote_folder(account, &path, "Minha Pasta!", "Minha Pasta!", None)
            .unwrap();
        view.store
            .database()
            .conn()
            .execute(
                "UPDATE messages SET folders_csv = ?1 WHERE id = ?2",
                rusqlite::params![format!(",{path},"), row.id],
            )
            .unwrap();
        let folders = view.store.database().list_folders(account).unwrap();
        view.store.state_mut().folders.insert(account, folders);
        (account, path, row.id)
    }

    fn search(view: &mut RootView, query: &str) -> Vec<i64> {
        view.last_search_query = query.to_string();
        view.reload_message_list();
        view.list_ids()
    }

    #[test]
    fn a_search_can_be_limited_to_a_folder_by_its_slug() {
        let (_dir, mut view) = test_view();
        let (_, path, id) = view_with_custom_folder(&mut view);
        let word = view
            .store
            .database()
            .get_message(id)
            .unwrap()
            .unwrap()
            .sender_email;

        assert_eq!(
            view.folders_of_slug("minha-pasta"),
            std::slice::from_ref(&path)
        );
        // The whole folder, until there is text.
        assert_eq!(search(&mut view, "minha-pasta: "), [id]);
        assert_eq!(view.list_folder(), Some(path));
        // Its text is found in it, and in the Inbox it no longer is.
        assert_eq!(search(&mut view, &format!("minha-pasta: {word}")), [id]);
        assert!(!search(&mut view, &format!("inbox: {word}")).contains(&id));
        assert!(search(&mut view, "minha-pasta: no such text anywhere").is_empty());

        // In either language, and whatever the case.
        let inbox = search(&mut view, "INBOX: ");
        assert!(!inbox.is_empty() && !inbox.contains(&id));
        assert_eq!(search(&mut view, "caixa-de-entrada: "), inbox);
    }

    #[test]
    fn older_mail_is_indexed_by_its_recipients() {
        let (_dir, mut view) = test_view();
        let id = view.list_ids()[0];
        view.store
            .database()
            .conn()
            .execute_batch(&format!(
                "UPDATE messages SET to_addrs = 'zoe@only.test', search_text = '' WHERE id = {id};
                 INSERT INTO meta (key, value) VALUES ('recipients_to_index', '{id}');"
            ))
            .unwrap();
        assert!(search(&mut view, "zoe@only.test").is_empty());
        index_recipients(view.store.path()).unwrap();
        assert_eq!(search(&mut view, "zoe@only.test"), [id]);
    }

    #[test]
    fn what_the_servers_find_joins_the_search_and_its_folder() {
        let (_dir, mut view) = test_view();
        let (_, _, id) = view_with_custom_folder(&mut view);
        let other = view.list_ids().into_iter().find(|m| *m != id).unwrap();
        let mut search_with = |query: &str, found: &[i64]| {
            view.server_search = ServerSearch {
                query: query.into(),
                found: found.to_vec(),
                ..Default::default()
            };
            search(&mut view, query)
        };
        assert_eq!(search_with("only on the server", &[id, id]), [id]);
        let mut both = search_with("only on the server", &[id, other]);
        both.sort_unstable();
        let mut wanted = [id, other];
        wanted.sort_unstable();
        assert_eq!(both, wanted);
        assert_eq!(search_with("minha-pasta: not here", &[id, other]), [id]);
        // The answer to another search says nothing of this one.
        assert!(search(&mut view, "something else").is_empty());
    }

    #[gpui::test]
    fn the_servers_are_asked_once_the_search_settles(cx: &mut gpui::TestAppContext) {
        let dir = tempfile::tempdir().expect("tempdir");
        let (view, ids, cx) = row_menu_window(&dir, 2, cx);
        view.update(cx, |view, cx| {
            let (service, _) = MailService::new(view.store.path().to_path_buf());
            view.mail = Some(service);
            view.last_search_query = "nothing like it".into();
            view.schedule_server_search(cx);
            view.reload_message_list();
        });
        cx.executor().advance_clock(SERVER_SEARCH_DELAY / 2);
        cx.run_until_parked();
        view.read_with(cx, |view, _| assert!(view.server_search.query.is_empty()));
        cx.executor().advance_clock(SERVER_SEARCH_DELAY);
        cx.run_until_parked();
        view.update(cx, |view, cx| {
            assert_eq!(view.server_search.text, "nothing like it");
            assert!(!view.searching_servers(), "no account is running");
            view.server_search.waiting.insert(7);
            assert!(view.searching_servers());
            let status = view.sync_status_text(Language::English).unwrap();
            assert_eq!(status, Key::StatusSearchingServers.tr(Language::English));
            let answer = |text: &str| SyncEvent::SearchFound {
                account_id: 7,
                text: text.into(),
                message_ids: vec![ids[1]],
            };
            view.on_sync_event(answer("nothing"), cx);
            assert!(view.list_ids().is_empty());
            view.on_sync_event(answer("nothing like it"), cx);
            assert_eq!(view.list_ids(), [ids[1]]);
            assert!(!view.searching_servers());
            // A folder whose mail is still downloading: the results may miss some.
            assert!(!view.search_incomplete());
            let account = view.store.state().accounts[0].id;
            view.store
                .database()
                .upsert_remote_folder(account, "user:Big", "Big", "Big", None)
                .unwrap();
            view.store.refresh_accounts();
            // Started (its job not run): connecting.
            let config = mail_core::AccountConfig {
                auth: mail_core::AuthKind::Password,
                ..mail_core::AccountConfig::default()
            };
            let connector =
                crate::mail_service::connector_for(&config.to_json(), b"pw", |_| {}).unwrap();
            let _job = view
                .mail
                .as_mut()
                .unwrap()
                .start_account(account, connector);
            assert!(view.search_incomplete());
            let status = view.sync_status_text(Language::English).unwrap();
            assert_eq!(status, Key::StatusSearchIncomplete.tr(Language::English));
            // Too short to ask for.
            view.last_search_query = "ab".into();
            view.server_search = ServerSearch::default();
            view.search_servers();
            assert!(view.server_search.query.is_empty());
        });
    }

    #[test]
    fn a_subfolder_is_searched_with_either_delimiter() {
        let (_dir, mut view) = test_view();
        let (account, _, id) = view_with_custom_folder(&mut view);
        let path = storage::user_folder_path("ThinkSoft/Pendências");
        view.store
            .database()
            .upsert_remote_folder(account, &path, "ThinkSoft/Pendências", "x", None)
            .unwrap();
        view.store
            .database()
            .conn()
            .execute(
                "UPDATE messages SET folders_csv = ?1 WHERE id = ?2",
                rusqlite::params![format!(",{path},"), id],
            )
            .unwrap();
        let folders = view.store.database().list_folders(account).unwrap();
        view.store.state_mut().folders.insert(account, folders);
        for query in ["thinksoft/pendencias: ", "thinksoft.pendencias: "] {
            assert_eq!(search(&mut view, query), [id], "{query}");
        }
        assert_eq!(
            search_scope::scope_prefix("ThinkSoft/Pendências").as_deref(),
            Some("thinksoft/pendencias: ")
        );
        // Without a delimiter, the levels don't run together.
        assert!(view.folders_of_slug("thinksoftpendencias").is_empty());
    }

    #[test]
    fn a_starred_scope_leaves_out_the_trash_with_or_without_text() {
        let (_dir, mut view) = test_view();
        let id = view.list_messages[0].id;
        mail_actions::set_starred(view.store.database(), id, true).unwrap();
        let email = view
            .store
            .database()
            .get_message(id)
            .unwrap()
            .unwrap()
            .sender_email;
        assert!(search(&mut view, &format!("starred: {email}")).contains(&id));
        mail_actions::trash(view.store.database(), id).unwrap();
        assert!(!search(&mut view, "starred: ").contains(&id));
        assert!(!search(&mut view, &format!("starred: {email}")).contains(&id));
    }

    #[test]
    fn a_word_that_names_no_folder_is_just_text() {
        let (_dir, mut view) = test_view();
        assert_eq!(view.folders_of_slug("re"), Vec::<String>::new());
        assert!(search(&mut view, "re: nothing like this").is_empty());
        assert_eq!(view.list_folder(), None);
    }

    #[test]
    fn a_folder_name_must_be_new_to_the_account() {
        let folders = [folder(&storage::user_folder_path("Work"), "Work")];
        assert!(matches!(
            folder_name_problem("", None, &folders, None, &[]),
            Some(Key::FolderNameEmpty)
        ));
        assert!(matches!(
            folder_name_problem("a/b", None, &folders, None, &[]),
            Some(Key::FolderNameSlash)
        ));
        assert!(matches!(
            folder_name_problem("WORK", None, &folders, None, &[]),
            Some(Key::FolderNameTaken)
        ));
        assert!(folder_name_problem("Home", None, &folders, None, &[]).is_none());
        // The server's delimiter would make two levels of it.
        let dot = [".".to_string()];
        assert!(matches!(
            folder_name_problem("v1.2", None, &folders, None, &dot),
            Some(Key::FolderNameSlash)
        ));
        assert!(folder_name_problem("v1.2", None, &folders, None, &[]).is_none());
        // A system folder's name would make it that folder, at the top but not deeper in.
        let with_trash = [
            folder(&storage::user_folder_path("Work"), "Work"),
            folder(storage::system::TRASH, ""),
        ];
        assert!(matches!(
            folder_name_problem("Lixeira", None, &with_trash, None, &[]),
            Some(Key::FolderNameReserved)
        ));
        assert!(folder_name_problem("Lixeira", Some("Home"), &with_trash, None, &[]).is_none());
        // With no Trash yet, this is how the account gets one.
        assert!(folder_name_problem("Lixeira", None, &folders, None, &[]).is_none());
        // What never shows as a folder of its own is refused either way.
        assert!(matches!(
            folder_name_problem("Inbox", None, &folders, None, &[]),
            Some(Key::FolderNameReserved)
        ));
        // Inside another folder, the same name is another folder.
        assert!(folder_name_problem("Work", Some("Home"), &folders, None, &[]).is_none());
        // Renaming a folder may change only its case.
        let path = storage::user_folder_path("Work");
        assert!(folder_name_problem("WORK", None, &folders, Some(&path), &[]).is_none());
    }

    #[test]
    fn a_mailbox_that_is_gone_gives_way_to_the_inbox() {
        let (_dir, mut view) = test_view();
        let account = view.store.state().accounts[0].id;
        let gone = Selection::Mailbox {
            account_id: account,
            folder_path: storage::user_folder_path("Gone"),
        };
        view.selected_mailbox = gone.clone();
        view.pre_search_mailbox = Some(gone);
        view.reload_from_database();
        let inbox = Selection::Global(GlobalMailbox::Inbox);
        assert_eq!(view.selected_mailbox, inbox);
        assert_eq!(view.pre_search_mailbox, Some(inbox));
    }

    #[test]
    fn what_is_open_follows_a_rename_of_it_or_of_its_parent() {
        let (_dir, mut view) = test_view();
        let shown = |path: &str| Selection::Mailbox {
            account_id: 1,
            folder_path: path.to_string(),
        };
        for (open, after) in [
            ("user:Work", "user:Job"),
            ("user:Work/Acme", "user:Job/Acme"),
            ("user:Work 2", "user:Work 2"),
            ("sys:inbox", "sys:inbox"),
        ] {
            view.selected_mailbox = shown(open);
            view.pre_search_mailbox = Some(shown(open));
            view.follow_folder_rename(1, "user:Work", "user:Job");
            assert_eq!(view.selected_mailbox, shown(after), "{open}");
            assert_eq!(view.pre_search_mailbox, Some(shown(after)), "{open}");
            // Another account's folder of that name stays.
            view.selected_mailbox = shown(open);
            view.follow_folder_rename(2, "user:Work", "user:Job");
            assert_eq!(view.selected_mailbox, shown(open));
        }
    }

    #[gpui::test]
    fn right_clicking_a_mailbox_opens_its_menu_and_keys_answer_the_dialog(
        cx: &mut gpui::TestAppContext,
    ) {
        let dir = tempfile::tempdir().expect("tempdir");
        let (view, _, cx) = row_menu_window(&dir, 0, cx);
        let account = view.update(cx, |view, cx| {
            let (account, _, _) = view_with_custom_folder(view);
            cx.notify();
            account
        });
        cx.run_until_parked();
        let right_click = |selector: &'static str, cx: &mut gpui::VisualTestContext| {
            let row = cx.debug_bounds(selector).expect("the row").center();
            cx.simulate_mouse_down(row, MouseButton::Right, Default::default());
            cx.simulate_mouse_up(row, MouseButton::Right, Default::default());
            cx.run_until_parked();
        };
        let path = storage::user_folder_path("Minha Pasta!");
        right_click("sidebar-folder-user:Minha Pasta!", cx);
        view.read_with(cx, |view, _| {
            let menu = view.folder_menu.as_ref().expect("the menu");
            assert_eq!(menu.account_id, Some(account));
            assert_eq!(menu.path, path);
        });
        // A click outside closes it.
        cx.simulate_click(point(px(900.0), px(500.0)), Default::default());
        cx.run_until_parked();
        view.read_with(cx, |view, _| assert!(view.folder_menu.is_none()));

        right_click("sidebar-global-0", cx);
        view.read_with(cx, |view, _| {
            assert_eq!(view.folder_menu.as_ref().unwrap().account_id, None);
        });
        cx.simulate_click(point(px(900.0), px(500.0)), Default::default());
        cx.run_until_parked();

        // Typing goes to the dialog, Enter confirms and Escape cancels.
        view.update_in(cx, |view, window, cx| {
            let kind = FolderDialogKind::Create { parent_path: None };
            view.open_folder_dialog(account, kind, None, "", window, cx);
        });
        cx.run_until_parked();
        cx.simulate_input("Typed");
        cx.simulate_keystrokes("enter");
        cx.run_until_parked();
        view.read_with(cx, |view, _| {
            assert!(view.folder_dialog.is_none());
            let folders = view.store.database().list_folders(account).unwrap();
            assert!(folders.iter().any(|f| f.display_name == "Typed"));
        });
        view.update_in(cx, |view, window, cx| {
            let kind = FolderDialogKind::Create { parent_path: None };
            view.open_folder_dialog(account, kind, None, "", window, cx);
        });
        cx.run_until_parked();
        // Modal: the palette stays shut behind it.
        view.update_in(cx, |view, window, cx| {
            view.toggle_command_palette(window, cx)
        });
        view.read_with(cx, |view, _| {
            assert!(!view.command_palette.as_ref().is_some_and(|p| p.open));
        });
        cx.simulate_keystrokes("escape");
        cx.run_until_parked();
        view.read_with(cx, |view, _| assert!(view.folder_dialog.is_none()));
    }

    #[gpui::test]
    fn the_folder_menu_searches_creates_renames_and_deletes(cx: &mut gpui::TestAppContext) {
        let dir = tempfile::tempdir().expect("tempdir");
        let (view, _, cx) = row_menu_window(&dir, 0, cx);
        let (account, path) = view.update(cx, |view, _| {
            let (account, path, _) = view_with_custom_folder(view);
            (account, path)
        });
        let names = |view: &gpui::Entity<RootView>, cx: &mut gpui::VisualTestContext| {
            view.read_with(cx, |view, _| {
                view.store
                    .database()
                    .list_folders(account)
                    .unwrap()
                    .into_iter()
                    .map(|f| f.display_name)
                    .collect::<Vec<_>>()
            })
        };

        // Search: the prefix in the field, the caret after it, the field focused.
        view.update_in(cx, |view, window, cx| {
            view.search_for("minha-pasta: ", window, cx);
        });
        cx.run_until_parked();
        view.update_in(cx, |view, window, cx| {
            assert!(view.search_input_focused(window, cx));
            assert_eq!(view.search_query(cx), "minha-pasta: ");
            view.clear_search(cx);
        });

        // New: the dialog refuses a name already taken, and stays.
        view.update_in(cx, |view, window, cx| {
            let kind = FolderDialogKind::Create { parent_path: None };
            view.open_folder_dialog(account, kind, None, "Minha Pasta!", window, cx);
            view.submit_folder_dialog(cx);
            assert!(matches!(
                view.folder_dialog.as_ref().unwrap().error,
                Some(Key::FolderNameTaken)
            ));
            let input = view.folder_dialog.as_ref().unwrap().input.clone();
            input.update(cx, |input, cx| input.set_content("Nova", cx));
            view.submit_folder_dialog(cx);
            assert!(view.folder_dialog.is_none());
        });
        assert!(names(&view, cx).contains(&"Nova".to_string()));

        // Rename: what is open follows the new name.
        view.update_in(cx, |view, window, cx| {
            view.selected_mailbox = Selection::Mailbox {
                account_id: account,
                folder_path: path.clone(),
            };
            let kind = FolderDialogKind::Rename { path: path.clone() };
            view.open_folder_dialog(account, kind, None, "Minha Pasta!", window, cx);
            let input = view.folder_dialog.as_ref().unwrap().input.clone();
            input.update(cx, |input, cx| input.set_content("Outra", cx));
            view.submit_folder_dialog(cx);
            assert_eq!(
                view.selected_mailbox,
                Selection::Mailbox {
                    account_id: account,
                    folder_path: storage::user_folder_path("Outra"),
                }
            );
        });
        assert!(names(&view, cx).contains(&"Outra".to_string()));

        // A subfolder: only its own name is asked for, and it goes in its parent.
        view.update_in(cx, |view, window, cx| {
            let parent = storage::user_folder_path("Outra");
            let kind = FolderDialogKind::Create {
                parent_path: Some(parent.clone()),
            };
            view.open_folder_dialog(account, kind, Some("Outra".to_string()), "", window, cx);
            let input = view.folder_dialog.as_ref().unwrap().input.clone();
            input.update(cx, |input, cx| input.set_content("Filha", cx));
            view.submit_folder_dialog(cx);
            assert!(view.folder_dialog.is_none());

            let path = storage::user_folder_path("Outra/Filha");
            let kind = FolderDialogKind::Rename { path };
            view.open_folder_dialog(
                account,
                kind,
                Some("Outra".to_string()),
                "Filha",
                window,
                cx,
            );
            let input = view.folder_dialog.as_ref().unwrap().input.clone();
            assert_eq!(input.read(cx).content().as_ref(), "Filha");
            input.update(cx, |input, cx| input.set_content("Neta", cx));
            view.submit_folder_dialog(cx);
        });
        assert!(names(&view, cx).contains(&"Outra/Neta".to_string()));

        // Delete: the Inbox takes over from what was open.
        view.update(cx, |view, cx| {
            view.delete_folder(account, &storage::user_folder_path("Outra"), cx);
            assert_eq!(
                view.selected_mailbox,
                Selection::Global(GlobalMailbox::Inbox)
            );
        });
    }

    #[test]
    fn the_sidebar_marks_nothing_during_a_search() {
        let (_dir, mut view) = test_view();
        let inbox = Selection::Global(GlobalMailbox::Inbox);
        view.selected_mailbox = inbox.clone();
        assert!(view.sidebar_shows_selected(&inbox));
        assert!(!view.sidebar_shows_selected(&Selection::Global(GlobalMailbox::Sent)));
        view.last_search_query = "anything".to_string();
        assert!(!view.sidebar_shows_selected(&inbox));
        view.last_search_query.clear();
        assert!(view.sidebar_shows_selected(&inbox));
    }

    #[test]
    fn the_list_shows_a_folder_unless_it_is_a_search() {
        let (_dir, mut view) = test_view();
        view.selected_mailbox = Selection::Global(GlobalMailbox::Inbox);
        assert_eq!(view.list_folder().as_deref(), Some(storage::system::INBOX));
        view.selected_mailbox = Selection::Mailbox {
            account_id: 1,
            folder_path: storage::system::INBOX.to_string(),
        };
        assert_eq!(view.list_folder().as_deref(), Some(storage::system::INBOX));
        view.last_search_query = "anything".to_string();
        assert_eq!(view.list_folder(), None);
    }

    #[test]
    fn command_context_reflects_trash_state() {
        let (_dir, mut view) = test_view();
        let id = view.selected_message_id.unwrap();
        view.store.database().move_message_to_trash(id).unwrap();
        view.reload_selected_detail();
        let ctx = view.command_context();
        assert!(commands::command_enabled(&CommandId::MessageRestore, &ctx));
        assert!(!commands::command_enabled(&CommandId::MessageDelete, &ctx));
    }

    #[test]
    fn opening_a_mailbox_syncs_its_server_folders_but_the_inbox() {
        use storage::system;
        let remote = |id: i64, account_id: i64, path: &str| storage::Folder {
            id,
            account_id,
            remote_name: Some(path.into()),
            ..folder(path, "")
        };
        let folders = HashMap::from([
            (
                1,
                vec![
                    remote(10, 1, system::INBOX),
                    remote(11, 1, system::SENT),
                    remote(12, 1, "user:Projects"),
                    folder(system::FLAGGED, ""),
                ],
            ),
            (
                2,
                vec![remote(20, 2, system::INBOX), remote(21, 2, system::SENT)],
            ),
            // A local account: nothing on a server.
            (3, vec![folder(system::SENT, "")]),
        ]);
        let sync = |selection| folders_to_sync(&selection, &folders);
        assert_eq!(
            sync(Selection::Global(GlobalMailbox::Sent)),
            vec![(1, 11), (2, 21)]
        );
        assert_eq!(
            sync(Selection::Mailbox {
                account_id: 1,
                folder_path: "user:Projects".into()
            }),
            vec![(1, 12)]
        );
        assert!(sync(Selection::Global(GlobalMailbox::Inbox)).is_empty());
        assert!(sync(Selection::Global(GlobalMailbox::Flagged)).is_empty());
        assert!(sync(Selection::Mailbox {
            account_id: 2,
            folder_path: "user:Projects".into()
        })
        .is_empty());
    }

    #[test]
    fn a_mailbox_lists_the_server_folders_behind_it_inbox_included() {
        use storage::system;
        let remote = |id: i64, account_id: i64, path: &str| storage::Folder {
            id,
            account_id,
            remote_name: Some(path.into()),
            ..folder(path, "")
        };
        let folders = HashMap::from([
            (
                1,
                vec![remote(10, 1, system::INBOX), remote(11, 1, system::SENT)],
            ),
            (2, vec![remote(20, 2, system::INBOX)]),
            (3, vec![folder(system::INBOX, "")]),
        ]);
        let ids = |selection: Selection| {
            let mut ids: Vec<i64> = server_folders_of(&selection, &folders)
                .map(|folder| folder.id)
                .collect();
            ids.sort_unstable();
            ids
        };
        assert_eq!(ids(Selection::Global(GlobalMailbox::Inbox)), vec![10, 20]);
        assert_eq!(
            ids(Selection::Mailbox {
                account_id: 1,
                folder_path: system::SENT.into()
            }),
            vec![11]
        );
        assert!(ids(Selection::Mailbox {
            account_id: 3,
            folder_path: system::INBOX.into()
        })
        .is_empty());
    }

    #[test]
    fn coming_to_the_front_checks_an_inbox_not_checked_for_a_minute() {
        let idle = |last_sync| AccountStatus::Idle { last_sync };
        let now = 10_000;
        assert_eq!(
            activation_command(Some(&idle(now - 60)), Some(7), now),
            Some(Command::SyncFolder(7))
        );
        assert_eq!(
            activation_command(Some(&idle(now - 59)), Some(7), now),
            None,
            "just checked"
        );
        assert_eq!(
            activation_command(Some(&idle(0)), None, now),
            None,
            "no server Inbox"
        );
        assert_eq!(activation_command(None, Some(7), now), None, "not running");
        assert_eq!(
            activation_command(Some(&AccountStatus::Connecting), Some(7), now),
            None,
            "already at it"
        );
        let offline = |retry_in_secs| AccountStatus::Offline {
            error: "down".into(),
            retry_in_secs,
        };
        assert_eq!(
            activation_command(Some(&offline(120)), Some(7), now),
            Some(Command::Reconnect),
            "the network may be back"
        );
        assert_eq!(
            activation_command(Some(&offline(8)), Some(7), now),
            None,
            "tries again soon by itself"
        );
        let refused = AccountStatus::AuthFailed { error: "no".into() };
        assert_eq!(activation_command(Some(&refused), Some(7), now), None);
    }

    #[test]
    fn get_mail_reconnects_only_an_account_that_is_not_working() {
        let idle = AccountStatus::Idle { last_sync: 1 };
        assert_eq!(get_mail_command(Some(&idle)), Command::SyncNow);
        assert_eq!(
            get_mail_command(Some(&AccountStatus::Connecting)),
            Command::SyncNow
        );
        let syncing = AccountStatus::Syncing {
            folder: "INBOX".into(),
            done: 1,
            total: 2,
        };
        assert_eq!(get_mail_command(Some(&syncing)), Command::SyncNow);
        let offline = AccountStatus::Offline {
            error: "down".into(),
            retry_in_secs: 60,
        };
        assert_eq!(get_mail_command(Some(&offline)), Command::Reconnect);
        let failed = AccountStatus::AuthFailed { error: "no".into() };
        assert_eq!(get_mail_command(Some(&failed)), Command::Reconnect);
        let error = AccountStatus::Error { error: "x".into() };
        assert_eq!(get_mail_command(Some(&error)), Command::Reconnect);
        assert_eq!(get_mail_command(None), Command::Reconnect);
    }

    #[test]
    fn a_folder_downloads_only_while_its_account_is_at_work() {
        let idle = AccountStatus::Idle { last_sync: 1 };
        let syncing = AccountStatus::Syncing {
            folder: "INBOX".into(),
            done: 0,
            total: 5,
        };
        assert!(folder_downloading(true, Some(&AccountStatus::Connecting)));
        assert!(folder_downloading(true, Some(&syncing)));
        assert!(
            folder_downloading(true, Some(&idle)),
            "the background pass goes on"
        );
        assert!(!folder_downloading(false, Some(&syncing)), "already synced");
        assert!(!folder_downloading(true, None), "no worker");
        let offline = AccountStatus::Offline {
            error: "down".into(),
            retry_in_secs: 30,
        };
        assert!(!folder_downloading(true, Some(&offline)));
        let failed = AccountStatus::AuthFailed { error: "no".into() };
        assert!(!folder_downloading(true, Some(&failed)));
    }

    fn folder(path: &str, display_name: &str) -> storage::Folder {
        storage::Folder {
            id: 0,
            account_id: 1,
            path: path.into(),
            display_name: display_name.into(),
            remote_name: None,
            role: None,
        }
    }

    #[test]
    fn search_results_go_by_star_then_by_the_first_folder_they_are_in() {
        use storage::system;
        let key = |starred, folders: &[&str]| {
            search_result_key(starred, &format!(",{},", folders.join(",")))
        };
        let mut order = [
            key(false, &["user:zeta"]),
            key(false, &[system::TRASH]),
            key(false, &["user:Alpha"]),
            key(false, &[system::ARCHIVE, system::INBOX]),
            key(false, &[system::SENT]),
            key(true, &["user:zeta"]),
        ];
        let expected = [
            key(true, &[system::ARCHIVE]),
            key(false, &[system::INBOX]),
            key(false, &[system::SENT]),
            key(false, &[system::TRASH]),
            key(false, &["user:Alpha"]),
            key(false, &["user:zeta"]),
        ];
        order.sort();
        assert_eq!(order, expected);
        // Flagged isn't a folder for what has no star left, and the Trash takes the star's
        // place at the top.
        assert_eq!(
            key(false, &[system::FLAGGED, "user:zeta"]),
            key(false, &["user:zeta"]),
        );
        assert_eq!(key(true, &[system::TRASH]), key(false, &[system::TRASH]));
        assert!(search_result_key(false, ",,") > key(false, &["user:zeta"]));
        // A subfolder right after its parent, as in the sidebar.
        let mut order = [
            key(false, &["user:work 2"]),
            key(false, &["user:work/acme"]),
            key(false, &["user:work"]),
        ];
        order.sort();
        assert_eq!(
            order,
            [
                key(false, &["user:work"]),
                key(false, &["user:work/acme"]),
                key(false, &["user:work 2"]),
            ]
        );
    }

    #[test]
    fn search_lists_each_folder_of_every_account_in_turn_newest_first() {
        use storage::system;
        let (_dir, mut view) = test_view();
        let ids = view.list_ids();
        let (first_account, other) = view
            .store
            .database()
            .list_accounts()
            .map(|accounts| (accounts[0].id, accounts[accounts.len() - 1].id))
            .unwrap();
        let place = |view: &RootView, id: i64, account: i64, folder: &str, date: i64| {
            view.store
                .database()
                .conn()
                .execute(
                    "UPDATE messages SET account_id = ?1, folders_csv = ?2, date_ts = ?3,
                            sender_email = 'same@sender.test',
                            search_text = 'same@sender.test'
                     WHERE id = ?4",
                    rusqlite::params![account, format!(",{folder},"), date, id],
                )
                .unwrap();
        };
        for id in &ids[..4] {
            view.store
                .database()
                .conn()
                .execute("UPDATE messages SET starred = 0 WHERE id = ?1", [id])
                .unwrap();
        }
        // The newest of all is in a later folder.
        place(&view, ids[0], first_account, system::ARCHIVE, 900);
        place(&view, ids[1], first_account, system::INBOX, 100);
        place(&view, ids[2], other, system::INBOX, 200);
        place(&view, ids[3], other, system::ARCHIVE, 300);
        view.last_search_query = "same@sender.test".to_string();
        view.reload_message_list();
        assert_eq!(view.list_ids(), [ids[2], ids[1], ids[0], ids[3]]);

        // A star brings it to the top, whatever its folder.
        view.store
            .database()
            .conn()
            .execute("UPDATE messages SET starred = 1 WHERE id = ?1", [ids[3]])
            .unwrap();
        view.reload_message_list();
        assert_eq!(view.list_ids(), [ids[3], ids[2], ids[1], ids[0]]);
    }

    #[test]
    fn subfolders_come_right_after_their_parent() {
        let folders = [
            "Work 2",
            "Work/Zeta",
            "Work",
            "work/Alpha/Deep",
            "Zebra",
            "work/Alpha",
        ]
        .map(|name| folder(&storage::user_folder_path(name), name))
        .to_vec();
        let names: Vec<_> = sidebar_ordered(folders)
            .into_iter()
            .map(|folder| folder.display_name)
            .collect();
        assert_eq!(
            names,
            [
                "Work",
                "work/Alpha",
                "work/Alpha/Deep",
                "Work/Zeta",
                "Work 2",
                "Zebra"
            ]
        );
    }

    #[test]
    fn a_subfolder_shows_its_own_name_under_its_parent() {
        let names: HashSet<&str> = ["Work", "Work/Acme", "Work/Acme/2026", "[Gmail]/Saved/Old"]
            .into_iter()
            .collect();
        assert_eq!(folder_tree_position("Work", &names), (0, "Work"));
        assert_eq!(folder_tree_position("Work/Acme", &names), (1, "Acme"));
        assert_eq!(folder_tree_position("Work/Acme/2026", &names), (2, "2026"));
        // A level with no row of its own stays in the name.
        assert_eq!(
            folder_tree_position("Work/Gone/Deep", &names),
            (1, "Gone/Deep")
        );
        assert_eq!(
            folder_tree_position("[Gmail]/Saved/Old", &names),
            (0, "[Gmail]/Saved/Old")
        );
        // A system folder has no name of its own yet.
        assert_eq!(folder_tree_position("", &names), (0, ""));
    }

    #[test]
    fn sidebar_orders_system_folders_then_user_folders_alphabetically() {
        use storage::system;
        let folders = vec![
            folder("user:zeta", "zeta"),
            folder(system::TRASH, ""),
            folder("user:Alpha", "Alpha"),
            folder(system::SENT, ""),
            folder(system::INBOX, ""),
            folder("user:beta", "beta"),
            folder(system::JUNK, ""),
            folder(system::ARCHIVE, ""),
            folder(system::DRAFTS, ""),
        ];
        let paths: Vec<_> = sidebar_ordered(folders)
            .into_iter()
            .map(|folder| folder.path)
            .collect();
        assert_eq!(
            paths,
            [
                system::INBOX,
                system::DRAFTS,
                system::SENT,
                system::ARCHIVE,
                system::JUNK,
                system::TRASH,
                "user:Alpha",
                "user:beta",
                "user:zeta",
            ]
        );
        assert_eq!(system_folder_rank(system::INBOX), Some(0));
        assert_eq!(system_folder_rank("user:Inbox"), None);
    }

    #[test]
    fn adjacent_index_clamps_and_starts_from_the_ends() {
        assert_eq!(adjacent_index(None, 0, 1), None);
        assert_eq!(adjacent_index(None, 5, 1), Some(0));
        assert_eq!(adjacent_index(None, 5, -1), Some(4));
        assert_eq!(adjacent_index(Some(2), 5, 1), Some(3));
        assert_eq!(adjacent_index(Some(2), 5, -1), Some(1));
        assert_eq!(adjacent_index(Some(4), 5, 1), Some(4));
        assert_eq!(adjacent_index(Some(0), 5, -1), Some(0));
        assert_eq!(adjacent_index(Some(9), 5, 1), Some(4));
    }

    #[test]
    fn keyboard_selection_moves_through_the_list() {
        let (_dir, mut view) = test_view();
        assert!(view.list_messages.len() > 2);
        view.clear_message_selection();
        assert!(view.select_adjacent_message(1));
        assert_eq!(view.selected_message_id, Some(view.list_messages[0].id));
        // Already at the top: moving up does nothing.
        assert!(!view.select_adjacent_message(-1));
        assert!(view.select_adjacent_message(1));
        assert_eq!(view.selected_message_id, Some(view.list_messages[1].id));
        view.reveal_selected_message();
        let last = view.list_messages.len() - 1;
        view.selected_message_id = Some(view.list_messages[last].id);
        assert!(!view.select_adjacent_message(1));
    }

    #[test]
    fn attachments_follow_the_selected_message_body() {
        let (_dir, mut view) = test_view();
        let id = view.selected_message_id.expect("seed selects a message");
        let attachment = |part_index: u32, name: &str, inline: bool| storage::NewAttachment {
            part_index,
            filename: name.into(),
            mime_type: "application/pdf".into(),
            size: 2048,
            content_id: None,
            inline,
        };
        view.store
            .database()
            .store_body(
                id,
                b"raw",
                "body",
                "text",
                "body",
                "body",
                &[
                    attachment(2, "a.pdf", false),
                    attachment(3, "logo.png", true),
                ],
            )
            .unwrap();
        view.reload_selected_detail();
        let names: Vec<_> = view
            .attachments
            .iter()
            .map(|attachment| attachment.filename.as_str())
            .collect();
        assert_eq!(names, ["a.pdf"]);

        // Headers-only bodies show no chips (they appear on BodyReady).
        let mut detail = view.selected_detail.clone().unwrap();
        detail.body_state = storage::BODY_STATE_HEADERS;
        assert!(visible_attachments(view.store.database(), Some(&detail)).is_empty());
        assert!(visible_attachments(view.store.database(), None).is_empty());

        view.clear_message_selection();
        assert!(view.attachments.is_empty());
        assert!(view.attachment_menu.is_none());
    }

    fn outgoing_row(raw: Vec<u8>, recipients: &[&str], state: OutgoingState) -> OutgoingRow {
        OutgoingRow {
            id: 42,
            account_id: 7,
            sender: "me@example.com".into(),
            recipients: recipients.iter().map(|r| r.to_string()).collect(),
            raw,
            message_id_hdr: None,
            attempts: 3,
            last_error: Some("  550 mailbox unavailable ".into()),
            created_at: 0,
            state,
            next_attempt_at: 0,
            deferrals: 0,
        }
    }

    #[test]
    fn unsent_item_summarizes_the_row() {
        let row = outgoing_row(
            Vec::new(),
            &["a@x.com", "b@y.com"],
            OutgoingState::MaybeSent,
        );
        let item = unsent_item(&row, "Hello".into());
        assert_eq!(
            item,
            UnsentItem {
                id: 42,
                account_id: 7,
                subject: "Hello".into(),
                recipients: "a@x.com, b@y.com".into(),
                error: Some("550 mailbox unavailable".into()),
                maybe_sent: true,
                retrying: false,
                scheduled_at: None,
            }
        );
        let mut row = outgoing_row(Vec::new(), &[], OutgoingState::Failed);
        row.last_error = Some("   ".into());
        let item = unsent_item(&row, String::new());
        assert_eq!(item.error, None);
        assert!(!item.maybe_sent);
        assert!(!item.retrying);
    }

    #[test]
    fn compose_init_from_outgoing_restores_the_draft() {
        let draft = Draft {
            from: Address::new(Some("Me"), "me@example.com"),
            to: vec![Address::new(Some("Ana"), "ana@x.com")],
            cc: vec![Address::new(None::<String>, "bob@y.com")],
            bcc: vec![Address::new(None::<String>, "hidden@z.com")],
            subject: "Report".into(),
            text: "See attached.".into(),
            in_reply_to: Some("orig@x.com".into()),
            references: vec!["orig@x.com".into()],
            attachments: vec![mail_core::OutgoingAttachment {
                filename: "a.txt".into(),
                mime_type: "text/plain".into(),
                data: b"hello".to_vec(),
            }],
            ..Draft::default()
        };
        let raw = mail_core::build_message(&draft, "id@example.com", 0);
        let recipients = mail_core::envelope_recipients(&draft);
        let recipients: Vec<&str> = recipients.iter().map(String::as_str).collect();
        let row = outgoing_row(raw, &recipients, OutgoingState::Failed);
        let parsed = mail_core::parse_message(&row.raw).unwrap();
        let init = compose_init_from_outgoing(&row, &parsed);
        assert_eq!(init.account_id, Some(7));
        assert_eq!(init.replaces_outgoing, Some(42));
        let emails = |list: &[Address]| -> Vec<String> {
            list.iter().map(|address| address.email.clone()).collect()
        };
        assert_eq!(emails(&init.draft.to), ["ana@x.com"]);
        assert_eq!(emails(&init.draft.cc), ["bob@y.com"]);
        assert_eq!(emails(&init.draft.bcc), ["hidden@z.com"]);
        assert_eq!(init.draft.from.email, "me@example.com");
        assert_eq!(init.draft.subject, "Report");
        assert_eq!(init.body.as_ref().unwrap().text, "See attached.");
        assert_eq!(init.draft.in_reply_to.as_deref(), Some("orig@x.com"));
        assert_eq!(init.draft.attachments.len(), 1);
        assert_eq!(init.draft.attachments[0].filename, "a.txt");
        assert_eq!(init.draft.attachments[0].data, b"hello");
    }

    #[test]
    fn a_failed_read_of_the_signatures_is_tried_again() {
        let (_dir, view) = test_view();
        let id = view.store.database().create_signature("Ann", "{}").unwrap();
        view.store
            .database()
            .conn()
            .execute_batch("ALTER TABLE signatures RENAME TO hidden;")
            .unwrap();
        assert!(view.signatures().is_empty());
        view.store
            .database()
            .conn()
            .execute_batch("ALTER TABLE hidden RENAME TO signatures;")
            .unwrap();
        let ids: Vec<i64> = view.signatures().iter().map(|entry| entry.id).collect();
        assert_eq!(ids, [id]);
    }

    #[test]
    fn editing_an_unsent_message_keeps_the_images_of_its_body() {
        let draft = Draft {
            from: Address::new(Some("Me"), "me@example.com"),
            to: vec![Address::new(None::<String>, "ana@x.com")],
            text: "Hi\n\nAnn".into(),
            html: Some("<div>Hi</div><div><img src=\"cid:ii_1@bgmail\"></div>".into()),
            inline_images: vec![mail_core::OutgoingInlineImage {
                content_id: "ii_1@bgmail".into(),
                filename: "logo.png".into(),
                mime_type: "image/png".into(),
                data: vec![1, 2, 3],
            }],
            ..Draft::default()
        };
        let raw = mail_core::build_message(&draft, "id@example.com", 0);
        let row = outgoing_row(raw, &["ana@x.com"], OutgoingState::Failed);
        let parsed = mail_core::parse_message(&row.raw).unwrap();
        let init = compose_init_from_outgoing(&row, &parsed);
        assert_eq!(init.draft.attachments.len(), 1);
        assert_eq!(init.draft.attachments[0].filename, "logo.png");
        assert_eq!(init.draft.attachments[0].data, [1, 2, 3]);
        assert_eq!(init.signature, None);
        assert!(!init.quote_in_editor, "nothing quoted to sign above");

        let reply = Draft {
            text: "Hi\n\nOn Mon, Zoe wrote:\n> Hello".into(),
            html: None,
            in_reply_to: Some("orig@x.com".into()),
            ..draft
        };
        let raw = mail_core::build_message(&reply, "id@example.com", 0);
        let row = outgoing_row(raw, &["ana@x.com"], OutgoingState::Failed);
        let parsed = mail_core::parse_message(&row.raw).unwrap();
        assert!(compose_init_from_outgoing(&row, &parsed).quote_in_editor);
        // A new message quoting something of its own isn't a reply.
        let own = Draft {
            text: "Here is the log:\n> error 42".into(),
            in_reply_to: None,
            ..reply
        };
        let raw = mail_core::build_message(&own, "id@example.com", 0);
        let row = outgoing_row(raw, &["ana@x.com"], OutgoingState::Failed);
        let parsed = mail_core::parse_message(&row.raw).unwrap();
        assert!(!compose_init_from_outgoing(&row, &parsed).quote_in_editor);
    }

    #[test]
    fn removing_an_account_hides_it_until_reload_clears_it() {
        let (_dir, mut view) = test_view();
        let account_id = view.store.state().accounts[0].id;
        let before = view.store.state().accounts.len();
        view.store.hide_account(account_id);
        view.reload_from_database();
        assert_eq!(view.store.state().accounts.len(), before - 1);
        assert!(!view.store.state().folders.contains_key(&account_id));
        assert!(view
            .list_messages
            .iter()
            .all(|message| message.account_id != account_id));
        view.store.unhide_account(account_id);
        view.reload_from_database();
        assert_eq!(view.store.state().accounts.len(), before);
    }
}
