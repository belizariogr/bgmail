//! Settings window (General, Accounts, Signatures, Filters, Appearance,
//! Notifications, Privacy), opened in its own window like Zed's preferences.
//!
//! The Accounts section lists the stored accounts with their live sync state
//! and hosts the inline "Add account" form. Everything that touches the
//! network (server discovery, login tests, browser sign-in) runs on the
//! background executor; the pure decisions live in `account_setup`.

use std::collections::HashMap;
use std::rc::Rc;
use std::sync::LazyLock;
use std::time::Duration;

use gpui::{
    deferred, img, percentage, svg, Animation, AnimationExt, AnyElement, App, AppContext,
    ClickEvent, Context, Corner, Div, ElementId, Entity, Focusable, FontWeight, Hsla, ImageSource,
    IntoElement, KeyDownEvent, MouseButton, PromptLevel, ScrollHandle, SharedString, Subscription,
    Task, Transformation, WeakEntity, Window,
};
use mail_core::{AccountConfig, AuthKind, CancelToken, IncomingProtocol, Security};
use protocols::{ConnectOptions, Credential, OAuthProvider};
use theme::{ActiveTheme, Appearance, BrandColors};
use ui::prelude::*;
use ui::set_native_text_focus;
use ui::{
    Button, ButtonStyle, Color, ContextMenu, Icon, IconButton, IconName, IconSize, Label,
    LabelSize, ListItem, Scrollbar, SvgLogo, Switch, TextInput, TextInputEvent, Tooltip,
};

use crate::account_setup::{
    self, AccountHealth, AccountService, ConnectOutcome, FailureMessage, ManualFields,
    ProviderBadge, ServerSide, SetupFailure, SetupStage, SignInWith, SECURITY_OPTIONS,
};
use crate::actions::ComposeClose;
use crate::auto_update_ui::{self, AutoUpdater};
use crate::data;
use crate::default_mail_app;
use crate::filter_settings::FiltersPage;
use crate::locale::{ActiveLanguage, Key, Language};
use crate::root::RootView;
use crate::sign_in_alert;
use crate::sign_in_page::sign_in_page;
use crate::signature_settings::SignaturesPage;
use auto_update::Status;
use storage::{MailFilter, NotifySender, SenderRule};

/// Pause after the last keystroke in the e-mail field before discovering
/// server settings (avoids one lookup per typed character).
const DISCOVERY_DELAY: Duration = Duration::from_millis(600);
/// Per-request bound of the autoconfig lookups.
const DISCOVERY_TIMEOUT: Duration = Duration::from_secs(8);
/// How long the browser sign-in may take before it is abandoned.
const OAUTH_TIMEOUT: Duration = Duration::from_secs(5 * 60);

/// The logo of a mail service in the list of them.
const SERVICE_LOGO_SIZE: f32 = 28.0;
/// Narrowest the Settings window gets, in pixels: an account's row on one line in every
/// language (French, the longest, takes about 800). Narrower (a tiling window manager
/// ignores the minimum), the page scrolls sideways.
pub(crate) const SETTINGS_MIN_WIDTH: f32 = 820.0;
/// Width of the sections' list at the left of Settings.
const SETTINGS_NAV_WIDTH: f32 = 220.0;

/// One turn of the spinner shown while an account is being set up.
const SPINNER_TURN: Duration = Duration::from_millis(1400);

/// The names and addresses of an account, being edited.
struct NamesEdit {
    account_id: i64,
    name: Entity<TextInput>,
    sender: Entity<TextInput>,
    aliases: Entity<TextInput>,
    /// What is no address among the aliases.
    invalid: Option<String>,
}

/// Active section of the settings screen.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum SettingsSection {
    General,
    Accounts,
    Signatures,
    Filters,
    Appearance,
    Notifications,
    Privacy,
}

/// What the settings window opens to.
#[derive(Debug, Clone, PartialEq)]
pub(crate) enum SettingsOpen {
    /// A section; Accounts in a window already open shows its "Add account" form.
    Section(SettingsSection),
    /// A filter in its form.
    Filter(MailFilter),
    /// Accounts, on the reconnect panel of an account that lost its sign-in.
    Reconnect(i64),
}

impl SettingsOpen {
    pub(crate) fn section(&self) -> SettingsSection {
        match self {
            SettingsOpen::Section(section) => *section,
            SettingsOpen::Filter(_) => SettingsSection::Filters,
            SettingsOpen::Reconnect(_) => SettingsSection::Accounts,
        }
    }
}

impl SettingsSection {
    pub(crate) const ALL: [SettingsSection; 7] = [
        SettingsSection::General,
        SettingsSection::Accounts,
        SettingsSection::Signatures,
        SettingsSection::Filters,
        SettingsSection::Appearance,
        SettingsSection::Notifications,
        SettingsSection::Privacy,
    ];

    fn title_key(self) -> Key {
        match self {
            SettingsSection::General => Key::SettingsGeneral,
            SettingsSection::Accounts => Key::SettingsAccounts,
            SettingsSection::Signatures => Key::SettingsSignatures,
            SettingsSection::Filters => Key::SettingsFilters,
            SettingsSection::Appearance => Key::SettingsAppearance,
            SettingsSection::Notifications => Key::SettingsNotifications,
            SettingsSection::Privacy => Key::SettingsPrivacy,
        }
    }

    fn icon(self) -> IconName {
        match self {
            SettingsSection::General => IconName::Settings,
            SettingsSection::Accounts => IconName::Account,
            SettingsSection::Signatures => IconName::Signature,
            SettingsSection::Filters => IconName::Filter,
            SettingsSection::Appearance => IconName::Palette,
            SettingsSection::Notifications => IconName::Flag,
            SettingsSection::Privacy => IconName::Shield,
        }
    }
}

/// The logo of a mail service, in its own colors.
fn service_logo(service: AccountService) -> &'static SvgLogo {
    static LOGOS: LazyLock<[SvgLogo; AccountService::ALL.len()]> = LazyLock::new(|| {
        AccountService::ALL.map(|service| {
            let svg: &[u8] = match service {
                AccountService::Google => {
                    include_bytes!("../../../assets/serviceLogos/google.svg")
                }
                AccountService::Microsoft => {
                    include_bytes!("../../../assets/serviceLogos/microsoft.svg")
                }
                AccountService::ICloud => {
                    include_bytes!("../../../assets/serviceLogos/icloud.svg")
                }
                AccountService::Yahoo => include_bytes!("../../../assets/serviceLogos/yahoo.svg"),
                AccountService::Other => include_bytes!("../../../assets/serviceLogos/other.svg"),
            };
            SvgLogo::new(svg.to_vec())
        })
    });
    &LOGOS[service as usize]
}

/// [`service_logo`] as sharp as the screen allows.
fn service_logo_element(service: AccountService, window: &Window) -> impl IntoElement {
    let side = (SERVICE_LOGO_SIZE * window.scale_factor()).round() as u32;
    div().flex_none().size(px(SERVICE_LOGO_SIZE)).children(
        service_logo(service)
            .image(side)
            .map(|image| img(ImageSource::Render(image)).size(px(SERVICE_LOGO_SIZE))),
    )
}

/// The button of an account's row with a text, as wide as the longest of them all in
/// `language`: rows offer different ones, and they line up. The others are laid out with
/// no height.
fn account_action(id: usize, button: Button, language: Language) -> gpui::Stateful<Div> {
    let labels = [
        Key::AccountSignInAgain,
        Key::AccountUpdatePassword,
        Key::AccountCancel,
    ];
    v_flex()
        .id(("account-action", id))
        .flex_shrink_0()
        .child(button.full_width())
        .children(labels.into_iter().enumerate().map(|(ix, label)| {
            div().h_0().overflow_hidden().child(Button::new(
                ("account-action-width", ix),
                label.tr(language),
            ))
        }))
}

/// The inline "Add account" form. Text lives in `TextInput` entities; the
/// rest is the state of the background lookups.
struct AccountForm {
    /// Picked from a list before the rest of the form shows.
    service: Option<AccountService>,
    name: Entity<TextInput>,
    sender_name: Entity<TextInput>,
    email: Entity<TextInput>,
    password: Entity<TextInput>,
    imap_host: Entity<TextInput>,
    imap_port: Entity<TextInput>,
    smtp_host: Entity<TextInput>,
    smtp_port: Entity<TextInput>,
    username: Entity<TextInput>,
    imap_security: Security,
    smtp_security: Security,
    protocol: IncomingProtocol,
    delete_after_download: bool,
    show_manual: bool,
    /// The user typed in a server field: discovery stops overwriting them.
    manual_edited: bool,
    /// An app password instead of signing in in the browser.
    use_password: bool,
    /// Bumped on every e-mail edit so stale discovery results are dropped.
    discovery_seq: u64,
    looking_up: bool,
    discovery_task: Option<Task<()>>,
    /// A login test (or browser sign-in) is running.
    checking: bool,
    connect_task: Option<Task<()>>,
    message: Option<FailureMessage>,
    _subscriptions: Vec<Subscription>,
}

impl AccountForm {
    /// Translates the placeholders; the fields' values stay as typed.
    fn apply_language(&self, language: Language, cx: &mut App) {
        for (field, key) in [
            (&self.name, Key::AccountNamePlaceholder),
            (&self.sender_name, Key::AccountSenderPlaceholder),
            (&self.email, Key::AccountEmailPlaceholder),
        ] {
            field.update(cx, |field, _| field.set_placeholder(key.tr(language)));
        }
    }

    fn new(language: Language, cx: &mut Context<SettingsView>) -> Self {
        let mut input = |placeholder: &str| {
            let placeholder = placeholder.to_string();
            cx.new(|cx| TextInput::new(placeholder, cx))
        };
        let name = input(Key::AccountNamePlaceholder.tr(language));
        let sender_name = input(Key::AccountSenderPlaceholder.tr(language));
        let email = input(Key::AccountEmailPlaceholder.tr(language));
        let password = input("");
        let imap_host = input("imap.example.com");
        let imap_port = input("993");
        let smtp_host = input("smtp.example.com");
        let smtp_port = input("587");
        let username = input("");
        password.update(cx, |input, cx| input.set_masked(true, cx));

        let mut subscriptions = vec![cx.subscribe(
            &email,
            |this: &mut SettingsView, _, _: &TextInputEvent, cx| this.on_email_changed(cx),
        )];
        for field in [&name, &password] {
            subscriptions.push(cx.subscribe(
                field,
                |this: &mut SettingsView, _, _: &TextInputEvent, cx| {
                    if let Some(form) = this.form.as_mut() {
                        form.message = None;
                        cx.notify();
                    }
                },
            ));
        }
        for field in [&imap_host, &imap_port, &smtp_host, &smtp_port, &username] {
            subscriptions.push(cx.subscribe(
                field,
                |this: &mut SettingsView, _, _: &TextInputEvent, cx| {
                    if let Some(form) = this.form.as_mut() {
                        form.manual_edited = true;
                        form.message = None;
                        cx.notify();
                    }
                },
            ));
        }

        Self {
            service: None,
            name,
            sender_name,
            email,
            password,
            imap_host,
            imap_port,
            smtp_host,
            smtp_port,
            username,
            imap_security: Security::Tls,
            smtp_security: Security::StartTls,
            protocol: IncomingProtocol::Imap,
            delete_after_download: false,
            show_manual: false,
            manual_edited: false,
            use_password: false,
            discovery_seq: 0,
            looking_up: false,
            discovery_task: None,
            checking: false,
            connect_task: None,
            message: None,
            _subscriptions: subscriptions,
        }
    }

    fn text(input: &Entity<TextInput>, cx: &App) -> String {
        input.read(cx).content().to_string()
    }

    fn email(&self, cx: &App) -> String {
        Self::text(&self.email, cx).trim().to_string()
    }

    fn manual_fields(&self, cx: &App) -> ManualFields {
        ManualFields {
            imap_host: Self::text(&self.imap_host, cx),
            imap_port: Self::text(&self.imap_port, cx),
            imap_security: self.imap_security,
            smtp_host: Self::text(&self.smtp_host, cx),
            smtp_port: Self::text(&self.smtp_port, cx),
            smtp_security: self.smtp_security,
            username: Self::text(&self.username, cx),
            protocol: self.protocol,
            delete_after_download: self.delete_after_download,
        }
    }

    /// Shows `fields` in the manual inputs (no `Changed` events: not an edit).
    fn set_manual(&mut self, fields: &ManualFields, cx: &mut Context<SettingsView>) {
        for (input, value) in [
            (&self.imap_host, &fields.imap_host),
            (&self.imap_port, &fields.imap_port),
            (&self.smtp_host, &fields.smtp_host),
            (&self.smtp_port, &fields.smtp_port),
            (&self.username, &fields.username),
        ] {
            input.update(cx, |input, cx| input.set_content(value, cx));
        }
        self.imap_security = fields.imap_security;
        self.smtp_security = fields.smtp_security;
        self.protocol = fields.protocol;
        self.delete_after_download = fields.delete_after_download;
    }

    /// Who the service, or else the address, signs in with in the browser, if anyone;
    /// whether this build can.
    fn sign_in_with(&self, cx: &App) -> Option<(SignInWith, bool)> {
        let with = match self.service {
            None | Some(AccountService::Other) => {
                SignInWith::of(&self.email(cx), &Self::text(&self.imap_host, cx))
            }
            Some(service) => service.sign_in(),
        }?;
        Some((with, protocols::oauth_provider(with.id()).is_some()))
    }
}

/// What a running browser sign-in is for.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum OAuthTarget {
    NewAccount,
    Account(i64),
}

/// The reconnect panel of an account that lost its sign-in (see `sign_in_alert`).
struct ReconnectPanel {
    account_id: i64,
    /// Shown for password accounts; OAuth ones sign in in the browser.
    password: Entity<TextInput>,
}

/// A running browser sign-in (one at a time: it owns a loopback listener).
struct OAuthFlow {
    target: OAuthTarget,
    cancel: CancelToken,
    user_cancelled: bool,
    /// The browser is done; the rest happens here.
    signed_in: bool,
    _tasks: [Task<()>; 2],
}

/// What a running browser sign-in tells the window.
enum OAuthStep {
    OpenBrowser(String),
    SignedIn,
}

/// Standalone preferences window content (Zed-style: settings open in their own
/// window). Theme and language are app-wide globals, so changes made here are
/// reflected in the main window immediately.
pub(crate) struct SettingsView {
    pub(crate) section: SettingsSection,
    /// Whether BGMail is the default mail app, once the system answered.
    default_app: Option<default_mail_app::Status>,
    default_app_checked: bool,
    /// What happened the last time the user asked to make it the default.
    default_app_message: Option<SharedString>,
    /// Back-reference to the main view, which owns accounts and preferences.
    /// Weak so the settings window never keeps it alive.
    root: WeakEntity<RootView>,
    /// Re-renders this window when the main view changes (account list, sync
    /// status, preferences toggled elsewhere).
    root_observation: Option<Subscription>,
    /// The language the window title is in.
    title_language: Option<Language>,
    /// Created on first use of the Accounts section (needs a context).
    form: Option<AccountForm>,
    /// Whether the user opened the form ("Add account…"). With no remote
    /// account yet the form is always shown.
    form_open: bool,
    /// Account whose password is being replaced inline.
    password_edit: Option<(i64, Entity<TextInput>)>,
    /// The account whose lost sign-in the page is showing, at its top.
    reconnect: Option<ReconnectPanel>,
    /// Account whose names are being edited, with the fields holding them: what
    /// it is listed under and what its mail goes out with.
    names_edit: Option<NamesEdit>,
    oauth: Option<OAuthFlow>,
    /// The account just added, until its mail is there to read.
    first_sync: Option<i64>,
    /// Last failure of a per-account action (re-sign-in), shown under its row.
    account_messages: HashMap<i64, FailureMessage>,
    /// Shows only the "Add account" form, embedded in the first-run setup.
    form_only: bool,
    /// Re-renders the Updates block when the updater moves on.
    updater_observation: Option<Subscription>,
    /// The password field shown when polkit could not ask for it.
    update_password: Option<Entity<TextInput>>,
    /// Created the first time the Signatures section shows.
    signatures_page: Option<Entity<SignaturesPage>>,
    /// Created the first time the Filters section shows.
    filters_page: Option<Entity<FiltersPage>>,
    scroll: ScrollHandle,
    /// Right to left, how far the page was scrolled sideways to show its start (its
    /// right end): done again when that changes (a resize) or the section does.
    rtl_start: Option<Pixels>,
}

