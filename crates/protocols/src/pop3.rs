//! POP3 client (RFC 1939, STLS, SASL XOAUTH2) implementing [`mail_core::PopRemote`].
//!
//! `UIDL` is required: without it a message couldn't be told from one already
//! downloaded. Cancelling shuts the socket down, as in [`crate::imap_remote`].

use std::collections::HashMap;
use std::io::{BufRead, BufReader, Write};
use std::net::TcpStream;

use base64::Engine as _;
use mail_core::{
    CancelGuard, CancelToken, PopMessage, PopRemote, RemoteError, RemoteErrorKind, RemoteResult,
    Security, ServerConfig,
};

use crate::connector::Secret;
use crate::imap_remote::ImapStream;
use crate::tls::{self, ConnectOptions};

/// Longest single-line answer, and longest line of a listing.
const MAX_LINE: u64 = 8 * 1024;
/// Largest message taken: a server can't fill the memory.
const MAX_MESSAGE_BYTES: usize = 512 * 1024 * 1024;

/// An authenticated POP3 session.
pub struct Pop3Remote {
    stream: BufReader<ImapStream>,
    cancel: CancelToken,
    _cancel_hook: CancelGuard,
}

impl std::fmt::Debug for Pop3Remote {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Pop3Remote").finish_non_exhaustive()
    }
}

impl Pop3Remote {
    /// Connects (TLS / STLS / plain per `server.security`) and logs in with `USER`/`PASS`
    /// or `AUTH XOAUTH2`.
    pub fn connect(
        server: &ServerConfig,
        username: &str,
        secret: &Secret,
        options: ConnectOptions,
        cancel: &CancelToken,
    ) -> RemoteResult<Self> {
        if cancel.is_cancelled() {
            return Err(RemoteError::new(RemoteErrorKind::Cancelled, "cancelled"));
        }
        let mut tcp = tls::connect_tcp(&server.host, server.port)?;
        let hook_socket = tcp.try_clone().map_err(tls::io_error)?;
        let hook = cancel.on_cancel(move || tls::shutdown(&hook_socket));
        let stream = open_stream(&mut tcp, server, options).map_err(|error| {
            if cancel.is_cancelled() {
                RemoteError::new(RemoteErrorKind::Cancelled, "cancelled")
            } else {
                error
            }
        })?;
        let mut remote = Self {
            stream: BufReader::new(stream.unwrap_or(ImapStream::Plain(tcp))),
            cancel: cancel.clone(),
            _cancel_hook: hook,
        };
        // After STLS the server doesn't greet again.
        if server.security != Security::StartTls {
            remote.status()?;
        }
        remote.login(username, secret)?;
        Ok(remote)
    }

    fn login(&mut self, username: &str, secret: &Secret) -> RemoteResult<()> {
        let refused = |error: RemoteError| match error.kind {
            RemoteErrorKind::Protocol => RemoteError::new(RemoteErrorKind::Auth, error.message),
            _ => error,
        };
        match secret {
            Secret::Password(password) => {
                self.command(&format!("USER {username}")).map_err(refused)?;
                self.command(&format!("PASS {password}")).map_err(refused)?;
            }
            Secret::AccessToken(token) => {
                let payload = crate::oauth::xoauth2_payload(username, token);
                let payload = base64::engine::general_purpose::STANDARD.encode(payload);
                // Two lines: Outlook refuses the payload on the first.
                self.send("AUTH XOAUTH2")?;
                if !self.line(MAX_LINE)?.starts_with(b"+") {
                    return Err(RemoteError::new(
                        RemoteErrorKind::Auth,
                        "XOAUTH2 not accepted by the server",
                    ));
                }
                self.send(&payload)?;
                let mut answer = self.line(MAX_LINE)?;
                if answer.starts_with(b"+ ") {
                    // The reason, as JSON; an empty line gets the final refusal.
                    self.send("")?;
                    answer = self.line(MAX_LINE)?;
                }
                check_status(&answer).map_err(refused)?;
            }
        }
        Ok(())
    }

    fn fail(&self, error: std::io::Error) -> RemoteError {
        if self.cancel.is_cancelled() {
            return RemoteError::new(RemoteErrorKind::Cancelled, "cancelled");
        }
        tls::io_error(error)
    }

    fn send(&mut self, line: &str) -> RemoteResult<()> {
        // A name or password with a line break would be commands of its own.
        if line.contains(['\r', '\n']) {
            return Err(RemoteError::new(
                RemoteErrorKind::Auth,
                "line break in the user name or password",
            ));
        }
        let line = format!("{line}\r\n");
        let stream = self.stream.get_mut();
        stream
            .write_all(line.as_bytes())
            .and_then(|()| stream.flush())
            .map_err(|error| self.fail(error))
    }

