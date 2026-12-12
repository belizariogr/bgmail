//! Lightweight localization (i18n) for the BGMail UI.
//!
//! The active [`Language`] is stored as a [`gpui::Global`] and read through the
//! [`ActiveLanguage`] trait, mirroring how the theme is handled. UI strings are
//! resolved at render time, so switching the language updates the whole UI live.
//!
//! Only UI chrome is translated here (standard mailbox names, settings labels,
//! buttons, status bar), one file per language under `locale/`, each with every key. Message/account contents are sample data and stay as
//! provided, since real e-mail arrives in whatever language the sender used.

mod ar;
mod de;
mod en;
mod es;
mod fr;
mod hi;
mod it;
mod ja;
mod ko;
mod pt_br;
mod ru;
mod zh_cn;

use gpui::{App, Global};

use crate::dates::DateText;

/// Languages supported by the UI. English is the default.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum Language {
    #[default]
    English,
    /// Brazilian Portuguese.
    Portuguese,
    Spanish,
    French,
    German,
    Italian,
    Russian,
    /// Simplified Chinese.
    Chinese,
    Japanese,
    Korean,
    Arabic,
    Hindi,
}

impl Language {
    /// All languages, in the order they should appear in a selector.
    pub const ALL: [Language; 12] = [
        Language::English,
        Language::Portuguese,
        Language::Spanish,
        Language::French,
        Language::German,
        Language::Italian,
        Language::Russian,
        Language::Chinese,
        Language::Japanese,
        Language::Korean,
        Language::Arabic,
        Language::Hindi,
    ];

    /// How the language is saved in the config.
    pub fn code(self) -> &'static str {
        match self {
            Language::English => "en",
            Language::Portuguese => "pt-BR",
            Language::Spanish => "es",
            Language::French => "fr",
            Language::German => "de",
            Language::Italian => "it",
            Language::Russian => "ru",
            Language::Chinese => "zh-CN",
            Language::Japanese => "ja",
            Language::Korean => "ko",
            Language::Arabic => "ar",
            Language::Hindi => "hi",
        }
    }

    /// The language saved as `code`; the default for anything else, such as a language
    /// a newer version added.
    pub fn from_code(code: &str) -> Self {
        Language::ALL
            .into_iter()
            .find(|language| language.code() == code)
            .unwrap_or_default()
    }

    /// The language of a system set to `tag` ("pt-PT", "de_AT.UTF-8"): the one that
    /// shares its first part, as there is one variant of each. The default for others.
    pub fn from_system_tag(tag: &str) -> Self {
        fn base(tag: &str) -> String {
            tag.split(['-', '_', '.', '@'])
                .next()
                .unwrap_or_default()
                .to_lowercase()
        }
        Language::ALL
            .into_iter()
            .find(|language| base(language.code()) == base(tag))
            .unwrap_or_default()
    }

    /// Endonym shown in the UI (a language is always named in itself).
    pub fn label(self) -> &'static str {
        match self {
            Language::English => "English",
            Language::Portuguese => "Português (Brasil)",
            Language::Spanish => "Español",
            Language::French => "Français",
            Language::German => "Deutsch",
            Language::Italian => "Italiano",
            Language::Russian => "Русский",
            Language::Chinese => "简体中文",
            Language::Japanese => "日本語",
            Language::Korean => "한국어",
            Language::Arabic => "العربية",
            Language::Hindi => "हिन्दी",
        }
    }

    /// How dates are written.
    pub(crate) fn dates(self) -> &'static DateText {
        match self {
            Language::English => &en::DATES,
            Language::Portuguese => &pt_br::DATES,
            Language::Spanish => &es::DATES,
            Language::French => &fr::DATES,
            Language::German => &de::DATES,
            Language::Italian => &it::DATES,
            Language::Russian => &ru::DATES,
            Language::Chinese => &zh_cn::DATES,
            Language::Japanese => &ja::DATES,
            Language::Korean => &ko::DATES,
            Language::Arabic => &ar::DATES,
            Language::Hindi => &hi::DATES,
        }
    }

    /// Whether it is written right to left, as the windows then are laid out: Gmail and
    /// Thunderbird mirror theirs too.
    pub fn is_rtl(self) -> bool {
        self == Language::Arabic
    }

    /// Whether decimals come after a comma.
    pub fn decimal_comma(self) -> bool {
        !matches!(
            self,
            Language::English
                | Language::Chinese
                | Language::Japanese
                | Language::Korean
                | Language::Hindi
                | Language::Arabic
        )
    }

    /// What goes between a label and its value: in French, with a space before it.
    fn colon(self) -> &'static str {
        match self {
            Language::French => "\u{a0}: ",
            _ => ": ",
        }
    }

    /// The units of a file's size, from the byte up.
    pub fn size_units(self) -> [&'static str; 5] {
        match self {
            Language::French => ["o", "Ko", "Mo", "Go", "To"],
            Language::Russian => ["Б", "КБ", "МБ", "ГБ", "ТБ"],
            Language::Arabic => ["بايت", "كيلوبايت", "ميغابايت", "غيغابايت", "تيرابايت"],
            _ => ["B", "KB", "MB", "GB", "TB"],
        }
    }

    /// The form of `forms` (separated by `|`) that goes with `count`; the last one, if
    /// the language has fewer.
    fn plural(self, forms: &'static str, count: usize) -> &'static str {
        let form = match self {
            Language::French | Language::Hindi => usize::from(count > 1),
            Language::Arabic => match (count, count % 100) {
                (0..=2, _) => count,
                (_, 3..=10) => 3,
                (_, 11..) => 4,
                _ => 5,
            },
            Language::Russian => match (count % 10, count % 100) {
                (1, tens) if tens != 11 => 0,
                (2..=4, tens) if !(12..=14).contains(&tens) => 1,
                _ => 2,
            },
            Language::Chinese | Language::Japanese | Language::Korean => 0,
            _ => usize::from(count != 1),
        };
        forms
            .split('|')
            .nth(form)
            .or_else(|| forms.rsplit('|').next())
            .unwrap_or(forms)
    }
}

