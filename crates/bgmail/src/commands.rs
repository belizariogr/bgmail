//! Catalog of application commands and their availability rules.

use std::collections::HashMap;

use gpui::SharedString;
use storage::{
    is_manual_move_destination_forbidden, message_has_folder, system, Folder, MessageDetail,
};

use crate::data::MailboxKind;
use crate::locale::{Key, Language};
use crate::shortcuts;
use ui::IconName;

/// Identifies a command shown in the palette or menus.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub enum CommandId {
    ComposeNew,
    OpenSettings,
    ToggleSidebar,
    MessageDelete,
    MessageDeletePermanent,
    MessageRestore,
    MessageArchive,
    MessageMarkJunk,
    MessageToggleFlag,
    MessagePrint,
    MessageSave,
    MessageViewSource,
    MessageFindFromSender,
    MessageFilterLike,
    /// Mutes the sender's new-mail alerts, or always allows them when muted.
    MessageToggleSenderAlerts,
    MessageToggleRead,
    MessageReply,
    MessageReplyAll,
    MessageForward,
    SyncNow,
    Undo,
    MoveToFolder(SharedString),
}

/// What the commands need to know about a multiple selection.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct BulkSelection {
    pub account_ids: Vec<i64>,
    pub has_unread: bool,
    pub all_starred: bool,
    /// Some row is only in Sent: the selection can't be moved.
    pub any_sent_only: bool,
}

/// Snapshot of UI state used to decide which commands are available.
#[derive(Debug, Clone, Default)]
pub struct CommandContext {
    pub selected_message_id: Option<i64>,
    pub message_detail: Option<MessageDetail>,
    pub folders_by_account: HashMap<i64, Vec<Folder>>,
    /// Several list rows are selected: only actions that work on all of them
    /// are available.
    pub bulk: Option<BulkSelection>,
    /// Something the user did can be undone.
    pub can_undo: bool,
    /// The list shows the Trash, where trashing means deleting for good.
    pub list_in_trash: bool,
    /// The list shows Sent, whose items can't leave it.
    pub list_in_sent: bool,
    /// The folder the list shows, in one account or in all of them, which is no place
    /// to move its rows to. `None` for a search, whose results span folders.
    pub list_folder: Option<String>,
    /// The sender of the message has their new-mail alerts muted.
    pub sender_muted: bool,
    /// The message is from one of its account's own addresses, which aren't muted.
    pub sender_is_own: bool,
}

impl CommandContext {
    /// Folders every account of a multiple selection has.
    fn bulk_move_targets(
        &self,
        bulk: &BulkSelection,
        language: Language,
    ) -> Vec<(SharedString, SharedString)> {
        let folders_of = |id: &i64| self.folders_by_account.get(id).into_iter().flatten();
        let Some((first, others)) = bulk.account_ids.split_first() else {
            return Vec::new();
        };
        folders_of(first)
            .filter(|folder| !is_manual_move_destination_forbidden(&folder.path))
            .filter(|folder| {
                others
                    .iter()
                    .all(|id| folders_of(id).any(|other| other.path == folder.path))
            })
            .map(|folder| {
                (
                    folder_display_name(folder, language).into(),
                    folder.path.clone().into(),
                )
            })
            .collect()
    }

    /// Whether the action can run on the rows of a bulk selection.
    fn bulk_action_available(&self) -> bool {
        self.bulk.is_some() && !self.list_in_trash
    }

    /// Whether the selection may go to another folder: sent mail is only deleted.
    pub fn selection_movable(&self) -> bool {
        if self.list_in_sent {
            return false;
        }
        match &self.bulk {
            Some(bulk) => !bulk.any_sent_only,
            None => !self
                .message_detail
                .as_ref()
                .is_some_and(|detail| message_only_in_sent(&detail.folders_csv)),
        }
    }

    pub fn message_in_trash(&self) -> bool {
        self.message_detail
            .as_ref()
            .is_some_and(|detail| message_has_folder(&detail.folders_csv, system::TRASH))
    }

    pub fn message_in_junk(&self) -> bool {
        self.message_detail
            .as_ref()
            .is_some_and(|detail| message_has_folder(&detail.folders_csv, system::JUNK))
    }

    /// Whether archiving would change anything. Gmail keeps every message in
    /// All Mail (which maps to Archive), Inbox included, so being there alone
    /// doesn't mean it was archived.
    pub fn message_archivable(&self) -> bool {
        self.message_detail.as_ref().is_some_and(|detail| {
            !message_has_folder(&detail.folders_csv, system::ARCHIVE)
                || message_has_folder(&detail.folders_csv, system::INBOX)
        })
    }

    /// A multiple selection counts as unread while any of its rows is: the
    /// toggle then marks them all read.
    pub fn message_unread(&self) -> bool {
        match &self.bulk {
            Some(bulk) => bulk.has_unread,
            None => self
                .message_detail
                .as_ref()
                .is_some_and(|detail| detail.unread),
        }
    }

    /// A multiple selection counts as starred once all its rows are: until
    /// then the toggle stars them all.
    pub fn message_starred(&self) -> bool {
        match &self.bulk {
            Some(bulk) => bulk.all_starred,
            None => self
                .message_detail
                .as_ref()
                .is_some_and(|detail| detail.starred),
        }
    }

    /// Folders the selected message can move to, as (label, path): none where it
    /// can't move at all, and not the ones it is already in, except Archive, where
    /// Gmail keeps all its mail.
    pub fn move_targets(&self, language: Language) -> Vec<(SharedString, SharedString)> {
        let mut targets = self.targets_of_selection(language);
        targets.retain(|(_, path)| self.list_folder.as_deref() != Some(path.as_ref()));
        targets
    }

