//! The remote of an observed Git repository, as the pull engine reaches
//! it: `getRemoteURIObject()` and `getRemoteURIEnvelope()` (the URI as it
//! is: repository credentials went with Passphrase, Bug 2077950), the time
//! limit of the commands (`getEffectiveCopyTimeLimit()`), and the commands
//! themselves (`getRemoteCommandFuture()`, [`crate::git::exec_remote()`]).
//!
//! Ported: `file://` URIs (and absolute paths), `http://`, `https://` and
//! `git://`, with a host and port `PhutilURI` prints back as they are.
//! Left to PHP: SSH (`ssh://`, `user@host:path`), other protocols, URIs
//! with credentials, a query or a fragment, or which `PhutilURI` would
//! print differently.
//!
//! PHP doesn't check `security.outbound-blacklist` for repository remotes,
//! and neither does this.

use std::path::Path;
use std::time::Duration;

use serde_json::Value;

use crate::git::Output;
use crate::import::ImportError;
use crate::import::repository::ImportRepository;

/// `getDefaultCopyTimeLimit()`: 15 minutes.
const DEFAULT_COPY_TIME_LIMIT: u64 = 15 * 60;

/// What PHP prints instead of the remote URI (`%P`).
const MASK: &str = "********";

/// A remote URI as `PhutilURI` parses it, which prints back to the same
/// string.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RemoteUri {
    /// The protocol (`file`, `http`, `https`, `git`).
    pub protocol: String,
    domain: String,
    port: Option<String>,
    path: String,
}

/// The host check of `PhutilURI`: no host may start with `.` or `-`.
fn is_php_host(host: &str) -> bool {
    let mut bytes = host.bytes();
    bytes
        .next()
        .is_some_and(|first| first.is_ascii_alphanumeric())
        && bytes.all(|byte| byte.is_ascii_alphanumeric() || byte == b'.' || byte == b'-')
}

impl RemoteUri {
    /// `getRemoteURIObject()` of the `remote-uri` detail: an absolute path
    /// is a `file://` URI.
    pub fn parse(raw: &str) -> Result<Self, ImportError> {
        let unusual = || ImportError::unsupported("an unusual remote URI");
        if raw.is_empty() {
            return Err(ImportError::unsupported(
                "a repository without a remote URI",
            ));
        }
        let uri = if raw.starts_with('/') {
            format!("file://{raw}")
        } else {
            raw.to_owned()
        };
        if uri
            .chars()
            .any(|character| character.is_control() || character.is_whitespace())
            || uri.contains(['?', '#'])
        {
            return Err(unusual());
        }
        let Some((protocol, rest)) = uri.split_once("://") else {
            // `user@host:path`: SSH.
            return Err(ImportError::unsupported(
                "a remote which uses SSH or no known protocol",
            ));
        };
        if !matches!(protocol, "file" | "http" | "https" | "git") {
            return Err(ImportError::unsupported(
                "a remote which uses SSH or no known protocol",
            ));
        }
        let (authority, path) = rest
            .find('/')
            .map_or((rest, ""), |slash| (&rest[..slash], &rest[slash..]));
        if authority.contains(['@', '[', ']', '%', '\\']) {
            // Credentials in the URI, IPv6 or encoded hosts.
            return Err(unusual());
        }
        let (domain, port) = match authority.rsplit_once(':') {
            Some((domain, port)) => {
                // `parse_url()` reads the port as an integer.
                let canonical = port
                    .parse::<u16>()
                    .ok()
                    .filter(|number| *number > 0 && number.to_string() == port);
                if canonical.is_none() {
                    return Err(unusual());
                }
                (domain, Some(port.to_owned()))
            }
            None => (authority, None),
        };
        if protocol == "file" {
            if !domain.is_empty() || port.is_some() || path.is_empty() {
                return Err(unusual());
            }
        } else if !is_php_host(domain) {
            return Err(unusual());
        }
        Ok(Self {
            protocol: protocol.to_owned(),
            domain: domain.to_owned(),
            port,
            path: path.to_owned(),
        })
    }

    /// Whether the protocol is `http` or `https`.
    pub fn is_http(&self) -> bool {
        matches!(self.protocol.as_str(), "http" | "https")
    }
}

impl std::fmt::Display for RemoteUri {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        let port = self
            .port
            .as_deref()
            .map(|port| format!(":{port}"))
            .unwrap_or_default();
        write!(
            formatter,
            "{}://{}{port}{}",
            self.protocol, self.domain, self.path
        )
    }
}

