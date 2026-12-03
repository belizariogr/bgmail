//! GPUI actions for BGMail menus and key bindings.

use gpui::{actions, Action, SharedString};

actions!(
    bgmail,
    [
        Quit,
        ToggleCommandPalette,
        ComposeNew,
        OpenSettings,
        CheckForUpdates,
        ToggleSidebar,
        AppZoomIn,
        AppZoomOut,
        AppZoomReset,
        MessageDelete,
        MessageDeletePermanent,
        MessageRestore,
        MessageArchive,
        MessageMarkJunk,
        MessageToggleFlag,
        ComposeSend,
        ComposeAttach,
        ComposeDiscard,
        ComposeClose,
        FindInMessage,
        MessagePrint,
        MessageSave,
        MessageViewSource,
        MessageReply,
        MessageReplyAll,
        MessageForward,
        MessageToggleRead,
        GetNewMail,
        SelectNextMessage,
        SelectNextUnread,
        FocusSearch,
        OpenMoveMenu,
        OpenRowMenu,
        ExtendSelectionDown,
        ExtendSelectionUp,
        SelectAllMessages,
        SelectPreviousMessage,
        UndoLast,
    ]
);

/// Moves the selected message to a folder identified by its storage path.
#[derive(Clone, PartialEq, Eq, Debug, Action)]
#[action(namespace = bgmail, no_json)]
pub struct MoveMessageToFolder {
    pub path: SharedString,
}
