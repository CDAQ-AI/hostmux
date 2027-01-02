//! The answers file: everything setup asks, so that it asks nothing.
//!
//! It holds no key. It names the file or the variable that each is read from. No
//! message repeats what the file holds, because a key may have been pasted there.

use std::collections::{BTreeMap, BTreeSet};

use crate::adapter;
use crate::engine::host::{Found, Look};
use crate::machine::Gpu;
use crate::names::MachineKind;
use crate::recipe::list::{Entry, Kind, State};
use crate::recipe::{
    Advanced, Amount, Choice, Choices, KeySource, Kit, ListingChoice, Priority, Recipe, TWO_WATCHED,
};
use crate::secret::Secret;
use crate::yaml::{self, Node, Wrong};

/// The version of the file's format.
pub const FORMAT: &str = "1";

/// The fields of the file.
pub const FIELDS: &[&str] = &[
    "format",
    "marketplaces",
    "prices",
    "priority",
    "rehearse",
    "installer_may_report",
    "look_for_newer_version",
    "accept_risks",
    "accept_installs",
];

/// Reads the answers for this kit.
///
/// # Errors
///
/// Says what is wrong, and on which line, and never what is there.
pub fn read(text: &str, kit: &Kit) -> Result<Choices, Wrong> {
    let root = yaml::read(text)?;
    let file = root.known("the answers file", FIELDS)?;
    let format = file.need("format")?;
    if format.text("`format`")? != FORMAT {
        return Err(format.wrong(format!("this build reads format {FORMAT}")));
    }
    let mut choices = Choices::default();
    let marketplaces = file.need("marketplaces")?;
    for (name, node) in marketplaces.fields("`marketplaces`")? {
        let entry = kit.entry(name).ok_or_else(|| {
            let names = kit
                .marketplaces
                .iter()
                .filter(|it| it.state == State::Ready);
            let names: Vec<&str> = names.map(|entry| entry.name.as_str()).collect();
            node.wrong(format!(
                "this is not a marketplace of the list, which has {}",
                names.join(", ")
            ))
        })?;
        // One that this build was made without is refused with what else it lacks.
        if entry.state != State::Ready && !kit.left_out.contains(name) {
            return Err(node.wrong(cannot_choose(entry)));
        }
        choices
            .chosen
            .insert(name.clone(), choice(entry, kit.recipe(name), node)?);
    }
    if let Some(prices) = file.get("prices") {
        for (model, price) in prices.fields("`prices`")? {
            let price = price_of(price)?;
            choices.prices.insert(model.trim().to_owned(), price);
        }
    }
    if let Some(priority) = file.get("priority") {
        choices.priority = match priority.text("`priority`")? {
            "never_displace" => Priority::NeverDisplace,
            "on_demand_first" => Priority::OnDemandFirst,
            _ => return Err(priority.wrong("`priority` is never_displace or on_demand_first")),
        };
    }
    let truth = |name: &str| {
        let field = file.get(name);
        field.map(|it| it.truth(&format!("`{name}`"))).transpose()
    };
    choices.rehearse = truth("rehearse")?;
    choices.installer_may_report = truth("installer_may_report")?;
    choices.look_for_newer_version = truth("look_for_newer_version")?;
    if let Some(risks) = file.get("accept_risks") {
        let known: BTreeSet<&str> = kit
            .marketplaces
            .iter()
            .flat_map(|entry| entry.risks.iter().map(|risk| risk.id.as_str()))
            .collect();
        for risk in risks.list("`accept_risks`")? {
            let id = risk.text("a risk")?;
            if !known.contains(id) && id != TWO_WATCHED {
                return Err(risk.wrong("this is not the id of a risk that this build knows"));
            }
            choices.accepted_risks.insert(id.to_owned());
        }
    }
    if let Some(steps) = file.get("accept_installs") {
        let known = kit.installs();
        for step in steps.list("`accept_installs`")? {
            let id = step.text("a step")?;
            // A build can lack the marketplace, which is said where it is chosen.
            let of = id.strip_prefix("install-");
            let is_theirs = of.is_some_and(|name| kit.entry(name).is_some());
            if !is_theirs && !known.iter().any(|it| it == id) {
                return Err(step.wrong(format!(
                    "this is not the name of a step that installs software, which are {}",
                    known.join(", ")
                )));
            }
            choices.accepted_installs.insert(id.to_owned());
        }
    }
    Ok(choices)
}