impl SettingsView {
    /// `_accounts` is the caller's snapshot; the live list is read from
    /// `root` on every render instead.
    pub(crate) fn new(_accounts: Vec<data::Account>, root: WeakEntity<RootView>) -> Self {
        Self {
            default_app: None,
            default_app_checked: false,
            default_app_message: None,
            section: SettingsSection::General,
            root,
            root_observation: None,
            title_language: None,
            form: None,
            form_open: false,
            password_edit: None,
            reconnect: None,
            names_edit: None,
            oauth: None,
            first_sync: None,
            account_messages: HashMap::new(),
            form_only: false,
            updater_observation: None,
            update_password: None,
            signatures_page: None,
            filters_page: None,
            scroll: ScrollHandle::new(),
            rtl_start: None,
        }
    }

    /// The "Add account" form alone, for the first-run setup to embed.
    pub(crate) fn form_only(root: WeakEntity<RootView>) -> Self {
        let mut view = Self::new(Vec::new(), root);
        view.form_only = true;
        view
    }

    /// Switches to `section` (e.g. "Add account" from the welcome screen,
    /// which also opens the form).
    pub(crate) fn show_section(&mut self, section: SettingsSection, cx: &mut Context<Self>) {
        self.switch_section(section, cx);
        if section == SettingsSection::Accounts {
            self.form_open = true;
        }
    }

    /// Shows what `target` asks for in a window already open.
    pub(crate) fn open(&mut self, target: SettingsOpen, window: &Window, cx: &mut Context<Self>) {
        match target {
            SettingsOpen::Section(section) => self.show_section(section, cx),
            SettingsOpen::Filter(filter) => self.show_filter(filter, cx),
            SettingsOpen::Reconnect(account_id) => self.show_reconnect(account_id, window, cx),
        }
    }

    /// Accounts, on the reconnect panel of `account_id` (the main window asks for it when
    /// the account lost its sign-in). The keyboard goes to the password field of a
    /// password account, deferred: the main view that asked is still being updated, and
    /// telling the kind of account reads it.
    pub(crate) fn show_reconnect(
        &mut self,
        account_id: i64,
        window: &Window,
        cx: &mut Context<Self>,
    ) {
        self.switch_section(SettingsSection::Accounts, cx);
        if self.reconnect.as_ref().map(|panel| panel.account_id) != Some(account_id) {
            let placeholder = Key::AccountFieldPassword.tr(cx.language());
            let password = cx.new(|cx| {
                let mut input = TextInput::new(placeholder, cx);
                input.set_masked(true, cx);
                input
            });
            self.reconnect = Some(ReconnectPanel {
                account_id,
                password,
            });
        }
        cx.defer_in(window, move |this, window, cx| {
            let Some(panel) = this
                .reconnect
                .as_ref()
                .filter(|p| p.account_id == account_id)
            else {
                return;
            };
            let uses_oauth = this
                .accounts(cx)
                .iter()
                .find(|account| account.id == account_id)
                .and_then(|account| AccountConfig::from_json(&account.config_json))
                .is_some_and(|config| config.uses_oauth());
            if !uses_oauth {
                set_native_text_focus(window);
                window.focus(&panel.password.read(cx).focus_handle(cx));
            }
        });
        cx.notify();
    }

    /// The panel's new password: kept and tried at once; the panel then follows the
    /// account (connecting, signed in, or refused again).
    fn reconnect_with_password(&mut self, cx: &mut Context<Self>) {
        let Some(panel) = &self.reconnect else {
            return;
        };
        let (account_id, input) = (panel.account_id, panel.password.clone());
        let secret = AccountForm::text(&input, cx);
        if secret.is_empty() {
            return;
        }
        self.account_messages.remove(&account_id);
        let kept = self.root.update(cx, |root, cx| {
            root.update_account_secret(account_id, secret, cx)
        });
        // Kept: the field empties for the next try; not kept, what was typed stays.
        if matches!(kept, Ok(Ok(()))) {
            input.update(cx, |input, cx| input.clear(cx));
        }
        self.show_unkept_secret(account_id, kept.ok());
        cx.notify();
    }

    /// "Try again": the same credentials, a new connection.
    fn reconnect_retry(&mut self, account_id: i64, cx: &mut Context<Self>) {
        self.account_messages.remove(&account_id);
        self.root
            .update(cx, |root, _| root.reconnect_account(account_id))
            .ok();
        cx.notify();
    }

    /// "Later" / "Close": the account list again; the sidebar and the status bar of the
    /// main window still say what is wrong.
    fn close_reconnect(&mut self, cx: &mut Context<Self>) {
        self.reconnect = None;
        // Another account waiting to be asked about comes next (deferred: asking
        // updates this view).
        let root = self.root.clone();
        cx.defer(move |cx| {
            root.update(cx, |root, cx| root.ask_sign_in(cx)).ok();
        });
        cx.notify();
    }

    /// The account whose reconnect panel shows.
    pub(crate) fn reconnect_account(&self) -> Option<i64> {
        self.reconnect.as_ref().map(|panel| panel.account_id)
    }

    /// Opens a filter in its form: a new one to go on from, or a saved one.
    pub(crate) fn show_filter(&mut self, filter: MailFilter, cx: &mut Context<Self>) {
        self.switch_section(SettingsSection::Filters, cx);
        self.filters_page(cx)
            .update(cx, |page, cx| page.edit(filter, cx));
    }

    fn filters_page(&mut self, cx: &mut Context<Self>) -> Entity<FiltersPage> {
        let root = self.root.clone();
        self.filters_page
            .get_or_insert_with(|| cx.new(|cx| FiltersPage::new(root, cx)))
            .clone()
    }

    /// Shows `section` (the nav); a dropdown left open on the Signatures page closes,
    /// as its click catcher only covers the page.
    fn switch_section(&mut self, section: SettingsSection, cx: &mut Context<Self>) {
        if section != self.section {
            if let Some(page) = &self.signatures_page {
                page.update(cx, |page, cx| page.close_menus(cx));
            }
            if let Some(page) = &self.filters_page {
                page.update(cx, |page, cx| page.close_menu(cx));
            }
            self.scroll.set_offset(Default::default());
            self.rtl_start = None;
        }
        self.section = section;
        cx.notify();
    }

    pub(crate) fn close_window(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let root = self.root.clone();
        window.defer(cx, move |window, cx| {
            if let Some(root) = root.upgrade() {
                root.update(cx, |root, cx| {
                    root.on_settings_window_closed(cx);
                });
            }
            window.remove_window();
        });
    }

    // ----- Accounts: data from the main view ----------------------------------

    fn accounts(&self, cx: &App) -> Vec<storage::Account> {
        self.root
            .upgrade()
            .map(|root| root.read(cx).accounts().to_vec())
            .unwrap_or_default()
    }

    fn existing_emails(&self, cx: &App) -> Vec<String> {
        self.accounts(cx)
            .into_iter()
            .map(|account| account.email)
            .collect()
    }

    pub(crate) fn health(&self, account: &storage::Account, cx: &App) -> AccountHealth {
        match self.root.upgrade() {
            Some(root) => root.read(cx).account_health(account),
            None => AccountHealth::Error,
        }
    }

    // ----- Add account: discovery ---------------------------------------------

    /// Goes from the list of services to the form of one, or back with `None`. What was
    /// typed about the person stays; the servers are the service's.
    fn choose_service(&mut self, service: Option<AccountService>, cx: &mut Context<Self>) {
        let Some(form) = self.form.as_mut().filter(|form| !form.checking) else {
            return;
        };
        form.service = service;
        form.use_password = false;
        form.manual_edited = false;
        form.show_manual = false;
        self.on_email_changed(cx);
    }

    /// Prefills the server fields for the typed address: instantly from the
    /// service or a preset, otherwise from a debounced background discovery. Never
    /// overwrites fields the user edited.
    fn on_email_changed(&mut self, cx: &mut Context<Self>) {
        let Some(form) = self.form.as_mut() else {
            return;
        };
        form.message = None;
        form.discovery_seq += 1;
        form.looking_up = false;
        form.discovery_task = None;
        cx.notify();
        if form.manual_edited {
            return;
        }
        let email = form.email(cx);
        if let Some(config) = form.service.and_then(|service| service.config(&email)) {
            form.set_manual(&ManualFields::from_config(&config), cx);
            return;
        }
        if !account_setup::is_valid_email(&email) {
            form.set_manual(&ManualFields::default(), cx);
            return;
        }
        if let Some(preset) = protocols::provider_for_email(&email) {
            form.set_manual(
                &ManualFields::from_config(&preset.account_config(&email)),
                cx,
            );
            return;
        }
        form.set_manual(&ManualFields::default(), cx);
        let seq = form.discovery_seq;
        form.discovery_task = Some(cx.spawn(async move |this, cx| {
            cx.background_executor().timer(DISCOVERY_DELAY).await;
            let still_current = this
                .update(cx, |this, cx| {
                    let Some(form) = this.form.as_mut().filter(|f| f.discovery_seq == seq) else {
                        return false;
                    };
                    form.looking_up = true;
                    cx.notify();
                    true
                })
                .unwrap_or(false);
            if !still_current {
                return;
            }
            let lookup = email.clone();
            let found = cx
                .background_spawn(
                    async move { protocols::discover_config(&lookup, DISCOVERY_TIMEOUT) },
                )
                .await;
            this.update(cx, |this, cx| {
                let Some(form) = this.form.as_mut().filter(|f| f.discovery_seq == seq) else {
                    return;
                };
                form.looking_up = false;
                if let (Some(config), false) = (found, form.manual_edited) {
                    form.set_manual(&ManualFields::from_config(&config), cx);
                }
                cx.notify();
            })
            .ok();
        }));
    }

    /// Switches a server's security; the port follows the conventional one
    /// unless the user typed a custom port.
    fn set_security(&mut self, imap: bool, security: Security, cx: &mut Context<Self>) {
        let Some(form) = self.form.as_mut() else {
            return;
        };
        let (old, port) = if imap {
            (
                std::mem::replace(&mut form.imap_security, security),
                &form.imap_port,
            )
        } else {
            (
                std::mem::replace(&mut form.smtp_security, security),
                &form.smtp_port,
            )
        };
        let current = AccountForm::text(port, cx);
        let side = if imap {
            ServerSide::Incoming(form.protocol)
        } else {
            ServerSide::Outgoing
        };
        if let Some(next) = account_setup::port_after_security_change(&current, old, security, side)
        {
            port.update(cx, |input, cx| input.set_content(next, cx));
        }
        form.manual_edited = true;
        form.message = None;
        cx.notify();
    }

    /// Switches between IMAP and POP3, and the server fields that follow from it.
    fn set_protocol(&mut self, protocol: IncomingProtocol, cx: &mut Context<Self>) {
        let Some(form) = self.form.as_mut().filter(|form| form.protocol != protocol) else {
            return;
        };
        form.protocol = protocol;
        let (host, port) = account_setup::server_after_protocol_change(
            &AccountForm::text(&form.imap_host, cx),
            &AccountForm::text(&form.imap_port, cx),
            form.imap_security,
            protocol,
        );
        form.imap_host
            .update(cx, |input, cx| input.set_content(host, cx));
        form.imap_port
            .update(cx, |input, cx| input.set_content(port, cx));
        form.manual_edited = true;
        form.message = None;
        cx.notify();
    }

    // ----- Add account: connect -----------------------------------------------

    /// Validates the password form, then discovers (if needed) and tests the
    /// login in the background; success adds the account.
    fn connect(&mut self, cx: &mut Context<Self>) {
        let existing = self.existing_emails(cx);
        let Some(form) = self.form.as_mut() else {
            return;
        };
        if form.checking || self.oauth.is_some() {
            return;
        }
        let email = form.email(cx);
        let password = AccountForm::text(&form.password, cx);
        let plan = account_setup::plan_password_connect(
            &email,
            &password,
            &form.manual_fields(cx),
            existing.iter().map(String::as_str),
        );
        let plan = match plan {
            Ok(plan) => plan,
            Err(error) => {
                form.message = SetupFailure::from(error).message(false, false);
                cx.notify();
                return;
            }
        };
        let name = AccountForm::text(&form.name, cx);
        form.checking = true;
        form.message = None;
        form.connect_task = Some(cx.spawn(async move |this, cx| {
            let secret = password.clone();
            let outcome = cx
                .background_spawn(async move {
                    account_setup::run_password_connect(
                        plan,
                        |email| protocols::discover_config(email, DISCOVERY_TIMEOUT),
                        |config| {
                            protocols::test_account(
                                config.clone(),
                                Credential::Password(secret),
                                ConnectOptions::default(),
                            )
                        },
                    )
                })
                .await;
            this.update(cx, |this, cx| {
                this.finish_password_connect(name, password, outcome, cx)
            })
            .ok();
        }));
        cx.notify();
    }

    fn finish_password_connect(
        &mut self,
        name: String,
        password: String,
        outcome: ConnectOutcome,
        cx: &mut Context<Self>,
    ) {
        let Some(form) = self.form.as_mut() else {
            return;
        };
        form.checking = false;
        form.connect_task = None;
        // Show what was tried so a failure can be fixed by hand.
        if let (Some(tried), false) = (&outcome.tried, form.manual_edited) {
            form.set_manual(&ManualFields::from_config(tried), cx);
        }
        match outcome.result {
            Ok(config) => self.add_account(name, config, password, cx),
            Err(failure) => {
                if matches!(&failure, SetupFailure::Remote(error)
                    if error.kind != mail_core::RemoteErrorKind::Auth)
                    || matches!(failure, SetupFailure::Form(_))
                {
                    form.show_manual = true;
                }
                form.message = failure.message(false, false);
            }
        }
        cx.notify();
    }

    /// Stores the verified account through the main view and resets the form.
    fn add_account(
        &mut self,
        name: String,
        config: AccountConfig,
        secret: String,
        cx: &mut Context<Self>,
    ) {
        let sender_name = self
            .form
            .as_ref()
            .map(|form| AccountForm::text(&form.sender_name, cx))
            .unwrap_or_default();
        let added = self.root.update(cx, |root, cx| {
            root.add_remote_account(&name, &sender_name, config, secret, cx)
        });
        match added {
            Ok(Ok(account_id)) => {
                self.form = None;
                self.form_open = false;
                self.wait_for_first_sync(account_id, cx);
            }
            Ok(Err(error)) => {
                if let Some(form) = self.form.as_mut() {
                    form.message = SetupFailure::SaveFailed(error).message(false, false);
                }
            }
            Err(_) => {}
        }
        cx.notify();
    }

    // ----- Browser sign-in ----------------------------------------------------

