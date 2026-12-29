//! One entry in Docker's configuration, put in and taken out as text.
//!
//! The file is someone else's. Reading it and writing it anew would lose its
//! layout and the order of its fields, so only the entry's own text is added.
//! What comes out is compared, as data, with what it should be before anybody
//! writes it.

use std::ops::Range;

use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

/// The field of Docker's configuration that names its runtimes.
const TABLE: &str = "runtimes";

/// A runtime's entry, and how it was put in.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Entry {
    /// The runtime's name.
    pub name: String,
    /// Its program.
    pub program: String,
    /// The text that was put in.
    pub text: String,
    /// There was no file before.
    pub made_file: bool,
    /// The file named no runtimes before.
    pub made_table: bool,
}

impl Entry {
    fn value(&self) -> Value {
        json!({ "path": self.program })
    }
}

/// How a file stands to an entry.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Standing {
    /// The runtime is there, with this program and nothing else.
    There,
    /// The name is there with something else behind it.
    Different,
    /// It is not there.
    Absent,
}

/// A field of an object: its name, where it starts and where its value is.
struct Member {
    name: String,
    start: usize,
    value: Range<usize>,
}

/// The end of the string that starts at `at`.
fn end_of_string(bytes: &[u8], at: usize) -> usize {
    let mut at = at + 1;
    while bytes[at] != b'"' {
        at += if bytes[at] == b'\\' { 2 } else { 1 };
    }
    at + 1
}

fn end_of_value(bytes: &[u8], start: usize) -> usize {
    let mut at = start;
    let mut depth = 0;
    loop {
        match bytes[at] {
            b'"' => at = end_of_string(bytes, at) - 1,
            b'{' | b'[' => depth += 1,
            b'}' | b']' if depth > 0 => depth -= 1,
            // The end of what a number or a word is in.
            b',' | b'}' | b']' | b' ' | b'\t' | b'\r' | b'\n' if depth == 0 => return at,
            _ => {}
        }
        at += 1;
        let is_whole = matches!(bytes[start], b'"' | b'{' | b'[');
        if is_whole && depth == 0 {
            return at;
        }
    }
}

fn after_space(bytes: &[u8], mut at: usize) -> usize {
    while bytes[at].is_ascii_whitespace() {
        at += 1;
    }
    at
}

/// The fields of the object that starts at `open`, in a text that is known to be
/// JSON.
fn members(text: &str, open: usize) -> Vec<Member> {
    let bytes = text.as_bytes();
    let mut found = Vec::new();
    let mut at = after_space(bytes, open + 1);
    while bytes[at] != b'}' {
        let start = at;
        let end = end_of_string(bytes, start);
        let colon = after_space(bytes, end);
        let value = after_space(bytes, colon + 1);
        let value = value..end_of_value(bytes, value);
        at = after_space(bytes, value.end);
        if bytes[at] == b',' {
            at = after_space(bytes, at + 1);
        }
        found.push(Member {
            name: serde_json::from_str(&text[start..end]).unwrap_or_default(),
            start,
            value,
        });
    }
    found
}

/// The configuration as text and data, once it is known to be understood.
struct Configuration<'a> {
    text: &'a str,
    data: Value,
    /// Where the runtimes' object starts.
    table: Option<usize>,
}

fn read(text: &str) -> Result<Configuration<'_>, String> {
    let data: Value = serde_json::from_str(text).map_err(|error| {
        format!(
            "it is not JSON (line {}, column {})",
            error.line(),
            error.column()
        )
    })?;
    if !data.is_object() {
        return Err("it is not a JSON object".to_owned());
    }
    let open = text.find('{').unwrap_or_default();
    let twice = |members: &[Member]| {
        let mut names: Vec<&str> = members.iter().map(|it| it.name.as_str()).collect();
        names.sort_unstable();
        names.windows(2).any(|pair| pair[0] == pair[1])
    };
    let fields = members(text, open);
    let table = fields.iter().find(|field| field.name == TABLE);
    let table = match (table, data.get(TABLE)) {
        (Some(table), Some(Value::Object(_))) => Some(table.value.start),
        (None, None) => None,
        _ => return Err(format!("its `{TABLE}` is not a JSON object")),
    };
    if twice(&fields) || table.is_some_and(|open| twice(&members(text, open))) {
        return Err("it has one field twice".to_owned());
    }
    Ok(Configuration { text, data, table })
}

/// Whether a configuration names runtimes at all, be it none.
pub(super) fn has_table(text: &str) -> bool {
    read(text).is_ok_and(|configuration| configuration.table.is_some())
}

/// The names of the runtimes in a configuration.
///
/// # Errors
///
/// Says why the configuration cannot be understood, and not what it holds.
pub fn runtimes(text: Option<&str>) -> Result<Vec<String>, String> {
    let Some(text) = text else {
        return Ok(Vec::new());
    };
    let data = read(text)?.data;
    let table = data.get(TABLE).and_then(Value::as_object);
    Ok(table.into_iter().flatten().map(|it| it.0.clone()).collect())
}