/// Why a marketplace of the list cannot be chosen.
#[must_use]
pub fn cannot_choose(entry: &Entry) -> String {
    let title = &entry.title;
    let reason = entry.reason.as_deref();
    match entry.state {
        State::Ready => format!("{title} can be chosen"),
        State::ComingSoon => match reason {
            Some(reason) => format!("{title} is coming soon and cannot be chosen yet: {reason}"),
            None => format!("{title} is coming soon and cannot be chosen yet"),
        },
        State::CannotShare => format!(
            "{title} cannot share a machine: {}",
            reason.unwrap_or_default()
        ),
    }
}

fn choice(entry: &Entry, recipe: Option<&dyn Recipe>, node: &Node) -> Result<Choice, Wrong> {
    let fields = node.known(
        "a marketplace",
        &[
            "listing",
            "machine",
            "ports",
            "commitments",
            "advanced",
            "keys",
        ],
    )?;
    let mut choice = Choice::default();
    if let Some(listing) = fields.get("listing") {
        choice.listing = Some(match listing.text("`listing`")? {
            "create" => ListingChoice::Create,
            "change" => ListingChoice::Change,
            "keep" => ListingChoice::Keep,
            "later" => ListingChoice::Later,
            _ => return Err(listing.wrong("`listing` is create, change, keep or later")),
        });
    }
    if let Some(node) = fields.get("machine") {
        // A build without its recipe still says of it what is true.
        let kind = adapter::machine_kind(&entry.name);
        let number = kind.typed(node.text("`machine`")?);
        choice.machine = Some(number.ok_or_else(|| node.wrong(machine(kind)))?);
    }
    if let Some(node) = fields.get("ports") {
        let range = ports(node.text("`ports`")?);
        choice.ports = Some(range.ok_or_else(|| node.wrong(PORTS))?);
    }
    if choice.listing == Some(ListingChoice::Keep) {
        for name in ["commitments", "advanced"] {
            if let Some(node) = fields.get(name) {
                return Err(node.wrong(format!(
                    "`{name}` does nothing with `listing: keep`, which leaves the listing as it is. \
                     Remove it, or write `listing: change`, which is for new values"
                )));
            }
        }
    }
    if let Some(node) = fields.get("commitments") {
        let names: Vec<&str> = entry
            .commitments
            .iter()
            .map(|it| it.name.as_str())
            .collect();
        let fields = node.known("`commitments` here", &names)?;
        for commitment in &entry.commitments {
            if let Some(node) = fields.get(&commitment.name) {
                let value = match commitment.kind {
                    Kind::Price => price_of(node)?,
                    Kind::Date => date_of(node)?,
                    Kind::Hours => {
                        let hours = hours(node.text("hours")?);
                        hours.ok_or_else(|| node.wrong(HOURS))?
                    }
                };
                choice.commitments.insert(commitment.name.clone(), value);
            }
        }
    }
    // A build without the recipe does nothing with them, and does not know them.
    if let (Some(node), Some(recipe)) = (fields.get("advanced"), recipe) {
        let known = recipe.advanced();
        let names: Vec<&str> = known.iter().map(|it| it.name).collect();
        let fields = node.known("`advanced` here", &names)?;
        for Advanced { name, kind, .. } in known {
            if let Some(node) = fields.get(name) {
                let value = amount(*kind, node.text("a value of the listing")?);
                let value = value.ok_or_else(|| node.wrong(rule(*kind)))?;
                choice.advanced.insert((*name).to_owned(), value);
            }
        }
    }
    if let Some(node) = fields.get("keys") {
        let names: Vec<&str> = entry.keys.iter().map(|it| it.name.as_str()).collect();
        let fields = node.known("`keys` here", &names)?;
        for name in names {
            if let Some(node) = fields.get(name) {
                choice.keys.insert(name.to_owned(), source(node)?);
            }
        }
    }
    Ok(choice)
}

