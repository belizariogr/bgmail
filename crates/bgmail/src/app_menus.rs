//! macOS / global menu bar definitions.
//!
//! GPUI 0.2 does not expose a `disabled` flag on [`MenuItem`]; unavailable message
//! actions are omitted from the Message menu rather than shown greyed out. Menu items
//! are validated with [`App::is_action_available`], which requires a global
//! [`App::on_action`] handler when focus is outside the main view tree (e.g. a
//! compose or settings window). Keyboard shortcuts are registered in [`crate::shortcuts`]
//! and appear in the menu bar automatically via GPUI's keymap integration.
//!
//! When a compose window is key, [`MenuSurface::Compose`] menus replace the mail
//! reader menus until the main window is focused again.

use gpui::{App, Global, Menu, MenuItem, SystemMenuType};

use crate::actions::{
    AppZoomIn, AppZoomOut, AppZoomReset, CheckForUpdates, ComposeAttach, ComposeClose,
    ComposeDiscard, ComposeNew, ComposeSend, GetNewMail, MessageArchive, MessageDelete,
    MessageDeletePermanent, MessageForward, MessageMarkJunk, MessagePrint, MessageReply,
    MessageReplyAll, MessageRestore, MessageSave, MessageToggleFlag, MessageToggleRead,
    MessageViewSource, MoveMessageToFolder, OpenSettings, Quit, ToggleCommandPalette,
    ToggleSidebar,
};
use crate::commands::{self, CommandContext, CommandId};
use crate::locale::{Key, Language};

/// Which window's commands are reflected in the global menu bar.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum MenuSurface {
    Main,
    Compose,
}

/// Tracks the menu bar layout last applied via [`sync_main_menus`] /
/// [`sync_compose_menus`].
pub struct ActiveMenuSurface(pub MenuSurface);

impl Global for ActiveMenuSurface {}

fn app_menu(language: Language) -> Menu {
    Menu {
        name: "BGMail".into(),
        items: vec![
            MenuItem::action(Key::MenuAbout.tr(language), gpui::NoAction),
            MenuItem::action(Key::MenuCheckUpdates.tr(language), CheckForUpdates),
            MenuItem::separator(),
            MenuItem::os_submenu(Key::MenuServices.tr(language), SystemMenuType::Services),
            MenuItem::separator(),
            MenuItem::action(Key::MenuQuit.tr(language), Quit),
        ],
    }
}

fn edit_menu(language: Language) -> Menu {
    Menu {
        name: Key::MenuEdit.tr(language).into(),
        items: vec![
            MenuItem::os_action(
                Key::MenuUndo.tr(language),
                gpui::NoAction,
                gpui::OsAction::Undo,
            ),
            MenuItem::os_action(
                Key::MenuRedo.tr(language),
                gpui::NoAction,
                gpui::OsAction::Redo,
            ),
            MenuItem::separator(),
            MenuItem::os_action(
                Key::MenuCut.tr(language),
                gpui::NoAction,
                gpui::OsAction::Cut,
            ),
            MenuItem::os_action(
                Key::MenuCopy.tr(language),
                gpui::NoAction,
                gpui::OsAction::Copy,
            ),
            MenuItem::os_action(
                Key::MenuPaste.tr(language),
                gpui::NoAction,
                gpui::OsAction::Paste,
            ),
            MenuItem::os_action(
                Key::MenuSelectAll.tr(language),
                gpui::NoAction,
                gpui::OsAction::SelectAll,
            ),
        ],
    }
}

