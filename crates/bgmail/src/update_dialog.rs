//! The dialog that puts an update in front of the user, over the main window: a
//! status bar link is easy to miss. It shows what [`AutoUpdater::prompt`] asks —
//! restart into an installed update, or install one that needs the administrator
//! password — with "Later" to put it off, as Thunderbird's "Update Now / Later".

use std::mem::discriminant;

use gpui::{App, Context, Entity, FocusHandle, Focusable, FontWeight, KeyDownEvent, Window};
use theme::ActiveTheme;
use ui::prelude::*;
use ui::{set_native_text_focus, Button, ButtonStyle, FocusNext, FocusPrevious, TextInput};

use crate::auto_update_ui::{AutoUpdater, Prompt};
use crate::locale::{ActiveLanguage, Key, Language};
use crate::settings::input_box;

/// What a button or key answers the dialog with.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Answer {
    /// Update / restart now.
    Now,
    /// Put it off, or close a failure.
    Later,
}

/// The answer a key gives: Enter takes the main button, Escape "Later" (hides an
/// install). Enter does nothing while installing: there is no main button.
fn answer_for_key(prompt: &Prompt, key: &str) -> Option<Answer> {
    match (prompt, key) {
        (Prompt::Installing { .. }, "escape") => Some(Answer::Later),
        (Prompt::Installing { .. }, _) => None,
        (Prompt::Failed(_), "enter" | "escape") => Some(Answer::Later),
        (_, "enter") => Some(Answer::Now),
        (_, "escape") => Some(Answer::Later),
        _ => None,
    }
}

/// Title, text and the main button (`None`: no buttons) of `prompt`.
fn texts(prompt: &Prompt, language: Language) -> (Key, String, Option<Key>) {
    let with = |key: Key, version: &str| key.tr(language).replace("{version}", version);
    match prompt {
        Prompt::Restart { version } => (
            Key::UpdateDialogTitle,
            with(Key::UpdateDialogRestart, version),
            Some(Key::UpdatesRestart),
        ),
        Prompt::Install { version } => (
            Key::UpdateDialogTitle,
            with(Key::UpdateDialogInstall, version),
            Some(Key::UpdateDialogNow),
        ),
        Prompt::Password { version, .. } => (
            Key::UpdateDialogTitle,
            with(Key::UpdatesPassword, version),
            Some(Key::UpdateDialogNow),
        ),
        Prompt::Installing { version } => (
            Key::UpdateDialogTitle,
            with(Key::UpdatesInstalling, version),
            None,
        ),
        Prompt::Failed(error) => (
            Key::UpdatesFailed,
            error.clone(),
            Some(Key::UpdateDialogClose),
        ),
    }
}

pub(crate) struct UpdateDialog {
    updater: Entity<AutoUpdater>,
    focus: FocusHandle,
    /// While BGMail asks for the password itself.
    password: Option<Entity<TextInput>>,
    /// The prompt last drawn: a new kind takes the keyboard.
    shown: Option<Prompt>,
    /// What had the keyboard before the dialog came up: it gets it back.
    restore_focus: Option<FocusHandle>,
}

impl UpdateDialog {
    pub(crate) fn new(
        updater: Entity<AutoUpdater>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        cx.observe_in(&updater, window, |this, updater, window, cx| {
            if updater.read(cx).prompt().is_none() && this.shown.is_some() {
                this.closed(window, cx);
            }
            cx.notify();
        })
        .detach();
        Self {
            updater,
            focus: cx.focus_handle(),
            password: None,
            shown: None,
            restore_focus: None,
        }
    }

    /// What the password field holds.
    #[cfg(test)]
    pub(crate) fn password_for_tests(&self, cx: &App) -> Option<String> {
        let input = self.password.as_ref()?;
        Some(input.read(cx).content().to_string())
    }

    /// The dialog itself has the keyboard.
    #[cfg(test)]
    pub(crate) fn has_keyboard_for_tests(&self, window: &Window) -> bool {
        self.focus.is_focused(window)
    }

    /// Up, and so modal: the window behind it takes no commands.
    pub(crate) fn is_open(&self, cx: &App) -> bool {
        self.updater.read(cx).prompt().is_some()
    }