fn source(node: &Node) -> Result<KeySource, Wrong> {
    let how = "a key is not written here. Name where it is read from, with `file` or `variable`";
    let fields = match node.fields("") {
        Ok(_) => node.known("a key", &["file", "variable"])?,
        Err(_) => return Err(node.wrong(how)),
    };
    match (fields.get("file"), fields.get("variable")) {
        (Some(node), None) => {
            let path = node.text("`file`")?;
            match path.starts_with('/') {
                true => Ok(KeySource::File(path.to_owned())),
                false => Err(node.wrong("`file` has to be the absolute path of a file")),
            }
        }
        (None, Some(node)) => {
            let name = node.text("`variable`")?;
            let is_name = |byte: u8| byte.is_ascii_alphanumeric() || byte == b'_';
            match name.bytes().all(is_name) && !name.starts_with(|c: char| c.is_ascii_digit()) {
                true => Ok(KeySource::Variable(name.to_owned())),
                false => Err(node.wrong("`variable` has to be the name of a variable")),
            }
        }
        _ => Err(node.wrong(how)),
    }
}

fn price_of(node: &Node) -> Result<String, Wrong> {
    let text = node.text("a price")?;
    price(text).ok_or_else(|| node.wrong(PRICE))
}

fn date_of(node: &Node) -> Result<String, Wrong> {
    let text = node.text("a date")?;
    date(text).ok_or_else(|| node.wrong(DATE))
}

/// What a marketplace's number for a machine looks like, or its ID.
#[must_use]
pub const fn machine(kind: MachineKind) -> &'static str {
    match kind {
        MachineKind::Number => "`machine` is the marketplace's number for this machine, above 0",
        MachineKind::Node => {
            "`machine` is the marketplace's ID for this machine, such as \
             00000000-0000-4000-8000-000000000000"
        }
    }
}

/// What a range of ports looks like.
pub const PORTS: &str = "`ports` is a range such as 40000-40200, from 1024 to 65535";

/// That range, if it is one.
#[must_use]
pub fn ports(text: &str) -> Option<(u16, u16)> {
    let (first, last) = text.trim().split_once('-')?;
    let port = |text: &str| {
        let text = text.trim();
        let is_number = !text.is_empty() && text.bytes().all(|byte| byte.is_ascii_digit());
        text.parse::<u16>()
            .ok()
            .filter(|it| is_number && *it >= 1024)
    };
    let (first, last) = (port(first)?, port(last)?);
    (first < last).then_some((first, last))
}

/// What a price looks like.
pub const PRICE: &str = "a price is dollars, such as 0.42, above 0 and below 1000";
/// What a date looks like.
pub const DATE: &str = "a date is written like 2027-03-01";
/// What a number of hours looks like.
pub const HOURS: &str = "hours are a whole number, from 1 and below 100000";

/// A number of hours, if it is one.
#[must_use]
pub fn hours(text: &str) -> Option<String> {
    let text = text.trim();
    let is_number = text.bytes().all(|byte| byte.is_ascii_digit());
    let hours = text.parse::<u32>().ok().filter(|_| is_number)?;
    (1..100_000).contains(&hours).then(|| hours.to_string())
}

/// What a value of this kind looks like.
#[must_use]
pub const fn rule(kind: Amount) -> &'static str {
    match kind {
        Amount::Dollars => "dollars, such as 0.15, from 0 and below 1000",
        Amount::Fraction => "a part of 1, such as 0.25, from 0 and below 1",
        Amount::Gigabytes => "a whole number of GB, from 0 and below 10000000",
        Amount::Switch => "0 or 1",
    }
}

/// A value of this kind as text, if it is one.
#[must_use]
pub fn amount(kind: Amount, text: &str) -> Option<String> {
    let text = text.trim();
    match kind {
        Amount::Dollars => decimal(text),
        Amount::Fraction => {
            decimal(text).filter(|text| text.parse::<f64>().is_ok_and(|part| part < 1.0))
        }
        Amount::Switch => matches!(text, "0" | "1").then(|| text.to_owned()),
        Amount::Gigabytes => {
            let is_number = text.bytes().all(|byte| byte.is_ascii_digit());
            ((1..=7).contains(&text.len()) && is_number).then(|| text.to_owned())
        }
    }
}