    fn targets_of_selection(&self, language: Language) -> Vec<(SharedString, SharedString)> {
        if !command_enabled(&CommandId::MoveToFolder(SharedString::default()), self) {
            return Vec::new();
        }
        if let Some(bulk) = &self.bulk {
            return self.bulk_move_targets(bulk, language);
        }
        let Some(detail) = &self.message_detail else {
            return Vec::new();
        };
        self.folders_by_account
            .get(&detail.account_id)
            .into_iter()
            .flatten()
            .filter(|folder| !is_manual_move_destination_forbidden(&folder.path))
            .filter(|folder| {
                folder.path == system::ARCHIVE
                    || !message_has_folder(&detail.folders_csv, &folder.path)
            })
            .map(|folder| {
                (
                    folder_display_name(folder, language).into(),
                    folder.path.clone().into(),
                )
            })
            .collect()
    }
}

/// One row in the command palette.
#[derive(Debug, Clone)]
pub struct CommandEntry {
    pub id: CommandId,
    pub label: SharedString,
}

/// Mail sent to oneself is also in the Inbox: from there it is received mail, which
/// has to remain archivable like any other.
pub fn message_only_in_sent(folders_csv: &str) -> bool {
    message_has_folder(folders_csv, system::SENT) && !message_has_folder(folders_csv, system::INBOX)
}

/// Localized display name for a storage folder path.
pub fn folder_display_name(folder: &Folder, language: Language) -> String {
    if !folder.display_name.is_empty() {
        return folder.display_name.clone();
    }
    system_folder_label(&folder.path, language)
}

pub fn system_folder_label(path: &str, language: Language) -> String {
    let kind = match path {
        system::INBOX => Some(MailboxKind::Inbox),
        system::DRAFTS => Some(MailboxKind::Drafts),
        system::SENT => Some(MailboxKind::Sent),
        system::JUNK => Some(MailboxKind::Junk),
        system::TRASH => Some(MailboxKind::Trash),
        system::ARCHIVE => Some(MailboxKind::Archive),
        _ => None,
    };
    kind.map(|kind| kind.display_name(language).to_string())
        .unwrap_or_else(|| path.to_string())
}

/// Longest sender name shown in a menu entry: the menu is as wide as its longest entry.
const MENU_SENDER_CHARS: usize = 32;

/// The name a menu calls the sender of `detail` by: the name, or else the address.
fn menu_sender(detail: &MessageDetail) -> String {
    let name = detail.sender.trim();
    let name = if name.is_empty() {
        detail.sender_email.trim()
    } else {
        name
    };
    if name.chars().count() > MENU_SENDER_CHARS {
        let cut: String = name.chars().take(MENU_SENDER_CHARS - 1).collect();
        format!("{}…", cut.trim_end())
    } else {
        name.to_string()
    }
}

fn label_for(id: &CommandId, language: Language, ctx: &CommandContext) -> SharedString {
    let text = match id {
        CommandId::MessageFindFromSender | CommandId::MessageToggleSenderAlerts => {
            let key = match id {
                CommandId::MessageFindFromSender => Key::CommandFindFromSender,
                _ if ctx.sender_muted => Key::CommandNotifySender,
                _ => Key::CommandMuteSender,
            };
            let sender = ctx.message_detail.as_ref().map(menu_sender);
            return key
                .tr(language)
                .replace("{}", sender.as_deref().unwrap_or_default())
                .into();
        }
        CommandId::ComposeNew => Key::ComposeWindowTitle.tr(language),
        CommandId::OpenSettings => Key::SettingsTitle.tr(language),
        CommandId::ToggleSidebar => Key::ToolbarToggleSidebar.tr(language),
        CommandId::MessageDelete => Key::CommandDelete.tr(language),
        CommandId::MessageDeletePermanent => Key::CommandDeletePermanent.tr(language),
        CommandId::MessageRestore => Key::CommandRestore.tr(language),
        CommandId::MessageArchive => Key::CommandArchive.tr(language),
        CommandId::MessageMarkJunk => Key::CommandMarkJunk.tr(language),
        CommandId::MessageToggleFlag if ctx.message_starred() => Key::CommandUnflag.tr(language),
        CommandId::MessageToggleFlag => Key::CommandFlag.tr(language),
        CommandId::MessagePrint => Key::CommandPrint.tr(language),
        CommandId::MessageSave => Key::CommandSaveMessage.tr(language),
        CommandId::MessageFilterLike => Key::CommandFilterLike.tr(language),
        CommandId::MessageViewSource => Key::CommandViewSource.tr(language),
        CommandId::MessageToggleRead if ctx.message_unread() => Key::CommandMarkRead.tr(language),
        CommandId::MessageToggleRead => Key::CommandMarkUnread.tr(language),
        CommandId::MessageReply => Key::ToolbarReply.tr(language),
        CommandId::MessageReplyAll => Key::ToolbarReplyAll.tr(language),
        CommandId::MessageForward => Key::ToolbarForward.tr(language),
        CommandId::SyncNow => Key::CommandSyncNow.tr(language),
        CommandId::Undo => Key::CommandUndo.tr(language),
        CommandId::MoveToFolder(path) => {
            let folder = ctx
                .folders_by_account
                .values()
                .flatten()
                .find(|folder| folder.path == path.as_ref());
            return folder
                .map(|folder| folder_display_name(folder, language))
                .unwrap_or_else(|| path.to_string())
                .into();
        }
    };
    text.into()
}