    /// Starts a browser sign-in on the background executor. Its steps come back over a
    /// channel: the authorization URL is opened from the UI thread.
    /// `job` receives the authorize closure and returns what `finish` needs.
    fn start_oauth<R: Send + 'static>(
        &mut self,
        target: OAuthTarget,
        provider: OAuthProvider,
        job: impl FnOnce(&dyn Fn() -> mail_core::RemoteResult<protocols::OAuthTokens>) -> R
            + Send
            + 'static,
        finish: impl FnOnce(&mut Self, R, bool, &mut Context<Self>) + 'static,
        cx: &mut Context<Self>,
    ) {
        let cancel = CancelToken::new();
        let brand = SignInWith::from_id(&provider.id).map_or("", SignInWith::name);
        let (steps, step_receiver) = async_channel::unbounded();
        let job_cancel = cancel.clone();
        let language = cx.language();
        let work = cx.background_spawn(async move {
            let open_browser = |url: &str| {
                steps.try_send(OAuthStep::OpenBrowser(url.to_string())).ok();
            };
            let page = |signed_in: bool| {
                if signed_in {
                    steps.try_send(OAuthStep::SignedIn).ok();
                }
                sign_in_page(signed_in, brand, language)
            };
            let authorize = || {
                protocols::authorize(&provider, &open_browser, &page, &job_cancel, OAUTH_TIMEOUT)
            };
            job(&authorize)
        });
        let finish_task = cx.spawn(async move |this, cx| {
            let result = work.await;
            this.update(cx, |this, cx| {
                let user_cancelled = this.oauth.take().is_some_and(|flow| flow.user_cancelled);
                finish(this, result, user_cancelled, cx);
                cx.notify();
            })
            .ok();
        });
        let steps_task = cx.spawn(async move |this, cx| {
            while let Ok(step) = step_receiver.recv().await {
                this.update(cx, |this, cx| match step {
                    OAuthStep::OpenBrowser(url) => cx.open_url(&url),
                    OAuthStep::SignedIn => {
                        if let Some(flow) = this.oauth.as_mut() {
                            flow.signed_in = true;
                        }
                        cx.notify();
                    }
                })
                .ok();
            }
        });
        self.oauth = Some(OAuthFlow {
            target,
            cancel,
            user_cancelled: false,
            signed_in: false,
            _tasks: [finish_task, steps_task],
        });
        cx.notify();
    }

    /// "Sign in with …" in the form: sign in, test, then add the account.
    fn sign_in_with(&mut self, with: SignInWith, cx: &mut Context<Self>) {
        let existing = self.existing_emails(cx);
        let Some(form) = self.form.as_mut() else {
            return;
        };
        if form.checking || self.oauth.is_some() {
            return;
        }
        let Some(provider) = protocols::oauth_provider(with.id()) else {
            form.message = SetupFailure::SignInUnavailable(with).message(true, false);
            cx.notify();
            return;
        };
        // The provider tells the address when its service was picked: the field isn't shown.
        let typed = if form.service.is_some_and(AccountService::tells_address) {
            String::new()
        } else {
            form.email(cx)
        };
        if !typed.is_empty() && !account_setup::is_valid_email(&typed) {
            form.message =
                SetupFailure::from(account_setup::FormError::InvalidEmail).message(true, false);
            cx.notify();
            return;
        }
        let name = AccountForm::text(&form.name, cx);
        form.checking = true;
        form.message = None;
        let test_provider = provider.clone();
        self.start_oauth(
            OAuthTarget::NewAccount,
            provider,
            move |authorize| {
                account_setup::run_oauth_sign_in(
                    with,
                    &typed,
                    &existing,
                    authorize,
                    |config, token| {
                        protocols::test_account(
                            config.clone(),
                            Credential::OAuth {
                                provider: test_provider,
                                refresh_token: token.to_string(),
                            },
                            ConnectOptions::default(),
                        )
                    },
                )
            },
            move |this, result, user_cancelled, cx| {
                if let Some(form) = this.form.as_mut() {
                    form.checking = false;
                }
                match result {
                    Ok((config, refresh_token)) => {
                        this.add_account(name, config, refresh_token, cx)
                    }
                    Err(failure) => {
                        if let Some(form) = this.form.as_mut() {
                            form.message = failure.message(true, user_cancelled);
                        }
                    }
                }
            },
            cx,
        );
    }

    /// "Sign in again" for an OAuth account: new refresh token → keychain.
    fn sign_in_again(&mut self, account_id: i64, cx: &mut Context<Self>) {
        if self.oauth.is_some() {
            return;
        }
        let Some(account) = self.accounts(cx).into_iter().find(|a| a.id == account_id) else {
            return;
        };
        let Some(config) = AccountConfig::from_json(&account.config_json) else {
            return;
        };
        let AuthKind::OAuth2 { provider } = &config.auth else {
            return;
        };
        self.account_messages.remove(&account_id);
        let Some(provider) = protocols::oauth_provider(provider) else {
            let message = SignInWith::from_id(provider)
                .and_then(|with| SetupFailure::SignInUnavailable(with).message(true, false));
            if let Some(message) = message {
                self.account_messages.insert(account_id, message);
            }
            cx.notify();
            return;
        };
        let login = config.username.clone();
        self.start_oauth(
            OAuthTarget::Account(account_id),
            provider,
            move |authorize| account_setup::run_oauth_reauth(&login, authorize),
            move |this, result, user_cancelled, cx| match result {
                Ok(refresh_token) => {
                    let kept = this.root.update(cx, |root, cx| {
                        root.update_account_secret(account_id, refresh_token, cx)
                    });
                    this.show_unkept_secret(account_id, kept.ok());
                }
                Err(failure) => {
                    if let Some(message) = failure.message(true, user_cancelled) {
                        this.account_messages.insert(account_id, message);
                    }
                }
            },
            cx,
        );
    }

    /// What the user has to wait for, with the window locked, after signing in to a new
    /// account.
    pub(crate) fn setup_stage(&self, cx: &App) -> Option<SetupStage> {
        match &self.oauth {
            Some(flow) if flow.target == OAuthTarget::NewAccount && flow.signed_in => {
                return Some(SetupStage::SignedIn);
            }
            None if self.form.as_ref().is_some_and(|form| form.checking) => {
                return Some(SetupStage::Connecting);
            }
            _ => {}
        }
        let account_id = self.first_sync?;
        let account = self
            .accounts(cx)
            .into_iter()
            .find(|account| account.id == account_id)?;
        let root = self.root.upgrade()?;
        account_setup::first_sync_stage(
            self.health(&account, cx),
            root.read(cx).inbox_synced(account_id),
            root.read(cx).account_status(account_id).as_ref(),
        )
    }

    /// Locks the window until the mail of the account just added is there.
    pub(crate) fn wait_for_first_sync(&mut self, account_id: i64, cx: &mut Context<Self>) {
        self.first_sync = Some(account_id);
        cx.notify();
    }

    /// Unlocks the window; the sync goes on.
    pub(crate) fn leave_first_sync(&mut self, cx: &mut Context<Self>) {
        self.first_sync = None;
        cx.notify();
    }

    /// The whole content of the window, or of the first-run setup, during `stage`.
    fn render_setup_stage(&self, stage: SetupStage, cx: &mut Context<Self>) -> impl IntoElement {
        let language = cx.language();
        let colors = *cx.theme().colors();
        let (title, body) = match stage {
            SetupStage::Connecting => {
                (Key::AccountSetupConnecting, Key::AccountSetupConnectingBody)
            }
            SetupStage::SignedIn => (Key::AccountSetupSignedIn, Key::AccountSetupConnectingBody),
            SetupStage::Syncing { .. } => (Key::AccountSetupSyncing, Key::AccountSetupSyncingBody),
        };
        let spinner = svg()
            .path(ui::REFRESH)
            .size(px(40.0))
            .text_color(colors.accent)
            .with_animation(
                "setup-spinner",
                Animation::new(SPINNER_TURN).repeat(),
                |icon, turn| icon.with_transformation(Transformation::rotate(percentage(turn))),
            );
        v_flex()
            .debug_selector(|| "account-setup-stage".into())
            .size_full()
            .items_center()
            .justify_center()
            .gap_5()
            .p_6()
            .child(spinner)
            .child(
                v_flex()
                    .items_center()
                    .gap_2()
                    .max_w(px(440.0))
                    .text_center()
                    .child(
                        Label::new(title.tr(language))
                            .size(LabelSize::Large)
                            .weight(FontWeight::SEMIBOLD),
                    )
                    .child(Label::new(body.tr(language)).color(Color::Muted)),
            )
            .when_some(sync_progress(stage), |el, (done, total)| {
                el.child(
                    v_flex()
                        .w(px(280.0))
                        .items_center()
                        .gap_2()
                        .child(
                            div()
                                .w_full()
                                .h(px(6.0))
                                .rounded_full()
                                .bg(colors.border)
                                .child(
                                    div()
                                        .h_full()
                                        .w(gpui::relative(done as f32 / total as f32))
                                        .rounded_full()
                                        .bg(colors.accent),
                                ),
                        )
                        .child(
                            Label::new(format!("{done} / {total}"))
                                .size(LabelSize::Small)
                                .color(Color::Muted),
                        ),
                )
            })
            .when(matches!(stage, SetupStage::Syncing { .. }), |el| {
                el.child(
                    Button::new("leave-first-sync", Key::AccountSetupBackground.tr(language))
                        .style(ButtonStyle::Subtle)
                        .on_click(cx.listener(|this, _, _, cx| this.leave_first_sync(cx))),
                )
            })
    }

    /// Cancel button of a running sign-in: unblocks `authorize`; the finish
    /// handler then resets the UI without reporting an error.
    fn cancel_oauth(&mut self, cx: &mut Context<Self>) {
        if let Some(flow) = self.oauth.as_mut() {
            flow.user_cancelled = true;
            flow.cancel.cancel();
        }
        cx.notify();
    }

    // ----- Per-account actions ------------------------------------------------

    fn begin_password_edit(
        &mut self,
        account_id: i64,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let placeholder = Key::AccountNewPassword.tr(cx.language());
        let input = cx.new(|cx| {
            let mut input = TextInput::new(placeholder, cx);
            input.set_masked(true, cx);
            input
        });
        input.read(cx).focus_handle(cx).focus(window);
        self.password_edit = Some((account_id, input));
        cx.notify();
    }

    fn begin_names_edit(
        &mut self,
        account: &storage::Account,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let language = cx.language();
        let field = |placeholder: Key, text: &str, cx: &mut Context<Self>| {
            cx.new(|cx| {
                let mut input = TextInput::new(placeholder.tr(language), cx);
                input.set_content(text, cx);
                input
            })
        };
        let name = field(Key::AccountNamePlaceholder, &account.name, cx);
        name.read(cx).focus_handle(cx).focus(window);
        self.names_edit = Some(NamesEdit {
            account_id: account.id,
            name,
            sender: field(Key::AccountSenderPlaceholder, account.from_name(), cx),
            aliases: field(Key::AccountAliasesPlaceholder, &account.aliases, cx),
            invalid: None,
        });
        cx.notify();
    }

    fn save_names(&mut self, cx: &mut Context<Self>) {
        let Some(mut edit) = self.names_edit.take() else {
            return;
        };
        let name = AccountForm::text(&edit.name, cx);
        let aliases = AccountForm::text(&edit.aliases, cx);
        edit.invalid = mail_core::parse_address_list(&aliases)
            .err()
            .map(|invalid| invalid.join(", "));
        if name.trim().is_empty() || edit.invalid.is_some() {
            self.names_edit = Some(edit);
            cx.notify();
            return;
        }
        let sender = AccountForm::text(&edit.sender, cx);
        self.root
            .update(cx, |root, cx| {
                root.set_account_names(edit.account_id, &name, &sender, &aliases, cx)
            })
            .ok();
        cx.notify();
    }

    fn save_password(&mut self, cx: &mut Context<Self>) {
        let Some((account_id, input)) = self.password_edit.take() else {
            return;
        };
        let secret = AccountForm::text(&input, cx);
        if secret.is_empty() {
            self.password_edit = Some((account_id, input));
            return;
        }
        self.account_messages.remove(&account_id);
        let kept = self.root.update(cx, |root, cx| {
            root.update_account_secret(account_id, secret, cx)
        });
        self.show_unkept_secret(account_id, kept.ok());
        cx.notify();
    }

    /// A new password or token that couldn't be kept says so on its account's row.
    fn show_unkept_secret(&mut self, account_id: i64, kept: Option<Result<(), String>>) {
        if let Some(Err(error)) = kept {
            let message = SetupFailure::SaveFailed(error).message(false, false);
            self.account_messages
                .extend(message.map(|message| (account_id, message)));
        }
    }

    /// Asks for confirmation (local mail is deleted), then removes the account.
    fn confirm_remove(&mut self, account_id: i64, window: &mut Window, cx: &mut Context<Self>) {
        let language = cx.language();
        let answer = window.prompt(
            PromptLevel::Warning,
            Key::AccountRemoveConfirm.tr(language),
            Some(Key::AccountRemoveDetail.tr(language)),
            &[
                Key::AccountRemove.tr(language),
                Key::AccountCancel.tr(language),
            ],
            cx,
        );
        cx.spawn(async move |this, cx| {
            if answer.await.ok() != Some(0) {
                return;
            }
            this.update(cx, |this, cx| {
                if this
                    .password_edit
                    .as_ref()
                    .is_some_and(|(id, _)| *id == account_id)
                {
                    this.password_edit = None;
                }
                this.account_messages.remove(&account_id);
                this.root
                    .update(cx, |root, cx| root.remove_account(account_id, cx))
                    .ok();
                cx.notify();
            })
            .ok();
        })
        .detach();
    }

    // ----- Rendering ----------------------------------------------------------

    /// Asks the system off the UI thread: it means running a command.
    fn refresh_default_app(&mut self, cx: &mut Context<Self>) {
        self.default_app_checked = true;
        let status = cx.background_spawn(async { default_mail_app::status() });
        cx.spawn(async move |this, cx| {
            let status = status.await;
            this.update(cx, |this, cx| {
                this.default_app = Some(status);
                cx.notify();
            })
            .ok();
        })
        .detach();
    }

    fn make_default_app(&mut self, cx: &mut Context<Self>) {
        self.default_app_message = None;
        let outcome = cx.background_spawn(async { default_mail_app::set_default() });
        cx.spawn(async move |this, cx| {
            let outcome = outcome.await;
            this.update(cx, |this, cx| {
                this.default_app_message = default_app_message(&outcome, cx.language());
                this.refresh_default_app(cx);
            })
            .ok();
        })
        .detach();
        cx.notify();
    }

    fn render_default_mail_app(
        &mut self,
        language: Language,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        if !self.default_app_checked {
            self.refresh_default_app(cx);
        }
        let status = self.default_app;
        v_flex()
            .gap_1()
            .child(
                h_flex()
                    .flex_wrap()
                    .justify_between()
                    .gap_4()
                    .py_1()
                    .child(Label::new(Key::DefaultAppLabel.tr(language)).color(Color::Muted))
                    .child(match status {
                        Some(default_mail_app::Status::IsDefault) => {
                            Label::new(Key::DefaultAppIsDefault.tr(language)).into_any_element()
                        }
                        Some(status) => h_flex()
                            .gap_3()
                            .when(status == default_mail_app::Status::NotDefault, |el| {
                                el.child(
                                    Label::new(Key::DefaultAppNotDefault.tr(language))
                                        .color(Color::Muted),
                                )
                            })
                            .child(
                                Button::new("make-default-app", Key::DefaultAppSet.tr(language))
                                    .on_click(cx.listener(|this, _, _, cx| {
                                        this.make_default_app(cx);
                                    })),
                            )
                            .into_any_element(),
                        None => div().into_any_element(),
                    }),
            )
            .children(self.default_app_message.clone().map(|message| {
                Label::new(message)
                    .size(LabelSize::Small)
                    .color(Color::Muted)
            }))
    }

    /// Settings ▸ General ▸ Updates: the automatic-check switch, a manual
    /// check, the updater's status and what the user can do about it.
    fn render_updates(
        &mut self,
        language: Language,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        let Some(updater) = AutoUpdater::get(cx) else {
            return div().into_any_element();
        };
        if self.updater_observation.is_none() {
            self.updater_observation = Some(cx.observe(&updater, |_, _, cx| cx.notify()));
        }
        let status = updater.read(cx).status().clone();
        let enabled = self
            .root
            .upgrade()
            .map(|root| root.read(cx).auto_update)
            .unwrap_or(true);

        let needs_password = matches!(status, Status::NeedsPassword { .. });
        if !needs_password {
            self.update_password = None;
        } else if self.update_password.is_none() {
            let placeholder = Key::UpdatesPasswordPlaceholder.tr(language);
            let input = cx.new(|cx| {
                let mut input = TextInput::new(placeholder, cx);
                input.set_masked(true, cx);
                input
            });
            input.read(cx).focus_handle(cx).focus(window);
            self.update_password = Some(input);
        }
        let (text, detail) = auto_update_ui::status_text(&status, language).unzip();
        let version = match &status {
            Status::ReadyToInstall(prepared) | Status::NeedsPassword { prepared, .. } => {
                Some(prepared.version.clone())
            }
            Status::Updated { version, .. } | Status::Available { version } => {
                Some(version.clone())
            }
            _ => None,
        };

        let mut actions = h_flex().gap_2();
        match &status {
            Status::ReadyToInstall(_) | Status::NeedsPassword { .. } => {
                let password = self.update_password.clone();
                actions = actions.child(
                    Button::new("install-update", Key::UpdatesInstall.tr(language))
                        .style(ButtonStyle::Filled)
                        .on_click(move |_, _, cx| {
                            let typed = password.as_ref().map(|input| {
                                let text = input.read(cx).content().to_string();
                                input.update(cx, |input, cx| input.clear(cx));
                                text
                            });
                            updater.update(cx, |updater, cx| updater.install(typed, cx));
                        }),
                );
            }
            Status::Updated { .. } => {
                actions = actions.child(
                    Button::new("restart-to-update", Key::UpdatesRestart.tr(language))
                        .style(ButtonStyle::Filled)
                        .on_click(|_, _, cx| auto_update_ui::restart(cx)),
                );
            }
            Status::Available { .. } | Status::Errored(_) => {
                actions = actions.child(
                    Button::new(
                        "update-download-page",
                        Key::UpdatesDownloadPage.tr(language),
                    )
                    .on_click(|_, _, cx| cx.open_url(auto_update::RELEASES_URL)),
                );
            }
            _ => {}
        }
        if version.is_some() {
            actions = actions.child(
                Button::new("update-whats-new", Key::UpdatesWhatsNew.tr(language))
                    .style(ButtonStyle::Subtle)
                    .on_click(|_, _, cx| cx.open_url(auto_update::RELEASES_URL)),
            );
        }

        v_flex()
            .gap_2()
            .child(Label::new(Key::UpdatesTitle.tr(language)).weight(FontWeight::SEMIBOLD))
            .child(
                Switch::new("auto-update", enabled)
                    .label(Key::UpdatesAutomatic.tr(language))
                    .on_click(cx.listener(move |this, _, _, cx| {
                        let _ = this.root.update(cx, |root, cx| {
                            root.set_auto_update(!enabled, cx);
                        });
                        cx.notify();
                    })),
            )
            .child(
                h_flex()
                    .gap_3()
                    .when(auto_update_ui::should_check(&status), |row| {
                        row.child(
                            Button::new("check-updates", Key::UpdatesCheck.tr(language))
                                .on_click(|_, _, cx| auto_update_ui::check_now(cx)),
                        )
                    })
                    .children(text.map(|text| Label::new(text).size(LabelSize::Small))),
            )
            .children(detail.flatten().map(|detail| {
                Label::new(detail)
                    .size(LabelSize::XSmall)
                    .color(Color::Muted)
            }))
            .when_some(self.update_password.clone(), |el, input| {
                el.child(div().max_w(px(320.0)).child(input_box(&input, window, cx)))
            })
            .when(
                matches!(status, Status::NeedsPassword { wrong: true, .. }),
                |el| {
                    el.child(
                        Label::new(Key::UpdatesWrongPassword.tr(language))
                            .size(LabelSize::Small)
                            .color(Color::Error),
                    )
                },
            )
            .child(actions)
            .into_any_element()
    }

    fn render_nav(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let colors = cx.theme().colors();
        let language = cx.language();

        let mut nav = v_flex()
            .w(px(SETTINGS_NAV_WIDTH))
            .flex_shrink_0()
            .h_full()
            .bg(colors.panel_background)
            .border_r_1()
            .border_color(colors.border)
            .p_2()
            .gap_0p5()
            .child(
                div().px_2().py_2().child(
                    Label::new(Key::SettingsTitle.tr(language))
                        .size(LabelSize::Large)
                        .bold(),
                ),
            );

        for (ix, section) in SettingsSection::ALL.into_iter().enumerate() {
            let selected = self.section == section;
            nav = nav.child(
                ListItem::new(("settings-nav", ix))
                    .selected(selected)
                    .start_slot(Icon::new(section.icon()).size(IconSize::Small).color(
                        if selected {
                            Color::Accent
                        } else {
                            Color::Muted
                        },
                    ))
                    .child(Label::new(section.title_key().tr(language)).size(LabelSize::Small))
                    .on_click(cx.listener(move |this, _, _, cx| {
                        this.switch_section(section, cx);
                    })),
            );
        }

        nav
    }

    /// Gmail's "Undo send" time, plus sending at once.
    fn render_undo_send(&self, language: Language, cx: &mut Context<Self>) -> impl IntoElement {
        let current = self
            .root
            .upgrade()
            .map_or(0, |root| root.read(cx).undo_send_secs);
        let options = UNDO_SEND_OPTIONS.map(|secs| {
            let label = match secs {
                0 => Key::SettingsUndoSendOff.tr(language).to_string(),
                secs => format!("{secs} s"),
            };
            Button::new(("undo-send", secs as usize), label)
                .style(if secs == current {
                    ButtonStyle::Filled
                } else {
                    ButtonStyle::Subtle
                })
                .on_click(cx.listener(move |this, _, _, cx| {
                    let _ = this
                        .root
                        .update(cx, |root, cx| root.set_undo_send_secs(secs, cx));
                    cx.notify();
                }))
        });
        h_flex()
            .flex_wrap()
            .justify_between()
            .gap_4()
            .py_1()
            .child(Label::new(Key::SettingsUndoSend.tr(language)).color(Color::Muted))
            .child(h_flex().flex_wrap().gap_2().children(options))
    }

    fn render_content(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let section = self.section;
        let appearance = cx.theme().appearance();
        let language = cx.language();

        let content = match section {
            SettingsSection::General => v_flex()
                .gap_2()
                .child(settings_row(Key::AppNameLabel.tr(language), "BGMail"))
                .child(settings_row(
                    Key::VersionLabel.tr(language),
                    env!("CARGO_PKG_VERSION"),
                ))
                .child(
                    h_flex()
                        .flex_wrap()
                        .justify_between()
                        .gap_4()
                        .py_1()
                        .child(Label::new(Key::LanguageLabel.tr(language)).color(Color::Muted))
                        .child(LanguagePicker::new(
                            "settings-language",
                            self.root.clone(),
                            language,
                        )),
                )
                .child(self.render_undo_send(language, cx))
                .child({
                    let grouped = self
                        .root
                        .upgrade()
                        .is_some_and(|root| root.read(cx).conversation_view);
                    Switch::new("conversation-view", grouped)
                        .label(Key::SettingsConversationView.tr(language))
                        .on_click(cx.listener(move |this, _, _, cx| {
                            let _ = this.root.update(cx, |root, cx| {
                                root.set_conversation_view(!grouped, cx);
                            });
                            cx.notify();
                        }))
                })
                .child(self.render_default_mail_app(language, cx))
                .child(div().h(px(1.0)).my_2().bg(cx.theme().colors().border))
                .child(self.render_updates(language, window, cx))
                .into_any_element(),
            SettingsSection::Accounts => self.render_accounts(window, cx).into_any_element(),
            SettingsSection::Signatures => {
                let root = self.root.clone();
                self.signatures_page
                    .get_or_insert_with(|| cx.new(|cx| SignaturesPage::new(root, cx)))
                    .clone()
                    .into_any_element()
            }
            SettingsSection::Filters => self.filters_page(cx).into_any_element(),
            SettingsSection::Appearance => {
                let reader_white = self
                    .root
                    .upgrade()
                    .map(|root| root.read(cx).reader_white_background)
                    .unwrap_or(false);
                let compose_white = self
                    .root
                    .upgrade()
                    .map(|root| root.read(cx).compose_white_background)
                    .unwrap_or(false);
                v_flex()
                    .gap_3()
                    .child(Label::new(Key::ThemeLabel.tr(language)).weight(FontWeight::SEMIBOLD))
                    .child(
                        h_flex()
                            .gap_2()
                            .child(
                                Button::new("theme-light", Key::ThemeLight.tr(language))
                                    .style(if appearance == Appearance::Light {
                                        ButtonStyle::Filled
                                    } else {
                                        ButtonStyle::Subtle
                                    })
                                    .on_click(cx.listener(|this, _, _, cx| {
                                        let _ = this.root.update(cx, |root, cx| {
                                            root.set_appearance(Appearance::Light, cx);
                                        });
                                        cx.notify();
                                    })),
                            )
                            .child(
                                Button::new("theme-dark", Key::ThemeDark.tr(language))
                                    .style(if appearance == Appearance::Dark {
                                        ButtonStyle::Filled
                                    } else {
                                        ButtonStyle::Subtle
                                    })
                                    .on_click(cx.listener(|this, _, _, cx| {
                                        let _ = this.root.update(cx, |root, cx| {
                                            root.set_appearance(Appearance::Dark, cx);
                                        });
                                        cx.notify();
                                    })),
                            ),
                    )
                    .child(
                        // Forcing a white reader only makes sense against a dark
                        // theme; in light mode the page is already light, so the
                        // toggle is disabled.
                        Switch::new("reader-white-bg", reader_white)
                            .label(Key::ReaderWhiteBackground.tr(language))
                            .disabled(appearance == Appearance::Light)
                            .on_click(cx.listener(move |this, _, _, cx| {
                                let _ = this.root.update(cx, |root, cx| {
                                    root.set_reader_white_background(!reader_white, cx);
                                });
                                cx.notify();
                            })),
                    )
                    .child(
                        Switch::new("compose-white-bg", compose_white)
                            .label(Key::ComposeWhiteBackground.tr(language))
                            .disabled(appearance == Appearance::Light)
                            .on_click(cx.listener(move |this, _, _, cx| {
                                let _ = this.root.update(cx, |root, cx| {
                                    root.set_compose_white_background(!compose_white, cx);
                                });
                                cx.notify();
                            })),
                    )
                    .into_any_element()
            }
            SettingsSection::Notifications => {
                let enabled = self
                    .root
                    .upgrade()
                    .map(|root| root.read(cx).notifications_enabled)
                    .unwrap_or(false);
                v_flex()
                    .gap_2()
                    .child(
                        Switch::new("desktop-notifications", enabled)
                            .label(Key::DesktopNotifications.tr(language))
                            .on_click(cx.listener(move |this, _, _, cx| {
                                let _ = this.root.update(cx, |root, cx| {
                                    root.set_notifications_enabled(!enabled, cx);
                                });
                                cx.notify();
                            })),
                    )
                    .child(
                        Label::new(Key::NotificationsHint.tr(language))
                            .size(LabelSize::Small)
                            .color(Color::Muted),
                    )
                    .child(self.render_notify_senders(cx))
                    .into_any_element()
            }
            SettingsSection::Privacy => {
                let senders = self
                    .root
                    .upgrade()
                    .map(|root| root.read(cx).image_senders())
                    .unwrap_or_default();
                let sender_rows: Vec<_> = senders
                    .into_iter()
                    .enumerate()
                    .map(|(ix, sender)| {
                        let removed = sender.clone();
                        h_flex()
                            .justify_between()
                            .child(Label::new(sender).size(LabelSize::Small))
                            .child(
                                IconButton::new(("image-sender", ix), IconName::Clear)
                                    .color(Color::Muted)
                                    .on_click(cx.listener(move |this, _, _, cx| {
                                        let _ = this.root.update(cx, |root, cx| {
                                            root.set_image_sender(&removed, false, cx);
                                        });
                                        cx.notify();
                                    })),
                            )
                    })
                    .collect();
                let always = self
                    .root
                    .upgrade()
                    .map(|root| root.read(cx).load_remote_images)
                    .unwrap_or(false);
                v_flex()
                    .gap_2()
                    .child(
                        Label::new(Key::RemoteImagesLabel.tr(language))
                            .weight(FontWeight::SEMIBOLD),
                    )
                    .child(
                        Label::new(Key::RemoteImagesHint.tr(language))
                            .size(LabelSize::Small)
                            .color(Color::Muted),
                    )
                    .child(
                        Switch::new("always-load-remote", always)
                            .label(Key::AlwaysLoadRemoteImages.tr(language))
                            .on_click(cx.listener(move |this, _, _, cx| {
                                let _ = this.root.update(cx, |root, cx| {
                                    root.set_load_remote_images(!always, cx);
                                });
                                cx.notify();
                            })),
                    )
                    .when(!sender_rows.is_empty(), |el| {
                        el.child(
                            div().pt_2().child(
                                Label::new(Key::PrivacyImageSenders.tr(language))
                                    .weight(FontWeight::SEMIBOLD),
                            ),
                        )
                        .children(sender_rows)
                    })
                    .into_any_element()
            }
        };

        v_flex()
            .p_6()
            .gap_4()
            .child(
                Label::new(section.title_key().tr(language))
                    .size(LabelSize::Large)
                    .bold(),
            )
            .child(content)
    }

    /// The muted and the always-notified senders (Settings ▸ Notifications), as Gmail
    /// lists blocked addresses: each can be forgotten, and a muted one always notified.
    fn render_notify_senders(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let language = cx.language();
        let (muted, hidden, allowed) = self
            .root
            .upgrade()
            .map(|root| shown_notify_senders(root.read(cx).notify_senders()))
            .unwrap_or_default();
        let rule_button = |id: (&'static str, usize),
                           icon: IconName,
                           tip: Key,
                           email: &str,
                           rule: Option<SenderRule>,
                           cx: &mut Context<Self>| {
            let email = email.to_string();
            div().id(id).tooltip(Tooltip::text(tip.tr(language))).child(
                IconButton::new(id, icon)
                    .color(Color::Muted)
                    .on_click(cx.listener(move |this, _, _, cx| {
                        let _ = this.root.update(cx, |root, cx| {
                            root.set_sender_rule(&email, rule, cx);
                        });
                        cx.notify();
                    })),
            )
        };
        let list = |title: Key, hint: Key, rows: Vec<gpui::AnyElement>| {
            v_flex()
                .gap_2()
                .pt_2()
                .child(Label::new(title.tr(language)).weight(FontWeight::SEMIBOLD))
                .child(
                    Label::new(hint.tr(language))
                        .size(LabelSize::Small)
                        .color(Color::Muted),
                )
                .when(rows.is_empty(), |el| {
                    el.child(
                        Label::new(Key::NotifyNoSenders.tr(language))
                            .size(LabelSize::Small)
                            .color(Color::Muted),
                    )
                })
                .children(rows)
        };
        let mut muted_rows: Vec<gpui::AnyElement> = muted
            .iter()
            .enumerate()
            .map(|(ix, sender)| {
                h_flex()
                    .gap_2()
                    .child(
                        h_flex()
                            .flex_1()
                            .min_w_0()
                            .gap_2()
                            .child(Label::new(sender.email.clone()).size(LabelSize::Small))
                            .when(sender.automatic, |el| {
                                el.child(
                                    Label::new(Key::NotifyFromJunk.tr(language))
                                        .size(LabelSize::XSmall)
                                        .color(Color::Muted),
                                )
                            }),
                    )
                    .child(rule_button(
                        ("notify-allow", ix),
                        IconName::Bell,
                        Key::NotifyAllowSender,
                        &sender.email,
                        Some(SenderRule::Allowed),
                        cx,
                    ))
                    .child(rule_button(
                        ("notify-unmute", ix),
                        IconName::Clear,
                        Key::NotifyRemoveSender,
                        &sender.email,
                        None,
                        cx,
                    ))
                    .into_any_element()
            })
            .collect();
        if hidden > 0 {
            muted_rows.push(
                Label::new(
                    Key::NotifyMoreSenders
                        .tr(language)
                        .replace("{}", &hidden.to_string()),
                )
                .size(LabelSize::Small)
                .color(Color::Muted)
                .into_any_element(),
            );
        }
        let allowed_rows = allowed
            .iter()
            .enumerate()
            .map(|(ix, sender)| {
                h_flex()
                    .gap_2()
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .child(Label::new(sender.email.clone()).size(LabelSize::Small)),
                    )
                    .child(rule_button(
                        ("notify-forget", ix),
                        IconName::Clear,
                        Key::NotifyRemoveSender,
                        &sender.email,
                        None,
                        cx,
                    ))
                    .into_any_element()
            })
            .collect();
        v_flex()
            .gap_2()
            .child(list(
                Key::NotifyMutedSenders,
                Key::NotifyMutedHint,
                muted_rows,
            ))
            .child(list(
                Key::NotifyAllowedSenders,
                Key::NotifyAllowedHint,
                allowed_rows,
            ))
    }

    /// The account list followed by the "Add account" form (or its button).
    fn render_accounts(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let language = cx.language();
        let colors = *cx.theme().colors();
        let accounts = self.accounts(cx);
        let has_remote = accounts
            .iter()
            .any(|account| account.provider != storage::PROVIDER_LOCAL);
        let show_form = self.form_open || !has_remote;

        let mut section = v_flex().gap_4();
        let panel = self.reconnect.as_ref().and_then(|panel| {
            accounts
                .iter()
                .find(|account| account.id == panel.account_id)
                .map(|account| (account.clone(), panel.password.clone()))
        });
        if let Some((account, password)) = panel {
            section = section.child(self.render_reconnect(&account, password, window, cx));
        }
        if !accounts.is_empty() {
            let count = accounts.len();
            let mut list = v_flex()
                .rounded_lg()
                .border_1()
                .border_color(colors.border)
                .bg(colors.surface_background);
            for (ix, account) in accounts.iter().enumerate() {
                list = list.child(self.render_account_row(account, ix + 1 == count, window, cx));
            }
            section = section.child(list);
        }

        if show_form {
            if self.form.is_none() {
                self.form = Some(AccountForm::new(language, cx));
            }
            section = section.child(self.render_form(has_remote, window, cx));
        } else {
            section = section.child(
                h_flex().child(
                    Button::new("add-account", Key::AddAccount.tr(language))
                        .style(ButtonStyle::Filled)
                        .on_click(cx.listener(|this, _, _, cx| {
                            this.form_open = true;
                            cx.notify();
                        })),
                ),
            );
        }
        section
    }

    /// The reconnect panel: why the account can't sign in (with the server's own words),
    /// where it signs in, and the way back: the new password, or the browser's sign-in.
    /// While it connects and once it is back it says so, until closed.
    fn render_reconnect(
        &self,
        account: &storage::Account,
        password: Entity<TextInput>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        let language = cx.language();
        let colors = *cx.theme().colors();
        let id = account.id;
        let health = self.health(account, cx);
        let config = AccountConfig::from_json(&account.config_json);
        let service = config
            .as_ref()
            .map_or(AccountService::Other, AccountService::of);
        let provider = config.as_ref().and_then(|config| match &config.auth {
            AuthKind::OAuth2 { provider } => Some(provider.clone()),
            AuthKind::Password => None,
        });
        let root = self.root.upgrade();
        let missing = root
            .as_ref()
            .is_some_and(|root| root.read(cx).account_start_error(id).is_some());
        let refusal = root
            .as_ref()
            .and_then(|root| root.read(cx).sign_in_refusal(id));
        let signing_in = self
            .oauth
            .as_ref()
            .is_some_and(|flow| flow.target == OAuthTarget::Account(id));

        // Where it stands: refused, on its way, back, or something else wrong.
        let (icon, icon_color, title, body): (IconName, Color, String, Option<String>) =
            if health.needs_sign_in() {
                let (title, body) =
                    sign_in_alert::texts(&account.email, provider.as_deref(), missing, language);
                (IconName::Warning, Color::Error, title, Some(body))
            } else if health == AccountHealth::UpToDate {
                (
                    IconName::Check,
                    Color::Success,
                    Key::SignInAlertConnected.tr(language).to_string(),
                    None,
                )
            } else if health == AccountHealth::Syncing {
                (
                    IconName::Refresh,
                    Color::Muted,
                    Key::AccountSetupConnecting.tr(language).to_string(),
                    None,
                )
            } else {
                (
                    IconName::Warning,
                    Color::Warning,
                    health.key().tr(language).to_string(),
                    None,
                )
            };
        let accent = match icon_color {
            Color::Error => colors.error,
            Color::Success => colors.success,
            Color::Warning => colors.warning,
            _ => colors.border,
        };

        let header = h_flex()
            .gap_3()
            .items_start()
            .child(
                div()
                    .flex_none()
                    .size(px(32.0))
                    .rounded_full()
                    .flex()
                    .items_center()
                    .justify_center()
                    .bg(accent.opacity(0.15))
                    .child(Icon::new(icon).size(IconSize::Small).color(icon_color)),
            )
            .child(
                v_flex()
                    .flex_1()
                    .min_w_0()
                    .gap_1()
                    .child(Label::new(title).weight(FontWeight::SEMIBOLD))
                    .when_some(body, |el, body| {
                        el.child(Label::new(body).size(LabelSize::Small).color(Color::Muted))
                    }),
            );

        // The account and where it signs in, as the server knows it.
        // The server's reply may run long: it wraps, the rest stay on one line.
        let detail_row = |label: SharedString, value: String, wraps: bool| {
            let value = Label::new(value).size(LabelSize::Small);
            let value = if wraps { value } else { value.single_line() };
            h_flex()
                .items_start()
                .gap_3()
                .child(
                    div()
                        .w(px(170.0))
                        .flex_none()
                        .child(Label::new(label).size(LabelSize::Small).color(Color::Muted)),
                )
                .child(div().flex_1().min_w_0().child(value))
        };
        let server = |server: &mail_core::ServerConfig| {
            format!(
                "{}:{} · {}",
                server.host,
                server.port,
                account_setup::security_label(server.security, language)
            )
        };
        let mut details = v_flex()
            .gap_1p5()
            .p_3()
            .rounded_md()
            .bg(colors.background)
            .border_1()
            .border_color(colors.border_variant)
            .child(
                h_flex()
                    .gap_2()
                    .pb_1()
                    .child(service_logo_element(service, window))
                    .child(Label::new(account.name.clone()).semibold().single_line())
                    .child(badge_element(
                        ProviderBadge::for_provider(&account.provider).label(language),
                        cx,
                    )),
            );
        if let Some(config) = &config {
            let incoming = if config.uses_pop3() {
                Key::AccountPop3Server
            } else {
                Key::AccountImapServer
            };
            details = details
                .child(detail_row(
                    Key::AccountFieldUsername.tr(language).into(),
                    config.username.clone(),
                    false,
                ))
                .child(detail_row(
                    incoming.tr(language).into(),
                    server(&config.imap),
                    false,
                ))
                .child(detail_row(
                    Key::AccountSmtpServer.tr(language).into(),
                    server(&config.smtp),
                    false,
                ));
        }
        if let Some(refusal) = refusal.filter(|_| health.needs_sign_in()) {
            details = details.child(detail_row(
                Key::SignInAlertServerReply.tr(language).into(),
                refusal,
                true,
            ));
        }

        // The way back.
        let later = Button::new(("reconnect-later", id as usize), {
            if health.needs_sign_in() {
                Key::SignInAlertLater
            } else {
                Key::SignInAlertClose
            }
            .tr(language)
        })
        .style(ButtonStyle::Subtle)
        .on_click(cx.listener(|this, _, _, cx| this.close_reconnect(cx)));
        let retry = (!missing && health != AccountHealth::Syncing && !signing_in).then(|| {
            Button::new(
                ("reconnect-retry", id as usize),
                Key::SignInAlertRetry.tr(language),
            )
            .style(ButtonStyle::Subtle)
            .on_click(cx.listener(move |this, _, _, cx| this.reconnect_retry(id, cx)))
        });
        let mut actions = v_flex().gap_3();
        if health.needs_sign_in() {
            if let Some(provider) = &provider {
                let name = SignInWith::from_id(provider).map_or(provider.as_str(), |w| w.name());
                let sign_in = if signing_in {
                    h_flex()
                        .gap_3()
                        .child(
                            Label::new(Key::AccountWaitingForBrowser.tr(language))
                                .size(LabelSize::Small)
                                .color(Color::Muted),
                        )
                        .child(
                            Button::new(
                                ("reconnect-cancel", id as usize),
                                Key::AccountCancel.tr(language),
                            )
                            .style(ButtonStyle::Subtle)
                            .on_click(cx.listener(|this, _, _, cx| this.cancel_oauth(cx))),
                        )
                        .into_any_element()
                } else {
                    Button::new(
                        ("reconnect-sign-in", id as usize),
                        Key::AccountSignInWith.tr(language).replace("{}", name),
                    )
                    .icon(IconName::Account)
                    .style(ButtonStyle::Filled)
                    .on_click(cx.listener(move |this, _, _, cx| this.sign_in_again(id, cx)))
                    .into_any_element()
                };
                actions = actions.child(
                    h_flex()
                        .gap_2()
                        .children([later.into_any_element()])
                        .child(div().flex_1())
                        .children(retry.map(IntoElement::into_any_element))
                        .child(sign_in),
                );
            } else {
                actions = actions
                    .child(
                        div()
                            .debug_selector(move || format!("reconnect-password-{id}"))
                            .on_key_down(cx.listener(|this, event: &KeyDownEvent, _, cx| {
                                if event.keystroke.key == "enter" {
                                    cx.stop_propagation();
                                    this.reconnect_with_password(cx);
                                }
                            }))
                            .child(labeled_field(
                                Key::AccountNewPassword.tr(language),
                                &password,
                                window,
                                cx,
                            )),
                    )
                    .child(
                        h_flex()
                            .gap_2()
                            .child(later)
                            .child(div().flex_1())
                            .children(retry)
                            .child(
                                Button::new(
                                    ("reconnect-connect", id as usize),
                                    Key::AccountConnect.tr(language),
                                )
                                .style(ButtonStyle::Filled)
                                .on_click(
                                    cx.listener(|this, _, _, cx| this.reconnect_with_password(cx)),
                                ),
                            ),
                    );
            }
        } else {
            actions = actions.child(
                h_flex()
                    .gap_2()
                    .child(div().flex_1())
                    .children(retry.filter(|_| health != AccountHealth::UpToDate))
                    .child(later),
            );
        }

        v_flex()
            .debug_selector(move || format!("reconnect-panel-{id}"))
            .gap_4()
            .p_4()
            .rounded_lg()
            .border_1()
            .border_color(accent.opacity(0.6))
            .bg(colors.surface_background)
            .child(header)
            .child(details)
            .when_some(self.account_messages.get(&id), |el, message| {
                el.child(message_element(message, language))
            })
            .child(actions)
    }

    fn render_account_row(
        &self,
        account: &storage::Account,
        last: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        let language = cx.language();
        let colors = cx.theme().colors();
        let id = account.id;
        let health = self.health(account, cx);
        let config = AccountConfig::from_json(&account.config_json);
        let uses_oauth = config.as_ref().is_some_and(|config| config.uses_oauth());
        // An unknown one takes the generic envelope, which keeps the names aligned.
        let service = config
            .as_ref()
            .map_or(AccountService::Other, AccountService::of);
        let is_local = account.provider == storage::PROVIDER_LOCAL;
        let badge = ProviderBadge::for_provider(&account.provider).label(language);
        let status_color = if health.is_problem() {
            Color::Error
        } else if health == AccountHealth::Offline {
            Color::Warning
        } else if health == AccountHealth::UpToDate {
            Color::Success
        } else {
            Color::Muted
        };
        let signing_in = self
            .oauth
            .as_ref()
            .is_some_and(|flow| flow.target == OAuthTarget::Account(id));

        let sign_in =
            if signing_in {
                Some(
                    Button::new(
                        ("account-cancel-oauth", id as usize),
                        Key::AccountCancel.tr(language),
                    )
                    .on_click(cx.listener(|this, _, _, cx| this.cancel_oauth(cx))),
                )
            } else if !health.needs_sign_in() {
                // Signed in: there is nothing to redo.
                None
            } else if uses_oauth {
                Some(
                    Button::new(
                        ("account-reauth", id as usize),
                        Key::AccountSignInAgain.tr(language),
                    )
                    .on_click(cx.listener(move |this, _, _, cx| this.sign_in_again(id, cx))),
                )
            } else if !is_local {
                Some(
                    Button::new(
                        ("account-password", id as usize),
                        Key::AccountUpdatePassword.tr(language),
                    )
                    .on_click(cx.listener(move |this, _, window, cx| {
                        this.begin_password_edit(id, window, cx)
                    })),
                )
            } else {
                None
            };
        let editing = account.clone();
        let edit = IconButton::new(("account-rename", id as usize), IconName::Compose)
            .color(Color::Muted)
            .on_click(
                cx.listener(move |this, _, window, cx| this.begin_names_edit(&editing, window, cx)),
            );
        let remove = IconButton::new(("account-remove", id as usize), IconName::Trash)
            .color(Color::Muted)
            .hover_color(Color::Danger)
            .on_click(cx.listener(move |this, _, window, cx| this.confirm_remove(id, window, cx)));
        let icons = [
            ("edit", Key::AccountEditNames, edit),
            ("remove", Key::AccountRemove, remove),
        ]
        .map(|(name, tip, button)| {
            div()
                .id((name, id as usize))
                .debug_selector(move || format!("account-{name}-{id}"))
                .tooltip(Tooltip::text(tip.tr(language)))
                .child(button)
        });
        let actions = h_flex()
            .flex_shrink_0()
            .max_w_full()
            .flex_wrap()
            .gap_1()
            .children(sign_in.map(|button| {
                account_action(id as usize, button.style(ButtonStyle::Subtle), language)
                    .debug_selector(move || format!("account-sign-in-{id}"))
            }))
            .children(icons);

        let status_text: SharedString = if signing_in {
            Key::AccountWaitingForBrowser.tr(language).into()
        } else {
            health.key().tr(language).into()
        };

        let mut row = v_flex()
            .gap_2()
            .px_4()
            .py_3()
            .when(!last, |row| {
                row.border_b_1().border_color(colors.border_variant)
            })
            .child(
                h_flex()
                    .gap_3()
                    .child(
                        h_flex()
                            .min_w_0()
                            .flex_1()
                            .gap_3()
                            .child(service_logo_element(service, window))
                            .child(
                                v_flex()
                                    .flex_1()
                                    .min_w_0()
                                    .gap_0p5()
                                    .child(
                                        h_flex()
                                            .gap_2()
                                            .child(
                                                Label::new(account.name.clone())
                                                    .semibold()
                                                    .single_line(),
                                            )
                                            .child(badge_element(badge, cx)),
                                    )
                                    .child(
                                        Label::new(format!(
                                            "{} <{}>",
                                            account.from_name(),
                                            account.email
                                        ))
                                        .size(LabelSize::Small)
                                        .color(Color::Muted),
                                    )
                                    .child(
                                        Label::new(status_text)
                                            .size(LabelSize::XSmall)
                                            .color(status_color),
                                    ),
                            ),
                    )
                    .child(actions),
            );

        if let Some(edit) = self
            .names_edit
            .as_ref()
            .filter(|edit| edit.account_id == id)
        {
            row = row
                .children(
                    [
                        (Key::AccountFieldName, &edit.name),
                        (Key::AccountFieldSender, &edit.sender),
                        (Key::AccountFieldAliases, &edit.aliases),
                    ]
                    .map(|(key, input)| labeled_field(key.tr(language), input, window, cx)),
                )
                .children(edit.invalid.as_ref().map(|invalid| {
                    let problem = Key::AccountAliasesInvalid.tr(language);
                    Label::new(format!("{problem}: {invalid}"))
                        .size(LabelSize::Small)
                        .color(Color::Error)
                }))
                .child(
                    h_flex()
                        .gap_2()
                        .justify_end()
                        .child(
                            Button::new(
                                ("account-names-save", id as usize),
                                Key::AccountSave.tr(language),
                            )
                            .style(ButtonStyle::Filled)
                            .on_click(cx.listener(|this, _, _, cx| this.save_names(cx))),
                        )
                        .child(
                            Button::new(
                                ("account-names-cancel", id as usize),
                                Key::AccountCancel.tr(language),
                            )
                            .style(ButtonStyle::Subtle)
                            .on_click(cx.listener(|this, _, _, cx| {
                                this.names_edit = None;
                                cx.notify();
                            })),
                        ),
                );
        }
        if let Some((_, input)) = self.password_edit.as_ref().filter(|(edit, _)| *edit == id) {
            row = row.child(
                h_flex()
                    .gap_2()
                    .child(div().flex_1().child(input_box(input, window, cx)))
                    .child(
                        Button::new(
                            ("account-password-save", id as usize),
                            Key::AccountSave.tr(language),
                        )
                        .style(ButtonStyle::Filled)
                        .on_click(cx.listener(|this, _, _, cx| this.save_password(cx))),
                    )
                    .child(
                        Button::new(
                            ("account-password-cancel", id as usize),
                            Key::AccountCancel.tr(language),
                        )
                        .style(ButtonStyle::Subtle)
                        .on_click(cx.listener(|this, _, _, cx| {
                            this.password_edit = None;
                            cx.notify();
                        })),
                    ),
            );
        }
        if let Some(message) = self.account_messages.get(&id) {
            row = row.child(message_element(message, language));
        }
        row
    }

    /// The services to add an account of: what the form starts with.
    fn render_services(
        &self,
        has_remote: bool,
        window: &Window,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        let language = cx.language();
        let colors = cx.theme().colors();
        let hover = colors.element_hover;
        let (card, border) = self.card_colors(cx);
        let last = AccountService::ALL.len() - 1;
        let rows = AccountService::ALL
            .into_iter()
            .enumerate()
            .map(|(ix, service)| {
                h_flex()
                    .id(("account-service", ix))
                    .debug_selector(move || format!("account-service-{ix}"))
                    .gap_3()
                    .px_4()
                    .py_2()
                    .when(ix != last, |row| row.border_b_1().border_color(border))
                    .cursor_pointer()
                    .hover(move |row| row.bg(hover))
                    .on_click(
                        cx.listener(move |this, _, _, cx| this.choose_service(Some(service), cx)),
                    )
                    .child(service_logo_element(service, window))
                    .child(
                        v_flex()
                            .flex_1()
                            .min_w_0()
                            .child(Label::new(service.name(language)).weight(FontWeight::SEMIBOLD))
                            .child(
                                Label::new(service.hint().tr(language))
                                    .size(LabelSize::Small)
                                    .color(Color::Muted),
                            ),
                    )
                    .child(
                        Icon::new(IconName::ChevronRight)
                            .size(IconSize::XSmall)
                            .color(Color::Muted),
                    )
            });
        v_flex()
            .gap_3()
            .when(!self.form_only, |list| {
                list.child(
                    Label::new(Key::AccountAddTitle.tr(language)).weight(FontWeight::SEMIBOLD),
                )
            })
            .child(
                Label::new(Key::AccountServiceTitle.tr(language))
                    .size(LabelSize::Small)
                    .color(Color::Muted),
            )
            .child(
                v_flex()
                    .rounded_lg()
                    .border_1()
                    .border_color(border)
                    .bg(card)
                    .overflow_hidden()
                    .children(rows),
            )
            .when(has_remote, |list| {
                list.child(
                    h_flex()
                        .justify_end()
                        .child(self.cancel_add_account_button(cx)),
                )
            })
    }

    /// Fill and border of the form's card: the first-run setup's has the homepage's.
    fn card_colors(&self, cx: &App) -> (Hsla, Hsla) {
        if self.form_only {
            let brand = BrandColors::for_appearance(cx.theme().appearance());
            (brand.card, brand.border)
        } else {
            let colors = cx.theme().colors();
            (colors.surface_background, colors.border)
        }
    }

    fn cancel_add_account_button(&self, cx: &mut Context<Self>) -> Button {
        Button::new("cancel-add-account", Key::AccountCancel.tr(cx.language()))
            .style(ButtonStyle::Subtle)
            .on_click(cx.listener(|this, _, _, cx| {
                this.form = None;
                this.form_open = false;
                cx.notify();
            }))
    }

    fn render_form(
        &self,
        has_remote: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let language = cx.language();
        let form = self
            .form
            .as_ref()
            .expect("form is created before rendering");
        let Some(service) = form.service else {
            return self
                .render_services(has_remote, window, cx)
                .into_any_element();
        };
        let email = form.email(cx);
        let sign_in = form.sign_in_with(cx);
        let in_browser = sign_in
            .filter(|(_, configured)| *configured && !form.use_password)
            .map(|(with, _)| with);
        let signing_in = self
            .oauth
            .as_ref()
            .is_some_and(|flow| flow.target == OAuthTarget::NewAccount);
        let busy = form.checking || signing_in;

        let (fill, border) = self.card_colors(cx);
        let mut card = v_flex()
            .gap_3()
            .p_4()
            .rounded_lg()
            .border_1()
            .border_color(border)
            .bg(fill)
            .child(
                h_flex()
                    .gap_2()
                    .child(service_logo_element(service, window))
                    .child(
                        div()
                            .flex_1()
                            .child(Label::new(service.name(language)).weight(FontWeight::SEMIBOLD)),
                    )
                    .when(!busy, |row| {
                        row.child(
                            Button::new("change-service", Key::AccountServiceChange.tr(language))
                                .style(ButtonStyle::Ghost)
                                .on_click(
                                    cx.listener(|this, _, _, cx| this.choose_service(None, cx)),
                                ),
                        )
                    }),
            )
            .child(labeled_field(
                Key::AccountFieldName.tr(language),
                &form.name,
                window,
                cx,
            ))
            .child(labeled_field(
                Key::AccountFieldSender.tr(language),
                &form.sender_name,
                window,
                cx,
            ));
        // Signing in to the service tells the address.
        if in_browser.is_none() || !service.tells_address() {
            card = card.child(labeled_field(
                Key::AccountFieldEmail.tr(language),
                &form.email,
                window,
                cx,
            ));
        }

        if let Some(note) = service.note(&email) {
            card = card.child(note_element(account_setup::note_key(note).tr(language)));
        }

        if let Some(with) = in_browser {
            card = card.child(
                h_flex()
                    .gap_2()
                    .child(
                        Button::new(
                            "oauth-sign-in",
                            Key::AccountSignInWith
                                .tr(language)
                                .replace("{}", with.name()),
                        )
                        .icon(IconName::Account)
                        .style(ButtonStyle::Filled)
                        .when(!busy, |button| {
                            button.on_click(
                                cx.listener(move |this, _, _, cx| this.sign_in_with(with, cx)),
                            )
                        }),
                    )
                    // Microsoft takes no password at all.
                    .when(!busy && with == SignInWith::Google, |row| {
                        row.child(
                            Button::new(
                                "use-app-password",
                                Key::AccountUseAppPassword.tr(language),
                            )
                            .style(ButtonStyle::Ghost)
                            .on_click(cx.listener(|this, _, _, cx| {
                                if let Some(form) = this.form.as_mut() {
                                    form.use_password = true;
                                    form.message = None;
                                }
                                cx.notify();
                            })),
                        )
                    }),
            );
        } else {
            if let Some((with, false)) = sign_in {
                card = card.child(note_element(with.not_configured().tr(language)));
            }
            card = card.child(labeled_field(
                Key::AccountFieldPassword.tr(language),
                &form.password,
                window,
                cx,
            ));
            if let Some((with, true)) = sign_in.filter(|_| !busy) {
                card = card.child(
                    h_flex().child(
                        Button::new(
                            "use-sign-in",
                            Key::AccountUseSignInWith
                                .tr(language)
                                .replace("{}", with.name()),
                        )
                        .style(ButtonStyle::Ghost)
                        .on_click(cx.listener(|this, _, _, cx| {
                            if let Some(form) = this.form.as_mut() {
                                form.use_password = false;
                                form.message = None;
                            }
                            cx.notify();
                        })),
                    ),
                );
            }
        }

        // Manual settings disclosure (a browser sign-in uses fixed servers).
        if in_browser.is_none() {
            card = card.child(
                h_flex()
                    .id("manual-settings")
                    .gap_1()
                    .cursor_pointer()
                    .on_click(cx.listener(|this, _, _, cx| {
                        if let Some(form) = this.form.as_mut() {
                            form.show_manual = !form.show_manual;
                        }
                        cx.notify();
                    }))
                    .child(
                        Icon::new(if form.show_manual {
                            IconName::ChevronDown
                        } else {
                            IconName::ChevronRight
                        })
                        .size(IconSize::XSmall)
                        .color(Color::Muted),
                    )
                    .child(
                        Label::new(Key::AccountManualSettings.tr(language))
                            .size(LabelSize::Small)
                            .color(Color::Muted),
                    )
                    .when(form.looking_up, |row| {
                        row.child(
                            Label::new(Key::AccountLookingUp.tr(language))
                                .size(LabelSize::XSmall)
                                .color(Color::Muted),
                        )
                    }),
            );
            if form.show_manual {
                card = card.child(self.render_manual(form, window, cx));
            }
        }

        if let Some(message) = &form.message {
            card = card.child(message_element(message, language));
        }

        let mut footer = h_flex().gap_2().justify_end();
        if signing_in {
            footer = footer
                .child(
                    div().flex_1().child(
                        Label::new(Key::AccountWaitingForBrowser.tr(language))
                            .size(LabelSize::Small)
                            .color(Color::Muted),
                    ),
                )
                .child(
                    Button::new("cancel-sign-in", Key::AccountCancel.tr(language))
                        .style(ButtonStyle::Subtle)
                        .on_click(cx.listener(|this, _, _, cx| this.cancel_oauth(cx))),
                );
        } else {
            if has_remote && !busy {
                footer = footer.child(self.cancel_add_account_button(cx));
            }
            if in_browser.is_none() {
                let label = if form.checking {
                    Key::AccountChecking
                } else {
                    Key::AccountConnect
                };
                footer = footer.child(
                    Button::new("connect-account", label.tr(language))
                        .style(if busy {
                            ButtonStyle::Subtle
                        } else {
                            ButtonStyle::Filled
                        })
                        .when(!busy, |button| {
                            button.on_click(cx.listener(|this, _, _, cx| this.connect(cx)))
                        }),
                );
            } else if form.checking {
                footer = footer.child(
                    Label::new(Key::AccountChecking.tr(language))
                        .size(LabelSize::Small)
                        .color(Color::Muted),
                );
            }
        }
        card.child(footer).into_any_element()
    }

    /// IMAP / SMTP host, port and security, plus the login name.
    fn render_manual(
        &self,
        form: &AccountForm,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        let language = cx.language();
        let server = |title: Key,
                      host: &Entity<TextInput>,
                      port: &Entity<TextInput>,
                      security: Security,
                      imap: bool,
                      window: &mut Window,
                      cx: &mut Context<Self>| {
            v_flex()
                .gap_2()
                .child(
                    Label::new(title.tr(language))
                        .size(LabelSize::Small)
                        .weight(FontWeight::SEMIBOLD),
                )
                .child(
                    h_flex()
                        .gap_2()
                        .items_end()
                        .child(div().flex_1().child(labeled_field(
                            Key::AccountFieldHost.tr(language),
                            host,
                            window,
                            cx,
                        )))
                        .child(div().w(px(96.0)).child(labeled_field(
                            Key::AccountFieldPort.tr(language),
                            port,
                            window,
                            cx,
                        ))),
                )
                .child(security_picker(imap, security, language, cx))
        };
        let pop3 = form.protocol == IncomingProtocol::Pop3;
        let keeps = !form.delete_after_download;
        v_flex()
            .gap_3()
            .pl_4()
            .child(protocol_picker(form.protocol, cx))
            .child(server(
                if pop3 {
                    Key::AccountPop3Server
                } else {
                    Key::AccountImapServer
                },
                &form.imap_host,
                &form.imap_port,
                form.imap_security,
                true,
                window,
                cx,
            ))
            .when(pop3, |el| {
                el.child(
                    Switch::new("pop3-keep", keeps)
                        .label(Key::AccountPop3Keep.tr(language))
                        .on_click(cx.listener(|this, _, _, cx| {
                            if let Some(form) = this.form.as_mut() {
                                form.delete_after_download = !form.delete_after_download;
                                cx.notify();
                            }
                        })),
                )
            })
            .child(server(
                Key::AccountSmtpServer,
                &form.smtp_host,
                &form.smtp_port,
                form.smtp_security,
                false,
                window,
                cx,
            ))
            .child(labeled_field(
                Key::AccountFieldUsername.tr(language),
                &form.username,
                window,
                cx,
            ))
    }
}

