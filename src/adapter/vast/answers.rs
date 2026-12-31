//! What Vast answers, as far as hostmux reads it. Whatever else an answer
//! holds is never looked at: the one to a new rental, for one, holds a key.

use serde::{Deserialize, Deserializer};
use serde_json::Value;

/// A machine is given alone, in a list or in a list with a name.
#[derive(Deserialize)]
#[serde(untagged)]
pub(super) enum Machines<T = Machine> {
    List(Vec<T>),
    Named { machines: Vec<T> },
    One(T),
}

impl<T> Machines<T> {
    pub(super) fn into_vec(self) -> Vec<T> {
        match self {
            Self::List(machines) | Self::Named { machines } => machines,
            Self::One(machine) => vec![machine],
        }
    }
}

#[derive(Clone, Copy, Deserialize)]
pub(super) struct Machine {
    pub(super) id: u64,
    pub(super) num_gpus: usize,
    /// Without a word on it, the machine counts as listed.
    pub(super) listed: Option<bool>,
}

/// The same machine as setup and `verify` read it. Vast documents none of these
/// fields: they were seen on a listed machine, so each may be missing, or be of
/// another type. One value that is not understood must not hide the others.
#[derive(Clone, Deserialize)]
pub(super) struct Listed {
    pub(super) id: u64,
    pub(super) num_gpus: usize,
    pub(super) listed: Option<bool>,
    #[serde(default, deserialize_with = "number")]
    pub(super) listed_gpu_cost: Option<f64>,
    #[serde(default, deserialize_with = "number")]
    pub(super) min_bid_price: Option<f64>,
    #[serde(default, deserialize_with = "number")]
    pub(super) end_date: Option<f64>,
    #[serde(default, deserialize_with = "number")]
    pub(super) listed_storage_cost: Option<f64>,
    #[serde(default, deserialize_with = "number")]
    pub(super) listed_inet_up_cost: Option<f64>,
    #[serde(default, deserialize_with = "number")]
    pub(super) listed_inet_down_cost: Option<f64>,
    #[serde(default, deserialize_with = "number")]
    pub(super) credit_discount_max: Option<f64>,
    #[serde(default, deserialize_with = "words")]
    pub(super) error_description: Option<String>,
    #[serde(default, deserialize_with = "words")]
    pub(super) verification: Option<String>,
}

/// A number, or none if it is anything else.
fn number<'de, D: Deserializer<'de>>(deserializer: D) -> Result<Option<f64>, D::Error> {
    Ok(Value::deserialize(deserializer)?.as_f64())
}

/// A text. Anything else is shown as it is written, so that an error is not lost.
/// What is empty in its own type says nothing, as an empty text does.
fn words<'de, D: Deserializer<'de>>(deserializer: D) -> Result<Option<String>, D::Error> {
    Ok(match Value::deserialize(deserializer)? {
        Value::Null | Value::Bool(false) => None,
        Value::String(text) => Some(text),
        Value::Number(number) if number.as_f64() == Some(0.0) => None,
        Value::Array(items) if items.is_empty() => None,
        Value::Object(fields) if fields.is_empty() => None,
        other => Some(other.to_string()),
    })
}

#[derive(Deserialize)]
pub(super) struct Contracts {
    pub(super) contracts: Vec<Contract>,
    pub(super) truncated: Option<bool>,
    pub(super) omitted_count: Option<u64>,
}

/// Someone else's rental of this machine. Vast leaves the host's own out.
#[derive(Clone, PartialEq, Eq, Deserialize)]
pub(super) struct Contract {
    #[serde(rename = "contract_id")]
    pub(super) id: u64,
    pub(super) rental_type: Option<String>,
    pub(super) state: Option<String>,
    pub(super) num_gpus: Option<u64>,
    /// The GPUs, by their number on the machine.
    pub(super) gpu_slots: Option<Vec<u32>>,
}

impl Contract {
    /// Whether it may have its GPUs now. A state that hostmux does not know
    /// counts, so that nobody is put on a GPU with a renter.
    pub(super) fn is_here(&self) -> bool {
        self.state.as_deref() != Some("stopped")
    }

    /// Whether it surely has its GPUs now, so that Vast has not got them left.
    pub(super) fn is_running(&self) -> bool {
        self.state.as_deref() == Some("running")
    }

    /// Whether Vast may pause it. A kind that hostmux does not know may not be.
    pub(super) fn is_interruptible(&self) -> bool {
        self.rental_type.as_deref() == Some("interruptible")
    }