/// Whether `id` can run in the current context.
pub fn command_enabled(id: &CommandId, ctx: &CommandContext) -> bool {
    match id {
        CommandId::ComposeNew
        | CommandId::OpenSettings
        | CommandId::ToggleSidebar
        | CommandId::SyncNow => true,
        CommandId::Undo => ctx.can_undo,
        CommandId::MessageDelete => {
            ctx.bulk_action_available()
                || (ctx.selected_message_id.is_some() && !ctx.message_in_trash())
        }
        // From any folder, as Thunderbird's Shift+Delete: it asks first.
        CommandId::MessageDeletePermanent => {
            ctx.bulk.is_some() || ctx.selected_message_id.is_some()
        }
        CommandId::MessageRestore => {
            (ctx.bulk.is_some() && ctx.list_in_trash)
                || (ctx.selected_message_id.is_some() && ctx.message_in_trash())
        }
        CommandId::MessageArchive => {
            ctx.selection_movable()
                && (ctx.bulk_action_available()
                    || (ctx.selected_message_id.is_some()
                        && !ctx.message_in_trash()
                        && ctx.message_archivable()))
        }
        CommandId::MessageMarkJunk => {
            ctx.selection_movable()
                && (ctx.bulk_action_available()
                    || (ctx.selected_message_id.is_some()
                        && !ctx.message_in_trash()
                        && !ctx.message_in_junk()))
        }
        CommandId::MessageToggleRead => ctx.selected_message_id.is_some() || ctx.bulk.is_some(),
        CommandId::MessageToggleSenderAlerts if ctx.sender_is_own => false,
        CommandId::MessageFindFromSender
        | CommandId::MessageFilterLike
        | CommandId::MessageToggleSenderAlerts => {
            ctx.selected_message_id.is_some()
                && ctx
                    .message_detail
                    .as_ref()
                    .is_some_and(|detail| !detail.sender_email.trim().is_empty())
        }
        CommandId::MessagePrint
        | CommandId::MessageSave
        | CommandId::MessageViewSource
        | CommandId::MessageReply
        | CommandId::MessageReplyAll
        | CommandId::MessageForward => ctx.selected_message_id.is_some(),
        CommandId::MessageToggleFlag => {
            ctx.bulk_action_available()
                || (ctx.selected_message_id.is_some() && !ctx.message_in_trash())
        }
        CommandId::MoveToFolder(_) => {
            ctx.selection_movable()
                && (ctx.bulk_action_available()
                    || (ctx.selected_message_id.is_some() && !ctx.message_in_trash()))
        }
    }
}

/// Whether a menu lists `id`: what can run, except that outside the Trash Delete
/// permanently takes Delete's place only while Shift is held, as Thunderbird's
/// Shift+Delete does. In the Trash it is the only delete there is.
pub fn command_listed(id: &CommandId, ctx: &CommandContext, shift: bool) -> bool {
    let to_trash = command_enabled(&CommandId::MessageDelete, ctx);
    match id {
        CommandId::MessageDelete => to_trash && !shift,
        CommandId::MessageDeletePermanent => command_enabled(id, ctx) && (shift || !to_trash),
        _ => command_enabled(id, ctx),
    }
}

/// The actions of a message's right-click menu, one list per block, in the order of
/// Gmail's: answering; what changes the message itself; where it goes; finding more
/// from the sender; Print in the last block, where Gmail opens it in a new window. Only what can run is listed, as
/// in the palette (see [`command_listed`]: `shift` held turns Delete into Delete
/// permanently); a block left with nothing is dropped.
pub fn row_menu_groups(
    language: Language,
    ctx: &CommandContext,
    shift: bool,
) -> Vec<Vec<CommandEntry>> {
    let move_to = CommandId::MoveToFolder(SharedString::default());
    let groups = [
        vec![
            CommandId::MessageReplyAll,
            CommandId::MessageReply,
            CommandId::MessageForward,
        ],
        vec![
            CommandId::MessageArchive,
            CommandId::MessageRestore,
            CommandId::MessageDelete,
            CommandId::MessageDeletePermanent,
            CommandId::MessageToggleRead,
            CommandId::MessageToggleFlag,
        ],
        vec![move_to.clone(), CommandId::MessageMarkJunk],
        vec![
            CommandId::MessageFindFromSender,
            CommandId::MessageFilterLike,
            CommandId::MessageToggleSenderAlerts,
        ],
        vec![
            CommandId::MessagePrint,
            CommandId::MessageSave,
            CommandId::MessageViewSource,
        ],
    ];
    let has_targets = !ctx.move_targets(language).is_empty();
    groups
        .into_iter()
        .map(|group| {
            group
                .into_iter()
                .filter(|id| command_listed(id, ctx, shift))
                .filter(|id| *id != move_to || has_targets)
                .map(|id| CommandEntry {
                    // Stands for the list of folders, not for one of them.
                    label: if id == move_to {
                        Key::ToolbarMove.tr(language).into()
                    } else {
                        label_for(&id, language, ctx)
                    },
                    id,
                })
                .collect::<Vec<_>>()
        })
        .filter(|group| !group.is_empty())
        .collect()
}

/// The (macOS, other platforms) chords of a right-click menu action, the ones its
/// toolbar button shows.
pub fn shortcut(id: &CommandId) -> Option<(&'static str, &'static str)> {
    match id {
        CommandId::ComposeNew => Some((shortcuts::COMPOSE_MAC, shortcuts::COMPOSE_OTHER)),
        CommandId::OpenSettings => Some((shortcuts::SETTINGS_MAC, shortcuts::SETTINGS_OTHER)),
        CommandId::ToggleSidebar => Some((
            shortcuts::TOGGLE_SIDEBAR_MAC,
            shortcuts::TOGGLE_SIDEBAR_OTHER,
        )),
        CommandId::SyncNow => Some((shortcuts::GET_MAIL_MAC, shortcuts::GET_MAIL_OTHER)),
        CommandId::Undo => Some((shortcuts::UNDO_MAC, shortcuts::UNDO_OTHER)),
        CommandId::MessageReply => Some((shortcuts::REPLY_MAC, shortcuts::REPLY_OTHER)),
        CommandId::MessageReplyAll => Some((shortcuts::REPLY_ALL_MAC, shortcuts::REPLY_ALL_OTHER)),
        CommandId::MessageForward => Some((shortcuts::FORWARD_MAC, shortcuts::FORWARD_OTHER)),
        CommandId::MessageDelete => Some((
            shortcuts::DELETE_MESSAGE_MAC,
            shortcuts::DELETE_MESSAGE_OTHER,
        )),
        CommandId::MessageDeletePermanent => Some((
            shortcuts::LIST_DELETE_PERMANENT_MAC,
            shortcuts::LIST_DELETE_PERMANENT_OTHER,
        )),
        CommandId::MessageArchive => Some((shortcuts::ARCHIVE_MAC, shortcuts::ARCHIVE_OTHER)),
        CommandId::MessageMarkJunk => Some((shortcuts::MARK_JUNK_MAC, shortcuts::MARK_JUNK_OTHER)),
        CommandId::MessageToggleFlag => {
            Some((shortcuts::TOGGLE_FLAG_MAC, shortcuts::TOGGLE_FLAG_OTHER))
        }
        CommandId::MessageToggleRead => {
            Some((shortcuts::TOGGLE_READ_MAC, shortcuts::TOGGLE_READ_OTHER))
        }
        CommandId::MessagePrint => Some((shortcuts::PRINT_MAC, shortcuts::PRINT_OTHER)),
        CommandId::MessageSave => {
            Some((shortcuts::SAVE_MESSAGE_MAC, shortcuts::SAVE_MESSAGE_OTHER))
        }
        CommandId::MessageViewSource => {
            Some((shortcuts::VIEW_SOURCE_MAC, shortcuts::VIEW_SOURCE_OTHER))
        }
        _ => None,
    }
}