impl Drop for SettingsView {
    /// Closing the window must not leave a sign-in waiting on its loopback
    /// port for minutes.
    fn drop(&mut self) {
        if let Some(flow) = &self.oauth {
            flow.cancel.cancel();
        }
    }
}

impl Render for SettingsView {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        // The form can outlive a change of language: the first-run setup offers one
        // a step before it.
        if let Some(form) = &self.form {
            form.apply_language(cx.language(), cx);
        }
        if self.root_observation.is_none() {
            if let Some(root) = self.root.upgrade() {
                self.root_observation = Some(cx.observe(&root, |_, _, cx| cx.notify()));
            }
        }
        let stage = self.setup_stage(cx);
        if stage.is_none() {
            self.first_sync = None;
        }
        if let (true, Some(stage)) = (self.form_only, stage) {
            return self.render_setup_stage(stage, cx).into_any_element();
        }
        if self.form_only {
            if self.form.is_none() {
                self.form = Some(AccountForm::new(cx.language(), cx));
            }
            return self.render_form(false, window, cx);
        }
        let language = cx.language();
        if self.title_language != Some(language) {
            self.title_language = Some(language);
            window.set_window_title(Key::SettingsTitle.tr(language));
        }
        let colors = cx.theme().colors();
        // A page wider than the window is laid out from its left end; right to left, the
        // text starts at its right one, so that is where it opens.
        let y = self.scroll.offset().y;
        if window.right_to_left() {
            let start = sideways_overflow(window.viewport_size().width);
            if self.rtl_start != Some(start) {
                self.rtl_start = Some(start);
                self.scroll.set_offset(gpui::point(-start, y));
            }
        } else if self.rtl_start.take().is_some() {
            // Back to left to right: the start is the left end again.
            self.scroll.set_offset(gpui::point(px(0.0), y));
        }

