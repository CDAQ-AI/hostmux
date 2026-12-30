//! HTML that is built and never pasted together.
//!
//! Text goes in through [`From`], which escapes it. The names of elements and attributes are in
//! the code. So nothing that was typed, read or answered by a marketplace can become markup.

use std::fmt::Write;

/// A piece of a page.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub(super) struct Html(String);

impl Html {
    /// A drawing of ours, as it is.
    pub(super) const fn as_it_is(text: &'static str) -> StaticHtml {
        StaticHtml(text)
    }

    pub(super) fn into_text(self) -> String {
        self.0
    }
}

/// Markup that is in the code.
#[derive(Clone, Copy)]
pub(super) struct StaticHtml(&'static str);

impl From<StaticHtml> for Html {
    fn from(markup: StaticHtml) -> Self {
        Self(markup.0.to_owned())
    }
}

fn escape(text: &str, into: &mut String) {
    for c in text.chars() {
        match c {
            '&' => into.push_str("&amp;"),
            '<' => into.push_str("&lt;"),
            '>' => into.push_str("&gt;"),
            '"' => into.push_str("&quot;"),
            '\'' => into.push_str("&#39;"),
            c => into.push(c),
        }
    }
}

impl From<&str> for Html {
    fn from(text: &str) -> Self {
        let mut html = String::with_capacity(text.len());
        escape(text, &mut html);
        Self(html)
    }
}

impl From<&String> for Html {
    fn from(text: &String) -> Self {
        Self::from(text.as_str())
    }
}

impl From<String> for Html {
    fn from(text: String) -> Self {
        Self::from(text.as_str())
    }
}

impl From<Option<Html>> for Html {
    fn from(piece: Option<Html>) -> Self {
        piece.unwrap_or_default()
    }
}

impl From<Vec<Html>> for Html {
    fn from(pieces: Vec<Html>) -> Self {
        pieces.into_iter().collect()
    }
}

impl<const N: usize> From<[Html; N]> for Html {
    fn from(pieces: [Html; N]) -> Self {
        pieces.into_iter().collect()
    }
}

impl FromIterator<Html> for Html {
    fn from_iter<T: IntoIterator<Item = Html>>(pieces: T) -> Self {
        Self(pieces.into_iter().map(|piece| piece.0).collect())
    }
}

/// An attribute with its value.
pub(super) type Attribute<'a> = (&'static str, &'a str);

/// An attribute that is there or is not, such as `checked`.
pub(super) const fn when(name: &'static str, is_there: bool) -> Attribute<'static> {
    match is_there {
        true => (name, ""),
        false => ("", ""),
    }
}

fn open(name: &str, attributes: &[Attribute<'_>]) -> String {
    let mut html = format!("<{name}");
    for (attribute, value) in attributes.iter().filter(|(name, _)| !name.is_empty()) {
        let _ = write!(html, " {attribute}=\"");
        escape(value, &mut html);
        html.push('"');
    }
    html.push('>');
    html
}

/// An element with what is in it.
pub(super) fn el(
    name: &'static str,
    attributes: &[Attribute<'_>],
    inside: impl Into<Html>,
) -> Html {
    let mut html = open(name, attributes);
    html.push_str(&inside.into().0);
    let _ = write!(html, "</{name}>");
    Html(html)
}

/// An element that has nothing in it and no end, such as `input`.
pub(super) fn void(name: &'static str, attributes: &[Attribute<'_>]) -> Html {
    Html(open(name, attributes))
}