/// A folder a message can move to: its label and its path.
pub type MoveTarget = (SharedString, SharedString);

/// Move targets as a Move menu lists them: the folders, then Junk, Trash and Archive,
/// which every account has and which stay in view below the rest.
pub fn split_move_targets(targets: Vec<MoveTarget>) -> (Vec<MoveTarget>, Vec<MoveTarget>) {
    const FIXED: [&str; 3] = [system::JUNK, system::TRASH, system::ARCHIVE];
    let (mut fixed, folders): (Vec<_>, Vec<_>) = targets
        .into_iter()
        .partition(|(_, path)| FIXED.contains(&path.as_ref()));
    fixed.sort_by_key(|(_, path)| FIXED.iter().position(|kept| *kept == path.as_ref()));
    (folders, fixed)
}

/// The icon of a right-click menu action: its toolbar button's, for those that have one.
pub fn row_menu_icon(id: &CommandId, ctx: &CommandContext) -> Option<IconName> {
    match id {
        CommandId::MessageReplyAll => Some(IconName::ReplyAll),
        CommandId::MessageReply => Some(IconName::Reply),
        CommandId::MessageForward => Some(IconName::Forward),
        CommandId::MessageArchive => Some(IconName::Archive),
        CommandId::MessageRestore => Some(IconName::Restore),
        CommandId::MessageDelete | CommandId::MessageDeletePermanent => Some(IconName::Trash),
        CommandId::MessageToggleRead => Some(IconName::Mail),
        CommandId::MessageToggleFlag if ctx.message_starred() => Some(IconName::StarFilled),
        CommandId::MessageToggleFlag => Some(IconName::Star),
        CommandId::MoveToFolder(_) => Some(IconName::Folder),
        CommandId::MessageMarkJunk => Some(IconName::Junk),
        CommandId::MessageFindFromSender => Some(IconName::Search),
        CommandId::MessageFilterLike => Some(IconName::Filter),
        CommandId::MessageToggleSenderAlerts => Some(IconName::Bell),
        CommandId::MessagePrint => Some(IconName::Print),
        CommandId::MessageSave => Some(IconName::Attachment),
        CommandId::MessageViewSource => Some(IconName::File),
        _ => None,
    }
}

/// Whether a right-click menu action's icon carries the dot of unread mail: Mark as
/// unread does, as its toolbar button.
pub fn row_menu_icon_dot(id: &CommandId, ctx: &CommandContext) -> bool {
    *id == CommandId::MessageToggleRead && !ctx.message_unread()
}

/// All commands for the palette, filtered by selection and availability.
pub fn palette_commands(language: Language, ctx: &CommandContext) -> Vec<CommandEntry> {
    let has_message = ctx.selected_message_id.is_some() || ctx.bulk.is_some();
    let mut ids = vec![
        CommandId::ComposeNew,
        CommandId::OpenSettings,
        CommandId::ToggleSidebar,
        CommandId::SyncNow,
        CommandId::Undo,
    ];
    if has_message {
        ids.extend([
            CommandId::MessageReply,
            CommandId::MessageReplyAll,
            CommandId::MessageForward,
            CommandId::MessageToggleRead,
            CommandId::MessageDelete,
            CommandId::MessageDeletePermanent,
            CommandId::MessageRestore,
            CommandId::MessageArchive,
            CommandId::MessageMarkJunk,
            CommandId::MessageToggleFlag,
            CommandId::MessagePrint,
            CommandId::MessageSave,
            CommandId::MessageViewSource,
            CommandId::MessageFilterLike,
            CommandId::MessageToggleSenderAlerts,
        ]);
        for (_label, path) in ctx.move_targets(language) {
            ids.push(CommandId::MoveToFolder(path));
        }
    }

    ids.into_iter()
        .filter(|id| command_listed(id, ctx, false))
        .map(|id| CommandEntry {
            label: label_for(&id, language, ctx),
            id,
        })
        .collect()
}

/// Case-insensitive substring match used by the command palette filter.
pub fn command_matches_query(label: &str, query: &str) -> bool {
    let query = query.trim();
    if query.is_empty() {
        return true;
    }
    let query = query.to_ascii_lowercase();
    label.to_ascii_lowercase().contains(&query)
}

#[cfg(test)]
mod tests {
    use super::*;
    use storage::user_folder_path;

    fn menu_ids(ctx: &CommandContext) -> Vec<Vec<CommandId>> {
        row_menu_groups(Language::default(), ctx, false)
            .into_iter()
            .map(|group| group.into_iter().map(|entry| entry.id).collect())
            .collect()
    }

    fn move_entry() -> CommandId {
        CommandId::MoveToFolder(SharedString::default())
    }

    #[test]
    fn the_row_menu_follows_the_order_of_gmail_in_blocks() {
        let ctx = ctx_with_message(false, false);
        assert_eq!(
            menu_ids(&ctx),
            [
                vec![
                    CommandId::MessageReplyAll,
                    CommandId::MessageReply,
                    CommandId::MessageForward
                ],
                vec![
                    CommandId::MessageArchive,
                    CommandId::MessageDelete,
                    CommandId::MessageToggleRead,
                    CommandId::MessageToggleFlag
                ],
                vec![move_entry(), CommandId::MessageMarkJunk],
                vec![
                    CommandId::MessageFindFromSender,
                    CommandId::MessageFilterLike,
                    CommandId::MessageToggleSenderAlerts
                ],
                vec![
                    CommandId::MessagePrint,
                    CommandId::MessageSave,
                    CommandId::MessageViewSource,
                ],
            ]
        );
    }