/// Builds the menu tree for the main mail window.
pub fn build_menus(ctx: &CommandContext, language: Language) -> Vec<Menu> {
    let move_items: Vec<MenuItem> = ctx
        .move_targets(language)
        .into_iter()
        .map(|(label, path)| MenuItem::action(label, MoveMessageToFolder { path }))
        .collect();

    let mut message_items = Vec::new();
    push_if_enabled(
        &mut message_items,
        Key::ToolbarReply.tr(language),
        MessageReply,
        CommandId::MessageReply,
        ctx,
    );
    push_if_enabled(
        &mut message_items,
        Key::ToolbarReplyAll.tr(language),
        MessageReplyAll,
        CommandId::MessageReplyAll,
        ctx,
    );
    push_if_enabled(
        &mut message_items,
        Key::ToolbarForward.tr(language),
        MessageForward,
        CommandId::MessageForward,
        ctx,
    );
    push_if_enabled(
        &mut message_items,
        if ctx.message_unread() {
            Key::CommandMarkRead.tr(language)
        } else {
            Key::CommandMarkUnread.tr(language)
        },
        MessageToggleRead,
        CommandId::MessageToggleRead,
        ctx,
    );
    if !message_items.is_empty() {
        message_items.push(MenuItem::separator());
    }
    let destructive_start = message_items.len();
    push_if_enabled(
        &mut message_items,
        Key::CommandDelete.tr(language),
        MessageDelete,
        CommandId::MessageDelete,
        ctx,
    );
    push_if_enabled(
        &mut message_items,
        Key::CommandDeletePermanent.tr(language),
        MessageDeletePermanent,
        CommandId::MessageDeletePermanent,
        ctx,
    );
    push_if_enabled(
        &mut message_items,
        Key::CommandRestore.tr(language),
        MessageRestore,
        CommandId::MessageRestore,
        ctx,
    );
    if message_items.len() > destructive_start {
        message_items.push(MenuItem::separator());
    }
    push_if_enabled(
        &mut message_items,
        Key::CommandArchive.tr(language),
        MessageArchive,
        CommandId::MessageArchive,
        ctx,
    );
    push_if_enabled(
        &mut message_items,
        Key::CommandMarkJunk.tr(language),
        MessageMarkJunk,
        CommandId::MessageMarkJunk,
        ctx,
    );
    push_if_enabled(
        &mut message_items,
        if ctx.message_starred() {
            Key::CommandUnflag.tr(language)
        } else {
            Key::CommandFlag.tr(language)
        },
        MessageToggleFlag,
        CommandId::MessageToggleFlag,
        ctx,
    );
    push_if_enabled(
        &mut message_items,
        Key::CommandPrint.tr(language),
        MessagePrint,
        CommandId::MessagePrint,
        ctx,
    );
    push_if_enabled(
        &mut message_items,
        Key::CommandSaveMessage.tr(language),
        MessageSave,
        CommandId::MessageSave,
        ctx,
    );
    push_if_enabled(
        &mut message_items,
        Key::CommandViewSource.tr(language),
        MessageViewSource,
        CommandId::MessageViewSource,
        ctx,
    );
    if !move_items.is_empty() {
        message_items.push(MenuItem::separator());
        message_items.push(MenuItem::submenu(Menu {
            name: Key::CommandMoveTo.tr(language).into(),
            items: move_items,
        }));
    }

    vec![
        app_menu(language),
        Menu {
            name: Key::MenuFile.tr(language).into(),
            items: vec![
                MenuItem::action(Key::ComposeWindowTitle.tr(language), ComposeNew),
                MenuItem::separator(),
                MenuItem::action(Key::SettingsTitle.tr(language), OpenSettings),
            ],
        },
        edit_menu(language),
        Menu {
            name: Key::MenuView.tr(language).into(),
            items: vec![
                MenuItem::action(Key::ToolbarToggleSidebar.tr(language), ToggleSidebar),
                MenuItem::separator(),
                MenuItem::action(Key::CommandPalette.tr(language), ToggleCommandPalette),
                MenuItem::separator(),
                MenuItem::action(Key::ViewZoomIn.tr(language), AppZoomIn),
                MenuItem::action(Key::ViewZoomOut.tr(language), AppZoomOut),
                MenuItem::action(Key::ViewZoomReset.tr(language), AppZoomReset),
            ],
        },
        Menu {
            name: Key::MenuMailbox.tr(language).into(),
            items: vec![MenuItem::action(
                Key::CommandSyncNow.tr(language),
                GetNewMail,
            )],
        },
        Menu {
            name: Key::MenuMessage.tr(language).into(),
            items: message_items,
        },
    ]
}

