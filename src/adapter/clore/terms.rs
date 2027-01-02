//! A server's listing on Clore.ai, as it is read and as it is sent again.
//!
//! Clore.ai's one call for it takes the whole listing. A currency that is left out is no longer
//! accepted, and a price that is left out is gone. So hostmux sends a listing only if it
//! understood all of it, and never guesses a part.

use std::collections::{BTreeMap, BTreeSet};
use std::fmt;

use serde::{Deserialize, Serialize};
use serde_json::{Map, Value, json};

/// What a renter can pay in, by Clore.ai's names.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
pub enum Currency {
    /// Bitcoin.
    #[serde(rename = "bitcoin")]
    Bitcoin,
    /// Clore.ai's own coin.
    #[serde(rename = "CLORE-Blockchain")]
    Clore,
    /// USDT and USDC.
    #[serde(rename = "USD-Blockchain")]
    Dollar,
}

impl Currency {
    /// All of them.
    pub const ALL: [Self; 3] = [Self::Clore, Self::Dollar, Self::Bitcoin];

    /// Clore.ai's name for it.
    #[must_use]
    pub const fn name(self) -> &'static str {
        match self {
            Self::Bitcoin => "bitcoin",
            Self::Clore => "CLORE-Blockchain",
            Self::Dollar => "USD-Blockchain",
        }
    }

    /// Its name for a person.
    #[must_use]
    pub const fn unit(self) -> &'static str {
        match self {
            Self::Bitcoin => "BTC",
            Self::Clore => "CLORE",
            Self::Dollar => "USD",
        }
    }

    /// The prices for a day that Clore.ai takes.
    const fn range(self) -> (f64, f64) {
        match self {
            Self::Bitcoin => (0.000_001, 0.1),
            Self::Clore => (0.1, 5_000_000.0),
            Self::Dollar => DOLLARS,
        }
    }

    fn of(name: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|it| it.name() == name)
    }
}

/// The dollars for a day that Clore.ai takes, as a price or as what another price is made from.
const DOLLARS: (f64, f64) = (0.1, 10_000.0);
/// The hours that a rental may last at the most.
pub const LENGTHS: std::ops::RangeInclusive<u64> = 6..=3000;

/// The whole server for a day, on demand and on the spot market at the least.
#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Price {
    /// On demand.
    pub on_demand: f64,
    /// The least on the spot market.
    pub spot: f64,
}

impl Price {
    fn is_within(self, (least, most): (f64, f64)) -> bool {
        [self.on_demand, self.spot]
            .iter()
            .all(|it| (least..=most).contains(it))
    }

    /// Whether Clore.ai takes these dollars.
    #[must_use]
    pub fn can_be_sent(self) -> bool {
        self.is_within(DOLLARS)
    }

    /// Whether the two are one price but for the rounding on the way.
    fn is_near(self, other: Self) -> bool {
        let is_near = |one: f64, other: f64| (one - other).abs() <= one.abs() * 1e-6 + 1e-12;
        is_near(self.on_demand, other.on_demand) && is_near(self.spot, other.spot)
    }
}

/// What one accepted currency costs.
#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Cost {
    /// So much of that currency.
    Fixed(Price),
    /// So many dollars' worth of it. Clore.ai works the price out again every few minutes.
    InDollars(Price),
}

impl Cost {
    fn is_near(self, other: Self) -> bool {
        match (self, other) {
            (Self::Fixed(one), Self::Fixed(other))
            | (Self::InDollars(one), Self::InDollars(other)) => one.is_near(other),
            _ => false,
        }
    }
}

/// The listing.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Terms {
    /// The hours that a rental may last at the most.
    pub hours: u64,
    /// The currencies that are accepted, with the price in each.
    pub costs: BTreeMap<Currency, Cost>,
    /// Whether a rental may go on when those hours are over. It is read and compared, and not
    /// sent: Clore.ai keeps it then.
    pub renews: Option<bool>,
}