/// A price as text, if it is one.
#[must_use]
pub fn price(text: &str) -> Option<String> {
    decimal(text).filter(|text| text.bytes().any(|byte| matches!(byte, b'1'..=b'9')))
}

/// A number below 1000 with four digits after the point at the most.
fn decimal(text: &str) -> Option<String> {
    let text = text.trim();
    let (whole, part) = text.split_once('.').unwrap_or((text, "0"));
    let is_number = |text: &str, longest| {
        (1..=longest).contains(&text.len()) && text.bytes().all(|byte| byte.is_ascii_digit())
    };
    (is_number(whole, 3) && is_number(part, 4)).then(|| text.to_owned())
}

/// A day as text, if it is one.
#[must_use]
pub fn date(text: &str) -> Option<String> {
    let text = text.trim();
    let moment = crate::clock::Timestamp::try_from(format!("{text}T00:00:00Z"));
    moment.is_ok().then(|| text.to_owned())
}

/// What a run without questions would still have to ask.
#[must_use]
pub fn missing(kit: &Kit, choices: &Choices, gpus: &[Gpu], look: Option<&dyn Look>) -> Vec<String> {
    let mut missing = Vec::new();
    let models: BTreeSet<&str> = gpus.iter().map(|gpu| gpu.name.as_str()).collect();
    let mut creates = false;
    for entry in &kit.marketplaces {
        let Some(choice) = choices.chosen.get(&entry.name) else {
            continue;
        };
        if !kit.has_recipe(&entry.name) {
            continue;
        }
        let name = &entry.name;
        let recipe = kit.recipe(name);
        let asks = |look| recipe.is_some_and(|it| it.asks_for_ports(look).is_some());
        if choice.ports.is_none() && look.is_some_and(asks) {
            missing.push(format!("`marketplaces.{name}.ports`"));
        }
        match choice.listing {
            None => missing.push(format!("`marketplaces.{name}.listing`")),
            Some(ListingChoice::Create | ListingChoice::Change) => {
                creates = true;
                for commitment in &entry.commitments {
                    if !choice.commitments.contains_key(&commitment.name) {
                        let field = &commitment.name;
                        missing.push(format!("`marketplaces.{name}.commitments.{field}`"));
                    }
                }
            }
            Some(ListingChoice::Keep | ListingChoice::Later) => {}
        }
    }
    if creates {
        let unpriced = models
            .iter()
            .filter(|model| !choices.prices.contains_key(**model));
        missing.extend(unpriced.map(|model| format!("the price of a {model} in `prices`")));
    }
    missing
}

/// Reads a key from where the host said it is.
///
/// # Errors
///
/// Says what is wrong. It repeats neither the key nor the name of the file or
/// the variable, which may be the key.
pub fn key(
    look: &dyn Look,
    source: &KeySource,
    read: &dyn Fn(&str) -> Result<Secret, String>,
) -> Result<Secret, String> {
    let text = match source {
        KeySource::Variable(name) => look
            .variable(name)
            .ok_or("the variable that the answers file names is not set")?,
        KeySource::File(path) => {
            let failed = |why: &str| format!("the file that the answers file names: {why}");
            match look.find(path) {
                Ok(Found::File(file)) if file.mode & 0o077 != 0 => {
                    return Err(failed(
                        "others can read it, and may have. Revoke this key, make another, and \
                         `chmod 600` its file",
                    ));
                }
                Ok(Found::File(file)) => {
                    String::from_utf8(file.bytes).map_err(|_| failed("it is not text"))?
                }
                Ok(Found::Nothing) => return Err(failed("it is not there")),
                Ok(_) => return Err(failed("it is no plain file")),
                Err(error) => return Err(failed(&error.0)),
            }
        }
    };
    read(&text).map_err(|why| match source {
        KeySource::Variable(_) => format!("the variable that the answers file names: {why}"),
        KeySource::File(_) => format!("the file that the answers file names: {why}"),
    })
}

/// The names of the models with how many of each.
#[must_use]
pub fn models(gpus: &[Gpu]) -> BTreeMap<&str, usize> {
    let mut models = BTreeMap::new();
    for gpu in gpus {
        *models.entry(gpu.name.as_str()).or_insert(0) += 1;
    }
    models
}
