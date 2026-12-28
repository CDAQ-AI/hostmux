//! YAML as setup reads it: the list of marketplaces and the answers file.
//!
//! Every value keeps its line and its text, so that a message can say where
//! something is wrong without repeating what is there: a key may have been
//! pasted into the wrong place. A price stays the text that the host wrote.

#[cfg(test)]
mod tests;

use yaml_rust2::parser::{Event, Parser};
use yaml_rust2::scanner::TScalarStyle;

/// The longest text that is read.
pub const LONGEST: usize = 64 * 1024;
/// How deep it may be nested.
const DEEPEST: usize = 8;

/// A value and the line it starts on.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Node {
    /// The line, counted from 1.
    pub line: usize,
    /// What it is.
    pub value: Value,
}

/// What a value is.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Value {
    /// A text as it was written, and whether it was in quotation marks.
    Text(String, bool),
    /// A list.
    List(Vec<Node>),
    /// Fields, in the order they were written.
    Fields(Vec<(String, Node)>),
}

/// What is wrong, and on which line. It never says what is there.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Wrong {
    /// The line, counted from 1.
    pub line: usize,
    /// What is wrong with it.
    pub why: String,
}

impl std::fmt::Display for Wrong {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "line {}: {}", self.line, self.why)
    }
}

impl std::error::Error for Wrong {}

/// A list or fields that are still being read.
struct Open {
    line: usize,
    value: Value,
    /// The field whose value comes next.
    field: Option<String>,
}

/// Reads one document.
///
/// # Errors
///
/// Says what hostmux does not read, and on which line.
pub fn read(text: &str) -> Result<Node, Wrong> {
    let wrong = |line: usize, why: &str| Wrong {
        line,
        why: why.to_owned(),
    };
    if text.len() > LONGEST {
        return Err(wrong(1, "the file is too large"));
    }
    let mut parser = Parser::new_from_str(text);
    let mut open: Vec<Open> = Vec::new();
    let mut root: Option<Node> = None;
    loop {
        // The parser's own message can hold a part of the text.
        let (event, mark) = parser
            .next_token()
            .map_err(|error| wrong(error.marker().line().max(1), "this is not YAML"))?;
        let line = mark.line().max(1);
        let done = match event {
            Event::StreamEnd => {
                return root.ok_or_else(|| wrong(1, "the file is empty"));
            }
            Event::Nothing | Event::StreamStart | Event::DocumentEnd => continue,
            Event::DocumentStart if root.is_none() => continue,
            Event::DocumentStart => return Err(wrong(line, "a second document starts here")),
            Event::Alias(..)
            | Event::Scalar(_, _, 1.., _)
            | Event::SequenceStart(1.., _)
            | Event::MappingStart(1.., _) => {
                return Err(wrong(line, "hostmux reads no `&` and no `*` of YAML"));
            }
            Event::Scalar(_, _, _, Some(_))
            | Event::SequenceStart(_, Some(_))
            | Event::MappingStart(_, Some(_)) => {
                return Err(wrong(line, "hostmux reads no `!` of YAML"));
            }
            Event::SequenceStart(..) | Event::MappingStart(..) => {
                if open.len() == DEEPEST {
                    return Err(wrong(line, "this is nested too deep"));
                }
                let value = match event {
                    Event::SequenceStart(..) => Value::List(Vec::new()),
                    _ => Value::Fields(Vec::new()),
                };
                open.push(Open {
                    line,
                    value,
                    field: None,
                });
                continue;
            }
            Event::SequenceEnd | Event::MappingEnd => {
                let Some(Open { line, value, .. }) = open.pop() else {
                    return Err(wrong(line, "this is not YAML"));
                };
                Node { line, value }
            }
            Event::Scalar(text, style, ..) => Node {
                line,
                value: Value::Text(text, style != TScalarStyle::Plain),
            },
        };
        match open.last_mut() {
            None => root = Some(done),
            Some(Open {
                value: Value::List(list),
                ..
            }) => list.push(done),
            Some(Open {
                value: Value::Fields(fields),
                field,
                ..
            }) => match (field.take(), done.value) {
                (Some(name), value) => fields.push((
                    name,
                    Node {
                        line: done.line,
                        value,
                    },
                )),
                (None, Value::Text(name, _)) => {
                    if fields.iter().any(|(known, _)| *known == name) {
                        return Err(wrong(line, "this field is there twice"));
                    }
                    *field = Some(name);
                }
                (None, _) => return Err(wrong(line, "a field's name has to be a text")),
            },
            Some(_) => return Err(wrong(line, "this is not YAML")),
        }
    }
}