    /// One line, without its line break.
    fn line(&mut self, limit: u64) -> RemoteResult<Vec<u8>> {
        let mut line = Vec::new();
        let read = std::io::Read::take(&mut self.stream, limit).read_until(b'\n', &mut line);
        read.map_err(|error| self.fail(error))?;
        if !line.ends_with(b"\n") {
            return Err(if line.len() as u64 >= limit {
                RemoteError::new(RemoteErrorKind::TooLarge, "line too long")
            } else {
                self.fail(std::io::ErrorKind::UnexpectedEof.into())
            });
        }
        line.pop();
        if line.ends_with(b"\r") {
            line.pop();
        }
        Ok(line)
    }

    fn status(&mut self) -> RemoteResult<()> {
        let line = self.line(MAX_LINE)?;
        check_status(&line)
    }

    fn command(&mut self, command: &str) -> RemoteResult<()> {
        self.send(command)?;
        self.status()
    }

    /// The body of a multi-line answer, dots unstuffed, up to `limit` bytes.
    fn body(&mut self, limit: usize) -> RemoteResult<Vec<u8>> {
        let mut body = Vec::new();
        loop {
            let line = self.line((limit - body.len()).max(2) as u64)?;
            if line == b"." {
                return Ok(body);
            }
            body.extend_from_slice(line.strip_prefix(b".").unwrap_or(&line));
            body.extend_from_slice(b"\r\n");
            if body.len() >= limit {
                return Err(RemoteError::new(
                    RemoteErrorKind::TooLarge,
                    "message over the limit",
                ));
            }
        }
    }

    /// The `number value` lines of a listing.
    fn listing(&mut self, command: &str) -> RemoteResult<Vec<(u32, String)>> {
        self.command(command)?;
        let body = self.body(MAX_MESSAGE_BYTES)?;
        Ok(String::from_utf8_lossy(&body)
            .lines()
            .filter_map(|line| {
                let (number, value) = line.split_once(' ')?;
                Some((number.parse().ok()?, value.trim().to_string()))
            })
            .collect())
    }
}

impl PopRemote for Pop3Remote {
    fn list(&mut self) -> RemoteResult<Vec<PopMessage>> {
        let uidls = self.listing("UIDL").map_err(|error| match error.kind {
            RemoteErrorKind::Protocol => RemoteError::new(
                RemoteErrorKind::Unsupported,
                format!("the server has no UIDL: {}", error.message),
            ),
            _ => error,
        })?;
        let sizes: HashMap<u32, u64> = self
            .listing("LIST")?
            .into_iter()
            .filter_map(|(number, size)| Some((number, size.parse().ok()?)))
            .collect();
        Ok(uidls
            .into_iter()
            .map(|(number, uidl)| PopMessage {
                number,
                uidl,
                size: sizes.get(&number).copied().unwrap_or_default(),
            })
            .collect())
    }

    fn retrieve(&mut self, number: u32) -> RemoteResult<Vec<u8>> {
        self.command(&format!("RETR {number}"))?;
        self.body(MAX_MESSAGE_BYTES)
    }

    fn delete(&mut self, number: u32) -> RemoteResult<()> {
        self.command(&format!("DELE {number}"))
    }

    fn quit(&mut self) -> RemoteResult<()> {
        self.command("QUIT")
    }
}

/// The stream to talk on, TLS negotiated; `None` for a plain one.
fn open_stream(
    tcp: &mut TcpStream,
    server: &ServerConfig,
    options: ConnectOptions,
) -> RemoteResult<Option<ImapStream>> {
    match server.security {
        Security::None => return Ok(None),
        Security::StartTls => stls(tcp)?,
        Security::Tls => {}
    }
    let tcp = tcp.try_clone().map_err(tls::io_error)?;
    let stream = tls::connect_tls(tcp, &server.host, options)?;
    Ok(Some(ImapStream::Tls(Box::new(stream))))
}

/// `STLS` on a fresh plain socket; a refusal never goes on without encryption.
fn stls(tcp: &mut TcpStream) -> RemoteResult<()> {
    let greeting = tls::read_line_unbuffered(tcp).map_err(tls::io_error)?;
    check_status(greeting.trim_end().as_bytes())?;
    tcp.write_all(b"STLS\r\n").map_err(tls::io_error)?;
    let answer = tls::read_line_unbuffered(tcp).map_err(tls::io_error)?;
    check_status(answer.trim_end().as_bytes())
        .map_err(|error| RemoteError::new(RemoteErrorKind::Tls, error.message))
}