/// Builds the menu tree while a compose window is key.
pub fn build_compose_menus(language: Language) -> Vec<Menu> {
    vec![
        app_menu(language),
        Menu {
            name: Key::MenuFile.tr(language).into(),
            items: vec![
                MenuItem::action(Key::ComposeSend.tr(language), ComposeSend),
                MenuItem::action(Key::ComposeAttach.tr(language), ComposeAttach),
                MenuItem::separator(),
                MenuItem::action(Key::ComposeClose.tr(language), ComposeClose),
                MenuItem::separator(),
                MenuItem::action(Key::ComposeDiscard.tr(language), ComposeDiscard),
            ],
        },
        edit_menu(language),
    ]
}

/// Returns the current menu surface, defaulting to [`MenuSurface::Main`].
pub fn active_menu_surface(cx: &App) -> MenuSurface {
    cx.try_global::<ActiveMenuSurface>()
        .map(|surface| surface.0)
        .unwrap_or(MenuSurface::Main)
}

fn push_if_enabled<A: gpui::Action>(
    items: &mut Vec<MenuItem>,
    label: &'static str,
    action: A,
    id: CommandId,
    ctx: &CommandContext,
) {
    if commands::command_listed(&id, ctx, false) {
        items.push(MenuItem::action(label, action));
    }
}

/// Refreshes the global menu bar for the main mail window.
pub fn sync_main_menus(cx: &mut App, ctx: &CommandContext, language: Language) {
    cx.set_global(ActiveMenuSurface(MenuSurface::Main));
    install_menus(cx, build_menus(ctx, language));
}

/// Refreshes the global menu bar for the compose window.
pub fn sync_compose_menus(cx: &mut App, language: Language) {
    cx.set_global(ActiveMenuSurface(MenuSurface::Compose));
    install_menus(cx, build_compose_menus(language));
}

/// The menu bar last handed to the platform.
struct InstalledMenus(Vec<Menu>);

impl Global for InstalledMenus {}

/// Hands `menus` to the platform unless they are the ones it has. The menus are
/// synced after every selection change and every sync reload, and rebuilding the
/// native menu bar (`NSMenu` on macOS) each time costs far more than comparing:
/// whether an item can run is asked when the menu opens, not built in.
fn install_menus(cx: &mut App, menus: Vec<Menu>) {
    if cx
        .try_global::<InstalledMenus>()
        .is_some_and(|installed| same_menus(&installed.0, &menus))
    {
        return;
    }
    cx.set_global(InstalledMenus(copy_menus(&menus)));
    cx.set_menus(menus);
}

/// Whether two menu bars have the same menus, items and actions.
fn same_menus(a: &[Menu], b: &[Menu]) -> bool {
    a.len() == b.len()
        && a.iter()
            .zip(b)
            .all(|(a, b)| a.name == b.name && same_items(&a.items, &b.items))
}

fn same_items(a: &[MenuItem], b: &[MenuItem]) -> bool {
    a.len() == b.len()
        && a.iter().zip(b).all(|pair| match pair {
            (MenuItem::Separator, MenuItem::Separator) => true,
            (MenuItem::Submenu(a), MenuItem::Submenu(b)) => {
                same_menus(std::slice::from_ref(a), std::slice::from_ref(b))
            }
            (MenuItem::SystemMenu(a), MenuItem::SystemMenu(b)) => {
                a.name == b.name && a.menu_type == b.menu_type
            }
            (
                MenuItem::Action {
                    name: a_name,
                    action: a_action,
                    os_action: a_os,
                },
                MenuItem::Action {
                    name: b_name,
                    action: b_action,
                    os_action: b_os,
                },
            ) => a_name == b_name && a_os == b_os && a_action.partial_eq(b_action.as_ref()),
            _ => false,
        })
}