/// The parts of Clore.ai's answer that make the listing. Whatever they are, the rest of the answer
/// still says who rents.
#[derive(Clone, Debug, Default, Deserialize)]
pub(super) struct Shown {
    pricing: Option<Value>,
    spot_pricing: Option<Value>,
    mrl: Option<Value>,
    auto_renew_allowed: Option<Value>,
    autoprice: Option<Value>,
    usd_pricing: Option<Value>,
}

/// The prices that are there, without those of nothing.
fn prices(shown: &Option<Value>) -> Result<BTreeMap<String, f64>, String> {
    let unknown = || "its prices are not in a form that hostmux knows".to_owned();
    let all = match shown {
        None | Some(Value::Null) => return Ok(BTreeMap::new()),
        Some(Value::Object(all)) => all,
        Some(_) => return Err(unknown()),
    };
    let mut prices = BTreeMap::new();
    for (name, price) in all {
        let price = match price {
            Value::Null => 0.0,
            price => price.as_f64().ok_or_else(unknown)?,
        };
        if price != 0.0 {
            prices.insert(name.clone(), price);
        }
    }
    Ok(prices)
}

impl Shown {
    /// The listing, if all of it is understood.
    ///
    /// # Errors
    ///
    /// Says what is not, to be read after "hostmux cannot send this listing again: ".
    pub(super) fn terms(&self) -> Result<Terms, String> {
        let hours = self.mrl.as_ref().and_then(Value::as_u64);
        let hours = hours.filter(|it| LENGTHS.contains(it));
        let hours = hours.ok_or("Clore.ai shows no longest rental that it would take again")?;
        let in_dollars = self.in_dollars()?;
        let (pricing, on_spot) = (prices(&self.pricing)?, prices(&self.spot_pricing)?);
        if on_spot.keys().any(|name| !pricing.contains_key(name)) {
            return Err("it has a price on the spot market and none on demand".to_owned());
        }
        let renews = match &self.auto_renew_allowed {
            None | Some(Value::Null) => None,
            Some(Value::Bool(renews)) => Some(*renews),
            Some(_) => return Err("whether a rental may renew itself is not clear".to_owned()),
        };
        let mut costs = BTreeMap::new();
        for (name, price) in pricing {
            let Some(currency) = Currency::of(&name) else {
                // The dollars that the other prices are made from, which `usd_pricing` has too.
                if name == "usd" && !in_dollars.is_empty() {
                    continue;
                }
                return Err("it has a price of a kind that hostmux does not know".to_owned());
            };
            let unit = currency.unit();
            let cost = if in_dollars.contains(&currency) {
                let price = self.dollars(currency);
                let price = price.filter(|it| it.is_within(DOLLARS));
                Cost::InDollars(price.ok_or_else(|| {
                    format!("its price in {unit} follows the dollar, and the dollars do not show")
                })?)
            } else {
                let spot = on_spot.get(&name).copied();
                let price = Price {
                    on_demand: price,
                    spot: spot.unwrap_or_default(),
                };
                if !price.is_within(currency.range()) {
                    return Err(format!(
                        "its prices in {unit} are not both ones that Clore.ai would take again"
                    ));
                }
                Cost::Fixed(price)
            };
            costs.insert(currency, cost);
        }
        // Whether it is accepted does not show then, and to leave it out would end that.
        if let Some(lost) = in_dollars.iter().find(|it| !costs.contains_key(it)) {
            let unit = lost.unit();
            return Err(format!(
                "its price in {unit} follows the dollar and does not show"
            ));
        }
        if costs.is_empty() {
            return Err("it has no price".to_owned());
        }
        Ok(Terms {
            hours,
            costs,
            renews,
        })
    }

