//! Settings ▸ Filters: what to do with mail as it arrives. A filter is Gmail's, criteria
//! and actions in one form, with Thunderbird's "Run Now" on what is already in the Inbox.

use gpui::{App, ClickEvent, Context, Entity, Render, SharedString, WeakEntity, Window};
use storage::MailFilter;
use theme::ActiveTheme;
use ui::prelude::*;
use ui::{
    Button, ButtonStyle, Color, ContextMenu, IconButton, IconName, Label, LabelSize, Switch,
    TextInput, Tooltip,
};

use crate::locale::{ActiveLanguage, Key, Language};
use crate::root::RootView;
use crate::settings::{dropdown, labeled_field};

/// Which dropdown of the form is open.
#[derive(Clone, Copy, PartialEq, Eq)]
enum FilterMenu {
    Account,
    Folder,
}

/// A switch of the form.
#[derive(Clone, Copy)]
enum FilterSwitch {
    Attachment,
    MarkRead,
    Star,
}

/// The Filters section of the settings window.
pub(crate) struct FiltersPage {
    root: WeakEntity<RootView>,
    /// The filter in the form; its texts are in the fields.
    editing: Option<MailFilter>,
    from: Entity<TextInput>,
    to: Entity<TextInput>,
    subject: Entity<TextInput>,
    words: Entity<TextInput>,
    menu: Option<FilterMenu>,
    /// Saved without a condition or an action.
    incomplete: bool,
}

impl FiltersPage {
    pub(crate) fn new(root: WeakEntity<RootView>, cx: &mut Context<Self>) -> Self {
        let mut field = || cx.new(|cx| TextInput::new("", cx));
        Self {
            from: field(),
            to: field(),
            subject: field(),
            words: field(),
            root,
            editing: None,
            menu: None,
            incomplete: false,
        }
    }

    /// Opens `filter` in the form.
    pub(crate) fn edit(&mut self, filter: MailFilter, cx: &mut Context<Self>) {
        for (input, text) in [
            (&self.from, &filter.from),
            (&self.to, &filter.to),
            (&self.subject, &filter.subject),
            (&self.words, &filter.words),
        ] {
            input.update(cx, |input, cx| input.set_content(text, cx));
        }
        self.editing = Some(filter);
        self.menu = None;
        self.incomplete = false;
        cx.notify();
    }

    /// The filter as the form has it.
    fn edited(&self, cx: &App) -> Option<MailFilter> {
        let text = |input: &Entity<TextInput>| input.read(cx).content().trim().to_string();
        Some(MailFilter {
            from: text(&self.from),
            to: text(&self.to),
            subject: text(&self.subject),
            words: text(&self.words),
            ..self.editing.clone()?
        })
    }

    fn save(&mut self, cx: &mut Context<Self>) {
        let Some(filter) = self.edited(cx) else {
            return;
        };
        self.incomplete = !filter.has_condition() || !filter.has_action();
        if !self.incomplete {
            let saved = self
                .root
                .update(cx, |root, cx| root.save_filter(&filter, cx));
            if saved.unwrap_or(false) {
                self.editing = None;
            }
        }
        cx.notify();
    }

    fn cancel(&mut self, cx: &mut Context<Self>) {
        self.editing = None;
        self.menu = None;
        cx.notify();
    }

    fn apply(&mut self, filter: MailFilter, cx: &mut Context<Self>) {
        let _ = self
            .root
            .update(cx, |root, cx| root.apply_filter_to_inbox(filter, cx));
    }

    fn delete(&mut self, id: i64, cx: &mut Context<Self>) {
        if self.editing.as_ref().is_some_and(|filter| filter.id == id) {
            self.editing = None;
        }
        let _ = self.root.update(cx, |root, cx| root.delete_filter(id, cx));
        cx.notify();
    }

    /// The account is also where the folder is: another one's is no longer a choice.
    fn set_account(&mut self, account_id: Option<i64>, cx: &mut Context<Self>) {
        self.menu = None;
        let folders = self.folders(account_id, cx);
        if let Some(filter) = &mut self.editing {
            filter.account_id = account_id;
            filter.move_to = filter
                .move_to
                .take()
                .filter(|path| folders.iter().any(|(_, folder)| folder == path));
        }
        cx.notify();
    }

    fn set_folder(&mut self, path: Option<String>, cx: &mut Context<Self>) {
        self.menu = None;
        if let Some(filter) = &mut self.editing {
            filter.move_to = path;
        }
        cx.notify();
    }