    #[test]
    fn the_row_menu_labels_say_what_the_action_will_do() {
        let ctx = ctx_with_message(false, false);
        let groups = row_menu_groups(Language::default(), &ctx, false);
        let label_of = |wanted: CommandId| {
            groups
                .iter()
                .flatten()
                .find(|entry| entry.id == wanted)
                .map(|entry| entry.label.clone())
                .expect("listed")
        };
        let language = Language::default();
        assert_eq!(
            label_of(move_entry()).as_ref(),
            Key::ToolbarMove.tr(language)
        );
        assert_eq!(
            label_of(CommandId::MessageToggleRead).as_ref(),
            Key::CommandMarkUnread.tr(language)
        );
        assert_eq!(
            label_of(CommandId::MessageToggleFlag).as_ref(),
            Key::CommandFlag.tr(language)
        );
    }

    #[test]
    fn the_row_menu_in_the_trash_restores_or_deletes_for_good() {
        let mut ctx = ctx_with_message(false, false);
        ctx.message_detail.as_mut().unwrap().folders_csv = format!(",{},", system::TRASH);
        let flat: Vec<CommandId> = menu_ids(&ctx).into_iter().flatten().collect();
        assert!(flat.contains(&CommandId::MessageRestore));
        assert!(flat.contains(&CommandId::MessageDeletePermanent));
        assert!(!flat.contains(&CommandId::MessageDelete));
        assert!(!flat.contains(&CommandId::MessageArchive));
        assert!(!flat.contains(&move_entry()));
    }

    #[test]
    fn the_row_menu_of_several_rows_leaves_out_what_takes_one_message() {
        let ctx = CommandContext {
            bulk: Some(BulkSelection {
                account_ids: vec![1],
                ..Default::default()
            }),
            selected_message_id: None,
            message_detail: None,
            ..ctx_with_message(false, false)
        };
        let groups = menu_ids(&ctx);
        assert_eq!(groups[0][0], CommandId::MessageArchive);
        let flat: Vec<CommandId> = groups.into_iter().flatten().collect();
        assert!(flat.contains(&move_entry()));
        for id in [
            CommandId::MessageReply,
            CommandId::MessageReplyAll,
            CommandId::MessageForward,
            CommandId::MessagePrint,
            CommandId::MessageFindFromSender,
        ] {
            assert!(!flat.contains(&id), "{id:?} takes a single message");
        }
    }

    #[test]
    fn the_row_menu_offers_no_move_with_nowhere_to_go() {
        let mut ctx = ctx_with_message(false, false);
        ctx.folders_by_account.clear();
        assert!(ctx.move_targets(Language::default()).is_empty());
        let flat: Vec<CommandId> = menu_ids(&ctx).into_iter().flatten().collect();
        assert!(!flat.contains(&move_entry()));
    }

    #[test]
    fn a_message_in_the_trash_has_no_folders_to_move_to() {
        assert!(!ctx_with_message(false, false)
            .move_targets(Language::default())
            .is_empty());
        assert!(ctx_with_message(true, false)
            .move_targets(Language::default())
            .is_empty());
    }

    #[test]
    fn the_row_menu_shows_the_toolbar_shortcuts() {
        assert_eq!(
            shortcut(&CommandId::MessageReply),
            Some((shortcuts::REPLY_MAC, shortcuts::REPLY_OTHER))
        );
        assert_eq!(
            shortcut(&CommandId::MessageDeletePermanent),
            Some((
                shortcuts::LIST_DELETE_PERMANENT_MAC,
                shortcuts::LIST_DELETE_PERMANENT_OTHER
            ))
        );
        assert_eq!(shortcut(&CommandId::MessageRestore), None);
        assert_eq!(shortcut(&move_entry()), None);
    }

    #[test]
    fn finding_from_the_sender_names_them_and_needs_an_address() {
        let id = CommandId::MessageFindFromSender;
        let label = |ctx: &CommandContext| label_for(&id, Language::English, ctx).to_string();
        let mut ctx = ctx_with_message(false, false);
        let detail = ctx.message_detail.as_mut().unwrap();
        detail.sender = "Stripe".into();
        detail.sender_email = "notify@stripe.com".into();
        assert_eq!(label(&ctx), "Find emails from Stripe");
        assert!(command_enabled(&id, &ctx));

        // No name: the address stands for it.
        ctx.message_detail.as_mut().unwrap().sender = "  ".into();
        assert_eq!(label(&ctx), "Find emails from notify@stripe.com");

        // A long name doesn't stretch the menu.
        ctx.message_detail.as_mut().unwrap().sender = "x".repeat(100);
        assert_eq!(
            label(&ctx),
            format!("Find emails from {}…", "x".repeat(MENU_SENDER_CHARS - 1))
        );

        // There is nothing to search for without an address.
        ctx.message_detail.as_mut().unwrap().sender_email = " ".into();
        assert!(!command_enabled(&id, &ctx));
        assert!(!menu_ids(&ctx).into_iter().flatten().any(|e| e == id));
    }

    #[test]
    fn the_sender_alerts_entry_says_what_it_will_do() {
        let id = CommandId::MessageToggleSenderAlerts;
        let label = |ctx: &CommandContext| label_for(&id, Language::English, ctx).to_string();
        let mut ctx = ctx_with_message(false, false);
        let detail = ctx.message_detail.as_mut().unwrap();
        detail.sender = "Shop".into();
        detail.sender_email = "news@shop.test".into();
        assert_eq!(label(&ctx), "Mute notifications from Shop");
        ctx.sender_muted = true;
        assert_eq!(label(&ctx), "Notify me about mail from Shop");
        assert!(command_enabled(&id, &ctx));
        assert_eq!(row_menu_icon(&id, &ctx), Some(IconName::Bell));

        // Not for the account's own mail (Sent, notes to self).
        ctx.sender_is_own = true;
        assert!(!command_enabled(&id, &ctx));
        ctx.sender_is_own = false;

        ctx.message_detail.as_mut().unwrap().sender_email = String::new();
        assert!(!command_enabled(&id, &ctx));
    }

