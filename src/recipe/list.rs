//! The list of marketplaces, which is data: `marketplaces.yaml`.

use std::collections::BTreeSet;

use crate::names::Marketplace;
use crate::yaml::{self, Node, Wrong};

/// The version of the list's format.
const FORMAT: &str = "1";

/// Whether a host can choose a marketplace.
#[derive(Clone, Copy, Debug, PartialEq, Eq, serde::Serialize)]
#[serde(rename_all = "snake_case")]
pub enum State {
    /// It can be chosen.
    Ready,
    /// Its support is not released, or this build leaves it out.
    ComingSoon,
    /// It cannot share a machine.
    CannotShare,
}

/// What sharing can cost on a marketplace.
#[derive(Clone, Debug, PartialEq, Eq, serde::Serialize)]
pub struct Risk {
    /// Its name in the answers file.
    pub id: String,
    /// The marketplace, as people know it.
    pub marketplace: String,
    /// The text, in the marketplace's own words where it has some.
    pub says: String,
    /// Where the marketplace says so.
    pub source: Option<String>,
    /// It is one only if an on-demand renter may displace another.
    pub only_on_demand_first: bool,
}

/// A name and what the host is told about it.
#[derive(Clone, Debug, PartialEq, Eq, serde::Serialize)]
pub struct Named {
    /// The name in the answers file.
    pub name: String,
    /// What it is.
    pub says: String,
    /// Where the host revokes a key that hostmux needs only once.
    pub revoke_at: Option<String>,
}

/// What a commitment is given as.
#[derive(Clone, Copy, Debug, PartialEq, Eq, serde::Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Kind {
    /// A day, such as 2027-03-01.
    Date,
    /// Dollars.
    Price,
    /// Whole hours.
    Hours,
}

/// What a listing binds the host to.
#[derive(Clone, Debug, PartialEq, Eq, serde::Serialize)]
pub struct Commitment {
    /// The name in the answers file.
    pub name: String,
    /// What it is given as.
    pub kind: Kind,
    /// What the host is told about it.
    pub says: String,
}

/// One marketplace of the list.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Entry {
    /// Its short name.
    pub name: String,
    /// The name that people know.
    pub title: String,
    /// Said beside it.
    pub label: Option<String>,
    /// Whether it can be chosen.
    pub state: State,
    /// Why not, if it cannot.
    pub reason: Option<String>,
    /// It is chosen unless the host says otherwise.
    pub is_preselected: bool,
    /// There if its software is installed.
    pub found_by: Option<String>,
    /// Its agent needs NVIDIA's own runtime.
    pub needs_runtime: bool,
    /// The TCP ports it needs.
    pub ports: Vec<u16>,
    /// Where the host ends a listing.
    pub ends_at: String,
    /// The keys it needs.
    pub keys: Vec<Named>,
    /// What a listing binds the host to.
    pub commitments: Vec<Commitment>,
    /// What sharing can cost there.
    pub risks: Vec<Risk>,
}

/// Reads a list.
///
/// # Errors
///
/// Says what is wrong with it, and on which line.
pub fn read(text: &str) -> Result<Vec<Entry>, Wrong> {
    let root = yaml::read(text)?;
    let file = root.known("the list", &["format", "marketplaces"])?;
    let format = file.need("format")?;
    if format.text("`format`")? != FORMAT {
        return Err(format.wrong(format!("this build reads format {FORMAT}")));
    }
    let list = file.need("marketplaces")?;
    let mut names = BTreeSet::new();
    let mut risks = BTreeSet::new();
    let mut entries = Vec::new();
    for node in list.list("`marketplaces`")? {
        let entry = entry(node)?;
        if !names.insert(entry.name.clone()) {
            return Err(node.wrong("a marketplace is there twice"));
        }
        if !entry.risks.iter().all(|risk| risks.insert(risk.id.clone())) {
            return Err(node.wrong("a risk's id is there twice"));
        }
        entries.push(entry);
    }
    if entries.is_empty() {
        return Err(list.wrong("there is no marketplace"));
    }
    Ok(entries)
}

