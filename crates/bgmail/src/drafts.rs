//! Opening what is in Drafts, and unsent mail, back in the compose window.

use std::cell::RefCell;

use mail_core::{Address, Draft, OutgoingAttachment, ParsedMessage};
use ui::{InlineImage, RichDocument};

use crate::compose::{QuotedOriginal, BODY_IMAGE_LIMIT_BYTES};
use crate::html_import::rich_from_html;
use crate::mail_html::quotable_html;
use crate::root::forwarded_attachments;
use html_view::has_too_many_tags;

/// A saved message as the editor takes it: its body with the formatting, and apart from
/// it the original of a reply.
#[derive(Debug, Default)]
pub struct SavedBody {
    pub body: RichDocument,
    pub quoted: Option<QuotedOriginal>,
    /// The message's files: what was attached, and the images of its body the editor
    /// couldn't take, which would be lost otherwise.
    pub attachments: Vec<OutgoingAttachment>,
}

/// The body of `raw`, written here or in another client.
pub fn saved_body(raw: &[u8], parsed: &ParsedMessage) -> SavedBody {
    let Some(html) = parsed.html.as_deref() else {
        return SavedBody {
            body: RichDocument::plain(parsed.text.as_deref().unwrap_or_default().trim_end()),
            quoted: None,
            attachments: forwarded_attachments(raw, parsed, &[], true),
        };
    };
    let split = mail_core::split_reply_html(html).filter(|(_, _, original)| {
        // Sanitizing it would freeze the window.
        !has_too_many_tags(original)
    });
    let written = split.as_ref().map_or(html, |(written, _, _)| written);
    let images = mail_core::inline_images(raw);
    let placed = RefCell::new(Vec::new());
    let body = rich_from_html(written, |src| {
        let image = image_of(src, &images, BODY_IMAGE_LIMIT_BYTES)?;
        if let Some(id) = src.strip_prefix("cid:") {
            placed.borrow_mut().push(id.to_ascii_lowercase());
        }
        Some(image)
    });
    let placed = placed.into_inner();
    let left = ParsedMessage {
        attachments: parsed
            .attachments
            .iter()
            .filter(|info| {
                let id = info.content_id.as_deref().map(str::to_ascii_lowercase);
                !(info.inline && id.is_some_and(|id| placed.contains(&id)))
            })
            .cloned()
            .collect(),
        ..Default::default()
    };
    let quoted = split.map(|(_, attribution, original)| QuotedOriginal {
        block: format!(
            "{attribution}\n{}",
            mail_core::quote_text(&mail_core::html_to_text(&original))
        ),
        attribution,
        // It was clean when saved, but the server it comes back from isn't this app.
        html: quotable_html(&original),
        load_remote: false,
        render_guard: None,
    });
    SavedBody {
        body,
        quoted,
        attachments: forwarded_attachments(raw, &left, &[], true),
    }
}

/// The picture behind an `<img src>`: one of `images` by its Content-ID, or the data in
/// the address itself, of at most `limit` bytes.
pub fn image_of(
    src: &str,
    images: &[(String, String, Vec<u8>)],
    limit: usize,
) -> Option<InlineImage> {
    let data = match src.strip_prefix("cid:") {
        Some(id) => images
            .iter()
            .find(|(known, _, _)| known.eq_ignore_ascii_case(id))
            .map(|(_, _, data)| data.clone())?,
        None => {
            use base64::Engine as _;
            let (meta, data) = src.strip_prefix("data:")?.split_once(',')?;
            if !meta.ends_with(";base64") {
                return None;
            }
            base64::engine::general_purpose::STANDARD
                .decode(data.trim())
                .ok()?
        }
    };
    crate::format_bar::inline_image("image".into(), data, limit).ok()
}

/// The recipients, subject and thread of a saved message. Its body goes apart.
pub fn saved_draft(parsed: &ParsedMessage, sender: &str) -> Draft {
    Draft {
        from: parsed
            .from
            .clone()
            .unwrap_or_else(|| Address::new(None::<String>, sender)),
        to: parsed.to.clone(),
        cc: parsed.cc.clone(),
        bcc: parsed.bcc.clone(),
        subject: parsed.subject.clone(),
        in_reply_to: parsed.in_reply_to.clone(),
        references: parsed.references.clone(),
        ..Default::default()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn saved(draft: &Draft) -> SavedBody {
        let raw = mail_core::build_draft_message(draft, "id@x.test", 0);
        saved_body(&raw, &mail_core::parse_message(&raw).unwrap())
    }

    #[test]
    fn a_saved_reply_comes_back_with_its_format_and_its_quote_apart() {
        let html = mail_core::reply_html_with_original(
            "<div dir=\"ltr\"><div>Hi <b>Ann</b></div></div>",
            "On Monday, Bob wrote:",
            "<p onclick=\"x()\">Old <i>text</i></p>",
        );
        let saved = saved(&Draft {
            text: "Hi Ann".into(),
            html: Some(html),
            ..Default::default()
        });
        assert_eq!(saved.body.text, "Hi Ann");
        assert!(!saved.body.rich.is_plain());
        let quoted = saved.quoted.unwrap();
        assert_eq!(quoted.attribution, "On Monday, Bob wrote:");
        assert_eq!(quoted.block, "On Monday, Bob wrote:\n> Old text");
        assert!(quoted.html.contains("<i>text</i>") && !quoted.html.contains("onclick"));
    }

    #[test]
    fn a_plain_draft_comes_back_as_its_text() {
        let saved = saved(&Draft {
            text: "one\n\ntwo\n".into(),
            ..Default::default()
        });
        assert_eq!(saved.body.text, "one\n\ntwo");
        assert!(saved.body.rich.is_plain() && saved.quoted.is_none());
    }

    #[test]
    fn only_known_or_embedded_pictures_come_back() {
        let images = [("a@x".to_string(), "image/png".to_string(), b"no".to_vec())];
        assert!(
            image_of("cid:a@x", &images, 1 << 20).is_none(),
            "not a picture"
        );
        assert!(image_of("cid:b@x", &images, 1 << 20).is_none());
        assert!(image_of("https://x.test/a.png", &images, 1 << 20).is_none());
        assert!(image_of("data:image/png,zz", &images, 1 << 20).is_none());
        let gif = "data:image/gif;base64,R0lGODlhAQABAIAAAAAAAP///yH5BAEAAAAALAAAAAABAAEAAAIBRAA7";
        assert_eq!(
            image_of(gif, &images, 1 << 20).unwrap().mime_type,
            "image/gif"
        );
    }

    #[test]
    fn recipients_and_thread_are_kept() {
        let parsed = ParsedMessage {
            subject: "S".into(),
            bcc: vec![Address::new(None::<String>, "b@x.test")],
            in_reply_to: Some("orig@x".into()),
            ..Default::default()
        };
        let draft = saved_draft(&parsed, "me@x.test");
        assert_eq!(draft.from.email, "me@x.test");
        assert_eq!(draft.bcc[0].email, "b@x.test");
        assert_eq!(draft.in_reply_to.as_deref(), Some("orig@x"));
    }
}