    /// Whether it does not run and Vast may have paused it, as far as is known.
    pub(super) fn may_be_paused(&self) -> bool {
        !self.is_running() && self.is_pausable()
    }

    /// Whether it is of a kind that Vast pauses, as far as is known.
    pub(super) fn is_pausable(&self) -> bool {
        self.rental_type.is_none() || self.is_interruptible()
    }

    pub(super) fn slots(&self) -> &[u32] {
        self.gpu_slots.as_deref().unwrap_or_default()
    }
}

#[derive(Deserialize)]
pub(super) struct Instances {
    pub(super) instances: Vec<Instance>,
    pub(super) next_token: Option<String>,
}

/// One of the host's own rentals.
#[derive(Clone, Deserialize)]
pub(super) struct Instance {
    pub(super) id: u64,
    pub(super) machine_id: Option<u64>,
    pub(super) label: Option<String>,
    pub(super) intended_status: Option<String>,
    pub(super) cur_state: Option<String>,
    pub(super) is_bid: Option<bool>,
    pub(super) num_gpus: Option<usize>,
    pub(super) disk_space: Option<f64>,
}

impl Instance {
    /// Whether it has its GPUs now.
    pub(super) fn is_running(&self) -> bool {
        let is = |state: &Option<String>| state.as_deref() == Some("running");
        is(&self.intended_status) && is(&self.cur_state)
    }

    /// Whether it surely has no GPU. No other state is known to say so: one that
    /// is offline or whose container ended may still have its GPUs.
    pub(super) fn has_stopped(&self) -> bool {
        let is = |state: &Option<String>| state.as_deref() == Some("stopped");
        is(&self.intended_status) && is(&self.cur_state)
    }

    pub(super) fn gpus(&self) -> usize {
        self.num_gpus.unwrap_or_default()
    }
}

#[derive(Deserialize)]
pub(super) struct Offers {
    pub(super) offers: Vec<Offer>,
}

#[derive(Clone, Copy, Deserialize)]
pub(super) struct Offer {
    pub(super) id: u64,
    pub(super) machine_id: Option<u64>,
    pub(super) num_gpus: Option<usize>,
    pub(super) rentable: Option<bool>,
    pub(super) disk_space: Option<f64>,
}

/// The same offers as `verify` reads them.
#[derive(Deserialize)]
pub(super) struct PricedOffers {
    pub(super) offers: Vec<PricedOffer>,
}

#[derive(Clone, Copy, Deserialize)]
pub(super) struct PricedOffer {
    pub(super) machine_id: Option<u64>,
    pub(super) num_gpus: Option<usize>,
    pub(super) rentable: Option<bool>,
    /// What Vast asks a renter for it in an hour.
    pub(super) dph_base: Option<f64>,
    pub(super) disk_space: Option<f64>,
}

#[derive(Deserialize)]
pub(super) struct Created {
    #[serde(rename = "new_contract")]
    pub(super) id: u64,
}

/// What was earned, with the parts by Vast's names. The answer also has the account's name,
/// address and tax details, which are left where they are.
#[cfg(feature = "usage")]
#[derive(Deserialize)]
pub(super) struct Earnings {
    pub(super) current: Option<Current>,
    pub(super) per_machine: Vec<EarnedByMachine>,
    pub(super) per_day: Vec<EarnedByDay>,
}

#[cfg(feature = "usage")]
#[derive(Deserialize)]
pub(super) struct Current {
    #[serde(default, deserialize_with = "number")]
    pub(super) balance: Option<f64>,
}

#[cfg(feature = "usage")]
#[derive(Deserialize)]
pub(super) struct EarnedByMachine {
    pub(super) machine_id: u64,
    #[serde(flatten)]
    pub(super) earned: EarnedThere,
}

#[cfg(feature = "usage")]
#[derive(Deserialize)]
pub(super) struct EarnedByDay {
    /// Counted from 1970-01-01.
    pub(super) day: u64,
    #[serde(flatten)]
    pub(super) earned: EarnedThere,
}

#[cfg(feature = "usage")]
#[derive(Deserialize)]
pub(super) struct EarnedThere {
    pub(super) gpu_earn: Option<f64>,
    pub(super) sto_earn: Option<f64>,
    pub(super) bwu_earn: Option<f64>,
    pub(super) bwd_earn: Option<f64>,
}