/// Translatable UI strings. Each key maps to one string per [`Language`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Key {
    MailboxInbox,
    MailboxDrafts,
    MailboxSent,
    MailboxJunk,
    MailboxTrash,
    MailboxArchive,
    MailboxFlagged,

    SettingsGeneral,
    SettingsAccounts,
    SettingsAppearance,
    SettingsNotifications,
    SettingsPrivacy,

    SettingsTitle,
    ThemeLabel,
    ThemeLight,
    ThemeDark,
    ReaderWhiteBackground,
    ComposeWhiteBackground,

    AppNameLabel,
    VersionLabel,
    LanguageLabel,
    AddAccount,
    ViewZoomIn,
    ViewZoomOut,
    ViewZoomReset,
    OnboardingWelcomeTitle,
    OnboardingWelcomeBody,
    OnboardingFastTitle,
    OnboardingFastBody,
    OnboardingAccountsTitle,
    OnboardingAccountsBody,
    OnboardingPrivateTitle,
    OnboardingPrivateBody,
    OnboardingGetStarted,
    OnboardingThemeTitle,
    OnboardingThemeBody,
    OnboardingAccountTitle,
    OnboardingAccountBody,
    OnboardingAccountConnected,
    OnboardingSkip,
    OnboardingDoneTitle,
    OnboardingDoneBodyAccount,
    OnboardingDoneBodyNoAccount,
    OnboardingDefaultApp,
    OnboardingDefaultAppHint,
    OnboardingFinish,
    OnboardingBack,
    OnboardingContinue,

    DesktopNotifications,

    RemoteImagesLabel,
    RemoteImagesHint,
    AlwaysLoadRemoteImages,
    BlockedElements,

    SearchPlaceholder,
    SearchClear,
    SearchActiveTitle,
    SearchNoResults,
    ReaderNoSelection,
    ReaderZoomReset,

    ToolbarToggleSidebar,
    ToolbarReply,
    ToolbarReplyAll,
    ToolbarForward,
    ToolbarFlag,
    ToolbarMove,
    ToolbarFilter,
    FilterAll,
    FilterUnread,
    FilterStarred,
    FilterAttachments,
    FilterNoResults,
    /// The list of a folder whose mail hasn't been downloaded yet.
    ListDownloading,
    ToolbarMore,

    CommandPalette,
    CommandDelete,
    CommandDeletePermanent,
    CommandRestore,
    CommandArchive,
    CommandMarkJunk,
    CommandFlag,
    CommandUnflag,
    CommandPrint,
    CommandFindFromSender,
    PrintFrom,
    PrintDate,
    CommandMoveTo,

    ComposeWindowTitle,
    ComposeSend,
    ComposeAttach,
    ComposeDiscard,
    ComposeClose,
    ComposeFrom,
    ComposeTo,
    ComposeCc,
    ComposeBcc,
    ComposeSubject,
    ComposeCcBcc,
    ComposeFieldPlaceholder,
    ComposeBodyPlaceholder,
    // Reader: context menu and find bar.
    CtxCopy,
    CtxSelectAll,
    CtxOpenLink,
    CtxCopyLink,
    FindPlaceholder,
    FindMatches,
    FindNoMatches,
    // Reader: plain-text fallback notices.
    NoticeTooDeep,
    NoticeCrashed,
    NoticeViewNormally,
    NoticeClipped,
    StatusBodyFailed,
    StatusBodyRejected,
    ComposeBodyTooLarge,
    StatusForwardNeedsBody,
    StatusPrintNeedsBody,
    FolderMenuSearch,
    FolderMenuNew,
    FolderMenuNewSub,
    FolderNewSubTitle,
    FolderNameSlash,
    FolderNameReserved,
    FolderHoldsSystem,
    FolderMailKeepsArriving,
    FolderMenuRename,
    FolderMenuDelete,
    FolderDeleteConfirm,
    FolderDeleteToTrash,
    FolderDeleteGmailToTrash,
    FolderDeleteNoTrash,
    FolderNewTitle,
    FolderRenameTitle,
    FolderNamePlaceholder,
    FolderCreate,
    FolderRename,
    FolderNameEmpty,
    FolderNameTaken,
    StatusMessageSent,
    StatusSendFailed,
    StatusSentCopyFailed,
    ComposeOriginalSending,
    StatusSendRetrying,
    StatusSyncing,
    StatusOffline,
    StatusAuthFailed,
    StatusSyncError,
    ReaderLoadingBody,
    FormatUndo,
    FormatRedo,
    FormatFont,
    FormatSansSerif,
    FormatSerif,
    FormatFixedWidth,
    FormatWide,
    FormatNarrow,
    FormatSize,
    FormatSmall,
    FormatNormal,
    FormatLarge,
    FormatHuge,
    FormatBold,
    FormatItalic,
    FormatUnderline,
    FormatColor,
    FormatAlign,
    FormatAlignLeft,
    FormatAlignCenter,
    FormatAlignRight,
    FormatNumbered,
    FormatBullets,
    FormatIndentLess,
    FormatIndentMore,
    FormatImage,
    FormatImageTooLarge,
    FormatImageUnsupported,
    FormatImageTooManyPixels,
    FormatImageUnreadable,
    SettingsSignatures,
    SignaturesHint,
    SignatureNew,
    SignatureDefaultName,
    SignatureName,
    SignaturePlaceholder,
    SignatureDelete,
    SignatureDeleteConfirm,
    SignatureDeleteDetail,
    SignatureEmpty,
    SignatureDefaults,
    SignatureForNew,
    SignatureForReplies,
    SignatureNone,
    SignatureNoAccounts,
    SignatureSaveFailed,
    ComposeSignature,
    ComposeManageSignatures,
    DefaultAppLabel,
    DefaultAppIsDefault,
    DefaultAppNotDefault,
    DefaultAppSet,
    DefaultAppNotInstalled,
    DefaultAppFailed,
    DefaultAppFinishInSettings,
    MenuAbout,
    MenuCheckUpdates,
    MenuServices,
    MenuQuit,
    MenuUndo,
    MenuRedo,
    MenuCut,
    MenuCopy,
    MenuPaste,
    MenuSelectAll,
    MenuEdit,
    MenuFile,
    MenuView,
    MenuMailbox,
    MenuMessage,
    AccountMicrosoftNotConfigured,
    AccountFieldAliases,
    AccountAliasesPlaceholder,
    AccountAliasesInvalid,
    SettingsFilters,
    FiltersHint,
    FiltersEmpty,
    FilterNew,
    FilterWords,
    FilterAttachment,
    FilterAccount,
    FilterAllAccounts,
    FilterMoveTo,
    FilterKeep,
    FilterMarkRead,
    FilterStar,
    FilterDelete,
    FilterEdit,
    FilterApply,
    FilterIncomplete,
    FilterSaveFailed,
    CommandFilterLike,
    StatusSearchingServers,
    /// A search while some folders' mail is still downloading.
    StatusSearchIncomplete,
    SettingsConversationView,
    ConversationDeleteMessage,
    FormatLink,
    FormatLinkText,
    FormatLinkAddress,
    FormatLinkApply,
    FormatLinkRemove,
    FormatLinkInvalid,
    FormatImageSize,
    FormatImageSmall,
    FormatImageMedium,
    FormatImageBest,
    ComposeRemoveQuote,
    ComposeForgotAttachment,
    ComposeForgotAttachmentDetail,
    ComposeSendAnyway,
    ComposeNoSubjectConfirm,
    CommandSaveMessage,
    CommandViewSource,
    StatusSourceNeedsBody,
    CommandUnsubscribe,
    UnsubscribeConfirm,
    UnsubscribeByRequest,
    UnsubscribeByMail,
    UnsubscribeByPage,
    UnsubscribeFailed,
    UnsubscribeDone,
    ShieldLoadOnce,
    ShieldLoadAlways,
    PrivacyImageSenders,
    FolderMenuMarkAllRead,
    FolderMenuEmptyTrash,
    FolderMenuEmptyJunk,
    ComposeSchedule,
    ScheduleTomorrowMorning,
    ScheduleTomorrowAfternoon,
    ScheduleMondayMorning,
    SchedulePick,
    ScheduleTime,
    ScheduleInvalid,
    UnsentSendNow,
    OutboxTitle,
    CommandUndo,
    NoticeUndone,
    NoticeTooLate,
    NoticeSending,
    NoticeScheduled,
    SettingsUndoSend,
    SettingsUndoSendOff,
    AccountPop3Server,
    AccountPop3Keep,
    SignatureImport,
    SignatureImportFailed,
    ComposeDraftFailed,
    CommandEditDraft,
    ReaderDraftNotice,
    ReaderPreparingBody,
    ComposeToggleQuote,
    ReaderTo,
    ReaderSentTo,
    ReaderMe,
    ReaderShowDetails,
    ReaderCc,
    WelcomeTitle,
    WelcomeBody,
    CommandMarkRead,
    CommandMarkUnread,
    CommandSyncNow,
    QuoteFrom,
    QuoteDate,
    QuoteSubject,
    QuoteTo,
    ForwardHeader,
    ComposeLocalAccount,
    ComposeNoRecipients,
    ComposeInvalidAddress,
    ComposeAttachTooLarge,
    ComposeAttachReadFailed,
    ComposeRemoveAttachment,
    ComposeAttachLoading,
    ComposeDiscardConfirm,
    ComposeDiscardDetail,
    ComposeDiscardButton,
    ComposeCancelButton,
    ComposeCannotSend,
    ComposeNoAccount,
    AccountAddTitle,
    AccountServiceTitle,
    AccountServiceGoogleHint,
    AccountServiceMicrosoftHint,
    AccountServiceAppPasswordHint,
    AccountServiceOther,
    AccountServiceOtherHint,
    AccountServiceChange,
    AccountFieldName,
    AccountFieldEmail,
    AccountFieldPassword,
    AccountNamePlaceholder,
    AccountEmailPlaceholder,
    AccountSignInWith,
    AccountUseAppPassword,
    AccountUseSignInWith,
    AccountGoogleNotConfigured,
    AccountWaitingForBrowser,
    SignInPageDoneTitle,
    SignInPageDoneBody,
    SignInPageFailedTitle,
    SignInPageFailedBody,
    AccountSetupConnecting,
    AccountSetupSignedIn,
    OnboardingDoneBodyProblem,
    AccountSetupConnectingBody,
    AccountSetupSyncing,
    AccountSetupSyncingBody,
    AccountSetupBackground,
    AccountManualSettings,
    AccountImapServer,
    AccountSmtpServer,
    AccountFieldHost,
    AccountFieldPort,
    AccountFieldUsername,
    AccountSecurityNone,
    AccountConnect,
    AccountChecking,
    AccountLookingUp,
    AccountCancel,
    AccountSave,
    AccountUpdatePassword,
    AccountEditNames,
    AccountFieldSender,
    AccountSenderPlaceholder,
    ComposeRemoveRecipient,
    AccountNewPassword,
    AccountSignInAgain,
    SignInAlertTitle,
    SignInAlertOAuth,
    SignInAlertOAuthMissing,
    SignInAlertPassword,
    SignInAlertPasswordMissing,
    SignInAlertRetry,
    SignInAlertLater,
    SignInAlertConnected,
    SignInAlertServerReply,
    SignInAlertClose,
    AccountRemove,
    AccountRemoveConfirm,
    AccountRemoveDetail,
    AccountBadgeLocal,
    AccountUpToDate,
    AccountSyncing,
    AccountOffline,
    AccountSignInFailed,
    AccountPasswordMissing,
    AccountSignInUnavailable,
    AccountLocalOnly,
    AccountNoteAppPassword,
    AccountNoteProtonBridge,
    AccountNoteEnableImap,
    AccountErrInvalidEmail,
    AccountErrPasswordRequired,
    AccountErrHostRequired,
    AccountErrInvalidPort,
    AccountErrAlreadyAdded,
    AccountErrWrongPassword,
    AccountErrSignInDenied,
    AccountErrCannotReach,
    AccountErrCertificate,
    AccountErrCancelled,
    AccountErrUnexpected,
    AccountErrDifferentAccount,
    AccountErrSaveFailed,
    AccountErrSecretNotKept,
    NotificationsHint,
    CommandMuteSender,
    CommandNotifySender,
    NoticeSenderMuted,
    NoticeSenderNotified,
    NotifyMutedSenders,
    NotifyMutedHint,
    NotifyAllowedSenders,
    NotifyAllowedHint,
    NotifyNoSenders,
    NotifyAllowSender,
    NotifyFromJunk,
    NotifyRemoveSender,
    NotifyMoreSenders,
    UpdatesTitle,
    UpdatesAutomatic,
    UpdatesCheck,
    UpdatesChecking,
    UpdatesUpToDate,
    UpdatesCheckFailed,
    UpdatesDownloading,
    UpdatesReady,
    UpdatesPassword,
    UpdatesWrongPassword,
    UpdatesInstalling,
    UpdatesInstalled,
    UpdatesInstallOnRestart,
    UpdatesAvailable,
    UpdatesFailed,
    UpdatesInstall,
    UpdatesRestart,
    UpdatesDownloadPage,
    UpdatesWhatsNew,
    UpdatesAdminPrompt,
    UpdatesPasswordPlaceholder,
    StatusUpdateRestart,
    StatusUpdateInstall,
    StatusUpdateAvailable,
    StatusUpdateFailed,
    UpdateDialogTitle,
    UpdateDialogRestart,
    UpdateDialogInstall,
    UpdateDialogLater,
    UpdateDialogNow,
    UpdateDialogClose,
    AttachmentOpen,
    /// Default action of a new-mail notification (servers that show it as a button).
    NotificationOpen,
    AttachmentSaveAs,
    AttachmentSaveToDownloads,
    StatusAttachmentSaved,
    StatusAttachmentFailed,
    StatusAttachmentOpenFailed,
    StatusAttachmentRunsCode,
    StatusDatabaseReplaced,
    StatusActionFailed,
    StatusNoDestination,
    StatusRemoveAccountFailed,
    UnsentNoSubject,
    UnsentMaybeSent,
    UnsentRetrying,
    UnsentBusy,
    UnsentBeingEdited,
    UnsentRetry,
    UnsentEdit,
    UnsentDiscardDetail,
    UnsentActionFailed,

    // With `{n}` and one form per grammatical number: see [`Language::plural`].
    CountMessages,
    CountAccounts,
    CountSelected,
    CountFound,
    CountUnread,
    CountUnsent,
    CountScheduled,
    CountNewMessages,
    DeleteForeverOne,
    DeleteForeverMany,
    MovedOne,
    MovedMany,
    ReplyAttribution,
    StatusUpdatedAt,
    StatusZoom,
    DateYesterday,
}