/// A copy of `menus`, to compare the next ones with.
fn copy_menus(menus: &[Menu]) -> Vec<Menu> {
    menus
        .iter()
        .map(|menu| Menu {
            name: menu.name.clone(),
            items: menu.items.iter().map(copy_item).collect(),
        })
        .collect()
}

fn copy_item(item: &MenuItem) -> MenuItem {
    match item {
        MenuItem::Separator => MenuItem::Separator,
        MenuItem::Submenu(menu) => {
            MenuItem::Submenu(copy_menus(std::slice::from_ref(menu)).remove(0))
        }
        MenuItem::SystemMenu(menu) => MenuItem::os_submenu(menu.name.clone(), menu.menu_type),
        MenuItem::Action {
            name,
            action,
            os_action,
        } => MenuItem::Action {
            name: name.clone(),
            action: action.boxed_clone(),
            os_action: *os_action,
        },
    }
}

/// Refreshes the global menu bar from `ctx`.
pub fn sync_menus(cx: &mut App, ctx: &CommandContext, language: Language) {
    sync_main_menus(cx, ctx, language);
}

/// Whether the menu bar last handed to the platform is `menus` (tests of when the
/// app syncs its menus).
#[cfg(test)]
pub(crate) fn installed_menus_are(cx: &App, menus: &[Menu]) -> bool {
    cx.try_global::<InstalledMenus>()
        .is_some_and(|installed| same_menus(&installed.0, menus))
}