impl Node {
    /// Says what is wrong with this value.
    #[must_use]
    pub fn wrong(&self, why: impl Into<String>) -> Wrong {
        Wrong {
            line: self.line,
            why: why.into(),
        }
    }

    /// Nothing was written after the field's name.
    fn is_empty(&self) -> bool {
        matches!(&self.value, Value::Text(text, false) if matches!(text.as_str(), "" | "~" | "null"))
    }

    /// The text of a value. `what` says what it should be.
    ///
    /// # Errors
    ///
    /// Fails for a list, for fields and for nothing.
    pub fn text(&self, what: &str) -> Result<&str, Wrong> {
        match &self.value {
            Value::Text(text, _) if !self.is_empty() && !text.trim().is_empty() => Ok(text),
            _ => Err(self.wrong(format!("{what} is missing or is no text"))),
        }
    }

    /// A yes or no.
    ///
    /// # Errors
    ///
    /// Fails for anything but `true` and `false`.
    pub fn truth(&self, what: &str) -> Result<bool, Wrong> {
        match &self.value {
            Value::Text(text, false) if text == "true" => Ok(true),
            Value::Text(text, false) if text == "false" => Ok(false),
            _ => Err(self.wrong(format!("{what} has to be true or false"))),
        }
    }

    /// The values of a list. Nothing counts as an empty one.
    ///
    /// # Errors
    ///
    /// Fails for a text and for fields.
    pub fn list(&self, what: &str) -> Result<&[Node], Wrong> {
        match &self.value {
            Value::List(list) => Ok(list),
            _ if self.is_empty() => Ok(&[]),
            _ => Err(self.wrong(format!("{what} has to be a list"))),
        }
    }

    /// The fields of a value. Nothing counts as none.
    ///
    /// # Errors
    ///
    /// Fails for a text and for a list.
    pub fn fields(&self, what: &str) -> Result<&[(String, Node)], Wrong> {
        match &self.value {
            Value::Fields(fields) => Ok(fields),
            _ if self.is_empty() => Ok(&[]),
            _ => Err(self.wrong(format!("{what} has to have fields"))),
        }
    }

    /// The fields of a value that may have these and no others.
    ///
    /// # Errors
    ///
    /// Names those that it may have, and not one that it may not.
    pub fn known(&self, what: &str, names: &[&str]) -> Result<Known<'_>, Wrong> {
        let fields = self.fields(what)?;
        let mut unknown = fields
            .iter()
            .filter(|(name, _)| !names.contains(&name.as_str()));
        if let Some((_, node)) = unknown.next() {
            let names: Vec<String> = names.iter().map(|name| format!("`{name}`")).collect();
            return Err(node.wrong(match names.as_slice() {
                [] => format!("{what} has no fields"),
                names => format!(
                    "this is not a field of {what}, which has {}",
                    names.join(", ")
                ),
            }));
        }
        Ok(Known { node: self, fields })
    }
}

/// Fields whose names are all known.
#[derive(Clone, Copy, Debug)]
pub struct Known<'a> {
    node: &'a Node,
    fields: &'a [(String, Node)],
}

impl<'a> Known<'a> {
    /// A field that may be left out.
    #[must_use]
    pub fn get(&self, name: &str) -> Option<&'a Node> {
        let mut fields = self.fields.iter();
        fields
            .find(|(known, _)| known == name)
            .map(|(_, node)| node)
    }

    /// A field that has to be there.
    ///
    /// # Errors
    ///
    /// Fails if it is not.
    pub fn need(&self, name: &str) -> Result<&'a Node, Wrong> {
        self.get(name)
            .ok_or_else(|| self.node.wrong(format!("`{name}` is missing")))
    }
}