impl Key {
    /// Resolves this key to its text in the given language.
    pub fn tr(self, language: Language) -> &'static str {
        match language {
            Language::English => en::text(self),
            Language::Portuguese => pt_br::text(self),
            Language::Spanish => es::text(self),
            Language::French => fr::text(self),
            Language::German => de::text(self),
            Language::Italian => it::text(self),
            Language::Russian => ru::text(self),
            Language::Chinese => zh_cn::text(self),
            Language::Japanese => ja::text(self),
            Language::Korean => ko::text(self),
            Language::Arabic => ar::text(self),
            Language::Hindi => hi::text(self),
        }
    }

    /// This label followed by its value: "To: Ana", "Could not save: disk full".
    pub fn with(self, language: Language, value: &dyn std::fmt::Display) -> String {
        format!("{}{}{value}", self.tr(language), language.colon())
    }

    /// The text of a key with a form per grammatical number, for `count` of something,
    /// with `{n}` filled in.
    fn count(self, language: Language, count: usize) -> String {
        language
            .plural(self.tr(language), count)
            .replace("{n}", &count.to_string())
    }
}
/// Message list header: number of messages in the current mailbox.
pub fn message_count(language: Language, count: usize) -> String {
    Key::CountMessages.count(language, count)
}

/// Reader pane while several messages are selected.
pub fn messages_selected(language: Language, count: usize) -> String {
    Key::CountSelected.count(language, count)
}

