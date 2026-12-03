//! First-run setup shown in the main window: welcome, theme, account, conclusion.
//!
//! The account step embeds the same form as Settings ▸ Accounts (a
//! [`SettingsView`] in its form-only mode), so discovery, Google sign-in and the
//! login test have a single implementation.

use std::borrow::Cow;
use std::ops::Range;
use std::sync::{Arc, OnceLock};
use std::time::Duration;

use gpui::{
    ease_in_out, img, linear_color_stop, linear_gradient, svg, Animation, AnimationExt, BoxShadow,
    ClickEvent, Entity, FontWeight, HighlightStyle, Hsla, Image, ImageFormat, ObjectFit,
    RenderImage, Rgba, ScrollHandle, SharedString, StyledText, Subscription, WeakEntity,
};
use theme::{ActiveTheme, Appearance, BrandColors, Theme, ThemeColors};
use ui::prelude::*;
use ui::{
    Button, ButtonStyle, Color, Icon, IconName, IconSize, Label, LabelSize, Scrollbar, SvgLogo,
    Switch,
};

use crate::account_setup::AccountHealth;
use crate::default_mail_app::{self, Status};
use crate::locale::{ActiveLanguage, Key};
use crate::root::RootView;
use crate::settings::{self, SettingsView};

const LOGO_PNG: &[u8] = include_bytes!("../../../assets/appIcon/BGMail-64.png");
/// The homepage's typeface. Linux often has no Helvetica, and what takes its place may
/// have no heavier weight for the titles.
const FONT_FAMILY: &str = "IBM Plex Sans";
const FONTS: [&[u8]; 2] = [
    include_bytes!("../../../assets/fonts/ibm-plex-sans/IBMPlexSans-Regular.ttf"),
    include_bytes!("../../../assets/fonts/ibm-plex-sans/IBMPlexSans-SemiBold.ttf"),
];
const STEP_FADE: Duration = Duration::from_millis(280);
const CHECK_POP: Duration = Duration::from_millis(420);
/// How far a new step slides up while fading in.
const STEP_SLIDE: f32 = 10.0;
const CONTENT_WIDTH: f32 = 640.0;

/// The screens of the setup, in order.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum OnboardingStep {
    Welcome,
    Theme,
    Account,
    Done,
}

impl OnboardingStep {
    pub(crate) const ALL: [OnboardingStep; 4] = [
        OnboardingStep::Welcome,
        OnboardingStep::Theme,
        OnboardingStep::Account,
        OnboardingStep::Done,
    ];

    /// Position in [`Self::ALL`].
    fn index(self) -> usize {
        self as usize
    }

    /// The following screen; the last one has none.
    fn next(self) -> Option<Self> {
        Self::ALL.get(self.index() + 1).copied()
    }

    /// The preceding screen; the first one has none.
    fn previous(self) -> Option<Self> {
        self.index().checked_sub(1).map(|index| Self::ALL[index])
    }
}

/// Only a profile that never finished the setup and has no account sees it, so
/// people updating from a version without it go straight to their mail.
pub(crate) fn needs_onboarding(completed: bool, account_count: usize) -> bool {
    !completed && account_count == 0
}

/// What the final button does next.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum FinishAction {
    Close,
    ApplyDefaultApp,
}

/// The system is only asked once: if that didn't settle it, the message is on
/// screen and the next click must leave instead of asking again.
fn finish_action(wants_default: bool, status: Option<Status>, attempted: bool) -> FinishAction {
    if wants_default && !attempted && status != Some(Status::IsDefault) {
        FinishAction::ApplyDefaultApp
    } else {
        FinishAction::Close
    }
}

/// Eases past the end and settles back, so the final check mark pops in.
fn overshoot(t: f32) -> f32 {
    const BACK: f32 = 1.70158;
    let t = t - 1.0;
    1.0 + (BACK + 1.0) * t * t * t + BACK * t * t
}

fn logo() -> Arc<Image> {
    static LOGO: OnceLock<Arc<Image>> = OnceLock::new();
    LOGO.get_or_init(|| Arc::new(Image::from_bytes(ImageFormat::Png, LOGO_PNG.to_vec())))
        .clone()
}

/// The homepage's two lights, as a picture: GPUI has no radial gradients. A square to be
/// stretched over the foot of the window.
fn glow_svg(brand: &BrandColors) -> String {
    let light = |id: &str, color: Hsla| {
        let rgb = u32::from(Rgba::from(color)) >> 8;
        format!(
            "<radialGradient id=\"{id}\"><stop stop-color=\"#{rgb:06x}\" stop-opacity=\"{:.2}\"/>\
             <stop offset=\"1\" stop-color=\"#{rgb:06x}\" stop-opacity=\"0\"/></radialGradient>",
            color.a
        )
    };
    format!(
        "<svg xmlns=\"http://www.w3.org/2000/svg\" width=\"100\" height=\"100\"><defs>{}{}</defs>\
         <ellipse cx=\"34\" cy=\"104\" rx=\"46\" ry=\"100\" fill=\"url(#b)\"/>\
         <ellipse cx=\"68\" cy=\"106\" rx=\"44\" ry=\"94\" fill=\"url(#v)\"/></svg>",
        light("b", brand.glow),
        light("v", brand.glow_violet),
    )
}

/// `None` only if the SVG above were broken: the page then goes without it.
fn glow(appearance: Appearance) -> Option<Arc<RenderImage>> {
    /// Device pixels a side: plain light, which stretches well.
    const SIDE: u32 = 320;
    static GLOWS: [OnceLock<SvgLogo>; 2] = [OnceLock::new(), OnceLock::new()];
    GLOWS[usize::from(appearance.is_light())]
        .get_or_init(|| {
            let svg = glow_svg(&BrandColors::for_appearance(appearance));
            SvgLogo::new(svg.into_bytes())
        })
        .image(SIDE)
}