    fn toggle(&mut self, switch: FilterSwitch, cx: &mut Context<Self>) {
        if let Some(filter) = &mut self.editing {
            let on = match switch {
                FilterSwitch::Attachment => &mut filter.has_attachment,
                FilterSwitch::MarkRead => &mut filter.mark_read,
                FilterSwitch::Star => &mut filter.star,
            };
            *on = !*on;
        }
        cx.notify();
    }

    fn toggle_menu(&mut self, menu: FilterMenu, cx: &mut Context<Self>) {
        self.menu = (self.menu != Some(menu)).then_some(menu);
        cx.notify();
    }

    pub(crate) fn close_menu(&mut self, cx: &mut Context<Self>) {
        self.menu = None;
        cx.notify();
    }

    fn folders(&self, account_id: Option<i64>, cx: &App) -> Vec<(SharedString, String)> {
        self.root
            .upgrade()
            .map(|root| root.read(cx).filter_folders(account_id, cx.language()))
            .unwrap_or_default()
    }

    /// Id and address of the accounts mail arrives in.
    fn accounts(&self, cx: &App) -> Vec<(i64, String)> {
        let Some(root) = self.root.upgrade() else {
            return Vec::new();
        };
        let accounts = root.read(cx).accounts();
        accounts
            .iter()
            .filter(|account| account.provider != storage::PROVIDER_LOCAL)
            .map(|account| (account.id, account.email.clone()))
            .collect()
    }

    fn account_name(&self, account_id: Option<i64>, cx: &App) -> String {
        account_id
            .and_then(|id| {
                self.accounts(cx)
                    .into_iter()
                    .find(|account| account.0 == id)
            })
            .map_or_else(
                || Key::FilterAllAccounts.tr(cx.language()).to_string(),
                |(_, email)| email,
            )
    }

    /// The name of the folder a filter moves mail to.
    fn folder_name(&self, filter: &MailFilter, cx: &App) -> Option<SharedString> {
        let path = filter.move_to.as_ref()?;
        let folders = self.folders(filter.account_id, cx);
        Some(
            folders
                .into_iter()
                .find(|(_, folder)| folder == path)
                .map_or_else(|| path.clone().into(), |(name, _)| name),
        )
    }

    /// What a filter asks and what it does, in a line each.
    fn summary(&self, filter: &MailFilter, cx: &App) -> (String, String) {
        let language = cx.language();
        let mut asks: Vec<String> = [
            (Key::PrintFrom, &filter.from),
            (Key::ReaderTo, &filter.to),
            (Key::QuoteSubject, &filter.subject),
            (Key::FilterWords, &filter.words),
        ]
        .into_iter()
        .filter(|(_, text)| !text.is_empty())
        .map(|(key, text)| format!("{}: {text}", key.tr(language)))
        .collect();
        if filter.has_attachment {
            asks.push(Key::FilterAttachment.tr(language).into());
        }
        let mut does = Vec::new();
        if let Some(folder) = self.folder_name(filter, cx) {
            does.push(format!("{}: {folder}", Key::FilterMoveTo.tr(language)));
        }
        if filter.mark_read {
            does.push(Key::FilterMarkRead.tr(language).into());
        }
        if filter.star {
            does.push(Key::FilterStar.tr(language).into());
        }
        (asks.join(" · "), does.join(" · "))
    }

    fn render_row(
        &self,
        ix: usize,
        filter: MailFilter,
        language: Language,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        let (asks, does) = self.summary(&filter, cx);
        let account = self.account_name(filter.account_id, cx);
        type OnClick = fn(&mut FiltersPage, MailFilter, &mut Context<FiltersPage>);
        let actions: [(&'static str, IconName, Key, OnClick); 3] = [
            (
                "filter-apply",
                IconName::Check,
                Key::FilterApply,
                Self::apply,
            ),
            (
                "filter-edit",
                IconName::Compose,
                Key::FilterEdit,
                Self::edit,
            ),
            (
                "filter-delete",
                IconName::Trash,
                Key::FilterDelete,
                |this, filter, cx| this.delete(filter.id, cx),
            ),
        ];
        let buttons: Vec<_> = actions
            .into_iter()
            .map(|(name, icon, tip, act)| {
                let filter = filter.clone();
                div()
                    .id((name, ix))
                    .tooltip(Tooltip::text(tip.tr(language)))
                    .child(
                        IconButton::new((name, ix), icon)
                            .color(Color::Muted)
                            .on_click(
                                cx.listener(move |this, _, _, cx| act(this, filter.clone(), cx)),
                            ),
                    )
            })
            .collect();
        h_flex()
            .px_3()
            .py_2()
            .gap_2()
            .justify_between()
            .child(
                v_flex()
                    .flex_1()
                    .min_w_0()
                    .child(Label::new(asks).size(LabelSize::Small))
                    .child(
                        Label::new(format!("{does} — {account}"))
                            .size(LabelSize::XSmall)
                            .color(Color::Muted),
                    ),
            )
            .child(h_flex().flex_shrink_0().children(buttons))
    }

    /// A dropdown's choices, the current one checked.
    fn choices<T: Clone + PartialEq + 'static>(
        &self,
        options: Vec<(SharedString, T)>,
        current: &T,
        choose: fn(&mut Self, T, &mut Context<Self>),
        cx: &Context<Self>,
    ) -> ContextMenu {
        let view = cx.weak_entity();
        options
            .into_iter()
            .fold(ContextMenu::new(), |menu, (label, option)| {
                let checked = option == *current;
                let view = view.clone();
                let pick = move |_: &ClickEvent, _: &mut Window, cx: &mut App| {
                    let _ = view.update(cx, |this, cx| choose(this, option.clone(), cx));
                };
                if checked {
                    menu.entry_with_key_hint(label, "✓", pick)
                } else {
                    menu.entry(label, pick)
                }
            })
    }