/// The URI the commands get (`getRemoteURIEnvelope()`).
#[derive(Clone, PartialEq, Eq)]
pub struct Remote {
    /// The URI, as the commands get it.
    envelope: String,
    /// The parsed URI.
    uri: RemoteUri,
}

impl std::fmt::Debug for Remote {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter
            .debug_struct("Remote")
            .field("uri", &self.uri.to_string())
            .finish_non_exhaustive()
    }
}

impl Remote {
    /// The working copy at `path` as the remote of `git ls-remote`
    /// (`new PhutilOpaqueEnvelope($path)`).
    pub fn local(path: &str) -> Self {
        Self {
            envelope: path.to_owned(),
            uri: RemoteUri {
                protocol: "file".to_owned(),
                domain: String::new(),
                port: None,
                path: path.to_owned(),
            },
        }
    }

    /// The URI to give Git (`openEnvelope()`).
    pub fn envelope(&self) -> &str {
        &self.envelope
    }

    /// The parsed URI.
    pub fn uri(&self) -> &RemoteUri {
        &self.uri
    }
}

/// The remote URI of `repository`, checked; see [`RemoteUri::parse()`].
pub fn remote_uri(repository: &ImportRepository) -> Result<RemoteUri, ImportError> {
    match repository.detail("remote-uri") {
        Some(Value::String(raw)) => RemoteUri::parse(raw),
        None | Some(Value::Null) => RemoteUri::parse(""),
        Some(_) => Err(ImportError::unsupported("an unusual remote URI")),
    }
}

/// `getRemoteURIEnvelope()`: the remote URI.
pub fn load(repository: &ImportRepository) -> Result<Remote, ImportError> {
    let uri = remote_uri(repository)?;
    Ok(Remote {
        envelope: uri.to_string(),
        uri,
    })
}

/// `getEffectiveCopyTimeLimit()`: `limit.copy`, or 15 minutes.
pub fn copy_time_limit(repository: &ImportRepository) -> Duration {
    let limit = match repository.detail("limit.copy") {
        Some(Value::Number(number)) => number.as_u64(),
        Some(Value::String(text)) => text.parse::<u64>().ok(),
        _ => None,
    };
    Duration::from_secs(
        limit
            .filter(|limit| *limit > 0)
            .unwrap_or(DEFAULT_COPY_TIME_LIMIT),
    )
}

/// `execxRemoteCommand()` / `getRemoteCommandFuture()->resolvex()`:
/// `git <argv>` in `cwd`; a failure or a timeout is
/// [`ImportError::Failed`] with PHP's `CommandException` message. The
/// first `literals` arguments are the literal words of PHP's format
/// string, shown as `shown` (PHP runs `ft`, Mozilla's alias of `fetch`);
/// the others are shown quoted, the remote's URI as `********` (`%P`).
pub async fn execx(
    remote: &Remote,
    (shown, literals): (&str, usize),
    argv: Vec<String>,
    cwd: &Path,
    timeout: Duration,
) -> Result<Output, ImportError> {
    let mut command = format!("git {shown}");
    for argument in argv.iter().skip(literals) {
        command.push(' ');
        if argument == remote.envelope() {
            command.push_str(&escape_shell_arg(MASK));
        } else {
            command.push_str(&escape_shell_arg(argument));
        }
    }
    let output = crate::git::exec_remote(argv, cwd, timeout).await?;
    let Some(output) = output else {
        return Err(ImportError::Failed(format!(
            "Command killed by timeout after {} seconds.",
            timeout.as_secs()
        )));
    };
    if !output.success() {
        let code = output.status.unwrap_or(-1);
        let message = command_exception(
            &format!("Command failed with error #{code}!"),
            &command,
            &output.stdout,
            &output.stderr,
        );
        return Err(ImportError::Failed(message));
    }
    Ok(output)
}

/// `escapeshellarg()`.
fn escape_shell_arg(argument: &str) -> String {
    format!("'{}'", argument.replace('\'', "'\\''"))
}

/// `CommandException`'s message: the message, the command, its output
/// and its errors, each summarized.
fn command_exception(message: &str, command: &str, stdout: &[u8], stderr: &[u8]) -> String {
    [
        summarize(message.as_bytes()),
        "COMMAND".to_owned(),
        summarize(command.as_bytes()),
        String::new(),
        "STDOUT".to_owned(),
        summarize(stdout),
        String::new(),
        "STDERR".to_owned(),
        summarize(stderr),
    ]
    .join("\n")
}