fn check_status(line: &[u8]) -> RemoteResult<()> {
    if line.starts_with(b"+OK") {
        return Ok(());
    }
    let text = String::from_utf8_lossy(line);
    let text = text.strip_prefix("-ERR").unwrap_or(&text).trim();
    // RFC 2449/3206: the mailbox is busy (another session) or the server is, not wrong.
    let busy = ["[IN-USE]", "[SYS/TEMP]", "[LOGIN-DELAY]"]
        .iter()
        .any(|code| text.to_ascii_uppercase().starts_with(code));
    let kind = if busy {
        RemoteErrorKind::Network
    } else {
        RemoteErrorKind::Protocol
    };
    Err(RemoteError::new(kind, text.to_string()))
}

#[cfg(test)]
pub(crate) mod test_server {
    //! Scripted POP3 server: each step expects a whole line and answers with a reply.

    use std::io::{BufRead, BufReader, Write};
    use std::net::TcpListener;
    use std::thread::{self, JoinHandle};
    use std::time::Duration;

    pub fn start(
        greeting: &'static str,
        steps: Vec<(&'static str, &'static str)>,
    ) -> (u16, JoinHandle<Result<(), String>>) {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let port = listener.local_addr().unwrap().port();
        let handle = thread::spawn(move || {
            let (stream, _) = listener.accept().map_err(|e| e.to_string())?;
            stream
                .set_read_timeout(Some(Duration::from_secs(30)))
                .map_err(|e| e.to_string())?;
            let mut writer = stream.try_clone().map_err(|e| e.to_string())?;
            let mut reader = BufReader::new(stream);
            let mut write =
                |text: &str| writer.write_all(text.as_bytes()).map_err(|e| e.to_string());
            write(greeting)?;
            for (expect, reply) in steps {
                let mut line = String::new();
                reader.read_line(&mut line).map_err(|e| e.to_string())?;
                let line = line.trim_end_matches("\r\n");
                if line != expect {
                    let _ = write("-ERR unexpected\r\n");
                    return Err(format!("expected {expect:?}, got {line:?}"));
                }
                write(reply)?;
            }
            // Until the client hangs up.
            let mut rest = String::new();
            while reader.read_line(&mut rest).is_ok_and(|read| read > 0) {}
            Ok(())
        });
        (port, handle)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const LOGIN: [(&str, &str); 2] = [("USER me", "+OK\r\n"), ("PASS pw", "+OK in\r\n")];

    fn server(port: u16, security: Security) -> ServerConfig {
        ServerConfig {
            host: "127.0.0.1".into(),
            port,
            security,
        }
    }

    fn connect(port: u16, secret: &Secret) -> RemoteResult<Pop3Remote> {
        Pop3Remote::connect(
            &server(port, Security::None),
            "me",
            secret,
            ConnectOptions::default(),
            &CancelToken::new(),
        )
    }

    fn password() -> Secret {
        Secret::Password("pw".into())
    }

    fn kind<T: std::fmt::Debug>(result: RemoteResult<T>) -> RemoteErrorKind {
        result.unwrap_err().kind
    }

    #[test]
    fn lists_retrieves_and_deletes() {
        let mut steps = LOGIN.to_vec();
        steps.extend([
            ("UIDL", "+OK\r\n1 a b\r\n2 x\r\nbad\r\n.\r\n"),
            ("LIST", "+OK 2 messages\r\n1 10\r\n2 20\r\n.\r\n"),
            (
                "RETR 2",
                "+OK 20 octets\r\nSubject: Hi\r\n\r\n..dot\r\n.\u{ff}\r\n.\r\n",
            ),
            ("DELE 2", "+OK\r\n"),
            ("DELE 9", "-ERR no such message\r\n"),
            ("QUIT", "+OK bye\r\n"),
        ]);
        let (port, handle) = test_server::start("+OK ready\r\n", steps);
        let mut remote = connect(port, &password()).unwrap();
        let listed = remote.list().unwrap();
        assert_eq!(listed.len(), 2);
        assert_eq!((listed[0].uidl.as_str(), listed[0].size), ("a b", 10));
        let raw = remote.retrieve(2).unwrap();
        assert_eq!(
            String::from_utf8_lossy(&raw),
            "Subject: Hi\r\n\r\n.dot\r\n\u{ff}\r\n"
        );
        remote.delete(2).unwrap();
        assert_eq!(kind(remote.delete(9)), RemoteErrorKind::Protocol);
        remote.quit().unwrap();
        drop(remote);
        handle.join().unwrap().unwrap();
    }

    #[test]
    fn a_refused_login_is_an_auth_failure_and_a_busy_mailbox_is_not() {
        for (answer, expected) in [
            ("-ERR wrong password\r\n", RemoteErrorKind::Auth),
            ("-ERR [IN-USE] locked\r\n", RemoteErrorKind::Network),
        ] {
            let steps = vec![LOGIN[0], ("PASS pw", answer)];
            let (port, handle) = test_server::start("+OK\r\n", steps);
            assert_eq!(kind(connect(port, &password())), expected);
            handle.join().unwrap().unwrap();
        }
        let (port, _handle) = test_server::start("-ERR go away\r\n", vec![]);
        assert_eq!(kind(connect(port, &password())), RemoteErrorKind::Protocol);
    }

    #[test]
    fn a_line_break_in_the_password_sends_nothing() {
        let (port, _handle) = test_server::start("+OK\r\n", vec![LOGIN[0]]);
        let secret = Secret::Password("pw\r\nDELE 1".into());
        assert_eq!(kind(connect(port, &secret)), RemoteErrorKind::Auth);
    }

    #[test]
    fn signs_in_with_a_token_in_two_lines() {
        // "user=me\x01auth=Bearer tok\x01\x01"
        let payload = "dXNlcj1tZQFhdXRoPUJlYXJlciB0b2sBAQ==";
        let token = Secret::AccessToken("tok".into());
        let steps = vec![("AUTH XOAUTH2", "+ \r\n"), (payload, "+OK\r\n")];
        let (port, handle) = test_server::start("+OK\r\n", steps);
        connect(port, &token).unwrap();
        handle.join().unwrap().unwrap();

        let refused = vec![
            ("AUTH XOAUTH2", "+\r\n"),
            (payload, "+ eyJzdGF0dXMiOiI0MDAifQ==\r\n"),
            ("", "-ERR no\r\n"),
        ];
        let (port, handle) = test_server::start("+OK\r\n", refused);
        assert_eq!(kind(connect(port, &token)), RemoteErrorKind::Auth);
        handle.join().unwrap().unwrap();

        let (port, _handle) =
            test_server::start("+OK\r\n", vec![("AUTH XOAUTH2", "-ERR unknown\r\n")]);
        assert_eq!(kind(connect(port, &token)), RemoteErrorKind::Auth);
    }

    #[test]
    fn a_server_without_uidl_or_stls_is_not_used() {
        let mut steps = LOGIN.to_vec();
        steps.push(("UIDL", "-ERR unknown\r\n"));
        let (port, _handle) = test_server::start("+OK\r\n", steps);
        let mut remote = connect(port, &password()).unwrap();
        assert_eq!(kind(remote.list()), RemoteErrorKind::Unsupported);

        let (port, _handle) = test_server::start("+OK\r\n", vec![("STLS", "-ERR no\r\n")]);
        let refused = Pop3Remote::connect(
            &server(port, Security::StartTls),
            "me",
            &password(),
            ConnectOptions::default(),
            &CancelToken::new(),
        );
        assert_eq!(kind(refused), RemoteErrorKind::Tls);
    }

    #[test]
    fn a_connection_cut_mid_message_is_an_error() {
        let mut steps = LOGIN.to_vec();
        steps.push(("RETR 1", "+OK\r\nSubject: Hi\r\n"));
        let (port, handle) = test_server::start("+OK\r\n", steps);
        let cancel = CancelToken::new();
        let mut remote = Pop3Remote::connect(
            &server(port, Security::None),
            "me",
            &password(),
            ConnectOptions::default(),
            &cancel,
        )
        .unwrap();
        let waiting = cancel.clone();
        let canceller = std::thread::spawn(move || {
            std::thread::sleep(std::time::Duration::from_millis(100));
            waiting.cancel();
        });
        assert_eq!(kind(remote.retrieve(1)), RemoteErrorKind::Cancelled);
        canceller.join().unwrap();
        drop(remote);
        handle.join().unwrap().unwrap();
        let cancelled = Pop3Remote::connect(
            &server(port, Security::None),
            "me",
            &password(),
            ConnectOptions::default(),
            &cancel,
        );
        assert_eq!(kind(cancelled), RemoteErrorKind::Cancelled);
    }

    #[test]
    fn a_body_over_the_limit_is_refused() {
        let mut steps = LOGIN.to_vec();
        steps.push(("RETR 1", "+OK\r\n0123456789\r\n0123456789\r\n.\r\n"));
        let (port, _handle) = test_server::start("+OK\r\n", steps);
        let mut remote = connect(port, &password()).unwrap();
        remote.command("RETR 1").unwrap();
        assert_eq!(kind(remote.body(16)), RemoteErrorKind::TooLarge);
    }
}