    fn render_form(
        &self,
        filter: &MailFilter,
        language: Language,
        window: &Window,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        let colors = cx.theme().colors();
        let account_menu = (self.menu == Some(FilterMenu::Account)).then(|| {
            let mut options = vec![(Key::FilterAllAccounts.tr(language).into(), None)];
            options.extend(
                self.accounts(cx)
                    .into_iter()
                    .map(|(id, email)| (email.into(), Some(id))),
            );
            self.choices(options, &filter.account_id, Self::set_account, cx)
        });
        let folder_menu = (self.menu == Some(FilterMenu::Folder)).then(|| {
            let mut options = vec![(Key::FilterKeep.tr(language).into(), None)];
            options.extend(
                self.folders(filter.account_id, cx)
                    .into_iter()
                    .map(|(name, path)| (name, Some(path))),
            );
            self.choices(options, &filter.move_to, Self::set_folder, cx)
        });
        let folder = self
            .folder_name(filter, cx)
            .unwrap_or_else(|| Key::FilterKeep.tr(language).into());
        let caption = |key: Key| {
            Label::new(key.tr(language))
                .size(LabelSize::Small)
                .color(Color::Muted)
        };
        let switch = |id: &'static str, on: bool, key: Key, which: FilterSwitch| {
            Switch::new(id, on)
                .label(key.tr(language))
                .on_click(cx.listener(move |this, _, _, cx| this.toggle(which, cx)))
        };
        v_flex()
            .p_3()
            .gap_3()
            .rounded_lg()
            .border_1()
            .border_color(colors.border)
            .bg(colors.surface_background)
            .child(
                h_flex()
                    .gap_2()
                    .child(caption(Key::FilterAccount))
                    .child(dropdown(
                        "filter-account",
                        self.account_name(filter.account_id, cx),
                        account_menu,
                        cx,
                        cx.listener(|this, _, _, cx| this.toggle_menu(FilterMenu::Account, cx)),
                    )),
            )
            .children(
                [
                    (Key::PrintFrom, &self.from),
                    (Key::ReaderTo, &self.to),
                    (Key::QuoteSubject, &self.subject),
                    (Key::FilterWords, &self.words),
                ]
                .map(|(key, input)| labeled_field(key.tr(language), input, window, cx)),
            )
            .child(switch(
                "filter-attachment",
                filter.has_attachment,
                Key::FilterAttachment,
                FilterSwitch::Attachment,
            ))
            .child(div().h(px(1.0)).bg(colors.border))
            .child(
                h_flex()
                    .gap_2()
                    .child(caption(Key::FilterMoveTo))
                    .child(dropdown(
                        "filter-folder",
                        folder,
                        folder_menu,
                        cx,
                        cx.listener(|this, _, _, cx| this.toggle_menu(FilterMenu::Folder, cx)),
                    )),
            )
            .child(switch(
                "filter-read",
                filter.mark_read,
                Key::FilterMarkRead,
                FilterSwitch::MarkRead,
            ))
            .child(switch(
                "filter-star",
                filter.star,
                Key::FilterStar,
                FilterSwitch::Star,
            ))
            .when(self.incomplete, |el| {
                el.child(
                    Label::new(Key::FilterIncomplete.tr(language))
                        .size(LabelSize::Small)
                        .color(Color::Error),
                )
            })
            .child(
                h_flex()
                    .gap_2()
                    .child(
                        Button::new("filter-save", Key::AccountSave.tr(language))
                            .style(ButtonStyle::Filled)
                            .on_click(cx.listener(|this, _, _, cx| this.save(cx))),
                    )
                    .child(
                        Button::new("filter-cancel", Key::ComposeCancelButton.tr(language))
                            .style(ButtonStyle::Subtle)
                            .on_click(cx.listener(|this, _, _, cx| this.cancel(cx))),
                    ),
            )
    }
}