    #[test]
    fn the_system_folders_of_a_move_menu_go_apart_in_a_fixed_order() {
        let target = |path: &'static str| -> MoveTarget { (path.into(), path.into()) };
        let (folders, fixed) = split_move_targets(vec![
            target(system::ARCHIVE),
            target(system::INBOX),
            target("Clients"),
            target(system::TRASH),
            target(system::JUNK),
        ]);
        let paths = |targets: Vec<MoveTarget>| -> Vec<String> {
            targets
                .into_iter()
                .map(|(_, path)| path.to_string())
                .collect()
        };
        assert_eq!(paths(folders), [system::INBOX, "Clients"]);
        assert_eq!(paths(fixed), [system::JUNK, system::TRASH, system::ARCHIVE]);
    }

    #[test]
    fn only_mark_as_unread_carries_the_dot() {
        let mut ctx = ctx_with_message(false, false);
        let id = CommandId::MessageToggleRead;
        assert!(row_menu_icon_dot(&id, &ctx));
        assert!(!row_menu_icon_dot(&CommandId::MessageReply, &ctx));
        ctx.message_detail.as_mut().unwrap().unread = true;
        assert!(!row_menu_icon_dot(&id, &ctx));
    }

    #[test]
    fn every_row_menu_action_has_an_icon() {
        let mut trash = ctx_with_message(false, false);
        trash.message_detail.as_mut().unwrap().folders_csv = format!(",{},", system::TRASH);
        for ctx in [ctx_with_message(false, false), trash] {
            for entry in menu_ids(&ctx).into_iter().flatten() {
                assert!(row_menu_icon(&entry, &ctx).is_some(), "{entry:?}");
            }
        }
    }

    #[test]
    fn the_row_menu_star_shows_whether_the_message_has_one() {
        let id = CommandId::MessageToggleFlag;
        assert_eq!(
            row_menu_icon(&id, &ctx_with_message(false, false)),
            Some(IconName::Star)
        );
        assert_eq!(
            row_menu_icon(&id, &ctx_with_message(false, true)),
            Some(IconName::StarFilled)
        );
    }

    fn only_moves_are_blocked(ctx: &CommandContext) {
        for id in [
            CommandId::MessageArchive,
            CommandId::MessageMarkJunk,
            CommandId::MoveToFolder(user_folder_path("Clients").into()),
        ] {
            assert!(!command_enabled(&id, ctx), "{id:?} must be blocked");
        }
        assert!(ctx.move_targets(Language::default()).is_empty());
        for id in [
            CommandId::MessageDelete,
            CommandId::MessageToggleFlag,
            CommandId::MessageToggleRead,
        ] {
            assert!(command_enabled(&id, ctx), "{id:?} must stay available");
        }
    }

    #[test]
    fn a_sent_message_can_only_be_deleted() {
        let mut ctx = ctx_with_message(false, false);
        ctx.message_detail.as_mut().unwrap().folders_csv = ",sys:sent,".into();
        only_moves_are_blocked(&ctx);
    }

    #[test]
    fn gmails_all_mail_copy_does_not_free_a_sent_message() {
        let mut ctx = ctx_with_message(false, false);
        ctx.message_detail.as_mut().unwrap().folders_csv = ",sys:sent,sys:archive,".into();
        only_moves_are_blocked(&ctx);
    }

    #[test]
    fn mail_sent_to_oneself_moves_from_the_inbox_but_not_from_sent() {
        let mut ctx = ctx_with_message(false, false);
        ctx.message_detail.as_mut().unwrap().folders_csv = ",sys:inbox,sys:sent,".into();
        assert!(command_enabled(&CommandId::MessageArchive, &ctx));
        ctx.list_in_sent = true;
        only_moves_are_blocked(&ctx);
    }

    #[test]
    fn one_sent_row_blocks_moving_a_multiple_selection() {
        let mut ctx = ctx_with_message(false, false);
        ctx.bulk = Some(BulkSelection {
            account_ids: vec![1],
            any_sent_only: true,
            ..Default::default()
        });
        only_moves_are_blocked(&ctx);
        ctx.bulk.as_mut().unwrap().any_sent_only = false;
        assert!(command_enabled(&CommandId::MessageArchive, &ctx));
    }

    fn ctx_with_message(in_trash: bool, starred: bool) -> CommandContext {
        let folders_csv = if in_trash {
            ",sys:trash,"
        } else if starred {
            ",sys:inbox,sys:flagged,"
        } else {
            ",sys:inbox,"
        };
        let account_id = 1;
        let mut folders_by_account = HashMap::new();
        folders_by_account.insert(
            account_id,
            vec![
                Folder {
                    id: 1,
                    account_id,
                    path: system::INBOX.into(),
                    display_name: String::new(),
                    remote_name: None,
                    role: None,
                },
                Folder {
                    id: 2,
                    account_id,
                    path: user_folder_path("Clients"),
                    display_name: "Clients".into(),
                    remote_name: None,
                    role: None,
                },
            ],
        );
        CommandContext {
            selected_message_id: Some(7),
            message_detail: Some(MessageDetail {
                id: 7,
                account_id,
                sender: "A".into(),
                sender_email: "a@test.com".into(),
                subject: "Hi".into(),
                plain_text: "p".into(),
                raw_content: "p".into(),
                raw_format: "text".into(),
                received_at: "1".into(),
                date_ts: 0,
                to_addrs: String::new(),
                cc_addrs: String::new(),
                reply_to: String::new(),
                message_id_hdr: None,
                in_reply_to: None,
                references_hdr: String::new(),
                thread_id: None,
                body_state: 1,
                answered: false,
                unread: false,
                starred,
                has_attachment: false,
                folders_csv: folders_csv.into(),
            }),
            folders_by_account,
            ..Default::default()
        }
    }

