//! `PhutilRemarkupBlockStorage`: rules replace what they render with tokens
//! (`\x01<n>Z`), so later rules can't match inside it, and the tokens are
//! expanded at the end.

use crate::markup::Markup;
use crate::preg::{self, Pattern};

/// The byte which starts a token.
pub const MAGIC_BYTE: u8 = 0x01;

/// The byte around the PHID in the `data-meta` of the hovercards of
/// `phui_tags` mentions. PHP numbers the metadata of a tag when
/// `restore()` renders it, in the order the tags were stored: `restore()`
/// numbers each mark in that order (`\x02<n>:PHID-...\x02`), for the
/// caller to replace with the metadata IDs. Icons (`PHUIIconView`) are
/// marked `\x02icon\x02`: their metadata is empty.
pub const META_MARK: u8 = 0x02;

/// The prefix of the marks of the `PHUITagView`s object rules render in
/// `didMarkupText()` with `phui_tags`: `\x02object<n>:PHID-...\x02`, `<n>`
/// counting the tags of a text in the order PHP renders them, before
/// `restore()` renders the mentions. `restore()` leaves them alone.
pub const OBJECT_MARK: &str = "object";

static TOKEN: Pattern = Pattern::new(r"\x01\d+Z");
static META: Pattern = Pattern::new(r"\x02((?:PHID-|icon)[^\x02:]*)\x02");

/// The marks of the hovercards of the tags whose icon renders first
/// (`PHUITagView::getTagContent()` before `javelin_tag()` numbers the
/// tag's metadata): `\x02~PHID-...\x02`, numbered after the other marks
/// of the same stored value, without the engine's context object (handle
/// tags: project tags, links to objects), and `\x02^PHID-...\x02`, with
/// it (mentions of users who can't see the context object).
static LATE_META: Pattern = Pattern::new(r"\x02([~^]PHID-[^\x02:]*)\x02");

/// The stored values, in the order they were stored.
#[derive(Debug, Default, Clone)]
pub struct BlockStorage {
    entries: Vec<Markup>,
}

impl BlockStorage {
    /// `store()`: keeps `value` and returns its token.
    pub fn store(&mut self, value: Markup) -> Vec<u8> {
        self.entries.push(value);
        format!("\x01{}Z", self.entries.len()).into_bytes()
    }

    /// `overwrite()`.
    pub fn overwrite(&mut self, key: &[u8], value: Markup) {
        if let Some(entry) = token_index(key).and_then(|index| self.entries.get_mut(index)) {
            *entry = value;
        }
    }

    /// `restore()`: expands every token of `corpus`. In HTML mode, text is
    /// escaped first and the result is safe HTML.
    ///
    /// # Panics
    ///
    /// If a token refers to a value stored after the one containing it,
    /// which rules never do (PHP throws too).
    pub fn restore(&self, corpus: &Markup, text_mode: bool) -> Markup {
        let mut expanded: Vec<Vec<u8>> = Vec::with_capacity(self.entries.len());
        let prepare = |value: &Markup| {
            if text_mode {
                value.as_bytes().to_vec()
            } else {
                value.escape()
            }
        };
        let mut metas = 0;
        let mut number = |content: Vec<u8>| {
            if !content.contains(&META_MARK) {
                return content;
            }
            let mut mark = |groups: &preg::Groups<'_>| {
                metas += 1;
                [
                    format!("\x02{metas}:").as_bytes(),
                    groups.get(1),
                    &[META_MARK],
                ]
                .concat()
            };
            let content = preg::replace_callback(&META, &content, &mut mark);
            preg::replace_callback(&LATE_META, &content, &mut mark)
        };
        for value in &self.entries {
            let content = expand(&number(prepare(value)), &expanded);
            expanded.push(content);
        }
        let output = expand(&number(prepare(corpus)), &expanded);
        if text_mode {
            Markup::Text(output)
        } else {
            Markup::Html(output).into_safe()
        }
    }
}

/// Where the value of a token is: tokens are numbered from 1 in the order
/// they are stored.
fn token_index(key: &[u8]) -> Option<usize> {
    let digits = key.strip_prefix(&[MAGIC_BYTE])?.strip_suffix(b"Z")?;
    if digits.starts_with(b"0") {
        return None;
    }
    let number: usize = std::str::from_utf8(digits).ok()?.parse().ok()?;
    number.checked_sub(1)
}

/// Replaces the tokens of `content` with the values expanded so far.
fn expand(content: &[u8], expanded: &[Vec<u8>]) -> Vec<u8> {
    if !content.contains(&MAGIC_BYTE) {
        return content.to_vec();
    }
    preg::replace_callback(&TOKEN, content, |groups| {
        let key = groups.get(0);
        token_index(key)
            .and_then(|index| expanded.get(index))
            .cloned()
            .unwrap_or_else(|| {
                panic!(
                    "token {:?} is not stored before the value using it",
                    String::from_utf8_lossy(key)
                )
            })
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn tokens_expand_inside_tokens() {
        let mut storage = BlockStorage::default();
        let inner = storage.store(Markup::html("<a>x</a>"));
        let mut outer = b"<em>".to_vec();
        outer.extend_from_slice(&inner);
        outer.extend_from_slice(b"</em>");
        let outer = storage.store(Markup::html(outer));
        let mut corpus = b"1 < 2 ".to_vec();
        corpus.extend_from_slice(&outer);
        assert_eq!(
            storage.restore(&Markup::text(corpus), false).as_bytes(),
            b"1 &lt; 2 <em><a>x</a></em>"
        );
    }
}
