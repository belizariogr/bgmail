//! One-click unsubscribe (RFC 8058).

use std::time::Duration;

use mail_core::unsubscribe::ONE_CLICK_BODY;
use mail_core::{RemoteError, RemoteErrorKind};

use crate::http;

const TIMEOUT: Duration = Duration::from_secs(20);

/// Asks the list at `url` to take the address off it. No cookies go along, nor anything
/// about the user: the address itself says whose subscription it is.
pub fn one_click(url: &str) -> Result<(), RemoteError> {
    let response = http::post_form(url, &[ONE_CLICK_BODY], TIMEOUT)?;
    if (200..300).contains(&response.status) {
        Ok(())
    } else {
        Err(RemoteError::new(
            RemoteErrorKind::Other,
            format!("HTTP {}", response.status),
        ))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::http::test_server;

    #[test]
    fn posts_the_one_click_form_and_reads_the_status() {
        let (base, log) = test_server::serve(|request| match request.target.as_str() {
            "/ok" => (200, String::new()),
            _ => (410, String::new()),
        });
        one_click(&format!("{base}/ok")).unwrap();
        let request = log.lock().unwrap()[0].clone();
        assert_eq!(request.method, "POST");
        assert_eq!(request.body, "List-Unsubscribe=One-Click");
        assert_eq!(
            one_click(&format!("{base}/gone")).unwrap_err().message,
            "HTTP 410"
        );
    }
}
