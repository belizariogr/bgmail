//! The raw source of a message, in a window of its own, as Thunderbird's Message Source.

use std::rc::Rc;
use std::sync::Arc;

use gpui::{uniform_list, ClipboardItem, Context, SharedString, Window};
use theme::ActiveTheme;
use ui::prelude::*;
use ui::{Button, ButtonStyle};

use crate::actions::ComposeClose;
use crate::attachments;
use crate::locale::{ActiveLanguage, Key};

/// Longest line shown whole: laying out a body in a single line would freeze the window.
const MAX_LINE_CHARS: usize = 998;

pub struct SourceView {
    raw: Arc<Vec<u8>>,
    lines: Rc<Vec<SharedString>>,
    filename: String,
}

/// The lines of `raw` for showing. Saving writes the bytes as they are.
pub fn source_lines(raw: &[u8]) -> Vec<SharedString> {
    String::from_utf8_lossy(raw)
        .lines()
        .map(|line| {
            let line = line.replace('\t', "    ");
            match line.char_indices().nth(MAX_LINE_CHARS) {
                Some((end, _)) => format!("{}…", &line[..end]).into(),
                None => line.into(),
            }
        })
        .collect()
}

/// The file a message is saved as: its subject and `.eml`.
pub fn eml_name(subject: &str) -> String {
    let subject = match subject.trim() {
        "" => "message",
        subject => subject,
    };
    // Only its last segment would be kept as a file name.
    let name = subject.replace(['/', '\\'], "-");
    attachments::sanitize_filename(&format!("{name}.eml"))
}

impl SourceView {
    pub fn new(raw: Vec<u8>, subject: &str) -> Self {
        Self {
            lines: Rc::new(source_lines(&raw)),
            raw: Arc::new(raw),
            filename: eml_name(subject),
        }
    }

    fn copy(&mut self, cx: &mut Context<Self>) {
        let text = String::from_utf8_lossy(&self.raw).into_owned();
        cx.write_to_clipboard(ClipboardItem::new_string(text));
    }

    fn save(&mut self, cx: &mut Context<Self>) {
        let raw = self.raw.clone();
        let prompt = cx.prompt_for_new_path(&attachments::downloads_dir(), Some(&self.filename));
        cx.background_spawn(async move {
            if let Ok(Ok(Some(path))) = prompt.await {
                if let Err(error) = std::fs::write(&path, raw.as_slice()) {
                    eprintln!("BGMail: could not save {}: {error}", path.display());
                }
            }
        })
        .detach();
    }
}

impl Render for SourceView {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let language = cx.language();
        let colors = cx.theme().colors();
        let lines = self.lines.clone();
        v_flex()
            .size_full()
            .key_context("ComposeView")
            .bg(colors.background)
            .text_color(colors.text)
            .on_action(|_: &ComposeClose, window, _| window.remove_window())
            .child(
                h_flex()
                    .px_3()
                    .py_2()
                    .gap_2()
                    .justify_end()
                    .border_b_1()
                    .border_color(colors.border)
                    .child(
                        Button::new("source-copy", Key::CtxCopy.tr(language))
                            .style(ButtonStyle::Ghost)
                            .on_click(cx.listener(|this, _, _, cx| this.copy(cx))),
                    )
                    .child(
                        Button::new("source-save", Key::CommandSaveMessage.tr(language))
                            .on_click(cx.listener(|this, _, _, cx| this.save(cx))),
                    ),
            )
            .child(
                uniform_list("source", lines.len(), move |range, _, _| {
                    range
                        .map(|ix| div().px_3().whitespace_nowrap().child(lines[ix].clone()))
                        .collect::<Vec<_>>()
                })
                .flex_1()
                .py_2()
                .font_family("monospace")
                .text_size(ui::ui_text_size(-1.0)),
            )
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::locale::{self, Language};

    #[test]
    fn the_source_is_split_in_lines_of_a_bounded_length() {
        let long = "x".repeat(5000);
        let lines = source_lines(format!("A: 1\r\n\tfolded\r\n\r\n{long}").as_bytes());
        assert_eq!(lines[..3], ["A: 1", "    folded", ""]);
        assert_eq!(lines[3].chars().count(), MAX_LINE_CHARS + 1);
        assert_eq!(source_lines(b"\xff").len(), 1);
    }

    #[test]
    fn a_message_is_saved_under_its_subject() {
        assert_eq!(eml_name("Re: Q4 / plan"), "Re_ Q4 - plan.eml");
        assert_eq!(eml_name("  "), "message.eml");
    }

    #[gpui::test]
    fn the_whole_source_is_copied(cx: &mut gpui::TestAppContext) {
        cx.update(|cx| {
            theme::init(theme::Appearance::Dark, cx);
            locale::init(Language::default(), cx);
        });
        let (view, cx) =
            cx.add_window_view(|_, _| SourceView::new(b"Subject: s\r\n\r\nb".to_vec(), "s"));
        view.update(cx, |view, cx| view.copy(cx));
        let copied = cx.read_from_clipboard().and_then(|item| item.text());
        assert_eq!(copied.as_deref(), Some("Subject: s\r\n\r\nb"));
    }
}
