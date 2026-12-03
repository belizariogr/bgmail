//! `List-Unsubscribe` (RFC 2369) and its one-click form (RFC 8058).

/// How to leave a mailing list, the best way first.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Unsubscribe {
    /// A POST of [`ONE_CLICK_BODY`] to this https address does it.
    OneClick(String),
    /// A message as this `mailto:` says.
    Mail(String),
    /// A page where the user goes on.
    Page(String),
}

/// What a one-click request posts, as a form: key and value.
pub const ONE_CLICK_BODY: (&str, &str) = ("List-Unsubscribe", "One-Click");

/// The ways a message offers, best first; empty for mail that isn't from a list.
/// `headers` may go on into the body.
pub fn unsubscribe_ways(headers: &[u8]) -> Vec<Unsubscribe> {
    let Some(value) = header_value(headers, "list-unsubscribe") else {
        return Vec::new();
    };
    let one_click = header_value(headers, "list-unsubscribe-post")
        .is_some_and(|post| post.to_lowercase().contains("list-unsubscribe=one-click"));
    let mut ways: Vec<Unsubscribe> = value
        .split('<')
        .skip(1)
        .filter_map(|part| part.split_once('>'))
        // Folding may have put spaces inside.
        .map(|(uri, _)| uri.split_whitespace().collect::<String>())
        .filter_map(|uri| {
            let lower = uri.to_ascii_lowercase();
            if lower.starts_with("https://") && one_click {
                Some(Unsubscribe::OneClick(uri))
            } else if lower.starts_with("https://") || lower.starts_with("http://") {
                Some(Unsubscribe::Page(uri))
            } else if lower.starts_with("mailto:") {
                Some(Unsubscribe::Mail(uri))
            } else {
                None
            }
        })
        .collect();
    ways.sort_by_key(|way| match way {
        Unsubscribe::OneClick(_) => 0,
        Unsubscribe::Mail(_) => 1,
        Unsubscribe::Page(_) => 2,
    });
    ways
}

/// The unfolded value of the first header `name` (lowercase).
fn header_value(headers: &[u8], name: &str) -> Option<String> {
    let text = String::from_utf8_lossy(headers);
    let mut found: Option<String> = None;
    for line in text.lines() {
        if line.is_empty() {
            break;
        }
        if line.starts_with([' ', '\t']) {
            if let Some(value) = &mut found {
                value.push(' ');
                value.push_str(line.trim());
            }
            continue;
        }
        if found.is_some() {
            break;
        }
        found = line
            .split_once(':')
            .filter(|(key, _)| key.trim().eq_ignore_ascii_case(name))
            .map(|(_, value)| value.trim().to_string());
    }
    found
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_ways_to_leave_a_list_are_read_best_first() {
        let headers = b"From: a@x\r\nList-Unsubscribe: <mailto:out@x?subject=stop>,\r\n <https://x/u?\r\n id=1>\r\nList-Unsubscribe-Post: List-Unsubscribe=One-Click\r\n\r\nList-Unsubscribe: <http://body>";
        assert_eq!(
            unsubscribe_ways(headers),
            [
                Unsubscribe::OneClick("https://x/u?id=1".into()),
                Unsubscribe::Mail("mailto:out@x?subject=stop".into()),
            ]
        );
    }

    #[test]
    fn one_click_needs_https_and_its_own_header() {
        assert_eq!(
            unsubscribe_ways(b"list-unsubscribe: <https://x/u>\n\n"),
            [Unsubscribe::Page("https://x/u".into())]
        );
        let plain =
            b"List-Unsubscribe: <http://x/u>\nList-Unsubscribe-Post: List-Unsubscribe=One-Click\n";
        assert_eq!(
            unsubscribe_ways(plain),
            [Unsubscribe::Page("http://x/u".into())]
        );
    }

    #[test]
    fn other_mail_and_odd_values_offer_nothing() {
        for headers in [
            &b"Subject: hi\n\nList-Unsubscribe: <https://x>"[..],
            b"List-Unsubscribe: https://x\n",
            b"List-Unsubscribe: <javascript:alert(1)>, <file:///etc/passwd>\n",
            b"List-Unsubscribe: <https://x",
            b"",
        ] {
            assert!(unsubscribe_ways(headers).is_empty());
        }
    }
}