/// The setup's page, as the homepage's: open, with a soft light at its foot. `content`
/// goes over it.
pub(crate) fn page(content: impl IntoElement, cx: &App) -> gpui::Div {
    let appearance = cx.theme().appearance();
    let brand = BrandColors::for_appearance(appearance);
    div()
        .relative()
        .size_full()
        .bg(brand.background)
        .text_color(brand.text)
        .font_family(FONT_FAMILY)
        .children(glow(appearance).map(|glow| {
            img(glow)
                .absolute()
                .bottom_0()
                .left_0()
                .w_full()
                .h(relative(0.6))
                .object_fit(ObjectFit::Fill)
        }))
        .child(div().relative().size_full().child(content))
}

/// The app's icon and name, as the homepage's header starts.
pub(crate) fn brand_mark() -> impl IntoElement {
    h_flex()
        .flex_shrink_0()
        .gap_2()
        .px_2()
        .child(img(logo()).size(px(24.0)).object_fit(ObjectFit::Contain))
        .child(Label::new("BGMail").weight(FontWeight::SEMIBOLD))
}

/// What of a title gets the gradient: the app's name, or else all of it.
fn highlighted(title: &str) -> Range<usize> {
    match title.find("BGMail") {
        Some(start) => start..start + "BGMail".len(),
        None => 0..title.len(),
    }
}

/// `range` of `text` going from one color to the other, a step per character: GPUI only
/// paints text in solid colors.
fn gradient(
    text: &str,
    range: Range<usize>,
    brand: &BrandColors,
) -> Vec<(Range<usize>, HighlightStyle)> {
    let part = &text[range.clone()];
    let last = part.chars().count().saturating_sub(1).max(1) as f32;
    part.char_indices()
        .enumerate()
        .map(|(ix, (at, character))| {
            let start = range.start + at;
            let color = brand
                .gradient_start
                .blend(brand.gradient_end.opacity(ix as f32 / last));
            (start..start + character.len_utf8(), color.into())
        })
        .collect()
}

pub(crate) struct OnboardingView {
    root: WeakEntity<RootView>,
    step: OnboardingStep,
    account_form: Entity<SettingsView>,
    scroll: ScrollHandle,
    has_account: bool,
    default_status: Option<Status>,
    default_status_requested: bool,
    make_default: bool,
    default_attempted: bool,
    applying_default: bool,
    default_message: Option<SharedString>,
    _root_observation: Subscription,
    _form_observation: Subscription,
}

/// The setup's fonts are in the text system.
struct SetupFonts;

impl gpui::Global for SetupFonts {}

impl OnboardingView {
    /// `root` isn't read here: this runs while the main view is rendering.
    pub(crate) fn new(root: Entity<RootView>, cx: &mut Context<Self>) -> Self {
        let weak_root = root.downgrade();
        let form_root = weak_root.clone();
        // Once per run: a setup shown again would parse them again.
        if !cx.has_global::<SetupFonts>() {
            cx.set_global(SetupFonts);
            let fonts = FONTS.map(Cow::Borrowed).to_vec();
            if let Err(error) = cx.text_system().add_fonts(fonts) {
                eprintln!("BGMail: the setup goes in the system's font: {error:#}");
            }
        }
        let account_form = cx.new(|_| SettingsView::form_only(form_root));
        Self {
            root: weak_root,
            step: OnboardingStep::Welcome,
            _form_observation: cx.observe(&account_form, |this, _, cx| {
                let has_account = this
                    .root
                    .upgrade()
                    .is_some_and(|root| !root.read(cx).accounts().is_empty());
                this.on_accounts_changed(has_account, cx);
            }),
            account_form,
            scroll: ScrollHandle::new(),
            has_account: false,
            default_status: None,
            default_status_requested: false,
            make_default: false,
            default_attempted: false,
            applying_default: false,
            default_message: None,
            _root_observation: cx.observe(&root, |this, root, cx| {
                let has_account = !root.read(cx).accounts().is_empty();
                this.on_accounts_changed(has_account, cx);
            }),
        }
    }

    /// The first account with its mail there moves on by itself.
    fn on_accounts_changed(&mut self, has_account: bool, cx: &mut Context<Self>) {
        if self.setting_up(cx) {
            cx.notify();
            return;
        }
        let first_account = has_account && !self.has_account;
        self.has_account = has_account;
        if first_account && self.step == OnboardingStep::Account {
            // Nothing goes back to waiting once the step is left.
            self.account_form
                .update(cx, |form, cx| form.leave_first_sync(cx));
            self.go_to(OnboardingStep::Done, cx);
        }
        cx.notify();
    }

    /// What keeps the mail of the account just added (the newest) from coming.
    fn stalled(&self, cx: &App) -> Option<AccountHealth> {
        let root = self.root.upgrade()?;
        let account = root
            .read(cx)
            .accounts()
            .iter()
            .max_by_key(|account| account.id)?;
        let health = self.account_form.read(cx).health(account, cx);
        health.is_stalled().then_some(health)
    }

    /// Whether the account form has the screen locked until an account is ready.
    fn setting_up(&self, cx: &App) -> bool {
        self.step == OnboardingStep::Account && self.account_form.read(cx).setup_stage(cx).is_some()
    }

    fn go_to(&mut self, step: OnboardingStep, cx: &mut Context<Self>) {
        self.step = step;
        self.scroll.set_offset(Default::default());
        if step == OnboardingStep::Done && !self.default_status_requested {
            self.request_default_status(cx);
        }
        cx.notify();
    }