    fn answer(&mut self, answer: Answer, window: &mut Window, cx: &mut Context<Self>) {
        match answer {
            Answer::Now => {
                // An empty password is a refused one (and counts against sudo's limit).
                if let Some(input) = &self.password {
                    if input.read(cx).content().is_empty() {
                        return;
                    }
                }
                let typed = self.password.as_ref().map(|input| {
                    let text = input.read(cx).content().to_string();
                    input.update(cx, |input, cx| input.clear(cx));
                    text
                });
                self.updater
                    .update(cx, |updater, cx| updater.accept(typed, cx));
            }
            Answer::Later => {
                self.updater.update(cx, |updater, cx| updater.postpone(cx));
                if self.shown.is_some() {
                    self.closed(window, cx);
                }
            }
        }
    }

    /// Gone (answered, or the update moved on, e.g. installed from Settings): it isn't
    /// drawn any more, so what it showed goes now — the next one starts afresh — and
    /// the keyboard, if it had it, goes back to what had it before (else the window
    /// refocuses its list).
    fn closed(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let had_keyboard = self.focus.is_focused(window)
            || self
                .password
                .as_ref()
                .is_some_and(|input| input.read(cx).focus_handle(cx).is_focused(window));
        self.shown = None;
        self.password = None;
        let restore = self.restore_focus.take();
        if had_keyboard {
            match restore {
                Some(focus) => window.focus(&focus),
                None => window.blur(),
            }
        }
    }

    /// Keeps the password field while asked for, and moves the keyboard into a
    /// prompt that just came up (or changed kind).
    fn sync(&mut self, prompt: Option<&Prompt>, window: &mut Window, cx: &mut Context<Self>) {
        let asks_password = matches!(prompt, Some(Prompt::Password { .. }));
        if !asks_password {
            self.password = None;
        } else if self.password.is_none() {
            let placeholder = Key::UpdatesPasswordPlaceholder.tr(cx.language());
            self.password = Some(cx.new(|cx| {
                let mut input = TextInput::new(placeholder, cx);
                input.set_masked(true, cx);
                input
            }));
        }
        let changed = self.shown.as_ref().map(discriminant) != prompt.map(discriminant);
        if self.shown.is_none() && prompt.is_some() {
            self.restore_focus = window.focused(cx);
        }
        self.shown = prompt.cloned();
        if !changed || prompt.is_none() {
            return;
        }
        match &self.password {
            Some(input) => {
                set_native_text_focus(window);
                window.focus(&input.read(cx).focus_handle(cx));
            }
            None => window.focus(&self.focus),
        }
    }
}

impl Render for UpdateDialog {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let prompt = self.updater.read(cx).prompt();
        self.sync(prompt.as_ref(), window, cx);
        let Some(prompt) = prompt else {
            return div().into_any_element();
        };
        let colors = cx.theme().colors();
        let language = cx.language();
        let (title, text, main) = texts(&prompt, language);
        let asks_later = matches!(
            prompt,
            Prompt::Restart { .. } | Prompt::Install { .. } | Prompt::Password { .. }
        );
        let key_prompt = prompt.clone();

        let mut buttons = h_flex().justify_end().gap_2();
        if asks_later {
            buttons = buttons.child(
                Button::new("update-whats-new", Key::UpdatesWhatsNew.tr(language))
                    .style(ButtonStyle::Subtle)
                    .on_click(|_, _, cx| cx.open_url(auto_update::RELEASES_URL)),
            );
            buttons = buttons.child(div().flex_1()).child(
                Button::new("update-later", Key::UpdateDialogLater.tr(language)).on_click(
                    cx.listener(|this, _, window, cx| this.answer(Answer::Later, window, cx)),
                ),
            );
        }
        if matches!(prompt, Prompt::Installing { .. }) {
            buttons = buttons.child(
                Button::new("update-hide", Key::UpdateDialogClose.tr(language)).on_click(
                    cx.listener(|this, _, window, cx| this.answer(Answer::Later, window, cx)),
                ),
            );
        }
        if matches!(prompt, Prompt::Failed(_)) {
            buttons = buttons.child(
                Button::new(
                    "update-download-page",
                    Key::UpdatesDownloadPage.tr(language),
                )
                .on_click(|_, _, cx| cx.open_url(auto_update::RELEASES_URL)),
            );
        }
        if let Some(main) = main {
            let answer = if asks_later {
                Answer::Now
            } else {
                Answer::Later
            };
            buttons = buttons.child(
                Button::new("update-now", main.tr(language))
                    .style(ButtonStyle::Filled)
                    .on_click(
                        cx.listener(move |this, _, window, cx| this.answer(answer, window, cx)),
                    ),
            );
        }