/// Question before deleting a multiple selection for good.
pub fn delete_forever_confirm(language: Language, count: usize) -> String {
    match count {
        1 => Key::DeleteForeverOne.tr(language).to_string(),
        _ => Key::DeleteForeverMany.count(language, count),
    }
}

/// Notice after messages went to another folder.
pub fn moved_notice(language: Language, count: usize, folder: &str) -> String {
    let text = match count {
        1 => Key::MovedOne.tr(language).to_string(),
        _ => Key::MovedMany.count(language, count),
    };
    text.replace("{folder}", folder)
}

/// Summary of a burst of new mail.
pub fn new_messages(language: Language, count: usize) -> String {
    Key::CountNewMessages.count(language, count)
}

/// Status bar (left): account and message counts.
pub fn status_counts(language: Language, accounts: usize, messages: usize) -> String {
    format!(
        "{} · {}",
        Key::CountAccounts.count(language, accounts),
        Key::CountMessages.count(language, messages)
    )
}

/// Status bar (left) while a search filter is active.
pub fn status_search_counts(
    language: Language,
    accounts: usize,
    showing: usize,
    total: usize,
) -> String {
    // The noun goes with the total.
    let found = language
        .plural(Key::CountFound.tr(language), total)
        .replace("{n}", &showing.to_string())
        .replace("{total}", &total.to_string());
    format!("{} · {found}", Key::CountAccounts.count(language, accounts))
}

/// Status bar (right): unread count.
pub fn status_unread(language: Language, unread: usize) -> String {
    Key::CountUnread.count(language, unread)
}

/// Status bar (right): outgoing messages that stopped retrying.
pub fn status_unsent(language: Language, unsent: usize) -> String {
    Key::CountUnsent.count(language, unsent)
}

/// Status bar: messages waiting for the time they were scheduled for.
pub fn status_scheduled(language: Language, scheduled: usize) -> String {
    Key::CountScheduled.count(language, scheduled)
}

/// Attribution line above a quoted reply.
pub fn reply_attribution(language: Language, date: &str, sender: &str) -> String {
    Key::ReplyAttribution
        .tr(language)
        .replace("{date}", date)
        .replace("{sender}", sender)
}

/// Status bar (right): time of the last completed sync (`time` preformatted).
pub fn status_updated_at(language: Language, time: &str) -> String {
    Key::StatusUpdatedAt.tr(language).replace("{time}", time)
}

/// A zoom level as text (`zoom` = 1 for 100%): the status bar's note for the whole app,
/// the tooltip of the reader's zoom icon.
pub fn status_zoom(language: Language, zoom: f32) -> String {
    Key::StatusZoom
        .tr(language)
        .replace("{}", &zoom_percent(zoom))
}

/// A zoom level as a percentage (`zoom` = 1 for `100%`).
pub fn zoom_percent(zoom: f32) -> String {
    format!("{}%", (zoom * 100.0).round())
}

/// Global holding the active UI language.
struct GlobalLanguage(Language);

impl Global for GlobalLanguage {}

/// Initializes the localization system with the given language.
pub fn init(language: Language, cx: &mut App) {
    cx.set_global(GlobalLanguage(language));
    cx.set_right_to_left(language.is_rtl());
}