    /// Asks off the UI thread: it means running a command.
    fn request_default_status(&mut self, cx: &mut Context<Self>) {
        self.default_status_requested = true;
        let status = cx.background_spawn(async { default_mail_app::status() });
        cx.spawn(async move |this, cx| {
            let status = status.await;
            this.update(cx, |this, cx| {
                this.default_status = Some(status);
                cx.notify();
            })
            .ok();
        })
        .detach();
    }

    fn finish(&mut self, cx: &mut Context<Self>) {
        if self.applying_default {
            return;
        }
        match finish_action(
            self.make_default,
            self.default_status,
            self.default_attempted,
        ) {
            FinishAction::Close => self.close(cx),
            FinishAction::ApplyDefaultApp => self.apply_default_app(cx),
        }
    }

    fn close(&mut self, cx: &mut Context<Self>) {
        self.root
            .update(cx, |root, cx| root.finish_onboarding(cx))
            .ok();
    }

    /// Stays on screen when the system has something to say about it (not
    /// installed, finish in the system settings); otherwise goes to the mail.
    fn apply_default_app(&mut self, cx: &mut Context<Self>) {
        self.applying_default = true;
        self.default_attempted = true;
        self.default_message = None;
        let outcome = cx.background_spawn(async { default_mail_app::set_default() });
        cx.spawn(async move |this, cx| {
            let outcome = outcome.await;
            this.update(cx, |this, cx| {
                this.applying_default = false;
                this.default_message = settings::default_app_message(&outcome, cx.language());
                if this.default_message.is_none() {
                    this.close(cx);
                }
                cx.notify();
            })
            .ok();
        })
        .detach();
        cx.notify();
    }

    fn render_welcome(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let language = cx.language();
        v_flex()
            .items_center()
            .gap_6()
            .child(step_heading(
                Key::OnboardingWelcomeTitle.tr(language),
                Key::OnboardingWelcomeBody.tr(language),
                52.0,
                cx,
            ))
            .child(
                main_button(
                    "onboarding-next",
                    Key::OnboardingGetStarted.tr(language),
                    cx.listener(|this, _, _, cx| this.go_to(OnboardingStep::Theme, cx)),
                    cx,
                )
                .mt_2()
                .mb_6(),
            )
            .child(
                // Not `h_flex`, which centers: the cards stretch to the tallest one.
                div()
                    .flex()
                    .w_full()
                    .gap_3()
                    .child(feature_card(
                        IconName::Send,
                        Key::OnboardingFastTitle.tr(language),
                        Key::OnboardingFastBody.tr(language),
                        cx,
                    ))
                    .child(feature_card(
                        IconName::Inbox,
                        Key::OnboardingAccountsTitle.tr(language),
                        Key::OnboardingAccountsBody.tr(language),
                        cx,
                    ))
                    .child(feature_card(
                        IconName::Shield,
                        Key::OnboardingPrivateTitle.tr(language),
                        Key::OnboardingPrivateBody.tr(language),
                        cx,
                    )),
            )
            .child(settings::LanguagePicker::new(
                "onboarding-language",
                self.root.clone(),
                language,
            ))
    }

    fn render_theme(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let language = cx.language();
        v_flex()
            .items_center()
            .gap_6()
            .child(step_heading(
                Key::OnboardingThemeTitle.tr(language),
                Key::OnboardingThemeBody.tr(language),
                40.0,
                cx,
            ))
            .child(
                h_flex()
                    .w_full()
                    .gap_4()
                    .child(self.render_theme_card(Appearance::Light, cx))
                    .child(self.render_theme_card(Appearance::Dark, cx)),
            )
    }

    /// Clicking applies the theme at once: the setup itself is the big preview.
    fn render_theme_card(
        &self,
        appearance: Appearance,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        let colors = *cx.theme().colors();
        let brand = BrandColors::for_appearance(cx.theme().appearance());
        let language = cx.language();
        let selected = cx.theme().appearance() == appearance;
        let (id, label) = match appearance {
            Appearance::Light => ("onboarding-theme-light", Key::ThemeLight),
            Appearance::Dark => ("onboarding-theme-dark", Key::ThemeDark),
        };
        v_flex()
            .id(id)
            .flex_1()
            .min_w_0()
            .gap_2()
            .p_2()
            .rounded_xl()
            .border_2()
            .border_color(if selected {
                colors.accent
            } else {
                brand.border
            })
            .bg(brand.card)
            .cursor_pointer()
            .hover(|style| style.border_color(colors.accent.opacity(0.6)))
            .on_click(cx.listener(move |this, _, _, cx| {
                this.root
                    .update(cx, |root, cx| root.set_appearance(appearance, cx))
                    .ok();
                cx.notify();
            }))
            .child(theme_preview(Theme::for_appearance(appearance).colors()))
            .child(
                h_flex()
                    .justify_between()
                    .px_1()
                    .pb_0p5()
                    .child(Label::new(label.tr(language)).weight(FontWeight::SEMIBOLD))
                    .when(selected, |row| {
                        row.child(
                            Icon::new(IconName::Check)
                                .size(IconSize::Medium)
                                .color(Color::Accent),
                        )
                    }),
            )
    }