    /// The currencies whose price follows the dollar.
    fn in_dollars(&self) -> Result<BTreeSet<Currency>, String> {
        let unknown = || "its price is set in a way that hostmux does not know".to_owned();
        let mut found = BTreeSet::new();
        match &self.autoprice {
            None | Some(Value::Null | Value::Bool(false)) => {}
            Some(Value::Object(each)) => {
                for (name, how) in each {
                    match how {
                        Value::Null | Value::Bool(false) => {}
                        Value::String(how) if how == "usd" => {
                            found.insert(Currency::of(name).ok_or_else(unknown)?);
                        }
                        _ => return Err(unknown()),
                    }
                }
            }
            // The older kinds, one for the whole server. The call that sets a listing has no such thing.
            Some(_) => return Err(unknown()),
        }
        Ok(found)
    }

    fn dollars(&self, currency: Currency) -> Option<Price> {
        let price = self.usd_pricing.as_ref()?.get(currency.name())?;
        Some(Price {
            on_demand: price.get("on_demand")?.as_f64()?,
            spot: price.get("spot")?.as_f64()?,
        })
    }
}

impl Terms {
    /// Whether the two are one listing. What a price that follows the dollar comes to is no part
    /// of it.
    #[must_use]
    pub fn is_same(&self, other: &Self) -> bool {
        let is_near = |((a, one), (b, other)): ((&Currency, &Cost), (&Currency, &Cost))| {
            a == b && one.is_near(*other)
        };
        self.hours == other.hours
            && (self.renews == other.renews || self.renews.is_none() || other.renews.is_none())
            && self.costs.len() == other.costs.len()
            && self.costs.iter().zip(&other.costs).all(is_near)
    }

    /// The body that gives a server this listing, and hides it or shows it.
    pub(super) fn body(&self, name: &str, is_available: bool) -> Value {
        let mut body = Map::new();
        let mut put = |name: String, value: Value| drop(body.insert(name, value));
        put("name".to_owned(), json!(name));
        put("availability".to_owned(), json!(is_available));
        put("mrl".to_owned(), json!(self.hours));
        let (mut follows, mut dollars) = (Map::new(), Map::new());
        for currency in Currency::ALL {
            let name = currency.name();
            let cost = self.costs.get(&currency);
            put(format!("enabled-{name}"), json!(cost.is_some()));
            let price = match cost {
                Some(Cost::Fixed(price)) => Some(*price),
                // Clore.ai does not go by the price that is sent then, but wants one for bitcoin.
                Some(Cost::InDollars(price)) => {
                    follows.insert(name.to_owned(), json!("usd"));
                    dollars.insert(name.to_owned(), json!(price));
                    None
                }
                None => None,
            };
            if cost.is_some() && !follows.contains_key(name) && currency != Currency::Dollar {
                follows.insert(name.to_owned(), json!(false));
            }
            let price = match (price, currency) {
                (Some(price), _) => price,
                // It has to be there. If it ever counted, nobody would rent for too little.
                (None, Currency::Bitcoin) => Price {
                    on_demand: currency.range().1,
                    spot: currency.range().1,
                },
                (None, _) => continue,
            };
            put(format!("{name}_on_demand"), json!(price.on_demand));
            put(format!("{name}_spot"), json!(price.spot));
        }
        put("autoprice".to_owned(), Value::Object(follows));
        if !dollars.is_empty() {
            put("usd_pricing".to_owned(), Value::Object(dollars));
        }
        Value::Object(body)
    }
}

impl fmt::Display for Terms {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        for (currency, cost) in &self.costs {
            let unit = currency.unit();
            match cost {
                Cost::Fixed(it) => write!(
                    f,
                    "{} {unit} a day on demand and at least {} on the spot market, ",
                    it.on_demand, it.spot
                )?,
                Cost::InDollars(it) => write!(
                    f,
                    "{} USD a day on demand and at least {} on the spot market, paid in {unit}, ",
                    it.on_demand, it.spot
                )?,
            }
        }
        write!(f, "for {} hours at the most", self.hours)
    }
}