/// Whether a runtime is in a configuration.
///
/// # Errors
///
/// Says why the configuration cannot be understood, and not what it holds.
pub fn standing(text: Option<&str>, name: &str, program: &str) -> Result<Standing, String> {
    let Some(text) = text else {
        return Ok(Standing::Absent);
    };
    let configuration = read(text)?;
    Ok(match configuration.data[TABLE].get(name) {
        None => Standing::Absent,
        Some(value) => {
            // Other tools write the empty list of arguments out.
            let written_out = json!({ "path": program, "runtimeArgs": [] });
            match *value == json!({ "path": program }) || *value == written_out {
                true => Standing::There,
                false => Standing::Different,
            }
        }
    })
}

/// Puts a runtime into a configuration, and says how. The runtime is not there.
///
/// # Errors
///
/// Says why the configuration cannot be understood, and not what it holds.
pub fn put_in(text: Option<&str>, name: &str, program: &str) -> Result<(String, Entry), String> {
    let row = format!(
        "{}: {{\n            \"path\": {}\n        }}",
        json!(name),
        json!(program)
    );
    let mut entry = Entry {
        name: name.to_owned(),
        program: program.to_owned(),
        text: String::new(),
        made_file: text.is_none(),
        made_table: false,
    };
    let configuration = read(text.unwrap_or("{\n}\n"))?;
    let text = configuration.text;
    let open = match configuration.table {
        Some(open) => {
            entry.text = format!("\n        {row}");
            open
        }
        None => {
            entry.made_table = true;
            entry.text = format!("\n    \"{TABLE}\": {{\n        {row}\n    }}");
            text.find('{').unwrap_or_default()
        }
    };
    if !members(text, open).is_empty() {
        entry.text.push(',');
    }
    let new = format!("{}{}{}", &text[..=open], entry.text, &text[open + 1..]);
    let mut expected = configuration.data;
    expected[TABLE][name] = entry.value();
    match serde_json::from_str::<Value>(&new) {
        Ok(data) if data == expected => Ok((new, entry)),
        _ => Err("an entry cannot be added to it safely".to_owned()),
    }
}

/// How an entry that hostmux does not take out goes. Nobody has looked which containers need it.
const BY_HAND: &str = "By hand: once no container was made with it, take the entry out, then \
                       `systemctl reload docker`";

/// What is left of a configuration without an entry.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Without {
    /// It was not there.
    Same,
    /// The text to put in place.
    Text(String),
    /// Nothing but what setup made, so the file goes.
    Nothing,
}

/// Takes an entry out of a configuration that may have changed since.
///
/// # Errors
///
/// Says why it has to stay.
pub fn take_out(text: &str, entry: &Entry) -> Result<Without, String> {
    let configuration = read(text)
        .map_err(|why| format!("{why}. Put that right in the file, and uninstall again"))?;
    match standing(Some(text), &entry.name, &entry.program)? {
        Standing::Absent => return Ok(Without::Same),
        Standing::Different => return Err(format!("the entry was changed since. {BY_HAND}")),
        Standing::There => {}
    }
    if configuration.data["default-runtime"] == json!(entry.name) {
        return Err(format!(
            "its `default-runtime` names {}, and Docker refuses the file if that is not there. \
             Name another one first",
            entry.name
        ));
    }
    let mut expected = configuration.data.clone();
    let mut is_empty = false;
    if let Some(table) = expected[TABLE].as_object_mut() {
        table.remove(&entry.name);
        is_empty = table.is_empty();
    }
    let drops_table = entry.made_table && is_empty;
    if drops_table {
        if let Some(fields) = expected.as_object_mut() {
            fields.remove(TABLE);
        }
    }
    if entry.made_file && expected == json!({}) {
        return Ok(Without::Nothing);
    }

    // As it was put in, if nobody touched it: that gives the old file back.
    let mut candidates = Vec::new();
    if text.matches(&entry.text).count() == 1 {
        candidates.push(text.replacen(&entry.text, "", 1));
    }
    let top = text.find('{').unwrap_or_default();
    let (open, name) = match configuration.table {
        Some(open) if !drops_table => (open, entry.name.as_str()),
        _ => (top, TABLE),
    };
    let fields = members(text, open);
    if let Some(at) = fields.iter().position(|field| field.name == name) {
        // With the comma after it, or the one before it if it is the last.
        let (start, end) = match (fields.get(at + 1), at.checked_sub(1)) {
            (Some(next), _) => (fields[at].start, next.start),
            (None, Some(before)) => (fields[before].value.end, fields[at].value.end),
            (None, None) => (fields[at].start, fields[at].value.end),
        };
        candidates.push(format!("{}{}", &text[..start], &text[end..]));
    }
    candidates
        .into_iter()
        .find(|text| serde_json::from_str::<Value>(text).is_ok_and(|data| data == expected))
        .map(Without::Text)
        .ok_or_else(|| format!("the entry cannot be taken out safely. {BY_HAND}"))
}
