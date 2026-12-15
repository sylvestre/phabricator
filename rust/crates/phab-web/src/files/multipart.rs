//! `multipart/form-data` bodies, as PHP reads them into `$_POST` and
//! `$_FILES`, for the plain cases browsers send: parts with a
//! `Content-Disposition: form-data` header, a `name`, and for files a
//! `filename`. Anything else (transfer encodings, names PHP would decode
//! or cut, nested parts) is `None`, so the request goes to PHP.

/// An uploaded file (`$_FILES[...]`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Upload {
    /// The client's file name; empty when no file was chosen
    /// (`UPLOAD_ERR_NO_FILE`).
    pub(crate) filename: String,
    pub(crate) data: Vec<u8>,
}

/// A parsed body: the fields, in order, and the files by field name.
#[derive(Debug, Default, PartialEq, Eq)]
pub(crate) struct Form {
    pub(crate) fields: Vec<(String, String)>,
    pub(crate) files: Vec<(String, Upload)>,
}

impl Form {
    /// `getStr()` of `$_POST`: the last value of a name.
    pub(crate) fn str(&self, name: &str) -> Option<&str> {
        self.fields
            .iter()
            .rev()
            .find(|(key, _)| key == name)
            .map(|(_, value)| value.as_str())
    }

    /// The file field `name`, when it is there once.
    pub(crate) fn file(&self, name: &str) -> Option<&Upload> {
        let mut found = self.files.iter().filter(|(key, _)| key == name);
        let first = found.next().map(|(_, upload)| upload);
        if found.next().is_some() {
            return None;
        }
        first
    }
}

/// The boundary of a `multipart/form-data` content type.
pub(crate) fn boundary(content_type: &str) -> Option<&str> {
    let (kind, parameters) = content_type.split_once(';')?;
    if !kind.trim().eq_ignore_ascii_case("multipart/form-data") {
        return None;
    }
    parameters.split(';').find_map(|parameter| {
        let (key, value) = parameter.trim().split_once('=')?;
        if !key.eq_ignore_ascii_case("boundary") {
            return None;
        }
        let value = value
            .strip_prefix('"')
            .and_then(|value| value.strip_suffix('"'))
            .unwrap_or(value);
        (!value.is_empty()).then_some(value)
    })
}

fn find(haystack: &[u8], needle: &[u8]) -> Option<usize> {
    haystack
        .windows(needle.len())
        .position(|window| window == needle)
}

/// A parameter PHP would read differently.
struct Unusual;

/// A quoted parameter of `Content-Disposition`, without escapes; with
/// `brackets`, the `[` and `]` of PHP's array names are kept.
fn quoted<'a>(disposition: &'a str, key: &str, brackets: bool) -> Result<Option<&'a str>, Unusual> {
    for parameter in disposition.split(';').skip(1) {
        let (name, value) = parameter.trim().split_once('=').ok_or(Unusual)?;
        if name != key {
            continue;
        }
        let value = value
            .strip_prefix('"')
            .and_then(|value| value.strip_suffix('"'))
            .ok_or(Unusual)?;
        if value.contains(['"', '\\', '%']) || (!brackets && value.contains(['[', ']'])) {
            return Err(Unusual);
        }
        return Ok(Some(value));
    }
    Ok(None)
}

/// Parses `body`; `None` for what isn't plain.
pub(crate) fn parse(body: &[u8], boundary: &str) -> Option<Form> {
    parse_names(body, boundary, false)
}

/// [`parse()`], keeping the names of fields which are PHP arrays (like
/// `key[0]`) as they are, for a caller which reads them as PHP's
/// `$_POST` does (files with such names are still `None`).
pub(crate) fn parse_with_array_names(body: &[u8], boundary: &str) -> Option<Form> {
    parse_names(body, boundary, true)
}

