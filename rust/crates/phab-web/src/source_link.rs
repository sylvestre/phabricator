//! `DifferentialSourceLinkifier` (Bug 2099207): the `http://` and
//! `https://` URLs of a rendered source line, as links.
//!
//! The line is escaped HTML as the highlighter renders it (text and
//! balanced tags); only the text outside the tags changes. PHP's pattern
//! works on bytes, and so does this.

use crate::diff_html::escape;

/// The entities which end a URL, after the `&` (`lt`, `gt`, `quot`,
/// `#0*39`, `#x0*27`, `apos`, then `;`), case-insensitively like the rest
/// of PHP's pattern.
fn ends_url(entity: &[u8]) -> bool {
    let lower: Vec<u8> = entity.iter().map(u8::to_ascii_lowercase).collect();
    let named = ["lt;", "gt;", "quot;", "apos;"]
        .iter()
        .any(|name| lower.starts_with(name.as_bytes()));
    if named {
        return true;
    }
    let numeric = |rest: &[u8], value: &[u8]| {
        let zeros = rest.iter().take_while(|byte| **byte == b'0').count();
        rest[zeros..].starts_with(value)
    };
    match lower.strip_prefix(b"#x") {
        Some(rest) => numeric(rest, b"27;"),
        None => lower
            .strip_prefix(b"#")
            .is_some_and(|rest| numeric(rest, b"39;")),
    }
}

/// The length of the URL characters at the start of `bytes`: PHP's
/// `[^\x00-\x20\x7F<>"'&\xC2\xE2]`, an `&` which doesn't start one of the
/// entities [`ends_url()`] names, and the lead bytes of NBSP and ZWS when
/// they don't start those characters.
fn url_length(bytes: &[u8]) -> usize {
    let mut index = 0;
    while let Some(&byte) = bytes.get(index) {
        let rest = &bytes[index + 1..];
        let allowed = match byte {
            0x00..=0x20 | 0x7f | b'<' | b'>' | b'"' | b'\'' => false,
            b'&' => !ends_url(rest),
            0xc2 => rest.first() != Some(&0xa0),
            0xe2 => !rest.starts_with(&[0x80, 0x8b]),
            _ => true,
        };
        if !allowed {
            break;
        }
        index += 1;
    }
    index
}

/// `\w` without Unicode: ASCII letters, digits and `_`.
fn is_word(byte: u8) -> bool {
    byte.is_ascii_alphanumeric() || byte == b'_'
}

/// The length of `http://` or `https://` at the start of `bytes`, in any
/// case.
fn scheme_length(bytes: &[u8]) -> Option<usize> {
    let lower = |length: usize| {
        bytes
            .get(..length)
            .map(<[u8]>::to_ascii_lowercase)
            .unwrap_or_default()
    };
    if lower(8) == b"https://" {
        Some(8)
    } else if lower(7) == b"http://" {
        Some(7)
    } else {
        None
    }
}

/// The character of the entity `&<name>;` which
/// `htmlspecialchars_decode()` decodes: the named entities of the special
/// characters, and their numeric ones.
fn special_char(name: &str) -> Option<char> {
    let named = match name {
        "amp" => Some('&'),
        "quot" => Some('"'),
        "apos" => Some('\''),
        "lt" => Some('<'),
        "gt" => Some('>'),
        _ => None,
    };
    if named.is_some() {
        return named;
    }
    let number = name.strip_prefix('#')?;
    let (digits, radix) = match number.strip_prefix(['x', 'X']) {
        Some(hex) => (hex, 16),
        None => (number, 10),
    };
    if digits.is_empty() || !digits.chars().all(|digit| digit.is_digit(radix)) {
        return None;
    }
    match u32::from_str_radix(digits, radix).ok()? {
        34 => Some('"'),
        38 => Some('&'),
        39 => Some('\''),
        60 => Some('<'),
        62 => Some('>'),
        _ => None,
    }
}

/// `htmlspecialchars_decode($text, ENT_QUOTES | ENT_HTML5)`.
fn decode_special_chars(text: &str) -> String {
    let mut decoded = String::with_capacity(text.len());
    let mut rest = text;
    while let Some(start) = rest.find('&') {
        decoded.push_str(&rest[..start]);
        rest = &rest[start..];
        let entity = rest
            .find(';')
            .and_then(|end| special_char(&rest[1..end]).map(|character| (character, end + 1)));
        let (character, length) = entity.unwrap_or(('&', 1));
        decoded.push(character);
        rest = &rest[length..];
    }
    decoded.push_str(rest);
    decoded
}