    #[test]
    fn read_toggle_label_follows_unread_state() {
        let mut ctx = ctx_with_message(false, false);
        ctx.message_detail.as_mut().unwrap().unread = true;
        assert_eq!(
            label_for(&CommandId::MessageToggleRead, Language::English, &ctx).as_ref(),
            "Mark as Read"
        );
        ctx.message_detail.as_mut().unwrap().unread = false;
        assert_eq!(
            label_for(&CommandId::MessageToggleRead, Language::English, &ctx).as_ref(),
            "Mark as Unread"
        );
    }

    #[test]
    fn reply_commands_need_a_message_and_sync_never_does() {
        let empty = CommandContext::default();
        assert!(!command_enabled(&CommandId::MessageReply, &empty));
        assert!(!command_enabled(&CommandId::MessageForward, &empty));
        assert!(command_enabled(&CommandId::SyncNow, &empty));
        let ctx = ctx_with_message(true, false);
        assert!(command_enabled(&CommandId::MessageReplyAll, &ctx));
        let ids: Vec<_> = palette_commands(Language::English, &ctx)
            .into_iter()
            .map(|entry| entry.id)
            .collect();
        assert!(ids.contains(&CommandId::MessageReply));
        assert!(ids.contains(&CommandId::MessageToggleRead));
    }

    #[test]
    fn print_needs_a_selected_message_even_in_trash() {
        assert!(command_enabled(
            &CommandId::MessagePrint,
            &ctx_with_message(true, false)
        ));
        assert!(!command_enabled(
            &CommandId::MessagePrint,
            &CommandContext::default()
        ));
        let labels: Vec<_> = palette_commands(Language::English, &ctx_with_message(false, false))
            .into_iter()
            .map(|entry| entry.label.to_string())
            .collect();
        assert!(labels.iter().any(|label| label == "Print…"));
    }

    #[test]
    fn delete_disabled_in_trash_restore_enabled() {
        let ctx = ctx_with_message(true, false);
        assert!(!command_enabled(&CommandId::MessageDelete, &ctx));
        assert!(command_enabled(&CommandId::MessageRestore, &ctx));
        assert!(command_enabled(&CommandId::MessageDeletePermanent, &ctx));
    }

    #[test]
    fn inbox_message_can_delete_not_restore() {
        let ctx = ctx_with_message(false, false);
        assert!(command_enabled(&CommandId::MessageDelete, &ctx));
        assert!(!command_enabled(&CommandId::MessageRestore, &ctx));
    }

    #[test]
    fn deleting_for_good_skips_the_trash_from_any_folder() {
        let ctx = ctx_with_message(false, false);
        assert!(command_enabled(&CommandId::MessageDeletePermanent, &ctx));
        let ids = |shift| -> Vec<CommandId> {
            row_menu_groups(Language::default(), &ctx, shift)
                .into_iter()
                .flatten()
                .map(|entry| entry.id)
                .collect()
        };
        // Only Shift turns Delete into Delete permanently, in its place.
        let plain = ids(false);
        assert!(plain.contains(&CommandId::MessageDelete));
        assert!(!plain.contains(&CommandId::MessageDeletePermanent));
        let shifted = ids(true);
        assert!(!shifted.contains(&CommandId::MessageDelete));
        let at = |list: &[CommandId], id| list.iter().position(|x| *x == id);
        assert_eq!(
            at(&shifted, CommandId::MessageDeletePermanent),
            at(&plain, CommandId::MessageDelete)
        );
        let palette: Vec<CommandId> = palette_commands(Language::default(), &ctx)
            .into_iter()
            .map(|entry| entry.id)
            .collect();
        assert!(!palette.contains(&CommandId::MessageDeletePermanent));
        // In the Trash it is the only delete, Shift or not.
        let trash = ctx_with_message(true, false);
        for shift in [false, true] {
            assert!(command_listed(
                &CommandId::MessageDeletePermanent,
                &trash,
                shift
            ));
            assert!(!command_listed(&CommandId::MessageDelete, &trash, shift));
        }
        let bulk = CommandContext {
            bulk: Some(BulkSelection::default()),
            ..Default::default()
        };
        assert!(command_enabled(&CommandId::MessageDeletePermanent, &bulk));
        assert!(!command_enabled(
            &CommandId::MessageDeletePermanent,
            &CommandContext::default()
        ));
    }

    #[test]
    fn palette_never_lists_command_palette_action() {
        let ctx = CommandContext::default();
        let entries = palette_commands(Language::English, &ctx);
        let labels: Vec<_> = entries.iter().map(|e| e.label.as_ref()).collect();
        assert!(!labels.iter().any(|label| label.contains("Command Palette")));
        assert!(!labels
            .iter()
            .any(|label| label.contains("Paleta de comandos")));
    }

    #[test]
    fn palette_without_message_omits_message_actions() {
        let ctx = CommandContext::default();
        let entries = palette_commands(Language::English, &ctx);
        assert!(!entries.iter().any(|entry| matches!(
            entry.id,
            CommandId::MessageDelete | CommandId::MessageArchive | CommandId::MoveToFolder(_)
        )));
        assert!(entries
            .iter()
            .any(|entry| entry.id == CommandId::ComposeNew));
    }

    #[test]
    fn palette_with_message_includes_move_targets() {
        let ctx = ctx_with_message(false, false);
        let entries = palette_commands(Language::English, &ctx);
        assert!(entries
            .iter()
            .any(|entry| matches!(entry.id, CommandId::MoveToFolder(_))));
    }

    fn ctx_in_folders(folders_csv: &str) -> CommandContext {
        let mut ctx = ctx_with_message(false, false);
        ctx.message_detail.as_mut().unwrap().folders_csv = folders_csv.into();
        ctx
    }

    #[test]
    fn gmail_inbox_mail_can_be_archived_despite_all_mail() {
        let enabled = |csv| command_enabled(&CommandId::MessageArchive, &ctx_in_folders(csv));
        assert!(enabled(",sys:archive,sys:inbox,"));
        assert!(enabled(",sys:inbox,"));
        assert!(enabled(",user:Work,"));
        assert!(!enabled(",sys:archive,"));
        assert!(!enabled(",sys:archive,user:Work,"));
    }