impl Render for FiltersPage {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let language = cx.language();
        let colors = cx.theme().colors();
        let (border, surface) = (colors.border, colors.surface_background);
        let filters = self
            .root
            .upgrade()
            .map(|root| root.read(cx).filters())
            .unwrap_or_default();
        let list = if filters.is_empty() {
            Label::new(Key::FiltersEmpty.tr(language))
                .size(LabelSize::Small)
                .color(Color::Muted)
                .into_any_element()
        } else {
            let rows: Vec<_> = filters
                .into_iter()
                .enumerate()
                .map(|(ix, filter)| {
                    div()
                        .when(ix > 0, |el| el.border_t_1().border_color(border))
                        .child(self.render_row(ix, filter, language, cx))
                })
                .collect();
            v_flex()
                .rounded_lg()
                .border_1()
                .border_color(border)
                .bg(surface)
                .children(rows)
                .into_any_element()
        };
        v_flex()
            .relative()
            .gap_4()
            .child(
                Label::new(Key::FiltersHint.tr(language))
                    .size(LabelSize::Small)
                    .color(Color::Muted),
            )
            .child(list)
            .child(match self.edited(cx) {
                Some(filter) => self
                    .render_form(&filter, language, window, cx)
                    .into_any_element(),
                None => h_flex()
                    .child(
                        Button::new("filter-new", Key::FilterNew.tr(language))
                            .icon(IconName::Plus)
                            .style(ButtonStyle::Filled)
                            .on_click(
                                cx.listener(|this, _, _, cx| this.edit(MailFilter::default(), cx)),
                            ),
                    )
                    .into_any_element(),
            })
            // Outside clicks close a dropdown (they are deferred, above this catcher).
            .when(self.menu.is_some(), |el| {
                el.child(
                    div()
                        .absolute()
                        .inset_0()
                        .occlude()
                        .on_any_mouse_down(cx.listener(|this, _, _, cx| this.close_menu(cx))),
                )
            })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[gpui::test]
    fn a_filter_is_written_changed_and_deleted(cx: &mut gpui::TestAppContext) {
        cx.update(|cx| {
            theme::init(theme::Appearance::Dark, cx);
            crate::locale::init(Language::default(), cx);
        });
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("mail.db");
        let db = storage::Database::open(&path).unwrap();
        let account = db
            .create_account("Ann", "ann@x.test", storage::PROVIDER_IMAP, "{}")
            .unwrap();
        let folder = storage::user_folder_path("Bills");
        db.upsert_remote_folder(account, &folder, "Bills", "Bills", None)
            .unwrap();
        let (root, cx) = cx.add_window_view(|_, _| RootView::for_tests(&path));
        let weak = root.downgrade();
        let page = cx.add_window_view(|_, cx| FiltersPage::new(weak, cx)).0;
        page.update(cx, |page, cx| {
            page.edit(MailFilter::default(), cx);
            page.save(cx);
            assert!(page.incomplete);
            page.from
                .update(cx, |input, cx| input.set_content(" bank@x.test ", cx));
            page.set_account(Some(account), cx);
            page.set_folder(Some(folder.clone()), cx);
            page.toggle(FilterSwitch::MarkRead, cx);
            page.save(cx);
            assert!(page.editing.is_none());
        });
        let saved = db.filters().unwrap().remove(0);
        assert_eq!(saved.from, "bank@x.test");
        assert_eq!(saved.move_to, Some(folder));
        page.update(cx, |page, cx| {
            let (asks, does) = page.summary(&saved, cx);
            assert_eq!(asks, "From: bank@x.test");
            assert_eq!(does, "Move to: Bills · Mark as read");
            page.edit(saved.clone(), cx);
            // Its folder is of that account only.
            page.set_account(None, cx);
            assert_eq!(page.edited(cx).unwrap().move_to, None);
            page.toggle_menu(FilterMenu::Folder, cx);
            page.save(cx);
        });
        cx.run_until_parked();
        let changed = db.filters().unwrap().remove(0);
        assert_eq!((changed.id, changed.account_id), (saved.id, None));
        page.update(cx, |page, cx| {
            page.edit(changed, cx);
            page.cancel(cx);
            page.delete(saved.id, cx);
        });
        assert!(db.filters().unwrap().is_empty());
    }
}