        div()
            .absolute()
            .inset_0()
            .occlude()
            .flex()
            .items_center()
            .justify_center()
            // Dims the window behind, so the question stands out.
            .bg(colors.background.opacity(0.6))
            .track_focus(&self.focus)
            .on_key_down(cx.listener(move |this, event: &KeyDownEvent, window, cx| {
                let key = event.keystroke.key.as_str();
                if let Some(answer) = answer_for_key(&key_prompt, key) {
                    cx.stop_propagation();
                    this.answer(answer, window, cx);
                }
            }))
            // Modal: Tab stays out of the window behind it.
            .capture_action(|_: &FocusNext, _, cx| cx.stop_propagation())
            .capture_action(|_: &FocusPrevious, _, cx| cx.stop_propagation())
            .child(
                v_flex()
                    .debug_selector(|| "update-dialog".to_string())
                    .w(px(420.0))
                    .max_w_full()
                    .p_4()
                    .gap_3()
                    .rounded_md()
                    .border_1()
                    .border_color(colors.border)
                    .bg(colors.elevated_surface_background)
                    .shadow_lg()
                    .child(Label::new(title.tr(language)).weight(FontWeight::SEMIBOLD))
                    .child(Label::new(text).size(LabelSize::Small))
                    .when_some(self.password.clone(), |el, input| {
                        el.child(input_box(&input, window, cx))
                    })
                    .when(
                        matches!(prompt, Prompt::Password { wrong: true, .. }),
                        |el| {
                            el.child(
                                Label::new(Key::UpdatesWrongPassword.tr(language))
                                    .size(LabelSize::Small)
                                    .color(Color::Error),
                            )
                        },
                    )
                    .child(buttons),
            )
            .into_any_element()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn version() -> String {
        "0.3.0".into()
    }

    #[test]
    fn enter_updates_and_escape_puts_off() {
        for prompt in [
            Prompt::Restart { version: version() },
            Prompt::Install { version: version() },
            Prompt::Password {
                version: version(),
                wrong: false,
            },
        ] {
            assert_eq!(answer_for_key(&prompt, "enter"), Some(Answer::Now));
            assert_eq!(answer_for_key(&prompt, "escape"), Some(Answer::Later));
            assert_eq!(answer_for_key(&prompt, "a"), None, "typed into the field");
        }
        let failed = Prompt::Failed("x".into());
        assert_eq!(answer_for_key(&failed, "enter"), Some(Answer::Later));
        assert_eq!(answer_for_key(&failed, "escape"), Some(Answer::Later));
        let installing = Prompt::Installing { version: version() };
        assert_eq!(answer_for_key(&installing, "enter"), None);
        assert_eq!(
            answer_for_key(&installing, "escape"),
            Some(Answer::Later),
            "hides it"
        );
    }

    #[test]
    fn every_prompt_has_its_words() {
        let en = Language::English;
        let (title, text, main) = texts(&Prompt::Restart { version: version() }, en);
        assert_eq!(title, Key::UpdateDialogTitle);
        assert!(
            text.contains("0.3.0") && !text.contains("{version}"),
            "{text}"
        );
        assert_eq!(main, Some(Key::UpdatesRestart));
        let (_, text, main) = texts(&Prompt::Install { version: version() }, en);
        assert!(text.contains("password"), "{text}");
        assert_eq!(main, Some(Key::UpdateDialogNow));
        let (_, _, main) = texts(&Prompt::Installing { version: version() }, en);
        assert_eq!(main, None, "nothing to press while installing");
        let (title, text, main) = texts(&Prompt::Failed("disk full".into()), en);
        assert_eq!((title, text.as_str()), (Key::UpdatesFailed, "disk full"));
        assert_eq!(main, Some(Key::UpdateDialogClose));
        let (_, text, _) = texts(
            &Prompt::Restart { version: version() },
            Language::Portuguese,
        );
        assert!(text.contains("Reiniciar"), "{text}");
    }
}