    fn render_account(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let language = cx.language();
        let brand = BrandColors::for_appearance(cx.theme().appearance());
        let connected = self
            .root
            .upgrade()
            .and_then(|root| root.read(cx).accounts().first().cloned());
        v_flex()
            .items_center()
            .gap_6()
            .child(step_heading(
                Key::OnboardingAccountTitle.tr(language),
                Key::OnboardingAccountBody.tr(language),
                40.0,
                cx,
            ))
            .child(match connected {
                Some(account) => h_flex()
                    .w_full()
                    .gap_3()
                    .p_4()
                    .rounded_lg()
                    .border_1()
                    .border_color(brand.border)
                    .bg(brand.card)
                    .child(
                        Icon::new(IconName::Check)
                            .size(IconSize::Medium)
                            .color(Color::Accent),
                    )
                    .child(
                        v_flex()
                            .min_w_0()
                            .child(
                                Label::new(Key::OnboardingAccountConnected.tr(language))
                                    .weight(FontWeight::SEMIBOLD),
                            )
                            .child(
                                Label::new(account.email)
                                    .size(LabelSize::Small)
                                    .color(Color::Muted)
                                    .single_line(),
                            ),
                    )
                    .into_any_element(),
                None => div()
                    .w_full()
                    .child(self.account_form.clone())
                    .into_any_element(),
            })
    }

    fn render_done(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let language = cx.language();
        let colors = cx.theme().colors();
        let brand = BrandColors::for_appearance(cx.theme().appearance());
        let stalled = self.stalled(cx);
        let (title, body) = match stalled {
            Some(health) => (health.key(), Key::OnboardingDoneBodyProblem),
            None if self.has_account => (Key::OnboardingDoneTitle, Key::OnboardingDoneBodyAccount),
            None => (Key::OnboardingDoneTitle, Key::OnboardingDoneBodyNoAccount),
        };
        let (mark, mark_color) = match stalled {
            Some(_) => (ui::TRIANGLE_EXCLAMATION, colors.warning),
            None => (ui::CHECK, colors.accent),
        };
        let make_default = self.make_default;
        let offer_default = self
            .default_status
            .is_some_and(|status| status != Status::IsDefault);
        v_flex()
            .items_center()
            .gap_6()
            .child(
                div()
                    .size(px(96.0))
                    .flex()
                    .items_center()
                    .justify_center()
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .justify_center()
                            .rounded_full()
                            .bg(mark_color)
                            .child(
                                svg()
                                    .path(mark)
                                    .size(px(36.0))
                                    .text_color(colors.text_on_accent),
                            )
                            .with_animation(
                                "onboarding-done-check",
                                Animation::new(CHECK_POP),
                                |el, delta| el.size(px(72.0 * overshoot(delta))),
                            ),
                    ),
            )
            .child(step_heading(
                title.tr(language),
                body.tr(language),
                52.0,
                cx,
            ))
            .when(offer_default, |column| {
                column.child(
                    v_flex()
                        .w_full()
                        .gap_2()
                        .p_4()
                        .rounded_lg()
                        .border_1()
                        .border_color(brand.border)
                        .bg(brand.card)
                        .child(
                            Switch::new("onboarding-default-app", make_default)
                                .label(Key::OnboardingDefaultApp.tr(language))
                                .on_click(cx.listener(move |this, _, _, cx| {
                                    this.make_default = !make_default;
                                    this.default_attempted = false;
                                    this.default_message = None;
                                    cx.notify();
                                })),
                        )
                        .child(
                            Label::new(Key::OnboardingDefaultAppHint.tr(language))
                                .size(LabelSize::Small)
                                .color(Color::Muted),
                        )
                        .children(self.default_message.clone().map(|message| {
                            Label::new(message)
                                .size(LabelSize::Small)
                                .color(Color::Muted)
                        })),
                )
            })
            .child(
                main_button(
                    "onboarding-finish",
                    Key::OnboardingFinish.tr(language),
                    cx.listener(|this, _, _, cx| this.finish(cx)),
                    cx,
                )
                .when(self.applying_default, |button| button.opacity(0.6)),
            )
    }

    fn render_footer(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let language = cx.language();
        let step = self.step;
        // The first and the last step have the big button in the page itself.
        let primary = match step {
            OnboardingStep::Welcome | OnboardingStep::Done => None,
            OnboardingStep::Account if !self.has_account => {
                Some((Key::OnboardingSkip, ButtonStyle::Subtle))
            }
            OnboardingStep::Theme | OnboardingStep::Account => {
                Some((Key::OnboardingContinue, ButtonStyle::Filled))
            }
        }
        .zip(step.next())
        .map(|((label, style), next)| {
            Button::new("onboarding-next", label.tr(language))
                .style(style)
                .on_click(cx.listener(move |this, _, _, cx| this.go_to(next, cx)))
        });

        h_flex()
            .w_full()
            .flex_shrink_0()
            .px_6()
            .pb_5()
            .pt_3()
            .items_center()
            .child(
                h_flex()
                    .flex_1()
                    .when_some(step.previous(), |el, previous| {
                        el.child(
                            Button::new("onboarding-back", Key::OnboardingBack.tr(language))
                                .style(ButtonStyle::Ghost)
                                .on_click(
                                    cx.listener(move |this, _, _, cx| this.go_to(previous, cx)),
                                ),
                        )
                    }),
            )
            .child(step_dots(step, cx))
            .child(h_flex().flex_1().justify_end().children(primary))
    }
}