    #[test]
    fn bulk_selection_offers_only_actions_on_every_row() {
        let mut ctx = CommandContext {
            bulk: Some(BulkSelection::default()),
            ..Default::default()
        };
        let enabled = |ctx: &CommandContext, id: CommandId| command_enabled(&id, ctx);
        for id in [
            CommandId::MessageDelete,
            CommandId::MessageArchive,
            CommandId::MessageMarkJunk,
            CommandId::MessageToggleFlag,
            CommandId::MessageToggleRead,
            CommandId::MoveToFolder("x".into()),
        ] {
            assert!(enabled(&ctx, id.clone()), "{id:?}");
        }
        for id in [
            CommandId::MessageReply,
            CommandId::MessagePrint,
            CommandId::MessageRestore,
        ] {
            assert!(!enabled(&ctx, id.clone()), "{id:?}");
        }
        assert!(enabled(&ctx, CommandId::MessageDeletePermanent));

        ctx.list_in_trash = true;
        for id in [
            CommandId::MessageDelete,
            CommandId::MessageArchive,
            CommandId::MessageToggleFlag,
            CommandId::MoveToFolder("x".into()),
        ] {
            assert!(!enabled(&ctx, id.clone()), "{id:?}");
        }
        assert!(enabled(&ctx, CommandId::MessageRestore));
        assert!(enabled(&ctx, CommandId::MessageDeletePermanent));
    }

    #[test]
    fn bulk_toggles_follow_the_whole_selection() {
        let ctx = CommandContext {
            bulk: Some(BulkSelection {
                has_unread: true,
                all_starred: false,
                ..Default::default()
            }),
            ..Default::default()
        };
        assert!(ctx.message_unread() && !ctx.message_starred());
    }

    #[test]
    fn bulk_move_targets_are_the_folders_all_accounts_share() {
        let folder = |account_id, path: String| Folder {
            id: 0,
            account_id,
            path,
            display_name: String::new(),
            remote_name: None,
            role: None,
        };
        let mut ctx = CommandContext {
            bulk: Some(BulkSelection {
                account_ids: vec![1, 2],
                ..Default::default()
            }),
            ..Default::default()
        };
        ctx.folders_by_account.insert(
            1,
            vec![
                folder(1, system::TRASH.into()),
                folder(1, system::SENT.into()),
                folder(1, user_folder_path("Only one")),
            ],
        );
        ctx.folders_by_account
            .insert(2, vec![folder(2, system::TRASH.into())]);
        let targets = ctx.move_targets(Language::English);
        let paths: Vec<&str> = targets.iter().map(|(_, path)| path.as_ref()).collect();
        assert_eq!(paths, vec![system::TRASH]);
    }

    #[test]
    fn the_folder_the_list_shows_is_no_move_target() {
        let paths = |ctx: &CommandContext| -> Vec<String> {
            ctx.move_targets(Language::English)
                .into_iter()
                .map(|(_, path)| path.to_string())
                .collect()
        };
        let clients = user_folder_path("Clients");

        // Archive is offered even to the mail in it, until it is what the list shows.
        let mut one = ctx_with_message(false, false);
        one.folders_by_account.get_mut(&1).unwrap().push(Folder {
            id: 3,
            account_id: 1,
            path: system::ARCHIVE.into(),
            display_name: String::new(),
            remote_name: None,
            role: None,
        });
        one.message_detail.as_mut().unwrap().folders_csv = format!(",{},", system::ARCHIVE);
        assert!(paths(&one).contains(&system::ARCHIVE.to_string()));
        one.list_folder = Some(system::ARCHIVE.to_string());
        assert!(!paths(&one).contains(&system::ARCHIVE.to_string()));

        // Several messages: nothing else left the folder out for them.
        let mut several = CommandContext {
            bulk: Some(BulkSelection {
                account_ids: vec![1],
                ..Default::default()
            }),
            selected_message_id: None,
            message_detail: None,
            ..ctx_with_message(false, false)
        };
        assert!(paths(&several).contains(&clients));
        assert!(paths(&several).contains(&system::INBOX.to_string()));
        several.list_folder = Some(system::INBOX.to_string());
        assert!(paths(&several).contains(&clients));
        assert!(!paths(&several).contains(&system::INBOX.to_string()));
    }

    #[test]
    fn move_targets_are_localized_and_skip_the_current_folder() {
        let mut ctx = ctx_in_folders(",sys:inbox,sys:archive,");
        ctx.folders_by_account.insert(
            1,
            [system::INBOX, system::ARCHIVE, system::TRASH]
                .iter()
                .enumerate()
                .map(|(ix, path)| Folder {
                    id: ix as i64,
                    account_id: 1,
                    path: path.to_string(),
                    display_name: String::new(),
                    remote_name: None,
                    role: None,
                })
                .collect(),
        );
        ctx.message_detail.as_mut().unwrap().account_id = 1;
        let targets = ctx.move_targets(Language::Portuguese);
        let paths: Vec<&str> = targets.iter().map(|(_, path)| path.as_ref()).collect();
        assert_eq!(paths, vec![system::ARCHIVE, system::TRASH]);
        assert_eq!(targets[1].0.as_ref(), "Lixeira");
    }

    #[test]
    fn flag_label_reflects_starred_state() {
        let starred = ctx_with_message(false, true);
        let label = label_for(&CommandId::MessageToggleFlag, Language::English, &starred);
        assert_eq!(label.as_ref(), "Remove star");
    }

    #[test]
    fn command_filter_is_case_insensitive() {
        assert!(command_matches_query("Archive Message", "ARCH"));
        assert!(!command_matches_query("Archive Message", "junk"));
    }

    #[test]
    fn move_targets_exclude_sent_drafts_and_flagged() {
        let ctx = ctx_with_message(false, false);
        let paths: Vec<_> = ctx
            .move_targets(Language::English)
            .into_iter()
            .map(|(_, path)| path.to_string())
            .collect();
        assert!(!paths.contains(&system::SENT.to_string()));
        assert!(!paths.contains(&system::DRAFTS.to_string()));
        assert!(!paths.contains(&system::FLAGGED.to_string()));
        assert!(paths.contains(&user_folder_path("Clients")));
    }
}
