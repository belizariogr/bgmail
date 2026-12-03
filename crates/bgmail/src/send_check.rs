//! What to ask before a message goes: it has no subject, or it speaks of a file and
//! has none (Gmail asks both; Thunderbird's attachment reminder has the word list).

use gpui::{App, AppContext as _, PromptButton, PromptLevel, Task, Window};

use crate::locale::{ActiveLanguage, Key};

/// Something to confirm before sending.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum SendQuestion {
    NoSubject,
    /// Nothing is attached, and the message has this word.
    NoAttachment(String),
}

impl SendQuestion {
    /// Asks it; whether to send all the same.
    pub fn ask(&self, window: &mut Window, cx: &mut App) -> Task<bool> {
        let language = cx.language();
        let (title, detail) = match self {
            SendQuestion::NoSubject => (Key::ComposeNoSubjectConfirm, None),
            SendQuestion::NoAttachment(word) => (
                Key::ComposeForgotAttachment,
                Some(
                    Key::ComposeForgotAttachmentDetail
                        .tr(language)
                        .replace("{}", word),
                ),
            ),
        };
        let answer = window.prompt(
            PromptLevel::Info,
            title.tr(language),
            detail.as_deref(),
            &[
                PromptButton::new(Key::ComposeSendAnyway.tr(language)),
                PromptButton::cancel(Key::ComposeCancelButton.tr(language)),
            ],
            cx,
        );
        cx.background_spawn(async move { answer.await == Ok(0) })
    }
}

/// Beginnings of the words that announce a file, in the languages of the interface:
/// people write in others than the one they read it in. Short words that are also
/// something else aren't here ("annexe" yes, "joint" no).
const ATTACHMENT_WORDS: [&str; 36] = [
    // English
    "attach",
    "enclosed",
    "enclosure",
    // Portuguese and Spanish
    "anexo",
    "anexa",
    "anexei",
    "anexamos",
    "anexando",
    "adjunt",
    // French
    "pièce jointe",
    "pièces jointes",
    "ci-joint",
    // German
    "anhang",
    "angehängt",
    "anhänge",
    "im anhang",
    "beigefügt",
    "anbei",
    // Italian
    "allegat",
    "in allegato",
    "allego",
    // Russian
    "вложен",
    "прикреп",
    "прилага",
    // Chinese
    "附件",
    "随信附",
    "附上",
    // Japanese
    "添付",
    // Korean
    "첨부",
    "동봉",
    // Arabic
    "مرفق",
    "أرفق",
    // Hindi
    "संलग्न",
    "अटैच",
    // Extensions people name a file by
    ".pdf",
    ".doc",
];

/// The word of `text` that announces a file. One in a web address doesn't: the file
/// is there.
fn attachment_word(text: &str) -> Option<String> {
    let lower = text
        .to_lowercase()
        .split_whitespace()
        .filter(|word| !word.contains("://"))
        .collect::<Vec<_>>()
        .join(" ");
    ATTACHMENT_WORDS
        .iter()
        .filter_map(|word| {
            lower.match_indices(word).find_map(|(at, _)| {
                let before = lower[..at].chars().next_back();
                // Chinese and Japanese don't put spaces between words, Korean glues
                // them, Arabic writes "the" and "and" joined to the word, and a file
                // name comes before its extension.
                let starts_word = !word.starts_with(|c: char| {
                    c.is_alphabetic() && c < '\u{1100}' && !('\u{600}'..='\u{6ff}').contains(&c)
                }) || before.is_none_or(|c| !c.is_alphanumeric());
                starts_word.then_some((at, *word))
            })
        })
        .min()
        .map(|(at, word)| {
            if word.starts_with(|c: char| c >= '\u{1100}') {
                return word.to_string();
            }
            let start = lower[..at]
                .char_indices()
                .rev()
                .take_while(|(_, c)| word.starts_with('.') && !c.is_whitespace())
                .last()
                .map_or(at, |(start, _)| start);
            let end = lower[at + word.len()..]
                .find(|c: char| !c.is_alphanumeric())
                .map_or(lower.len(), |len| at + word.len() + len);
            lower[start..end].to_string()
        })
}

/// What to ask before sending a message with this subject and this text (what was
/// written: neither the quote nor the signature). A picture in the text counts as a
/// file (`has_files`).
pub fn send_questions(subject: &str, written: &str, has_files: bool) -> Vec<SendQuestion> {
    let mut questions = Vec::new();
    if subject.trim().is_empty() {
        questions.push(SendQuestion::NoSubject);
    }
    if !has_files {
        // A reply's subject is the original's.
        let own_subject = if subject.contains(':') { "" } else { subject };
        questions.extend(
            attachment_word(written)
                .or_else(|| attachment_word(own_subject))
                .map(SendQuestion::NoAttachment),
        );
    }
    questions
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_message_that_speaks_of_a_file_names_the_word() {
        for (text, word) in [
            ("Please see the Attached file", Some("attached")),
            ("Segue em anexo o contrato.", Some("anexo")),
            ("Anexei a planilha", Some("anexei")),
            ("Adjunto el informe", Some("adjunto")),
            ("Voir la pièce jointe", Some("pièce jointe")),
            ("Der Vertrag ist im Anhang", Some("im anhang")),
            ("In allegato la fattura", Some("in allegato")),
            ("Файл прикреплён", Some("прикреплён")),
            ("请查看附件。", Some("附件")),
            ("資料を添付します", Some("添付")),
            ("파일을 첨부합니다", Some("첨부")),
            ("تجد التقرير والمرفق هنا", Some("مرفق")),
            ("रिपोर्ट संलग्न है", Some("संलग्न")),
            ("Here is report.pdf for you", Some("report.pdf")),
            ("reattach is no word of its own here", None),
            ("See https://acme.com/report.pdf", None),
            ("Hello, how are you?", None),
            ("", None),
        ] {
            assert_eq!(attachment_word(text).as_deref(), word, "{text}");
        }
    }

    #[test]
    fn each_thing_missing_is_asked() {
        assert!(send_questions("Hi", "Hello", false).is_empty());
        assert_eq!(
            send_questions("  ", "it is attached", false),
            [
                SendQuestion::NoSubject,
                SendQuestion::NoAttachment("attached".into())
            ]
        );
        assert!(send_questions("Contract attached", "Hello", true).is_empty());
        assert_eq!(send_questions("Contract attached", "Hello", false).len(), 1);
        // The original's subject says nothing about the reply.
        assert!(send_questions("Re: Contract attached", "Thanks", false).is_empty());
    }
}