impl Render for OnboardingView {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        if self.setting_up(cx) {
            return div()
                .flex_1()
                .min_h_0()
                .w_full()
                .child(self.account_form.clone())
                .into_any_element();
        }
        let content = match self.step {
            OnboardingStep::Welcome => self.render_welcome(cx).into_any_element(),
            OnboardingStep::Theme => self.render_theme(cx).into_any_element(),
            OnboardingStep::Account => self.render_account(cx).into_any_element(),
            OnboardingStep::Done => self.render_done(cx).into_any_element(),
        };
        v_flex()
            .flex_1()
            .min_h_0()
            .w_full()
            .child(
                // The spacers center short steps; unlike centering the column, a
                // form taller than the window still scrolls from its top.
                //
                // Flex all the way down: as a percentage of a block, the scrolling box
                // loses the column's maximum width.
                v_flex()
                    .relative()
                    .flex_1()
                    .min_h_0()
                    .w_full()
                    .child(
                        v_flex()
                            .id("onboarding-scroll")
                            .flex_1()
                            .min_h_0()
                            .w_full()
                            .items_center()
                            .px_6()
                            .overflow_y_scroll()
                            .track_scroll(&self.scroll)
                            .child(div().flex_1().min_h(px(8.0)))
                            .child(
                                div()
                                    .flex_shrink_0()
                                    .w_full()
                                    .max_w(px(CONTENT_WIDTH))
                                    .child(content)
                                    .with_animation(
                                        ("onboarding-step", self.step.index()),
                                        Animation::new(STEP_FADE).with_easing(ease_in_out),
                                        |el, delta| {
                                            el.opacity(delta).mt(px(STEP_SLIDE * (1.0 - delta)))
                                        },
                                    ),
                            )
                            .child(div().flex_1().min_h(px(8.0))),
                    )
                    .child(Scrollbar::page(
                        "onboarding-scrollbar",
                        &self.scroll,
                        window,
                        cx,
                    )),
            )
            .child(self.render_footer(cx))
            .into_any_element()
    }
}

/// A large title with its supporting sentence, centered, as the homepage opens.
fn step_heading(
    title: &'static str,
    body: &'static str,
    title_size: f32,
    cx: &App,
) -> impl IntoElement {
    let brand = BrandColors::for_appearance(cx.theme().appearance());
    v_flex()
        .items_center()
        .gap_3()
        .child(
            div()
                .text_size(px(title_size))
                .line_height(relative(1.15))
                .font_weight(FontWeight::SEMIBOLD)
                .text_center()
                .child(StyledText::new(title).with_highlights(gradient(
                    title,
                    highlighted(title),
                    &brand,
                ))),
        )
        .child(
            div()
                .max_w(px(520.0))
                .text_center()
                .text_size(px(17.0))
                .text_color(brand.text_secondary)
                .child(body),
        )
}

/// The homepage's big button.
fn main_button(
    id: &'static str,
    label: &'static str,
    on_click: impl Fn(&ClickEvent, &mut Window, &mut App) + 'static,
    cx: &App,
) -> gpui::Stateful<gpui::Div> {
    let brand = BrandColors::for_appearance(cx.theme().appearance());
    let fill = move |start: Hsla, end: Hsla| {
        linear_gradient(
            180.0,
            linear_color_stop(start, 0.0),
            linear_color_stop(end, 1.0),
        )
    };
    div()
        .id(id)
        .debug_selector(|| id.into())
        .flex()
        .items_center()
        .justify_center()
        .h(px(48.0))
        .px_6()
        .rounded(px(12.0))
        .bg(fill(brand.button_start, brand.button_end))
        .shadow(vec![BoxShadow {
            color: brand.button_end.opacity(0.28),
            offset: gpui::point(px(0.0), px(10.0)),
            blur_radius: px(28.0),
            spread_radius: px(0.0),
        }])
        .text_color(brand.button_text)
        .text_size(px(17.0))
        .font_weight(FontWeight::SEMIBOLD)
        .cursor_pointer()
        .hover(move |button| button.bg(fill(brand.button_end, brand.button_end)))
        .on_click(on_click)
        .child(label)
}

fn feature_card(
    icon: IconName,
    title: &'static str,
    body: &'static str,
    cx: &App,
) -> impl IntoElement {
    let brand = BrandColors::for_appearance(cx.theme().appearance());
    v_flex()
        .debug_selector(|| format!("feature-card-{title}"))
        .flex_1()
        .min_w_0()
        .gap_2()
        .p_4()
        .rounded_xl()
        .border_1()
        .border_color(brand.border)
        .bg(brand.card)
        .child(Icon::new(icon).size(IconSize::Medium).color(Color::Accent))
        .child(Label::new(title).weight(FontWeight::SEMIBOLD))
        .child(Label::new(body).size(LabelSize::Small).color(Color::Muted))
}

/// Where the setup is: done steps stay tinted and the current one is longer.
fn step_dots(current: OnboardingStep, cx: &App) -> impl IntoElement {
    let colors = cx.theme().colors();
    h_flex()
        .gap_1p5()
        .children(OnboardingStep::ALL.into_iter().map(|step| {
            let is_current = step == current;
            div()
                .h(px(6.0))
                .w(px(if is_current { 20.0 } else { 6.0 }))
                .rounded_full()
                .bg(if step.index() <= current.index() {
                    colors.accent
                } else {
                    colors.text_muted.opacity(0.4)
                })
        }))
}