        let window_content = h_flex()
            .size_full()
            .bg(colors.background)
            .text_color(colors.text)
            .font_family("Helvetica")
            .on_action(cx.listener(|this, _: &ComposeClose, window, cx| {
                this.close_window(window, cx);
            }));
        if let Some(stage) = stage {
            return window_content
                .child(self.render_setup_stage(stage, cx))
                .into_any_element();
        }
        window_content
            .child(self.render_nav(cx))
            .child(
                div()
                    .relative()
                    .flex_1()
                    // Without it the longest hint sets the width instead of wrapping.
                    .min_w_0()
                    .h_full()
                    .child(
                        div()
                            .id("settings-content")
                            .size_full()
                            .overflow_scroll()
                            .track_scroll(&self.scroll)
                            .child(
                                div()
                                    .w_full()
                                    .min_w(px(SETTINGS_MIN_WIDTH - SETTINGS_NAV_WIDTH))
                                    .child(self.render_content(window, cx)),
                            ),
                    )
                    .child(Scrollbar::page(
                        "settings-scrollbar",
                        &self.scroll,
                        window,
                        cx,
                    ))
                    .child(Scrollbar::page_horizontal(
                        "settings-scrollbar-x",
                        &self.scroll,
                        window,
                        cx,
                    )),
            )
            .into_any_element()
    }
}