fn parse_names(body: &[u8], boundary: &str, brackets: bool) -> Option<Form> {
    let delimiter = format!("--{boundary}");
    let start = find(body, delimiter.as_bytes())?;
    let mut rest = &body[start + delimiter.len()..];
    let mut form = Form::default();
    let separator = format!("\r\n--{boundary}");
    loop {
        if rest.starts_with(b"--") {
            return Some(form);
        }
        rest = rest.strip_prefix(b"\r\n")?;
        let end = find(rest, separator.as_bytes())?;
        let part = &rest[..end];
        rest = &rest[end + separator.len()..];
        let header_end = find(part, b"\r\n\r\n")?;
        let headers = std::str::from_utf8(&part[..header_end]).ok()?;
        let content = &part[header_end + 4..];
        let mut disposition = None;
        for line in headers.split("\r\n") {
            let (name, value) = line.split_once(':')?;
            match name.trim().to_ascii_lowercase().as_str() {
                "content-disposition" => disposition = Some(value.trim()),
                "content-type" => {}
                _ => return None,
            }
        }
        let disposition = disposition?;
        if !disposition
            .split(';')
            .next()
            .is_some_and(|kind| kind.trim().eq_ignore_ascii_case("form-data"))
        {
            return None;
        }
        let name = quoted(disposition, "name", brackets).ok()??;
        if name.is_empty() {
            return None;
        }
        match quoted(disposition, "filename", false).ok()? {
            Some(filename) => {
                if filename.contains('/') || name.contains(['[', ']']) {
                    return None;
                }
                form.files.push((
                    name.to_owned(),
                    Upload {
                        filename: filename.to_owned(),
                        data: content.to_vec(),
                    },
                ));
            }
            None => form
                .fields
                .push((name.to_owned(), String::from_utf8(content.to_vec()).ok()?)),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn array_names_are_kept_for_callers_which_read_them() {
        let body =
            b"--XyZ\r\nContent-Disposition: form-data; name=\"repo[0]\"\r\n\r\nPHID-REPO-a\r\n\
            --XyZ\r\nContent-Disposition: form-data; name=\"diff\"\r\n\r\n--- a\r\n+++ b\r\n\
            --XyZ--\r\n";
        assert_eq!(parse(body, "XyZ"), None);
        let form = parse_with_array_names(body, "XyZ").unwrap();
        assert_eq!(form.str("repo[0]"), Some("PHID-REPO-a"));
        assert_eq!(form.str("diff"), Some("--- a\r\n+++ b"));
        let file =
            b"--XyZ\r\nContent-Disposition: form-data; name=\"f[]\"; filename=\"a\"\r\n\r\nx\r\n\
            --XyZ--\r\n";
        assert_eq!(parse_with_array_names(file, "XyZ"), None);
    }

    #[test]
    fn plain_forms_are_parsed() {
        let body = b"--XyZ\r\nContent-Disposition: form-data; name=\"name\"\r\n\r\nnotes\r\n\
            --XyZ\r\nContent-Disposition: form-data; name=\"file\"; filename=\"a.txt\"\r\n\
            Content-Type: text/plain\r\n\r\nline\r\n\r\n--XyZ--\r\n";
        let form = parse(body, "XyZ").unwrap();
        assert_eq!(form.str("name"), Some("notes"));
        assert_eq!(
            form.file("file"),
            Some(&Upload {
                filename: "a.txt".to_owned(),
                data: b"line\r\n".to_vec()
            })
        );
        assert_eq!(
            boundary("multipart/form-data; boundary=\"XyZ\""),
            Some("XyZ")
        );
        assert_eq!(boundary("text/plain"), None);
    }

    #[test]
    fn unusual_parts_are_left_to_php() {
        let encoded = b"--b\r\nContent-Disposition: form-data; name=\"x\"\r\n\
            Content-Transfer-Encoding: base64\r\n\r\neA==\r\n--b--\r\n";
        assert_eq!(parse(encoded, "b"), None);
        let array = b"--b\r\nContent-Disposition: form-data; name=\"x[]\"\r\n\r\n1\r\n--b--\r\n";
        assert_eq!(parse(array, "b"), None);
        let path = b"--b\r\nContent-Disposition: form-data; name=\"f\"; filename=\"a/b\"\r\n\r\n\
            1\r\n--b--\r\n";
        assert_eq!(parse(path, "b"), None);
    }
}