/// Returns whether `menu` contains an action item whose label matches `label`.
#[cfg(test)]
fn menu_has_action_label(menu: &Menu, label: &str) -> bool {
    menu.items.iter().any(|item| match item {
        MenuItem::Action { name, .. } => name.as_ref() == label,
        MenuItem::Submenu(submenu) => menu_has_action_label(submenu, label),
        _ => false,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::commands::CommandContext;
    use std::collections::HashMap;
    use storage::{system, Folder, MessageDetail};

    fn ctx_with_inbox_message() -> CommandContext {
        let account_id = 1;
        CommandContext {
            selected_message_id: Some(7),
            message_detail: Some(MessageDetail {
                id: 7,
                account_id,
                sender: "Alice".into(),
                sender_email: "alice@example.com".into(),
                subject: "Test".into(),
                plain_text: "Hello".into(),
                raw_content: "Hello".into(),
                raw_format: "text".into(),
                received_at: "2024-01-01".into(),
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
                unread: true,
                starred: false,
                has_attachment: false,
                folders_csv: format!(",{},", system::INBOX),
            }),
            folders_by_account: HashMap::from([(
                account_id,
                vec![Folder {
                    id: 1,
                    account_id,
                    path: system::INBOX.into(),
                    display_name: String::new(),
                    remote_name: None,
                    role: None,
                }],
            )]),
            ..Default::default()
        }
    }

    #[test]
    fn message_menu_includes_delete_when_message_selected() {
        let menus = build_menus(&ctx_with_inbox_message(), Language::English);
        let message_menu = menus
            .iter()
            .find(|menu| menu.name.as_ref() == "Message")
            .expect("Message menu");
        assert!(menu_has_action_label(
            message_menu,
            Key::CommandDelete.tr(Language::English),
        ));
    }

    #[test]
    fn message_menu_offers_reply_forward_and_read_toggle() {
        let menus = build_menus(&ctx_with_inbox_message(), Language::English);
        let message_menu = menus
            .iter()
            .find(|menu| menu.name.as_ref() == "Message")
            .expect("Message menu");
        for key in [
            Key::ToolbarReply,
            Key::ToolbarReplyAll,
            Key::ToolbarForward,
            // The selected message is unread.
            Key::CommandMarkRead,
        ] {
            assert!(menu_has_action_label(
                message_menu,
                key.tr(Language::English)
            ));
        }
        let empty = build_menus(&CommandContext::default(), Language::English);
        let empty_message = empty
            .iter()
            .find(|menu| menu.name.as_ref() == "Message")
            .expect("Message menu");
        assert!(!menu_has_action_label(
            empty_message,
            Key::ToolbarReply.tr(Language::English)
        ));
    }

    #[test]
    fn the_menu_bar_is_reinstalled_only_when_it_changes() {
        let menus = build_menus(&ctx_with_inbox_message(), Language::English);
        let copy = copy_menus(&menus);
        assert!(same_menus(&menus, &copy), "a copy is the same menu bar");
        let again = build_menus(&ctx_with_inbox_message(), Language::English);
        assert!(
            same_menus(&copy, &again),
            "nothing changed: nothing to install"
        );
        let other = build_menus(&CommandContext::default(), Language::English);
        assert!(!same_menus(&copy, &other), "another selection, other items");
        let translated = build_menus(&ctx_with_inbox_message(), Language::Portuguese);
        assert!(!same_menus(&copy, &translated), "another language");
        let compose = build_compose_menus(Language::English);
        assert!(!same_menus(&copy, &compose));
        assert!(same_menus(&compose, &copy_menus(&compose)));
    }

    #[gpui::test]
    fn install_menus_remembers_the_menu_bar_it_handed_over(cx: &mut gpui::TestAppContext) {
        cx.update(|cx| {
            let installed = |cx: &App| copy_menus(&cx.global::<InstalledMenus>().0);
            let menus = build_menus(&ctx_with_inbox_message(), Language::English);
            install_menus(cx, copy_menus(&menus));
            assert!(same_menus(&installed(cx), &menus));
            // The same menu bar again: kept as it was.
            install_menus(cx, copy_menus(&menus));
            assert!(same_menus(&installed(cx), &menus));
            let other = build_compose_menus(Language::English);
            install_menus(cx, copy_menus(&other));
            assert!(
                same_menus(&installed(cx), &other),
                "another one replaces it"
            );
        });
    }

    #[test]
    fn mailbox_menu_always_offers_get_new_mail() {
        let menus = build_menus(&CommandContext::default(), Language::English);
        let mailbox = menus
            .iter()
            .find(|menu| menu.name.as_ref() == "Mailbox")
            .expect("Mailbox menu");
        assert!(menu_has_action_label(
            mailbox,
            Key::CommandSyncNow.tr(Language::English)
        ));
    }

    #[test]
    fn message_menu_omits_delete_without_selection() {
        let menus = build_menus(&CommandContext::default(), Language::English);
        let message_menu = menus
            .iter()
            .find(|menu| menu.name.as_ref() == "Message")
            .expect("Message menu");
        assert!(!menu_has_action_label(
            message_menu,
            Key::CommandDelete.tr(Language::English),
        ));
    }

    #[test]
    fn file_menu_always_includes_compose() {
        let menus = build_menus(&CommandContext::default(), Language::English);
        let file_menu = menus
            .iter()
            .find(|menu| menu.name.as_ref() == "File")
            .expect("File menu");
        assert!(menu_has_action_label(
            file_menu,
            Key::ComposeWindowTitle.tr(Language::English),
        ));
    }

    #[test]
    fn compose_menus_include_send_attach_close_and_discard() {
        let menus = build_compose_menus(Language::English);
        let file_menu = menus
            .iter()
            .find(|menu| menu.name.as_ref() == "File")
            .expect("File menu");
        assert!(menu_has_action_label(
            file_menu,
            Key::ComposeSend.tr(Language::English),
        ));
        assert!(menu_has_action_label(
            file_menu,
            Key::ComposeAttach.tr(Language::English),
        ));
        assert!(menu_has_action_label(
            file_menu,
            Key::ComposeClose.tr(Language::English),
        ));
        assert!(menu_has_action_label(
            file_menu,
            Key::ComposeDiscard.tr(Language::English),
        ));
        assert!(
            !menus.iter().any(|menu| menu.name.as_ref() == "Message"),
            "compose surface should not show the Message menu"
        );
        assert!(
            !menus.iter().any(|menu| menu.name.as_ref() == "View"),
            "compose surface should not show the View menu"
        );
    }
}