/// Whether `new PhutilURI($uri)` has a domain: `parse_url()`'s host, which
/// PHP refuses unless it looks like a host name, of a URI which isn't one
/// of the ambiguous ones `PhutilURI` rejects.
fn has_domain(uri: &str) -> bool {
    let Some((_, rest)) = uri.split_once("://") else {
        return false;
    };
    // `(^[^/:]*://[^/]*[#?].*:)`: an exception, so no link.
    let authority_part = rest.split('/').next().unwrap_or_default();
    if let Some(mark) = authority_part.find(['#', '?'])
        && rest[mark..].contains(':')
    {
        return false;
    }
    let authority = &rest[..rest.find(['/', '?', '#']).unwrap_or(rest.len())];
    let host_port = authority
        .rsplit_once('@')
        .map_or(authority, |(_, host)| host);
    let host = match host_port.rsplit_once(':') {
        Some((host, port)) => {
            // `strtol()` of at most 5 characters: leading digits, within
            // the port range.
            let digits: String = port.chars().take_while(char::is_ascii_digit).collect();
            let valid = port.is_empty()
                || (port.len() <= 5
                    && !digits.is_empty()
                    && digits.parse::<u32>().is_ok_and(|port| port <= 65_535));
            if !valid {
                return false;
            }
            host
        }
        None => host_port,
    };
    // `^[a-zA-Z0-9]+[a-zA-Z0-9\.\-]*\z`.
    host.bytes()
        .next()
        .is_some_and(|byte| byte.is_ascii_alphanumeric())
        && host
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || byte == b'.' || byte == b'-')
}

/// `renderLink()`: the link of the escaped URL `escaped`, its trailing
/// punctuation and unbalanced closing paren left out, or the text as it is
/// when the URL has no domain.
fn render_link(escaped: &str) -> String {
    let raw = decode_special_chars(escaped);
    let mut end = raw.trim_end_matches([';', ',', '.', ':', '!', '?']).len();
    let mut tail = raw[end..].to_owned();
    if raw[..end].ends_with(')') && !raw[..end].contains('(') {
        tail.insert(0, ')');
        end -= 1;
    }
    let raw = &raw[..end];
    if !has_domain(raw) {
        return escaped.to_owned();
    }
    let raw = escape(raw);
    format!(
        "<a href=\"{raw}\" class=\"differential-source-link\" target=\"_blank\" \
         rel=\"noreferrer noopener\">{raw}</a>{}",
        escape(&tail)
    )
}

/// The URLs of a text segment (outside tags), as links.
fn linkify_text(text: &str, html: &mut String) {
    let bytes = text.as_bytes();
    let mut copied = 0;
    let mut index = 0;
    while index < bytes.len() {
        let after_word = index > 0 && is_word(bytes[index - 1]);
        let found = (!after_word)
            .then(|| scheme_length(&bytes[index..]))
            .flatten()
            .map(|scheme| (scheme, url_length(&bytes[index + scheme..])))
            .filter(|(_, length)| *length > 0);
        let Some((scheme, length)) = found else {
            index += 1;
            continue;
        };
        let end = index + scheme + length;
        // The URL ends before a byte which can't be in one, or at the
        // end: always at a character boundary.
        html.push_str(&text[copied..index]);
        html.push_str(&render_link(&text[index..end]));
        copied = end;
        index = end;
    }
    html.push_str(&text[copied..]);
}