/// `CommandException::summarize()`: `(empty)`, or the first 1000 bytes
/// when it saves more than the notice, credentials censored
/// (`phutil_censor_credentials()`).
fn summarize(text: &[u8]) -> String {
    const LIMIT: usize = 1000;
    if text.is_empty() {
        return "(empty)".to_owned();
    }
    let mut bytes = text.to_vec();
    if bytes.len() > LIMIT {
        let cut = bytes.len() - LIMIT;
        let suffix = format!(
            "... ({} more byte(s)) ...",
            crate::merge_check::number(cut as u64)
        );
        if cut > suffix.len() {
            bytes.truncate(LIMIT);
            bytes.extend_from_slice(suffix.as_bytes());
        }
    }
    let text = String::from_utf8_lossy(&bytes);
    censor_credentials(&text)
}

/// `phutil_censor_credentials()`: what follows `://` up to an `@` (or the
/// end), with no `/`, `@` or whitespace, becomes `********`.
fn censor_credentials(text: &str) -> String {
    let mut out = String::new();
    let mut rest = text;
    while let Some(index) = rest.find("://") {
        out.push_str(&rest[..index + 3]);
        rest = &rest[index + 3..];
        let end = rest
            .find(|character: char| {
                character == '/' || character == '@' || character.is_whitespace()
            })
            .unwrap_or(rest.len());
        let at_end = end == rest.len() || rest[end..].starts_with('@');
        if end > 0 && at_end {
            out.push_str(MASK);
            rest = &rest[end..];
        }
    }
    out.push_str(rest);
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn command_exceptions_read_as_php_writes_them() {
        assert_eq!(
            command_exception(
                "Command failed with error #128!",
                "git ls-remote '********' 'refs/*'",
                b"",
                b"fatal: repository 'http://h/x/' not found\n",
            ),
            "Command failed with error #128!\nCOMMAND\ngit ls-remote '********' 'refs/*'\n\n\
             STDOUT\n(empty)\n\nSTDERR\nfatal: repository 'http://h/x/' not found\n"
        );
        assert_eq!(
            censor_credentials("https://u:p@h/x"),
            "https://********@h/x"
        );
        assert_eq!(censor_credentials("see https://h/x"), "see https://h/x");
        assert_eq!(censor_credentials("a://b"), "a://********");
        assert_eq!(escape_shell_arg("it's"), "'it'\\''s'");
        let long = vec![b'a'; 1100];
        assert_eq!(
            summarize(&long),
            format!("{}... (100 more byte(s)) ...", "a".repeat(1000))
        );
    }

    fn parse(raw: &str) -> Result<String, ()> {
        RemoteUri::parse(raw)
            .map(|uri| uri.to_string())
            .map_err(|_| ())
    }

    #[test]
    fn reads_uris_as_phutil_uri_prints_them() {
        assert_eq!(parse("/var/repo/2"), Ok("file:///var/repo/2".to_owned()));
        assert_eq!(
            parse("file:///var/repo/2/"),
            Ok("file:///var/repo/2/".to_owned())
        );
        assert_eq!(
            parse("https://github.com/mozilla/x.git"),
            Ok("https://github.com/mozilla/x.git".to_owned())
        );
        assert_eq!(
            parse("http://git.test:8080/a%20b"),
            Ok("http://git.test:8080/a%20b".to_owned())
        );
        assert_eq!(parse("git://git.test/x"), Ok("git://git.test/x".to_owned()));
        assert_eq!(parse("https://git.test"), Ok("https://git.test".to_owned()));
        for unusual in [
            "",
            "git@github.com:mozilla/x.git",
            "ssh://git@github.com/x",
            "svn+ssh://x/y",
            "HTTPS://git.test/x",
            "https://user:pass@git.test/x",
            "https://git.test/x?y=1",
            "https://git.test/x#y",
            "https://-x.test/x",
            "https://.x.test/x",
            "https://[::1]/x",
            "https://git.test:080/x",
            "https://git.test:/x",
            "https://git.test:99999/x",
            "file://host/x",
            "file://",
            "https://git.test/a b",
            " https://git.test/x",
        ] {
            assert_eq!(parse(unusual), Err(()), "{unusual}");
        }
    }
}