fn entry(node: &Node) -> Result<Entry, Wrong> {
    let fields = node.known(
        "a marketplace",
        &[
            "name",
            "title",
            "label",
            "state",
            "reason",
            "preselected",
            "found_by",
            "needs_runtime",
            "ports",
            "ends_at",
            "keys",
            "commitments",
            "risks",
        ],
    )?;
    let optional = |name: &str| -> Result<Option<String>, Wrong> {
        let field = fields.get(name).map(|field| field.text(name));
        Ok(field.transpose()?.map(str::to_owned))
    };
    let name = fields.need("name")?;
    let title = fields.need("title")?.text("`title`")?.to_owned();
    let name =
        Marketplace::try_from(name.text("`name`")?).map_err(|why| name.wrong(why.to_string()))?;
    let state = fields.need("state")?;
    let state = match state.text("`state`")? {
        "ready" => State::Ready,
        "coming_soon" => State::ComingSoon,
        "cannot_share" => State::CannotShare,
        _ => return Err(state.wrong("`state` is ready, coming_soon or cannot_share")),
    };
    let reason = optional("reason")?;
    if state == State::CannotShare && reason.is_none() {
        return Err(node.wrong("`reason` says why it cannot share a machine"));
    }
    let ends_at = optional("ends_at")?;
    if state == State::Ready && ends_at.is_none() {
        return Err(node.wrong("`ends_at` says where a host ends a listing"));
    }
    let list = |name: &str| fields.get(name).map_or(Ok(&[][..]), |it| it.list(name));
    let mut ports = Vec::new();
    for port in list("ports")? {
        let number = port.text("a port")?.parse();
        ports.push(number.map_err(|_| port.wrong("this is no port"))?);
    }
    let mut risks = Vec::new();
    for risk in list("risks")? {
        let fields = risk.known("a risk", &["id", "says", "source", "when"])?;
        let when = fields.get("when");
        if when.is_some_and(|when| when.text("`when`") != Ok("on_demand_first")) {
            return Err(risk.wrong("`when` is on_demand_first or left out"));
        }
        let source = fields.get("source").map(|it| it.text("`source`"));
        risks.push(Risk {
            id: fields.need("id")?.text("`id`")?.to_owned(),
            marketplace: title.clone(),
            says: fields.need("says")?.text("`says`")?.to_owned(),
            source: source.transpose()?.map(str::to_owned),
            only_on_demand_first: when.is_some(),
        });
    }
    let mut keys = Vec::new();
    for key in list("keys")? {
        let fields = key.known("a key", &["name", "says", "revoke_at"])?;
        keys.push(Named {
            name: fields.need("name")?.text("`name`")?.to_owned(),
            says: fields.need("says")?.text("`says`")?.to_owned(),
            revoke_at: match fields.get("revoke_at") {
                Some(place) => Some(place.text("`revoke_at`")?.to_owned()),
                None => None,
            },
        });
    }
    let mut commitments = Vec::new();
    for commitment in list("commitments")? {
        let fields = commitment.known("a commitment", &["name", "kind", "says"])?;
        commitments.push(Commitment {
            name: fields.need("name")?.text("`name`")?.to_owned(),
            kind: match fields.need("kind")?.text("`kind`")? {
                "date" => Kind::Date,
                "price" => Kind::Price,
                "hours" => Kind::Hours,
                _ => return Err(commitment.wrong("`kind` is date, price or hours")),
            },
            says: fields.need("says")?.text("`says`")?.to_owned(),
        });
    }
    let truth = |name: &str| fields.get(name).map_or(Ok(false), |it| it.truth(name));
    Ok(Entry {
        name: name.to_string(),
        label: optional("label")?,
        state,
        reason,
        found_by: optional("found_by")?,
        is_preselected: truth("preselected")?,
        needs_runtime: truth("needs_runtime")?,
        ports,
        ends_at: ends_at.unwrap_or_default(),
        keys,
        commitments,
        risks,
        title,
    })
}