/// The Settings window's minimum: the page at the app's normal size. Zoomed, or in a
/// tiling window manager, which ignores it, the page scrolls sideways instead.
pub(crate) const SETTINGS_MIN_SIZE: (f32, f32) = (SETTINGS_MIN_WIDTH, 420.0);

/// The size the Settings window opens at: 860×600 times the app's zoom (the page's widths
/// are in zoomed pixels), within `screen` less a margin, and never under the minimum.
pub(crate) fn open_size(ui_scale: f32, screen: Option<gpui::Size<Pixels>>) -> gpui::Size<Pixels> {
    let scale = if ui_scale.is_finite() && ui_scale > 0.0 {
        ui_scale
    } else {
        1.0
    };
    let (min_width, min_height) = SETTINGS_MIN_SIZE;
    let (mut width, mut height) = (860.0 * scale, 600.0 * scale);
    if let Some(screen) = screen {
        width = width.min(f32::from(screen.width) - 40.0);
        height = height.min(f32::from(screen.height) - 40.0);
    }
    gpui::size(px(width.max(min_width)), px(height.max(min_height)))
}

/// How much wider than a window `viewport_width` wide the Settings page is.
fn sideways_overflow(viewport_width: Pixels) -> Pixels {
    (px(SETTINGS_MIN_WIDTH) - viewport_width).max(px(0.0))
}

/// How far the folder being synced is, once the server said how much there is.
fn sync_progress(stage: SetupStage) -> Option<(u32, u32)> {
    match stage {
        SetupStage::Syncing { done, total } if total > 0 => Some((done.min(total), total)),
        _ => None,
    }
}

/// Language selector (Settings and the first-run setup). Switching re-renders the whole
/// app through the locale global.
#[derive(IntoElement)]
pub(crate) struct LanguagePicker {
    id: &'static str,
    root: WeakEntity<RootView>,
    language: Language,
}

impl LanguagePicker {
    pub(crate) fn new(id: &'static str, root: WeakEntity<RootView>, language: Language) -> Self {
        Self { id, root, language }
    }
}

impl RenderOnce for LanguagePicker {
    fn render(self, window: &mut Window, cx: &mut App) -> impl IntoElement {
        let open = window.use_keyed_state(self.id, cx, |_, _| false);
        let menu = open.read(cx).then(|| {
            Language::ALL
                .into_iter()
                .fold(ContextMenu::new(), |menu, option| {
                    let (root, open) = (self.root.clone(), open.clone());
                    let choose = move |_: &ClickEvent, _: &mut Window, cx: &mut App| {
                        open.write(cx, false);
                        let _ = root.update(cx, |root, cx| root.set_language(option, cx));
                    };
                    if option == self.language {
                        menu.entry_with_key_hint(option.label(), "✓", choose)
                    } else {
                        menu.entry(option.label(), choose)
                    }
                })
        });
        let backdrop = open.read(cx).then(|| {
            let open = open.clone();
            // Takes the click outside the menu, wherever the picker is.
            deferred(
                gpui::anchored().position(gpui::Point::default()).child(
                    div()
                        .w(window.viewport_size().width)
                        .h(window.viewport_size().height)
                        .occlude()
                        .on_any_mouse_down(move |_, _, cx| {
                            cx.stop_propagation();
                            open.write(cx, false);
                        }),
                ),
            )
        });
        div().children(backdrop).child(dropdown(
            self.id,
            self.language.label(),
            menu,
            cx,
            move |_, _, cx| {
                open.update(cx, |open, cx| {
                    *open = !*open;
                    cx.notify();
                })
            },
        ))
    }
}