/// Replaces the active language (updates the UI on the next render).
pub fn set_language(language: Language, cx: &mut App) {
    cx.set_global(GlobalLanguage(language));
    cx.set_right_to_left(language.is_rtl());
    // Like the theme, the language is a global read at render time; redraw every
    // open window so the change applies live everywhere, not just here.
    cx.refresh_windows();
}

/// Reads the active language from a context.
pub trait ActiveLanguage {
    /// Returns the active UI language.
    fn language(&self) -> Language;
}

impl ActiveLanguage for App {
    fn language(&self) -> Language {
        self.global::<GlobalLanguage>().0
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[gpui::test]
    fn arabic_lays_the_windows_out_from_right_to_left(cx: &mut gpui::TestAppContext) {
        cx.update(|cx| {
            init(Language::Arabic, cx);
            assert!(cx.right_to_left());
            set_language(Language::Hindi, cx);
            assert!(!cx.right_to_left());
        });
    }

    #[test]
    fn every_language_survives_its_saved_code() {
        for language in Language::ALL {
            assert_eq!(Language::from_code(language.code()), language);
        }
    }

    #[test]
    fn an_unknown_saved_language_falls_back_to_the_default() {
        assert_eq!(Language::from_code("xx"), Language::default());
        assert_eq!(Language::from_code(""), Language::default());
    }

    const ALL_KEYS: [Key; 485] = [
        Key::AccountSetupSignedIn,
        Key::OnboardingDoneBodyProblem,
        Key::SignInPageDoneTitle,
        Key::SignInPageDoneBody,
        Key::SignInPageFailedTitle,
        Key::SignInPageFailedBody,
        Key::AccountSetupConnecting,
        Key::AccountSetupConnectingBody,
        Key::AccountSetupSyncing,
        Key::AccountSetupSyncingBody,
        Key::AccountSetupBackground,
        Key::StatusDatabaseReplaced,
        Key::ViewZoomIn,
        Key::ViewZoomOut,
        Key::ViewZoomReset,
        Key::OnboardingWelcomeTitle,
        Key::OnboardingWelcomeBody,
        Key::OnboardingFastTitle,
        Key::OnboardingFastBody,
        Key::OnboardingAccountsTitle,
        Key::OnboardingAccountsBody,
        Key::OnboardingPrivateTitle,
        Key::OnboardingPrivateBody,
        Key::OnboardingGetStarted,
        Key::OnboardingThemeTitle,
        Key::OnboardingThemeBody,
        Key::OnboardingAccountTitle,
        Key::OnboardingAccountBody,
        Key::OnboardingAccountConnected,
        Key::OnboardingSkip,
        Key::OnboardingDoneTitle,
        Key::OnboardingDoneBodyAccount,
        Key::OnboardingDoneBodyNoAccount,
        Key::OnboardingDefaultApp,
        Key::OnboardingDefaultAppHint,
        Key::OnboardingFinish,
        Key::OnboardingBack,
        Key::OnboardingContinue,
        Key::MailboxInbox,
        Key::MailboxDrafts,
        Key::MailboxSent,
        Key::MailboxJunk,
        Key::MailboxTrash,
        Key::MailboxArchive,
        Key::MailboxFlagged,
        Key::SettingsGeneral,
        Key::SettingsAccounts,
        Key::SettingsAppearance,
        Key::SettingsNotifications,
        Key::SettingsPrivacy,
        Key::SettingsTitle,
        Key::ThemeLabel,
        Key::ThemeLight,
        Key::ThemeDark,
        Key::ReaderWhiteBackground,
        Key::ComposeWhiteBackground,
        Key::AppNameLabel,
        Key::VersionLabel,
        Key::LanguageLabel,
        Key::AddAccount,
        Key::DesktopNotifications,
        Key::RemoteImagesLabel,
        Key::RemoteImagesHint,
        Key::AlwaysLoadRemoteImages,
        Key::BlockedElements,
        Key::SearchPlaceholder,
        Key::SearchClear,
        Key::SearchActiveTitle,
        Key::SearchNoResults,
        Key::ReaderNoSelection,
        Key::ReaderZoomReset,
        Key::ToolbarToggleSidebar,
        Key::ToolbarReply,
        Key::ToolbarReplyAll,
        Key::ToolbarForward,
        Key::ToolbarFlag,
        Key::ToolbarMove,
        Key::ToolbarFilter,
        Key::FilterAll,
        Key::FilterUnread,
        Key::FilterStarred,
        Key::FilterAttachments,
        Key::FilterNoResults,
        Key::ListDownloading,
        Key::ToolbarMore,
        Key::ComposeWindowTitle,
        Key::ComposeSend,
        Key::ComposeAttach,
        Key::ComposeDiscard,
        Key::ComposeClose,
        Key::ComposeFrom,
        Key::ComposeTo,
        Key::ComposeCc,
        Key::ComposeBcc,
        Key::ComposeSubject,
        Key::ComposeCcBcc,
        Key::ComposeFieldPlaceholder,
        Key::ComposeBodyPlaceholder,
        Key::CtxCopy,
        Key::CtxSelectAll,
        Key::CtxOpenLink,
        Key::CtxCopyLink,
        Key::FindPlaceholder,
        Key::FindMatches,
        Key::FindNoMatches,
        Key::NoticeTooDeep,
        Key::NoticeCrashed,
        Key::NoticeViewNormally,
        Key::NoticeClipped,
        Key::CommandPrint,
        Key::FolderMenuSearch,
        Key::FolderMenuNew,
        Key::FolderMenuNewSub,
        Key::FolderNewSubTitle,
        Key::FolderNameSlash,
        Key::FolderNameReserved,
        Key::FolderHoldsSystem,
        Key::FolderMailKeepsArriving,
        Key::FolderMenuRename,
        Key::FolderMenuDelete,
        Key::FolderDeleteConfirm,
        Key::FolderDeleteToTrash,
        Key::FolderDeleteGmailToTrash,
        Key::FolderDeleteNoTrash,
        Key::FolderNewTitle,
        Key::FolderRenameTitle,
        Key::FolderNamePlaceholder,
        Key::FolderCreate,
        Key::FolderRename,
        Key::FolderNameEmpty,
        Key::FolderNameTaken,
        Key::CommandFindFromSender,
        Key::PrintFrom,
        Key::PrintDate,
        Key::StatusBodyFailed,
        Key::StatusBodyRejected,
        Key::ComposeBodyTooLarge,
        Key::StatusForwardNeedsBody,
        Key::StatusPrintNeedsBody,
        Key::StatusMessageSent,
        Key::StatusSendFailed,
        Key::StatusSentCopyFailed,
        Key::ComposeOriginalSending,
        Key::StatusSendRetrying,
        Key::StatusSyncing,
        Key::StatusOffline,
        Key::StatusAuthFailed,
        Key::StatusSyncError,
        Key::ReaderLoadingBody,
        Key::FormatUndo,
        Key::FormatRedo,
        Key::FormatFont,
        Key::FormatSansSerif,
        Key::FormatSerif,
        Key::FormatFixedWidth,
        Key::FormatWide,
        Key::FormatNarrow,
        Key::FormatSize,
        Key::FormatSmall,
        Key::FormatNormal,
        Key::FormatLarge,
        Key::FormatHuge,
        Key::FormatBold,
        Key::FormatItalic,
        Key::FormatUnderline,
        Key::FormatColor,
        Key::FormatAlign,
        Key::FormatAlignLeft,
        Key::FormatAlignCenter,
        Key::FormatAlignRight,
        Key::FormatNumbered,
        Key::FormatBullets,
        Key::FormatIndentLess,
        Key::FormatIndentMore,
        Key::FormatImage,
        Key::FormatImageTooLarge,
        Key::FormatImageUnsupported,
        Key::FormatImageTooManyPixels,
        Key::FormatImageUnreadable,
        Key::SettingsSignatures,
        Key::SignaturesHint,
        Key::SignatureNew,
        Key::SignatureDefaultName,
        Key::SignatureName,
        Key::SignaturePlaceholder,
        Key::SignatureDelete,
        Key::SignatureDeleteConfirm,
        Key::SignatureDeleteDetail,
        Key::SignatureEmpty,
        Key::SignatureDefaults,
        Key::SignatureForNew,
        Key::SignatureForReplies,
        Key::SignatureNone,
        Key::SignatureNoAccounts,
        Key::SignatureSaveFailed,
        Key::ComposeSignature,
        Key::ComposeManageSignatures,
        Key::DefaultAppLabel,
        Key::DefaultAppIsDefault,
        Key::DefaultAppNotDefault,
        Key::DefaultAppSet,
        Key::DefaultAppNotInstalled,
        Key::DefaultAppFailed,
        Key::DefaultAppFinishInSettings,
        Key::MenuAbout,
        Key::MenuCheckUpdates,
        Key::MenuServices,
        Key::MenuQuit,
        Key::MenuUndo,
        Key::MenuRedo,
        Key::MenuCut,
        Key::MenuCopy,
        Key::MenuPaste,
        Key::MenuSelectAll,
        Key::MenuEdit,
        Key::MenuFile,
        Key::MenuView,
        Key::MenuMailbox,
        Key::MenuMessage,
        Key::AccountMicrosoftNotConfigured,
        Key::AccountFieldAliases,
        Key::AccountAliasesPlaceholder,
        Key::AccountAliasesInvalid,
        Key::SettingsFilters,
        Key::FiltersHint,
        Key::FiltersEmpty,
        Key::FilterNew,
        Key::FilterWords,
        Key::FilterAttachment,
        Key::FilterAccount,
        Key::FilterAllAccounts,
        Key::FilterMoveTo,
        Key::FilterKeep,
        Key::FilterMarkRead,
        Key::FilterStar,
        Key::FilterDelete,
        Key::FilterEdit,
        Key::FilterApply,
        Key::FilterIncomplete,
        Key::FilterSaveFailed,
        Key::CommandFilterLike,
        Key::StatusSearchingServers,
        Key::StatusSearchIncomplete,
        Key::SettingsConversationView,
        Key::ConversationDeleteMessage,
        Key::FormatLink,
        Key::FormatLinkText,
        Key::FormatLinkAddress,
        Key::FormatLinkApply,
        Key::FormatLinkRemove,
        Key::FormatLinkInvalid,
        Key::FormatImageSize,
        Key::FormatImageSmall,
        Key::FormatImageMedium,
        Key::FormatImageBest,
        Key::ComposeRemoveQuote,
        Key::ComposeForgotAttachment,
        Key::ComposeForgotAttachmentDetail,
        Key::ComposeSendAnyway,
        Key::ComposeNoSubjectConfirm,
        Key::CommandSaveMessage,
        Key::CommandViewSource,
        Key::StatusSourceNeedsBody,
        Key::CommandUnsubscribe,
        Key::UnsubscribeConfirm,
        Key::UnsubscribeByRequest,
        Key::UnsubscribeByMail,
        Key::UnsubscribeByPage,
        Key::UnsubscribeFailed,
        Key::UnsubscribeDone,
        Key::ShieldLoadOnce,
        Key::ShieldLoadAlways,
        Key::PrivacyImageSenders,
        Key::FolderMenuMarkAllRead,
        Key::FolderMenuEmptyTrash,
        Key::FolderMenuEmptyJunk,
        Key::ComposeSchedule,
        Key::ScheduleTomorrowMorning,
        Key::ScheduleTomorrowAfternoon,
        Key::ScheduleMondayMorning,
        Key::SchedulePick,
        Key::ScheduleTime,
        Key::ScheduleInvalid,
        Key::UnsentSendNow,
        Key::OutboxTitle,
        Key::CommandUndo,
        Key::NoticeUndone,
        Key::NoticeTooLate,
        Key::NoticeSending,
        Key::NoticeScheduled,
        Key::SettingsUndoSend,
        Key::SettingsUndoSendOff,
        Key::AccountPop3Server,
        Key::AccountPop3Keep,
        Key::SignatureImport,
        Key::SignatureImportFailed,
        Key::ComposeDraftFailed,
        Key::CommandEditDraft,
        Key::ReaderDraftNotice,
        Key::ReaderPreparingBody,
        Key::ComposeToggleQuote,
        Key::ReaderTo,
        Key::ReaderSentTo,
        Key::ReaderMe,
        Key::ReaderShowDetails,
        Key::ReaderCc,
        Key::WelcomeTitle,
        Key::WelcomeBody,
        Key::CommandMarkRead,
        Key::CommandMarkUnread,
        Key::CommandSyncNow,
        Key::QuoteFrom,
        Key::QuoteDate,
        Key::QuoteSubject,
        Key::QuoteTo,
        Key::ForwardHeader,
        Key::ComposeLocalAccount,
        Key::ComposeNoRecipients,
        Key::ComposeInvalidAddress,
        Key::ComposeAttachTooLarge,
        Key::ComposeAttachReadFailed,
        Key::ComposeRemoveAttachment,
        Key::ComposeAttachLoading,
        Key::ComposeDiscardConfirm,
        Key::ComposeDiscardDetail,
        Key::ComposeDiscardButton,
        Key::ComposeCancelButton,
        Key::ComposeCannotSend,
        Key::ComposeNoAccount,
        Key::AccountAddTitle,
        Key::AccountServiceTitle,
        Key::AccountServiceGoogleHint,
        Key::AccountServiceMicrosoftHint,
        Key::AccountServiceAppPasswordHint,
        Key::AccountServiceOther,
        Key::AccountServiceOtherHint,
        Key::AccountServiceChange,
        Key::AccountFieldName,
        Key::AccountFieldEmail,
        Key::AccountFieldPassword,
        Key::AccountNamePlaceholder,
        Key::AccountEmailPlaceholder,
        Key::AccountSignInWith,
        Key::AccountUseAppPassword,
        Key::AccountUseSignInWith,
        Key::AccountGoogleNotConfigured,
        Key::AccountWaitingForBrowser,
        Key::AccountManualSettings,
        Key::AccountImapServer,
        Key::AccountSmtpServer,
        Key::AccountFieldHost,
        Key::AccountFieldPort,
        Key::AccountFieldUsername,
        Key::AccountSecurityNone,
        Key::AccountConnect,
        Key::AccountChecking,
        Key::AccountLookingUp,
        Key::AccountCancel,
        Key::AccountSave,
        Key::AccountUpdatePassword,
        Key::AccountEditNames,
        Key::AccountFieldSender,
        Key::AccountSenderPlaceholder,
        Key::ComposeRemoveRecipient,
        Key::AccountNewPassword,
        Key::AccountSignInAgain,
        Key::SignInAlertTitle,
        Key::SignInAlertOAuth,
        Key::SignInAlertOAuthMissing,
        Key::SignInAlertPassword,
        Key::SignInAlertPasswordMissing,
        Key::SignInAlertRetry,
        Key::SignInAlertLater,
        Key::SignInAlertConnected,
        Key::SignInAlertServerReply,
        Key::SignInAlertClose,
        Key::AccountRemove,
        Key::AccountRemoveConfirm,
        Key::AccountRemoveDetail,
        Key::AccountBadgeLocal,
        Key::AccountUpToDate,
        Key::AccountSyncing,
        Key::AccountOffline,
        Key::AccountSignInFailed,
        Key::AccountPasswordMissing,
        Key::AccountSignInUnavailable,
        Key::AccountLocalOnly,
        Key::AccountNoteAppPassword,
        Key::AccountNoteProtonBridge,
        Key::AccountNoteEnableImap,
        Key::AccountErrInvalidEmail,
        Key::AccountErrPasswordRequired,
        Key::AccountErrHostRequired,
        Key::AccountErrInvalidPort,
        Key::AccountErrAlreadyAdded,
        Key::AccountErrWrongPassword,
        Key::AccountErrSignInDenied,
        Key::AccountErrCannotReach,
        Key::AccountErrCertificate,
        Key::AccountErrCancelled,
        Key::AccountErrUnexpected,
        Key::AccountErrDifferentAccount,
        Key::AccountErrSaveFailed,
        Key::AccountErrSecretNotKept,
        Key::NotificationsHint,
        Key::CommandMuteSender,
        Key::CommandNotifySender,
        Key::NoticeSenderMuted,
        Key::NoticeSenderNotified,
        Key::NotifyMutedSenders,
        Key::NotifyMutedHint,
        Key::NotifyAllowedSenders,
        Key::NotifyAllowedHint,
        Key::NotifyNoSenders,
        Key::NotifyAllowSender,
        Key::NotifyFromJunk,
        Key::NotifyRemoveSender,
        Key::NotifyMoreSenders,
        Key::UpdatesTitle,
        Key::UpdatesAutomatic,
        Key::UpdatesCheck,
        Key::UpdatesChecking,
        Key::UpdatesUpToDate,
        Key::UpdatesCheckFailed,
        Key::UpdatesDownloading,
        Key::UpdatesReady,
        Key::UpdatesPassword,
        Key::UpdatesWrongPassword,
        Key::UpdatesInstalling,
        Key::UpdatesInstalled,
        Key::UpdatesInstallOnRestart,
        Key::UpdatesAvailable,
        Key::UpdatesFailed,
        Key::UpdatesInstall,
        Key::UpdatesRestart,
        Key::UpdatesDownloadPage,
        Key::UpdatesWhatsNew,
        Key::UpdatesAdminPrompt,
        Key::UpdatesPasswordPlaceholder,
        Key::StatusUpdateRestart,
        Key::StatusUpdateInstall,
        Key::StatusUpdateAvailable,
        Key::StatusUpdateFailed,
        Key::UpdateDialogTitle,
        Key::UpdateDialogRestart,
        Key::UpdateDialogInstall,
        Key::UpdateDialogLater,
        Key::UpdateDialogNow,
        Key::UpdateDialogClose,
        Key::AttachmentOpen,
        Key::NotificationOpen,
        Key::AttachmentSaveAs,
        Key::AttachmentSaveToDownloads,
        Key::StatusAttachmentSaved,
        Key::StatusAttachmentFailed,
        Key::StatusAttachmentOpenFailed,
        Key::StatusAttachmentRunsCode,
        Key::StatusActionFailed,
        Key::StatusNoDestination,
        Key::StatusRemoveAccountFailed,
        Key::UnsentNoSubject,
        Key::UnsentMaybeSent,
        Key::UnsentRetrying,
        Key::UnsentBusy,
        Key::UnsentBeingEdited,
        Key::UnsentRetry,
        Key::UnsentEdit,
        Key::UnsentDiscardDetail,
        Key::UnsentActionFailed,
        Key::CountMessages,
        Key::CountAccounts,
        Key::CountSelected,
        Key::CountFound,
        Key::CountUnread,
        Key::CountUnsent,
        Key::CountScheduled,
        Key::CountNewMessages,
        Key::DeleteForeverOne,
        Key::DeleteForeverMany,
        Key::MovedOne,
        Key::MovedMany,
        Key::ReplyAttribution,
        Key::StatusUpdatedAt,
        Key::StatusZoom,
        Key::DateYesterday,
    ];

    #[test]
    fn every_key_has_text_in_every_language() {
        for key in ALL_KEYS {
            for language in Language::ALL {
                assert!(
                    !key.tr(language).is_empty(),
                    "{key:?} is empty in {language:?}"
                );
            }
        }
    }

    #[test]
    fn translations_differ_between_languages() {
        assert_eq!(Key::MailboxInbox.tr(Language::English), "Inbox");
        assert_eq!(
            Key::MailboxInbox.tr(Language::Portuguese),
            "Caixa de entrada"
        );
        assert_ne!(
            Key::SettingsTitle.tr(Language::English),
            Key::SettingsTitle.tr(Language::Portuguese)
        );
    }

    #[test]
    fn the_systems_language_is_used_where_there_is_one() {
        for (tag, language) in [
            ("pt-PT", Language::Portuguese),
            ("pt_BR.UTF-8", Language::Portuguese),
            ("en-GB", Language::English),
            ("zh_TW", Language::Chinese),
            ("ko", Language::Korean),
            ("C", Language::English),
            ("", Language::English),
        ] {
            assert_eq!(Language::from_system_tag(tag), language, "{tag}");
        }
    }

    /// What a text leaves to be filled in, sorted.
    fn placeholders(text: &str) -> Vec<&str> {
        let mut found: Vec<&str> = text
            .match_indices('{')
            .filter_map(|(at, _)| Some(&text[at..=at + text[at..].find('}')?]))
            .collect();
        found.sort_unstable();
        found
    }

    #[test]
    fn every_translation_has_the_placeholders_of_the_english_text() {
        for key in ALL_KEYS {
            let english = key.tr(Language::English);
            let expected = placeholders(english.split('|').next_back().unwrap());
            for language in Language::ALL {
                let text = key.tr(language);
                assert_eq!(
                    text.contains('|'),
                    english.contains('|') && text.contains('|')
                );
                for form in text.split('|') {
                    assert_eq!(placeholders(form), expected, "{key:?} in {language:?}");
                }
            }
        }
    }

    #[test]
    fn each_language_counts_its_own_way() {
        let count = |language, n| message_count(language, n);
        assert_eq!(count(Language::French, 0), "0 message");
        assert_eq!(count(Language::French, 2), "2 messages");
        for (n, text) in [
            (1, "1 сообщение"),
            (3, "3 сообщения"),
            (5, "5 сообщений"),
            (11, "11 сообщений"),
            (13, "13 сообщений"),
            (21, "21 сообщение"),
            (112, "112 сообщений"),
        ] {
            assert_eq!(count(Language::Russian, n), text);
        }
        for (n, form) in [
            (0, 0),
            (2, 2),
            (7, 3),
            (110, 3),
            (11, 4),
            (99, 4),
            (100, 5),
            (202, 5),
        ] {
            assert_eq!(
                Language::Arabic.plural("0|1|2|3|4|5", n),
                form.to_string(),
                "{n}"
            );
        }
        assert_eq!(Language::Hindi.plural("0|1", 0), "0");
        assert_eq!(
            count(Language::Japanese, 1).replace('1', "2"),
            count(Language::Japanese, 2)
        );
        assert_eq!(Key::ReaderTo.with(Language::French, &"Ana"), "À\u{a0}: Ana");
        assert!(Language::German.decimal_comma() && !Language::Korean.decimal_comma());
        assert_eq!(Language::Russian.size_units()[2], "МБ");
    }

    /// What recognises a quote looks for it, in every language.
    #[test]
    fn reply_attributions_end_with_a_colon_and_forward_headers_differ() {
        let mut headers = std::collections::HashSet::new();
        for language in Language::ALL {
            assert!(
                reply_attribution(language, "1/2", "Ana").ends_with(':'),
                "{language:?}"
            );
            assert!(
                headers.insert(Key::ForwardHeader.tr(language)),
                "{language:?}"
            );
        }
    }

    #[test]
    fn default_language_is_english() {
        assert_eq!(Language::default(), Language::English);
    }

    #[test]
    fn counts_use_singular_only_for_one() {
        let (en, pt) = (Language::English, Language::Portuguese);
        assert_eq!(status_counts(en, 1, 1), "1 account · 1 message");
        assert_eq!(status_counts(en, 0, 2), "0 accounts · 2 messages");
        assert_eq!(status_counts(pt, 1, 1), "1 conta · 1 mensagem");
        assert_eq!(status_counts(pt, 2, 0), "2 contas · 0 mensagens");
        assert_eq!(
            status_search_counts(en, 1, 0, 1),
            "1 account · 0 of 1 message"
        );
        assert_eq!(
            status_search_counts(pt, 3, 1, 5),
            "3 contas · 1 de 5 mensagens"
        );
        assert_eq!(message_count(en, 1), "1 message");
        assert_eq!(message_count(pt, 7), "7 mensagens");
        assert_eq!(status_unread(en, 1), "1 unread");
        assert_eq!(status_unread(pt, 1), "1 não lida");
        assert_eq!(status_unread(pt, 3), "3 não lidas");
        assert_eq!(status_unsent(en, 2), "2 unsent");
        assert_eq!(status_unsent(pt, 1), "1 não enviada");
        assert_eq!(status_unsent(pt, 4), "4 não enviadas");
    }

    #[test]
    fn formatted_strings_include_arguments() {
        let en = status_counts(Language::English, 2, 8);
        assert!(en.contains('2') && en.contains('8') && en.contains("accounts"));
        let pt = status_unread(Language::Portuguese, 9);
        assert!(pt.contains('9') && pt.contains("não lidas"));
        assert_eq!(status_zoom(Language::English, 1.25), "Zoom 125%");
        assert_eq!(zoom_percent(2.0), "200%");
        assert_eq!(zoom_percent(0.67), "67%");
        assert_eq!(
            status_updated_at(Language::Portuguese, "14:05"),
            "Atualizado às 14:05"
        );
        assert_eq!(
            status_updated_at(Language::English, "9:00"),
            "Updated at 9:00"
        );
        assert_eq!(
            messages_selected(Language::Portuguese, 3),
            "3 mensagens selecionadas"
        );
        assert_eq!(
            delete_forever_confirm(Language::English, 2),
            "Delete 2 messages permanently?"
        );
        assert_eq!(
            reply_attribution(Language::Portuguese, "31/10/2026 14:07", "Ana"),
            "Em 31/10/2026 14:07, Ana escreveu:"
        );
    }
}