/// `linkifyLine()`: the URLs of the rendered line `html` outside its tags
/// (`<[^>]*>`), as links.
pub(crate) fn linkify_line(html: &str) -> String {
    if !html.contains("://") {
        return html.to_owned();
    }
    let mut linked = String::with_capacity(html.len());
    let mut rest = html;
    loop {
        let tag = rest
            .find('<')
            .and_then(|start| rest[start..].find('>').map(|end| (start, start + end + 1)));
        let Some((start, end)) = tag else {
            linkify_text(rest, &mut linked);
            return linked;
        };
        linkify_text(&rest[..start], &mut linked);
        linked.push_str(&rest[start..end]);
        rest = &rest[end..];
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn link(href: &str) -> String {
        format!(
            "<a href=\"{href}\" class=\"differential-source-link\" target=\"_blank\" \
             rel=\"noreferrer noopener\">{href}</a>"
        )
    }

    /// `DifferentialSourceLinkifierTestCase::testLinkifyLine()`.
    #[test]
    fn links_like_php() {
        let cases = [
            ("", String::new()),
            ("foo", "foo".to_owned()),
            ("a://b", "a://b".to_owned()),
            (
                "// see https://example.com/spec",
                format!("// see {}", link("https://example.com/spec")),
            ),
            ("http://example.com", link("http://example.com")),
            ("HTTPS://EXAMPLE.COM/", link("HTTPS://EXAMPLE.COM/")),
            (
                "<span class=\"c1\"># https://x.example/a</span>",
                format!(
                    "<span class=\"c1\"># {}</span>",
                    link("https://x.example/a")
                ),
            ),
            (
                "<span title=\"https://x.example/\">y</span>",
                "<span title=\"https://x.example/\">y</span>".to_owned(),
            ),
            (
                "<span>https://x.example/a</span><span>b</span>",
                format!("<span>{}</span><span>b</span>", link("https://x.example/a")),
            ),
            (
                "https://x.example/?a=1&amp;b=2",
                link("https://x.example/?a=1&amp;b=2"),
            ),
            (
                "&quot;https://x.example/z&quot;",
                format!("&quot;{}&quot;", link("https://x.example/z")),
            ),
            (
                "&#39;https://x.example/z&#39;",
                format!("&#39;{}&#39;", link("https://x.example/z")),
            ),
            (
                "&lt;https://x.example/z&gt;",
                format!("&lt;{}&gt;", link("https://x.example/z")),
            ),
            (
                "(see https://x.example/z).",
                format!("(see {}).", link("https://x.example/z")),
            ),
            (
                "See https://x.example/z.",
                format!("See {}.", link("https://x.example/z")),
            ),
            (
                "https://x.example/z, and",
                format!("{}, and", link("https://x.example/z")),
            ),
            (
                "https://x.example/z:",
                format!("{}:", link("https://x.example/z")),
            ),
            (
                "https://en.wikipedia.org/wiki/A_(b)",
                link("https://en.wikipedia.org/wiki/A_(b)"),
            ),
            ("https://x.example/#frag", link("https://x.example/#frag")),
            ("javascript://alert(1)", "javascript://alert(1)".to_owned()),
            ("ftp://x.example/", "ftp://x.example/".to_owned()),
            ("data://text/html", "data://text/html".to_owned()),
            ("xhttps://x.example/", "xhttps://x.example/".to_owned()),
            ("https://", "https://".to_owned()),
            ("https:///path", "https:///path".to_owned()),
            (
                "https://a.example https://b.example",
                format!(
                    "{} {}",
                    link("https://a.example"),
                    link("https://b.example")
                ),
            ),
        ];
        for (input, expected) in cases {
            assert_eq!(linkify_line(input), expected, "{input}");
        }
    }

    /// `testLinkifySuspiciousCharacters()`.
    #[test]
    fn stops_at_suspicious_characters() {
        let url = "https://x.example/a";
        for stop in [
            "\u{0}", "\u{1}", "\u{1b}", "\u{1f}", "\t", "\u{7f}", "\u{a0}", "\u{200b}",
        ] {
            assert_eq!(
                linkify_line(&format!("{url}{stop}b")),
                format!("{}{stop}b", link(url)),
                "{stop:?}"
            );
        }
        for keep in ["\u{e9}", "\u{a7}", "\u{2013}", "\u{2603}"] {
            let input = format!("{url}{keep}b");
            assert_eq!(linkify_line(&input), link(&input), "{keep:?}");
        }
    }

    /// What PHP's linkifier answers for other lines (checked against PHP).
    #[test]
    fn decodes_and_checks_like_php() {
        let cases = [
            (
                "x https://a.example/b&#38;c",
                "x <a href=\"https://a.example/b&amp;c\" class=\"differential-source-link\" \
                 target=\"_blank\" rel=\"noreferrer noopener\">https://a.example/b&amp;c</a>",
            ),
            (
                "https://a.example/&amp;amp;",
                "<a href=\"https://a.example/&amp;amp\" class=\"differential-source-link\" \
                 target=\"_blank\" rel=\"noreferrer noopener\">https://a.example/&amp;amp</a>;",
            ),
            (
                "http://a.example/))",
                "<a href=\"http://a.example/)\" class=\"differential-source-link\" \
                 target=\"_blank\" rel=\"noreferrer noopener\">http://a.example/)</a>)",
            ),
            (
                "https://a.example/&nbsp;x",
                "<a href=\"https://a.example/&amp;nbsp;x\" class=\"differential-source-link\" \
                 target=\"_blank\" rel=\"noreferrer noopener\">https://a.example/&amp;nbsp;x</a>",
            ),
            (
                "https://a.example/&LT;x",
                "<a href=\"https://a.example/\" class=\"differential-source-link\" \
                 target=\"_blank\" rel=\"noreferrer noopener\">https://a.example/</a>&LT;x",
            ),
            (
                "https://a.example/&#0039;x",
                "<a href=\"https://a.example/\" class=\"differential-source-link\" \
                 target=\"_blank\" rel=\"noreferrer noopener\">https://a.example/</a>&#0039;x",
            ),
            ("_https://a.example/", "_https://a.example/"),
            (
                "\u{e9}https://a.example/",
                "\u{e9}<a href=\"https://a.example/\" class=\"differential-source-link\" \
                 target=\"_blank\" rel=\"noreferrer noopener\">https://a.example/</a>",
            ),
            (
                "a<b https://x.example/ c",
                "a<b <a href=\"https://x.example/\" class=\"differential-source-link\" \
                 target=\"_blank\" rel=\"noreferrer noopener\">https://x.example/</a> c",
            ),
            (
                "https://x:8a/",
                "<a href=\"https://x:8a/\" class=\"differential-source-link\" \
                 target=\"_blank\" rel=\"noreferrer noopener\">https://x:8a/</a>",
            ),
        ];
        for (input, expected) in cases {
            assert_eq!(linkify_line(input), expected, "{input}");
        }
        for unlinked in [
            "https://a:b/x",
            "https://a:99999/x",
            "https://-x/",
            "https://x?a:b",
            "https://x_y.example/",
            "https://x#a:b",
        ] {
            assert_eq!(linkify_line(unlinked), unlinked);
        }
        for domain in [
            "https://u@h@x.example/y",
            "https://x.example:8080/a",
            "https://a:/x",
        ] {
            assert!(has_domain(domain), "{domain}");
        }
    }
}