/// Seconds a send can be undone for.
const UNDO_SEND_OPTIONS: [u32; 5] = [0, 5, 10, 20, 30];

/// A "label → value" row used in the settings.
fn settings_row(
    label: impl Into<SharedString>,
    value: impl Into<SharedString>,
) -> impl IntoElement {
    h_flex()
        .flex_wrap()
        .justify_between()
        .gap_4()
        .py_1()
        .child(Label::new(label.into()).color(Color::Muted))
        .child(Label::new(value.into()))
}

/// What to tell the user after asking to become the default mail app.
pub(crate) fn default_app_message(
    outcome: &Result<default_mail_app::Outcome, default_mail_app::Error>,
    language: Language,
) -> Option<SharedString> {
    match outcome {
        Ok(default_mail_app::Outcome::Done) => None,
        Ok(default_mail_app::Outcome::FinishInSystemSettings) => {
            Some(Key::DefaultAppFinishInSettings.tr(language).into())
        }
        Err(default_mail_app::Error::NotInstalled) => {
            Some(Key::DefaultAppNotInstalled.tr(language).into())
        }
        Err(default_mail_app::Error::Failed(detail)) => {
            Some(Key::DefaultAppFailed.with(language, &detail).into())
        }
    }
}

/// Bordered box around a text field; the border follows focus.
pub(crate) fn input_box(input: &Entity<TextInput>, window: &Window, cx: &App) -> impl IntoElement {
    let colors = cx.theme().colors();
    let focused = input.read(cx).focus_handle(cx).is_focused(window);
    h_flex()
        .px_2()
        .py_1()
        .rounded_md()
        .border_1()
        .border_color(if focused {
            colors.border_focused
        } else {
            colors.border
        })
        .bg(colors.background)
        .text_size(ui::ui_text_size(-1.0))
        .child(input.clone())
}

/// A button showing the current choice, and `menu` under it while open.
pub(crate) fn dropdown(
    id: impl Into<ElementId>,
    current: impl Into<SharedString>,
    menu: Option<ContextMenu>,
    cx: &App,
    toggle: impl Fn(&ClickEvent, &mut Window, &mut App) + 'static,
) -> impl IntoElement {
    let colors = cx.theme().colors();
    let hover = colors.element_hover;
    let toggle = Rc::new(toggle);
    let close = toggle.clone();
    let menu =
        menu.map(|menu| menu.on_close(move |window, cx| close(&ClickEvent::default(), window, cx)));
    h_flex()
        .id(id)
        .relative()
        .h(px(26.0))
        .px_2()
        .gap_1()
        .rounded_md()
        .border_1()
        .border_color(colors.border)
        .cursor_pointer()
        .hover(move |el| el.bg(hover))
        .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
        .on_click(move |event, window, cx| toggle(event, window, cx))
        .child(Label::new(current).size(LabelSize::Small))
        .child(
            Icon::new(IconName::CaretDown)
                .size(IconSize::XXSmall)
                .color(Color::Muted),
        )
        .children(menu.map(|menu| ui::hung_from_button(Corner::TopLeft, menu, cx)))
}

/// A small caption above a text field.
pub(crate) fn labeled_field(
    label: &'static str,
    input: &Entity<TextInput>,
    window: &Window,
    cx: &App,
) -> impl IntoElement {
    v_flex()
        .gap_1()
        .child(Label::new(label).size(LabelSize::Small).color(Color::Muted))
        .child(input_box(input, window, cx))
}

/// The TLS / STARTTLS / None segmented control of one server.
fn security_picker(
    imap: bool,
    selected: Security,
    language: Language,
    cx: &mut Context<SettingsView>,
) -> impl IntoElement {
    let id = if imap {
        "imap-security"
    } else {
        "smtp-security"
    };
    let mut row = h_flex().gap_1();
    for (ix, option) in SECURITY_OPTIONS.into_iter().enumerate() {
        row = row.child(
            Button::new((id, ix), account_setup::security_label(option, language))
                .style(if option == selected {
                    ButtonStyle::Filled
                } else {
                    ButtonStyle::Subtle
                })
                .on_click(cx.listener(move |this, _, _, cx| this.set_security(imap, option, cx))),
        );
    }
    row
}

/// The IMAP / POP3 segmented control (protocol names, not translated).
fn protocol_picker(selected: IncomingProtocol, cx: &mut Context<SettingsView>) -> impl IntoElement {
    let mut row = h_flex().gap_1();
    for (ix, option) in account_setup::PROTOCOL_OPTIONS.into_iter().enumerate() {
        let label = match option {
            IncomingProtocol::Imap => "IMAP",
            IncomingProtocol::Pop3 => "POP3",
        };
        row = row.child(
            Button::new(("incoming-protocol", ix), label)
                .style(if option == selected {
                    ButtonStyle::Filled
                } else {
                    ButtonStyle::Subtle
                })
                .on_click(cx.listener(move |this, _, _, cx| this.set_protocol(option, cx))),
        );
    }
    row
}

/// Provider badge next to an account name.
fn badge_element(label: &'static str, cx: &App) -> impl IntoElement {
    let colors = cx.theme().colors();
    div()
        .px_1p5()
        .rounded_sm()
        .border_1()
        .border_color(colors.border)
        .bg(colors.element_background)
        .child(
            Label::new(label)
                .size(LabelSize::XSmall)
                .color(Color::Muted),
        )
}

/// An informational note (provider requirements, Google sign-in setup).
fn note_element(text: &'static str) -> impl IntoElement {
    h_flex()
        .gap_2()
        .items_start()
        .child(
            Icon::new(IconName::Shield)
                .size(IconSize::XSmall)
                .color(Color::Warning),
        )
        .child(
            div()
                .debug_selector(|| "account-note".into())
                .flex_1()
                // Or a long note goes on past the card instead of wrapping.
                .min_w_0()
                .child(Label::new(text).size(LabelSize::Small).color(Color::Muted)),
        )
}

/// A failure message with the optional raw server detail below it.
fn message_element(message: &FailureMessage, language: Language) -> impl IntoElement {
    v_flex()
        .gap_0p5()
        .child(
            Label::new(message.key.tr(language))
                .size(LabelSize::Small)
                .color(Color::Error),
        )
        .when_some(message.detail.clone(), |el, detail| {
            el.child(
                Label::new(detail)
                    .size(LabelSize::XSmall)
                    .color(Color::Muted),
            )
        })
}

#[cfg(test)]
impl SettingsView {
    pub(crate) fn close_reconnect_for_tests(&mut self, cx: &mut Context<Self>) {
        self.close_reconnect(cx);
    }

    pub(crate) fn form_email_placeholder(&self, cx: &App) -> Option<String> {
        let form = self.form.as_ref()?;
        Some(form.email.read(cx).placeholder().to_string())
    }
}

/// Junk mutes listed in Settings ▸ Notifications, the most recent first: spammers burn
/// through addresses, and one page of them is what the user can act on.
const SHOWN_JUNK_MUTES: usize = 50;

/// What Settings ▸ Notifications lists: the muted senders (the user's, then the newest
/// [`SHOWN_JUNK_MUTES`] Junk set), how many other Junk mutes there are, and the always
/// notified senders.
fn shown_notify_senders(senders: &[NotifySender]) -> (Vec<NotifySender>, usize, Vec<NotifySender>) {
    let of = |rule: SenderRule, automatic: bool| {
        senders
            .iter()
            .filter(move |sender| sender.rule == rule && sender.automatic == automatic)
    };
    let mut from_junk: Vec<&NotifySender> = of(SenderRule::Muted, true).collect();
    from_junk.sort_by_key(|sender| std::cmp::Reverse(sender.muted_at));
    let hidden = from_junk.len().saturating_sub(SHOWN_JUNK_MUTES);
    let muted = of(SenderRule::Muted, false)
        .chain(from_junk.into_iter().take(SHOWN_JUNK_MUTES))
        .cloned()
        .collect();
    let allowed = senders
        .iter()
        .filter(|sender| sender.rule == SenderRule::Allowed)
        .cloned()
        .collect();
    (muted, hidden, allowed)
}

#[cfg(test)]
mod tests {
    #[test]
    fn settings_list_the_users_mutes_and_a_page_of_the_newest_from_junk() {
        let sender = |email: String, rule, automatic, muted_at| NotifySender {
            email,
            rule,
            automatic,
            muted_at,
        };
        let mut senders = vec![
            sender("chosen@x".into(), SenderRule::Muted, false, 0),
            sender("friend@x".into(), SenderRule::Allowed, false, 0),
        ];
        for at in 0..(SHOWN_JUNK_MUTES as i64 + 3) {
            senders.push(sender(format!("spam{at}@x"), SenderRule::Muted, true, at));
        }
        let (muted, hidden, allowed) = shown_notify_senders(&senders);
        assert_eq!(hidden, 3);
        assert_eq!(muted.len(), SHOWN_JUNK_MUTES + 1);
        assert_eq!(muted[0].email, "chosen@x");
        assert_eq!(muted[1].email, format!("spam{}@x", SHOWN_JUNK_MUTES + 2));
        assert_eq!(muted.last().unwrap().email, "spam3@x");
        assert_eq!(allowed, [senders[1].clone()]);
    }

    use super::*;

    #[gpui::test]
    fn leaving_the_signatures_section_closes_its_dropdowns(cx: &mut gpui::TestAppContext) {
        cx.update(|cx| {
            theme::init(theme::Appearance::Dark, cx);
            crate::locale::init(Language::default(), cx);
        });
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("mail.db");
        let account = storage::Database::open(&path)
            .unwrap()
            .create_account("Ann", "ann@x.test", storage::PROVIDER_IMAP, "{}")
            .unwrap();
        let (root, cx) = cx.add_window_view(|_, _| RootView::for_tests(&path));
        let weak = root.downgrade();
        let settings = cx.new(|cx| {
            let mut view = SettingsView::new(Vec::new(), weak.clone());
            view.section = SettingsSection::Signatures;
            view.signatures_page = Some(cx.new(|cx| SignaturesPage::new(weak, cx)));
            view
        });
        let page = settings.read_with(cx, |view, _| view.signatures_page.clone().unwrap());
        page.update(cx, |page, cx| {
            page.toggle_defaults_menu((account, crate::signatures::SignatureSlot::Reply), cx);
        });
        settings.update(cx, |view, cx| {
            view.switch_section(SettingsSection::Appearance, cx)
        });
        page.read_with(cx, |page, _| assert!(!page.defaults_menu_open()));
        // Going to Accounts from the nav doesn't open the "Add account" form.
        settings.update(cx, |view, cx| {
            view.switch_section(SettingsSection::Accounts, cx)
        });
        settings.read_with(cx, |view, _| assert!(!view.form_open));
    }

    #[gpui::test]
    fn the_window_is_locked_while_a_new_account_is_set_up(cx: &mut gpui::TestAppContext) {
        cx.update(|cx| {
            theme::init(Appearance::Dark, cx);
            crate::locale::init(Language::default(), cx);
        });
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("mail.db");
        let db = storage::Database::open(&path).unwrap();
        let account = db
            .create_account("Ann", "ann@x.test", storage::PROVIDER_IMAP, "{}")
            .unwrap();
        let inbox = db
            .upsert_remote_folder(account, storage::system::INBOX, "Inbox", "INBOX", None)
            .unwrap();
        let (root, cx) = cx.add_window_view(|_, _| RootView::for_tests(&path));
        let weak = root.downgrade();
        let (view, cx) = cx.add_window_view(|_, _| {
            let mut view = SettingsView::new(Vec::new(), weak);
            view.section = SettingsSection::Accounts;
            view
        });
        let locked = |cx: &mut gpui::VisualTestContext| {
            cx.run_until_parked();
            view.read_with(cx, |view, cx| view.setup_stage(cx).is_some())
        };
        let drawn = |cx: &mut gpui::VisualTestContext| {
            cx.run_until_parked();
            cx.debug_bounds("account-setup-stage").is_some()
        };
        view.update(cx, |view, cx| {
            view.form = Some(AccountForm::new(Language::default(), cx));
            cx.notify();
        });
        assert!(!locked(cx) && !drawn(cx));
        let flow = |target, signed_in| OAuthFlow {
            target,
            cancel: CancelToken::new(),
            user_cancelled: false,
            signed_in,
            _tasks: [Task::ready(()), Task::ready(())],
        };
        // In the browser there is still a button to cancel it here.
        view.update(cx, |view, cx| {
            view.form.as_mut().unwrap().checking = true;
            view.oauth = Some(flow(OAuthTarget::NewAccount, false));
            cx.notify();
        });
        assert!(!locked(cx) && !drawn(cx));
        view.update(cx, |view, cx| {
            view.oauth = Some(flow(OAuthTarget::NewAccount, true));
            assert_eq!(view.setup_stage(cx), Some(SetupStage::SignedIn));
            cx.notify();
        });
        assert!(locked(cx) && drawn(cx));
        view.update(cx, |view, cx| {
            view.oauth = None;
            // A password being tried.
            assert_eq!(view.setup_stage(cx), Some(SetupStage::Connecting));
            view.form = None;
            view.first_sync = Some(account);
            assert!(matches!(
                view.setup_stage(cx),
                Some(SetupStage::Syncing { .. })
            ));
            cx.notify();
        });
        assert!(locked(cx));
        view.update(cx, |view, cx| view.leave_first_sync(cx));
        assert!(!locked(cx));
        // And by itself, once the Inbox is there.
        view.update(cx, |view, cx| {
            view.first_sync = Some(account);
            cx.notify();
        });
        assert!(locked(cx));
        let synced = storage::FolderSyncState {
            synced_at: Some(1),
            ..Default::default()
        };
        db.set_folder_sync_state(inbox, &synced).unwrap();
        // Drawing reads no database: the sync engine's event makes the app see it.
        root.update(cx, |_, cx| cx.notify());
        assert!(locked(cx));
        root.update(cx, |root, cx| {
            root.reload_from_database();
            cx.notify();
        });
        assert!(!locked(cx));
        view.read_with(cx, |view, _| assert_eq!(view.first_sync, None));
    }

    #[test]
    fn progress_shows_once_the_server_said_how_much_there_is() {
        let syncing = |done, total| SetupStage::Syncing { done, total };
        assert_eq!(sync_progress(SetupStage::Connecting), None);
        assert_eq!(sync_progress(syncing(0, 0)), None);
        assert_eq!(sync_progress(syncing(3, 10)), Some((3, 10)));
        assert_eq!(sync_progress(syncing(12, 10)), Some((10, 10)));
    }

    #[gpui::test]
    fn an_account_gets_other_addresses_to_send_from(cx: &mut gpui::TestAppContext) {
        cx.update(|cx| {
            theme::init(theme::Appearance::Dark, cx);
            crate::locale::init(Language::default(), cx);
        });
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("mail.db");
        storage::Database::open(&path)
            .unwrap()
            .create_account("Ann", "ann@x.test", storage::PROVIDER_IMAP, "{}")
            .unwrap();
        let (root, cx) = cx.add_window_view(|_, _| RootView::for_tests(&path));
        let weak = root.downgrade();
        let settings = cx.new(|_| SettingsView::new(Vec::new(), weak));
        settings.update_in(cx, |view, window, cx| {
            let account = view.accounts(cx).remove(0);
            view.begin_names_edit(&account, window, cx);
            let aliases = view.names_edit.as_ref().unwrap().aliases.clone();
            let mut type_in = |text: &str, cx: &mut Context<SettingsView>| {
                aliases.update(cx, |input, cx| input.set_content(text, cx));
                view.save_names(cx);
                view.names_edit.as_ref().and_then(|e| e.invalid.clone())
            };
            assert_eq!(type_in("sales@x.test, nope", cx).as_deref(), Some("nope"));
            assert_eq!(type_in("sales@x.test, Bob <bob@x.test>", cx), None);
            assert!(view.names_edit.is_none());
        });
        root.read_with(cx, |root, _| {
            let from: Vec<_> = root
                .compose_accounts()
                .into_iter()
                .map(|account| (account.name, account.email))
                .collect();
            let wanted = [
                ("Ann", "ann@x.test"),
                ("Ann", "sales@x.test"),
                ("Bob", "bob@x.test"),
            ];
            assert_eq!(from, wanted.map(|(n, e)| (n.to_string(), e.to_string())));
        });
    }