/// A miniature of the main window drawn with `colors`, whichever theme is active.
fn theme_preview(colors: &ThemeColors) -> impl IntoElement {
    let colors = *colors;
    let line = move |width: f32, color: gpui::Hsla| {
        div().h(px(4.0)).w(relative(width)).rounded_full().bg(color)
    };
    let sidebar_row = move |width: f32, selected: bool| {
        h_flex()
            .h(px(14.0))
            .px_1()
            .rounded_sm()
            .when(selected, |row| row.bg(colors.element_selected))
            .child(line(width, colors.text_muted.opacity(0.7)))
    };
    let message_row = move |selected: bool| {
        v_flex()
            .gap_1()
            .px_2()
            .py_1p5()
            .border_b_1()
            .border_color(colors.border_variant)
            .when(selected, |row| row.bg(colors.accent))
            .child(line(
                0.55,
                if selected {
                    colors.text_on_accent
                } else {
                    colors.text
                },
            ))
            .child(line(
                0.85,
                if selected {
                    colors.text_on_accent.opacity(0.7)
                } else {
                    colors.text_muted.opacity(0.7)
                },
            ))
    };
    v_flex()
        .h(px(190.0))
        .w_full()
        .rounded_lg()
        .overflow_hidden()
        .border_1()
        .border_color(colors.border)
        .bg(colors.background)
        .child(
            div()
                .h(px(18.0))
                .flex_shrink_0()
                .bg(colors.title_bar_background)
                .border_b_1()
                .border_color(colors.border),
        )
        .child(
            h_flex()
                .flex_1()
                .min_h_0()
                .items_start()
                .child(
                    v_flex()
                        .h_full()
                        .w(relative(0.24))
                        .flex_shrink_0()
                        .gap_1()
                        .p_1()
                        .bg(colors.panel_background)
                        .border_r_1()
                        .border_color(colors.border)
                        .child(sidebar_row(0.8, true))
                        .child(sidebar_row(0.6, false))
                        .child(sidebar_row(0.7, false))
                        .child(sidebar_row(0.5, false)),
                )
                .child(
                    v_flex()
                        .h_full()
                        .w(relative(0.34))
                        .flex_shrink_0()
                        .bg(colors.surface_background)
                        .border_r_1()
                        .border_color(colors.border)
                        .child(message_row(true))
                        .child(message_row(false))
                        .child(message_row(false))
                        .child(message_row(false)),
                )
                .child(
                    v_flex()
                        .flex_1()
                        .min_w_0()
                        .gap_2()
                        .p_2()
                        .child(line(0.7, colors.text))
                        .child(line(0.4, colors.text_muted.opacity(0.7)))
                        .child(line(0.95, colors.text_muted.opacity(0.5)))
                        .child(line(0.9, colors.text_muted.opacity(0.5)))
                        .child(line(0.6, colors.text_muted.opacity(0.5))),
                ),
        )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn steps_run_in_order_and_stop_at_both_ends() {
        assert_eq!(OnboardingStep::Welcome.previous(), None);
        assert_eq!(OnboardingStep::Welcome.next(), Some(OnboardingStep::Theme));
        assert_eq!(OnboardingStep::Theme.next(), Some(OnboardingStep::Account));
        assert_eq!(OnboardingStep::Account.next(), Some(OnboardingStep::Done));
        assert_eq!(OnboardingStep::Done.next(), None);
        assert_eq!(
            OnboardingStep::Done.previous(),
            Some(OnboardingStep::Account)
        );
    }

    #[test]
    fn only_a_new_profile_sees_the_setup() {
        assert!(needs_onboarding(false, 0));
        assert!(!needs_onboarding(true, 0));
        // Updating from a version without the setup must not show it.
        assert!(!needs_onboarding(false, 2));
    }

    #[test]
    fn default_app_is_only_requested_when_it_would_change_something() {
        use FinishAction::*;
        assert_eq!(finish_action(false, Some(Status::NotDefault), false), Close);
        assert_eq!(
            finish_action(true, Some(Status::NotDefault), false),
            ApplyDefaultApp
        );
        assert_eq!(
            finish_action(true, Some(Status::Unknown), false),
            ApplyDefaultApp
        );
        assert_eq!(finish_action(true, Some(Status::IsDefault), false), Close);
    }

    #[test]
    fn a_failed_default_app_request_does_not_trap_the_user() {
        assert_eq!(
            finish_action(true, Some(Status::NotDefault), true),
            FinishAction::Close
        );
    }

    #[test]
    fn check_mark_pop_starts_empty_passes_full_size_and_settles() {
        assert!(overshoot(0.0).abs() < 0.001);
        assert!((overshoot(1.0) - 1.0).abs() < 0.001);
        assert!(overshoot(0.7) > 1.0);
    }

    #[test]
    fn the_logo_is_a_decodable_image() {
        assert!(image_header_is_png(LOGO_PNG));
    }

    fn image_header_is_png(bytes: &[u8]) -> bool {
        bytes.starts_with(&[0x89, b'P', b'N', b'G'])
    }

    #[test]
    fn the_glow_is_a_picture_of_the_brands_lights() {
        let svg = glow_svg(&BrandColors::for_appearance(Appearance::Light));
        assert!(svg.contains("#4fa8ff\" stop-opacity=\"0.40\""), "{svg}");
        assert_eq!(svg.matches("<ellipse").count(), 2);
        let pixels = |appearance| {
            let image = glow(appearance).expect("the SVG parses");
            image.as_bytes(0).expect("one frame").to_vec()
        };
        let light = pixels(Appearance::Light);
        assert_ne!(light, pixels(Appearance::Dark));
        // Nothing at the top, where it meets the page; blue at the foot (BGRA).
        assert_eq!(light[3], 0);
        let foot = &light[(319 * 320 + 100) * 4..][..4];
        assert!(foot[0] > foot[2] && foot[3] > 60, "{foot:?}");
    }

    #[test]
    fn the_gradient_covers_the_apps_name_or_the_whole_title() {
        let brand = BrandColors::for_appearance(Appearance::Light);
        let of = |title: &str| gradient(title, highlighted(title), &brand);
        let name = of("Welcome to BGMail");
        assert_eq!((name.len(), name[0].0.start, name[5].0.end), (6, 11, 17));
        // By character, never inside one.
        let all = of("准备就绪");
        assert_eq!((all.len(), all[1].0.clone()), (4, 3..6));
        assert_eq!(all[0].1.color, Some(brand.gradient_start));
        assert_eq!(all[3].1.color, Some(brand.gradient_end));
        assert!(of("").is_empty());
    }

    #[gpui::test]
    fn the_big_buttons_start_and_finish_the_setup(cx: &mut gpui::TestAppContext) {
        init(cx);
        let dir = tempfile::tempdir().expect("tempdir");
        let root = cx.new(|_| RootView::for_tests(&dir.path().join("mail.db")));
        let (view, cx) = cx.add_window_view(|_, cx| OnboardingView::new(root.clone(), cx));
        let click = |button: &'static str, cx: &mut gpui::VisualTestContext| {
            cx.run_until_parked();
            let bounds = cx.debug_bounds(button).expect(button);
            cx.simulate_click(bounds.center(), Default::default());
            cx.run_until_parked();
        };
        click("onboarding-next", cx);
        view.update(cx, |view, cx| {
            assert_eq!(view.step, OnboardingStep::Theme);
            view.default_status_requested = true;
            view.go_to(OnboardingStep::Done, cx);
        });
        click("onboarding-finish", cx);
        assert!(!root.read_with(cx, |root, _| root.onboarding_active()));
    }

    fn init(cx: &mut gpui::TestAppContext) {
        cx.update(|cx| {
            theme::init(Appearance::Dark, cx);
            crate::locale::init(crate::locale::Language::default(), cx);
        });
    }

    fn fresh_root(cx: &mut gpui::TestAppContext) -> (tempfile::TempDir, Entity<RootView>) {
        init(cx);
        let dir = tempfile::tempdir().expect("tempdir");
        let path = dir.path().join("mail.db");
        let root = cx.new(|_| RootView::for_tests(&path));
        (dir, root)
    }

    #[gpui::test]
    fn the_first_account_moves_the_account_step_on(cx: &mut gpui::TestAppContext) {
        let (_dir, root) = fresh_root(cx);
        let view = cx.new(|cx| OnboardingView::new(root, cx));
        view.update(cx, |view, cx| {
            view.step = OnboardingStep::Account;
            view.default_status_requested = true;
            view.on_accounts_changed(true, cx);
            assert_eq!(view.step, OnboardingStep::Done);
        });
    }

    #[gpui::test]
    fn the_setup_waits_for_the_first_sync(cx: &mut gpui::TestAppContext) {
        init(cx);
        let dir = tempfile::tempdir().expect("tempdir");
        let path = dir.path().join("mail.db");
        let db = storage::Database::open(&path).unwrap();
        let older = db
            .create_account("Bob", "bob@x.test", storage::PROVIDER_IMAP, "{}")
            .unwrap();
        let account = db
            .create_account("Ann", "ann@x.test", storage::PROVIDER_IMAP, "{}")
            .unwrap();
        drop(db);
        let root = cx.new(|_| RootView::for_tests(&path));
        let (view, cx) = cx.add_window_view(|_, cx| {
            let mut view = OnboardingView::new(root.clone(), cx);
            view.step = OnboardingStep::Account;
            view.default_status_requested = true;
            view
        });
        let form = view.read_with(cx, |view, _| view.account_form.clone());
        form.update(cx, |form, cx| form.wait_for_first_sync(account, cx));
        cx.run_until_parked();
        assert!(cx.debug_bounds("account-setup-stage").is_some());
        view.read_with(cx, |view, _| assert_eq!(view.step, OnboardingStep::Account));
        form.update(cx, |form, cx| form.leave_first_sync(cx));
        cx.run_until_parked();
        view.read_with(cx, |view, cx| {
            assert_eq!(view.step, OnboardingStep::Done);
            assert_eq!(view.stalled(cx), None);
        });
        // Another account's trouble isn't the one just added's (listed before it).
        root.update(cx, |root, cx| {
            root.fail_account_start_for_tests(older);
            cx.notify();
        });
        cx.run_until_parked();
        view.read_with(cx, |view, cx| assert_eq!(view.stalled(cx), None));
        // Not "all set" when the mail can't come.
        root.update(cx, |root, cx| {
            root.fail_account_start_for_tests(account);
            cx.notify();
        });
        cx.run_until_parked();
        view.read_with(cx, |view, cx| {
            assert_eq!(view.stalled(cx), Some(AccountHealth::PasswordMissing));
        });
    }

    #[gpui::test]
    fn an_account_added_on_another_step_does_not_jump(cx: &mut gpui::TestAppContext) {
        let (_dir, root) = fresh_root(cx);
        let view = cx.new(|cx| OnboardingView::new(root, cx));
        view.update(cx, |view, cx| {
            view.step = OnboardingStep::Theme;
            view.on_accounts_changed(true, cx);
            assert_eq!(view.step, OnboardingStep::Theme);
            assert!(view.has_account);
        });
    }

    #[gpui::test]
    fn going_back_to_the_account_step_stays_there(cx: &mut gpui::TestAppContext) {
        let (_dir, root) = fresh_root(cx);
        let view = cx.new(|cx| OnboardingView::new(root, cx));
        view.update(cx, |view, cx| {
            view.has_account = true;
            view.step = OnboardingStep::Account;
            view.on_accounts_changed(true, cx);
            assert_eq!(view.step, OnboardingStep::Account);
        });
    }

    #[gpui::test]
    fn finishing_without_the_default_app_closes_the_setup(cx: &mut gpui::TestAppContext) {
        let (_dir, root) = fresh_root(cx);
        assert!(root.read_with(cx, |root, _| root.onboarding_active()));
        let view = cx.new(|cx| OnboardingView::new(root.clone(), cx));
        view.update(cx, |view, cx| view.finish(cx));
        assert!(!root.read_with(cx, |root, _| root.onboarding_active()));
        assert!(root.read_with(cx, |root, _| root.persisted_onboarding_completed()));
    }

    #[gpui::test]
    fn choosing_a_theme_applies_and_remembers_it(cx: &mut gpui::TestAppContext) {
        let (_dir, root) = fresh_root(cx);
        root.update(cx, |root, cx| root.set_appearance(Appearance::Light, cx));
        cx.update(|cx| assert_eq!(cx.theme().appearance(), Appearance::Light));
        assert!(root.read_with(cx, |root, _| root.persisted_light_theme()));
    }

    #[gpui::test]
    fn the_main_window_shows_the_setup_until_it_is_finished(cx: &mut gpui::TestAppContext) {
        init(cx);
        cx.update(|cx| {
            ui::bind_keys(cx);
            html_view::init(cx);
        });
        let dir = tempfile::tempdir().expect("tempdir");
        let path = dir.path().join("mail.db");
        let (root, cx) = cx.add_window_view(|_, _| RootView::for_tests(&path));
        // Windows shows only a background until the window has settled.
        root.update(cx, |root, cx| root.mark_content_ready(cx));
        cx.run_until_parked();
        let setup = root.read_with(cx, |root, _| root.onboarding_view());
        let setup = setup.expect("the first render creates the setup");
        setup.update(cx, |view, cx| view.finish(cx));
        cx.run_until_parked();
        root.read_with(cx, |root, _| {
            assert!(!root.onboarding_active());
            assert!(root.onboarding_view().is_none());
        });
    }

    #[gpui::test]
    fn the_command_palette_stays_closed_during_the_setup(cx: &mut gpui::TestAppContext) {
        init(cx);
        let dir = tempfile::tempdir().expect("tempdir");
        let path = dir.path().join("mail.db");
        let (root, cx) = cx.add_window_view(|_, _| RootView::for_tests(&path));
        cx.run_until_parked();
        root.update_in(cx, |root, window, cx| {
            root.toggle_command_palette(window, cx);
            assert!(!root.command_palette_is_open());
        });
    }

    #[gpui::test]
    fn the_account_form_follows_a_language_chosen_after_it_was_created(
        cx: &mut gpui::TestAppContext,
    ) {
        init(cx);
        let dir = tempfile::tempdir().expect("tempdir");
        let path = dir.path().join("mail.db");
        let root = cx.new(|_| RootView::for_tests(&path));
        let (view, cx) = cx.add_window_view(move |_, cx| {
            let mut view = OnboardingView::new(root, cx);
            view.step = OnboardingStep::Account;
            view
        });
        cx.run_until_parked();
        cx.update(|_, cx| {
            crate::locale::set_language(crate::locale::Language::Portuguese, cx);
        });
        cx.run_until_parked();
        view.update(cx, |view, cx| {
            assert_eq!(
                view.account_form.read(cx).form_email_placeholder(cx),
                Some(
                    crate::locale::Key::AccountEmailPlaceholder
                        .tr(crate::locale::Language::Portuguese)
                        .to_string()
                )
            );
        });
    }

    #[gpui::test]
    fn the_cards_of_the_welcome_step_are_equally_tall(cx: &mut gpui::TestAppContext) {
        init(cx);
        let dir = tempfile::tempdir().expect("tempdir");
        let root = cx.new(|_| RootView::for_tests(&dir.path().join("mail.db")));
        let (_, cx) = cx.add_window_view(|_, cx| OnboardingView::new(root.clone(), cx));
        // Narrow enough for their texts to take a different number of lines.
        cx.simulate_resize(gpui::size(px(520.0), px(800.0)));
        cx.run_until_parked();
        let heights = [
            "feature-card-Fast and native",
            "feature-card-All your accounts",
            "feature-card-Private by default",
        ]
        .map(|card| cx.debug_bounds(card).expect(card).size.height);
        assert!(heights.iter().all(|h| *h == heights[0]), "{heights:?}");
    }

    #[gpui::test]
    fn the_content_stays_in_a_centered_column(cx: &mut gpui::TestAppContext) {
        init(cx);
        cx.update(|cx| {
            ui::bind_keys(cx);
            html_view::init(cx);
        });
        let dir = tempfile::tempdir().expect("tempdir");
        let path = dir.path().join("mail.db");
        // In the main window: alone, the view lays out right where it doesn't there.
        let (root, cx) = cx.add_window_view(|_, _| RootView::for_tests(&path));
        root.update(cx, |root, cx| root.mark_content_ready(cx));
        for width in [2552.0, 1100.0, 720.0] {
            cx.simulate_resize(gpui::size(px(width), px(1400.0)));
            cx.run_until_parked();
            let first = cx.debug_bounds("feature-card-Fast and native").unwrap();
            let last = cx.debug_bounds("feature-card-Private by default").unwrap();
            let (left, right) = (first.left(), px(width) - last.right());
            assert!((left - right).abs() < px(1.0), "{width}: {left} {right}");
            assert!(last.right() - first.left() <= px(CONTENT_WIDTH), "{width}");
        }
    }

    #[gpui::test]
    fn every_step_renders(cx: &mut gpui::TestAppContext) {
        init(cx);
        let dir = tempfile::tempdir().expect("tempdir");
        let path = dir.path().join("mail.db");
        let root = cx.new(|_| RootView::for_tests(&path));
        for step in OnboardingStep::ALL {
            let root = root.clone();
            let (view, cx) = cx.add_window_view(move |_, cx| {
                let mut view = OnboardingView::new(root, cx);
                view.step = step;
                view
            });
            cx.run_until_parked();
            view.update(cx, |view, _| assert_eq!(view.step, step));
        }
    }
}