    #[test]
    fn every_service_has_a_logo_in_color() {
        for (ix, service) in AccountService::ALL.into_iter().enumerate() {
            // `service_logo` finds it by its place in the list.
            assert_eq!(service as usize, ix);
            let image = service_logo(service).image(48).expect("the SVG parses");
            let colored = image
                .as_bytes(0)
                .unwrap()
                .chunks_exact(4)
                .filter(|p| p[3] == 255 && p[..3].iter().max() > p[..3].iter().min())
                .count();
            assert!(colored > 300, "{service:?}: {colored}");
        }
    }

    #[gpui::test]
    fn a_section_taller_than_the_window_has_a_scrollbar(cx: &mut gpui::TestAppContext) {
        cx.update(|cx| {
            theme::init(Appearance::Dark, cx);
            crate::locale::init(Language::default(), cx);
        });
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("mail.db");
        let (root, cx) = cx.add_window_view(|_, _| RootView::for_tests(&path));
        let weak = root.downgrade();
        let (view, cx) = cx.add_window_view(|_, _| SettingsView::new(Vec::new(), weak));
        view.update(cx, |view, cx| {
            view.switch_section(SettingsSection::Accounts, cx)
        });
        cx.simulate_resize(gpui::size(px(520.0), px(300.0)));
        cx.run_until_parked();
        let scrolled =
            |cx: &mut gpui::VisualTestContext| view.read_with(cx, |v, _| v.scroll.offset().y);
        cx.simulate_click(gpui::point(px(514.0), px(298.0)), Default::default());
        assert!(scrolled(cx) < px(0.0));
        // Another section starts at its top.
        view.update(cx, |view, cx| {
            view.switch_section(SettingsSection::General, cx)
        });
        assert_eq!(scrolled(cx), px(0.0));
    }

    #[gpui::test]
    fn the_reconnect_panel_takes_the_new_password(cx: &mut gpui::TestAppContext) {
        cx.update(|cx| {
            theme::init(Appearance::Dark, cx);
            crate::locale::init(Language::default(), cx);
            ui::bind_keys(cx);
        });
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("mail.db");
        let [password, google] = {
            let db = storage::Database::open(&path).unwrap();
            [AccountService::ICloud, AccountService::Google].map(|service| {
                let email = format!("{service:?}@x.test");
                let mut config = service.config(&email).unwrap();
                // Nowhere to reach: the worker the new password starts goes offline at once.
                config.imap.host = "127.0.0.1".into();
                config.imap.port = 9;
                db.create_account("A", &email, "imap", &config.to_json())
                    .unwrap()
            })
        };
        let (root, cx) = cx.add_window_view(|_, _| RootView::for_tests(&path));
        let weak = root.downgrade();
        let (view, cx) = cx.add_window_view(|_, _| SettingsView::new(Vec::new(), weak));
        root.update(cx, |root, _| {
            root.run_mail_for_tests();
            root.fail_account_start_for_tests(password);
            root.fail_account_start_for_tests(google);
        });

        // A password account: its servers, and the password field with the keyboard.
        view.update_in(cx, |view, window, cx| {
            view.show_reconnect(password, window, cx)
        });
        cx.run_until_parked();
        let panel: &'static str = format!("reconnect-panel-{password}").leak();
        assert!(cx.debug_bounds(panel).is_some());
        let field: &'static str = format!("reconnect-password-{password}").leak();
        assert!(cx.debug_bounds(field).is_some());
        cx.simulate_input("new secret");
        cx.simulate_keystrokes("enter");
        cx.run_until_parked();
        view.read_with(cx, |view, cx| {
            let panel = view.reconnect.as_ref().unwrap();
            assert!(panel.password.read(cx).content().is_empty(), "kept");
            assert!(!view.account_messages.contains_key(&password));
        });
        root.read_with(cx, |root, _| {
            assert!(root.account_start_error(password).is_none(), "tried");
        });

        // A Google account signs in in the browser: no password field.
        view.update_in(cx, |view, window, cx| {
            view.show_reconnect(google, window, cx)
        });
        cx.run_until_parked();
        let field: &'static str = format!("reconnect-password-{google}").leak();
        assert!(cx.debug_bounds(field).is_none());
        let sign_in: &'static str = format!("reconnect-panel-{google}").leak();
        assert!(cx.debug_bounds(sign_in).is_some());

        // "Later" leaves the list.
        view.update(cx, |view, cx| view.close_reconnect(cx));
        cx.run_until_parked();
        view.read_with(cx, |view, _| assert_eq!(view.reconnect_account(), None));
    }

    #[gpui::test]
    fn the_buttons_of_the_accounts_line_up(cx: &mut gpui::TestAppContext) {
        cx.update(|cx| {
            theme::init(Appearance::Dark, cx);
            crate::locale::init(Language::default(), cx);
        });
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("mail.db");
        let ids = {
            let db = storage::Database::open(&path).unwrap();
            [AccountService::Google, AccountService::ICloud].map(|service| {
                let email = format!("{service:?}@x.test");
                let config = service.config(&email).unwrap().to_json();
                db.create_account("A", &email, "imap", &config).unwrap()
            })
        };
        let (root, cx) = cx.add_window_view(|_, _| RootView::for_tests(&path));
        let weak = root.downgrade();
        let (view, cx) = cx.add_window_view(|_, _| SettingsView::new(Vec::new(), weak));
        view.update(cx, |view, cx| {
            view.switch_section(SettingsSection::Accounts, cx)
        });
        // Signed in (connecting, here): no account offers to sign in again.
        cx.run_until_parked();
        for id in ids {
            let selector: &'static str = format!("account-sign-in-{id}").leak();
            assert!(cx.debug_bounds(selector).is_none(), "{selector}");
        }
        // With nothing in the keychain, both do.
        root.update(cx, |root, cx| {
            for id in ids {
                root.fail_account_start_for_tests(id);
            }
            cx.notify();
        });
        view.update(cx, |_, cx| cx.notify());
        // Wide, and narrower than the window's minimum (a tiling window manager ignores
        // it), where the page scrolls sideways instead of the rows changing.
        for width in [1000.0, 520.0] {
            cx.simulate_resize(gpui::size(px(width), px(420.0)));
            cx.run_until_parked();
            let page = px(width.max(SETTINGS_MIN_WIDTH));
            let [first, second] = ids.map(|id| {
                ["sign-in", "edit", "remove"].map(|action| {
                    let selector: &'static str = format!("account-{action}-{id}").leak();
                    let bounds = cx.debug_bounds(selector).expect(selector);
                    assert!(bounds.right() <= page, "{selector}: {bounds:?}");
                    (bounds.left(), bounds.size.width)
                })
            });
            // "Sign in again" in one, "Update password" in the other.
            assert_eq!(first, second);
            let sideways = view.read_with(cx, |view, _| view.scroll.max_offset().width);
            assert_eq!(sideways > px(0.0), width < SETTINGS_MIN_WIDTH, "{width}");
        }
    }

    #[gpui::test]
    fn right_to_left_a_narrow_page_opens_at_its_start(cx: &mut gpui::TestAppContext) {
        cx.update(|cx| {
            theme::init(Appearance::Dark, cx);
            crate::locale::init(Language::Arabic, cx);
        });
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("mail.db");
        let (root, cx) = cx.add_window_view(|_, _| RootView::for_tests(&path));
        let weak = root.downgrade();
        let (view, cx) = cx.add_window_view(|_, _| SettingsView::new(Vec::new(), weak));
        cx.simulate_resize(gpui::size(px(520.0), px(420.0)));
        cx.run_until_parked();
        // Scrolled all the way to the right end, where the text starts.
        let (offset, max) = view.read_with(cx, |view, _| {
            (view.scroll.offset().x, view.scroll.max_offset().width)
        });
        assert_eq!(max, sideways_overflow(px(520.0)));
        assert_eq!(offset, -max);
        // Another section opens at its start too.
        view.update(cx, |view, cx| {
            view.switch_section(SettingsSection::Accounts, cx)
        });
        cx.run_until_parked();
        view.read_with(cx, |view, _| assert_eq!(view.scroll.offset().x, -max));
        // Back to left to right: the left end, where the text starts now.
        cx.update(|_, cx| crate::locale::init(Language::English, cx));
        view.update(cx, |_, cx| cx.notify());
        cx.run_until_parked();
        view.read_with(cx, |view, _| assert_eq!(view.scroll.offset().x, px(0.0)));
    }

    #[test]
    fn the_window_is_as_big_as_the_zoom_needs_within_the_screen() {
        assert_eq!(open_size(1.0, None), gpui::size(px(860.0), px(600.0)));
        assert_eq!(open_size(1.5, None), gpui::size(px(1290.0), px(900.0)));
        assert_eq!(open_size(f32::NAN, None), open_size(1.0, None));
        // Zoomed on a laptop: as big as the screen allows, never under the minimum.
        let laptop = gpui::size(px(1366.0), px(768.0));
        assert_eq!(
            open_size(2.0, Some(laptop)),
            gpui::size(px(1326.0), px(728.0))
        );
        let tiny = gpui::size(px(640.0), px(400.0));
        let (min_width, min_height) = SETTINGS_MIN_SIZE;
        assert_eq!(
            open_size(1.0, Some(tiny)),
            gpui::size(px(min_width), px(min_height))
        );
        // The page fits a window at its minimum: no sideways scrolling.
        assert_eq!(sideways_overflow(px(SETTINGS_MIN_WIDTH)), px(0.0));
        assert_eq!(sideways_overflow(px(520.0)), px(SETTINGS_MIN_WIDTH - 520.0));
    }

    #[gpui::test]
    fn the_service_is_picked_before_the_rest_of_the_form(cx: &mut gpui::TestAppContext) {
        cx.update(|cx| {
            theme::init(Appearance::Dark, cx);
            crate::locale::init(Language::default(), cx);
        });
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("mail.db");
        let (root, cx) = cx.add_window_view(|_, _| RootView::for_tests(&path));
        let weak = root.downgrade();
        let (view, cx) = cx.add_window_view(|_, _| SettingsView::form_only(weak));
        cx.run_until_parked();
        let click = |service: AccountService, cx: &mut gpui::VisualTestContext| {
            let ix = AccountService::ALL
                .iter()
                .position(|other| *other == service)
                .unwrap();
            let selector: &'static str = format!("account-service-{ix}").leak();
            let row = cx.debug_bounds(selector).unwrap();
            cx.simulate_click(row.center(), Default::default());
            cx.run_until_parked();
            view.read_with(cx, |view, cx| {
                let form = view.form.as_ref().unwrap();
                assert_eq!(form.service, Some(service));
                (
                    form.sign_in_with(cx).map(|(with, _)| with),
                    form.manual_fields(cx),
                )
            })
        };
        let back = |cx: &mut gpui::VisualTestContext| {
            view.update(cx, |view, cx| view.choose_service(None, cx));
            cx.run_until_parked();
        };
        // An address of a domain that says nothing about where its mail is.
        view.update(cx, |view, cx| {
            let form = view.form.as_ref().unwrap();
            form.email
                .update(cx, |input, cx| input.set_content("me@work.test", cx));
        });
        let (with, servers) = click(AccountService::Google, cx);
        assert_eq!(with, Some(SignInWith::Google));
        assert_eq!(servers.imap_host, "imap.gmail.com");
        assert_eq!(servers.username, "me@work.test");
        back(cx);
        let (with, servers) = click(AccountService::ICloud, cx);
        assert_eq!((with, &*servers.imap_host), (None, "imap.mail.me.com"));
        // Its note wraps in a narrow window.
        cx.simulate_resize(gpui::size(px(400.0), px(700.0)));
        cx.run_until_parked();
        assert!(cx.debug_bounds("account-note").unwrap().right() <= px(400.0));
        back(cx);
        // The servers of the one before aren't kept for an unknown provider.
        let (with, servers) = click(AccountService::Other, cx);
        assert!(with.is_none() && servers.is_blank());
        // Not while a login is being tried.
        view.update(cx, |view, cx| {
            view.form.as_mut().unwrap().checking = true;
            view.choose_service(None, cx);
            assert!(view.form.as_ref().unwrap().service.is_some());
        });
    }

    #[gpui::test]
    fn choosing_pop3_fills_its_conventional_server(cx: &mut gpui::TestAppContext) {
        cx.update(|cx| {
            theme::init(theme::Appearance::Dark, cx);
            crate::locale::init(Language::default(), cx);
        });
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("mail.db");
        let (root, cx) = cx.add_window_view(|_, _| RootView::for_tests(&path));
        let weak = root.downgrade();
        let settings = cx.new(|cx| {
            let mut view = SettingsView::new(Vec::new(), weak);
            view.form = Some(AccountForm::new(Language::default(), cx));
            view
        });
        settings.update(cx, |view, cx| {
            let form = view.form.as_mut().unwrap();
            form.set_manual(
                &ManualFields {
                    imap_host: "imap.x.test".into(),
                    imap_port: "993".into(),
                    ..Default::default()
                },
                cx,
            );
            view.set_protocol(IncomingProtocol::Pop3, cx);
            view.set_security(true, Security::StartTls, cx);
            let fields = view.form.as_ref().unwrap().manual_fields(cx);
            assert_eq!(fields.protocol, IncomingProtocol::Pop3);
            assert_eq!(fields.imap_host, "pop.x.test");
            assert_eq!(fields.imap_port, "110");
        });
    }

    #[test]
    fn default_app_outcomes_tell_the_user_what_to_do() {
        use default_mail_app::{Error, Outcome};
        let language = Language::Portuguese;
        assert_eq!(default_app_message(&Ok(Outcome::Done), language), None);
        assert_eq!(
            default_app_message(&Ok(Outcome::FinishInSystemSettings), language),
            Some(Key::DefaultAppFinishInSettings.tr(language).into())
        );
        assert_eq!(
            default_app_message(&Err(Error::NotInstalled), language),
            Some(Key::DefaultAppNotInstalled.tr(language).into())
        );
        let failed = default_app_message(&Err(Error::Failed("boom".into())), language).unwrap();
        assert!(failed.ends_with(": boom"));
    }

    #[gpui::test]
    fn the_language_picker_lists_every_language(cx: &mut gpui::TestAppContext) {
        struct Host(WeakEntity<RootView>);
        impl Render for Host {
            fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
                LanguagePicker::new("picker", self.0.clone(), cx.language())
            }
        }
        cx.update(|cx| {
            theme::init(Appearance::Dark, cx);
            crate::locale::init(Language::English, cx);
        });
        let (_, cx) = cx.add_window_view(|_, _| Host(WeakEntity::new_invalid()));
        cx.run_until_parked();
        assert!(cx.debug_bounds("context-menu-entry-0").is_none());
        let button = gpui::point(px(20.0), px(13.0));
        cx.simulate_click(button, Default::default());
        cx.run_until_parked();
        let last: &'static str =
            Box::leak(format!("context-menu-entry-{}", Language::ALL.len() - 1).into_boxed_str());
        assert!(cx.debug_bounds(last).is_some());
        // A click anywhere else closes it.
        cx.simulate_click(gpui::point(px(600.0), px(600.0)), Default::default());
        cx.run_until_parked();
        assert!(cx.debug_bounds("context-menu-entry-0").is_none());
    }

    #[gpui::test]
    fn a_dropdown_by_the_edge_of_the_window_is_not_cut(cx: &mut gpui::TestAppContext) {
        struct Host;
        impl Render for Host {
            fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
                let menu = ContextMenu::new().entry("English", |_, _, _| {});
                h_flex().w_full().justify_end().child(dropdown(
                    "edge",
                    "En",
                    Some(menu),
                    cx,
                    |_, _, _| {},
                ))
            }
        }
        cx.update(|cx| theme::init(Appearance::Dark, cx));
        let (_, cx) = cx.add_window_view(|_, _| Host);
        cx.run_until_parked();
        let entry = cx.debug_bounds("context-menu-entry-0").expect("menu");
        let width = cx.update(|window, _| window.viewport_size().width);
        assert!(entry.right() < width, "{entry:?} in {width:?}");
    }
}
