//! What setup, `verify` and `uninstall` read of a machine on Vast. Every call here
//! reads.

use std::collections::BTreeSet;
use std::time::Duration;

use super::answers::{Listed, Machines, PricedOffers};
use super::client::{Call, UNEXPLAINED};
use super::{AdapterError, LEAST_DISK_GB, Vast, failed};

/// Whether Vast refused the key itself, or named a permission that it lacks. Any
/// other refusal can have another reason, such as where the request came from.
#[must_use]
pub fn is_about_the_key(error: &AdapterError) -> bool {
    matches!(error, AdapterError::Denied(why) if !why.starts_with(UNEXPLAINED))
}

/// This machine as Vast shows it.
#[derive(Clone, Debug, PartialEq)]
pub struct Shown {
    /// How many GPUs Vast counts.
    pub gpus: usize,
    /// Whether it is listed.
    pub is_listed: bool,
    /// The host's price for a GPU-hour.
    pub price: Option<f64>,
    /// The least that an interruptible renter bids for a GPU-hour.
    pub minimum_bid: Option<f64>,
    /// When the offer ends, in seconds of Unix time.
    pub ends: Option<f64>,
    /// The host's price for a GB of disk in a month.
    pub disk_price: Option<f64>,
    /// The host's price for a GB that a renter sends.
    pub upload_price: Option<f64>,
    /// The host's price for a GB that a renter receives.
    pub download_price: Option<f64>,
    /// The largest discount for a renter who pays in advance, as a part of 1.
    pub discount: Option<f64>,
    /// What Vast says is wrong with it.
    pub error: Option<String>,
    /// What Vast says of its verification.
    pub verification: Option<String>,
}

/// Who has the machine's GPUs, and what is left of them for a renter.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Owned {
    /// The numbers of hostmux's blocks, stopped ones too.
    pub blocks: Vec<u64>,
    /// How many GPUs those have.
    pub blocked: usize,
    /// The numbers of the host's other instances here.
    pub others: Vec<u64>,
    /// How many GPUs those have that may run. One of which Vast does not say it
    /// counts as having all.
    pub own: usize,
    /// How many renters have a contract for this machine, also one that does not run now.
    pub renters: usize,
    /// How many GPUs renters have.
    pub rented: usize,
    /// How many of them are those of renters whom an on-demand renter surely cannot
    /// displace.
    pub firm: usize,
    /// The largest offer that a renter can take now: its GPUs, and what Vast asks
    /// for it in an hour.
    pub offer: Option<(usize, Option<f64>)>,
    /// How many GPUs each offer has that a renter can take now.
    pub sizes: BTreeSet<usize>,
    /// The disk that each of those has at least, in GB. `None` if Vast does not say it of
    /// every one.
    pub disk_left: Option<f64>,
    /// Every contract of a renter's and every instance of the host's that is no block,
    /// with its state, to see that nobody came, went or changed between two looks.
    pub who: Vec<String>,
}

/// The disk that blocks of so many GPUs take at the most for a hold that needs none of its
/// own, and what a search asks for besides, in GB.
#[must_use]
pub fn disk_beside_blocks(gpus: usize) -> u64 {
    let gpus = gpus as u64;
    // With one offer for each GPU, a block takes the least for itself and for every GPU that
    // is left.
    let blocks = gpus * (gpus + 1) / 2;
    (blocks + 1) * LEAST_DISK_GB
}

impl Vast {
    /// What Vast shows of this machine now.
    ///
    /// # Errors
    ///
    /// Fails if it cannot be read, or if Vast does not say whether it is listed.
    pub fn shown(&self) -> Result<Shown, AdapterError> {
        let until = self.deadline();
        let machines: Machines<Listed> = self.client.read(&Call::Machine, until)?;
        let number = self.client.machine();
        let mut machines = machines.into_vec().into_iter();
        let machine = machines
            .find(|machine| machine.id == number)
            .ok_or_else(|| failed(format!("machine {number} is not one of this key's account")))?;
        let is_listed = machine
            .listed
            .ok_or_else(|| failed("Vast does not say whether the machine is listed".to_owned()))?;
        let text = |text: Option<String>| {
            let text = self.client.clean(text.unwrap_or_default().trim());
            (!text.is_empty()).then_some(text)
        };
        Ok(Shown {
            gpus: machine.num_gpus,
            is_listed,
            price: machine.listed_gpu_cost,
            minimum_bid: machine.min_bid_price,
            ends: machine.end_date,
            disk_price: machine.listed_storage_cost,
            upload_price: machine.listed_inet_up_cost,
            download_price: machine.listed_inet_down_cost,
            discount: machine.credit_discount_max,
            error: text(machine.error_description),
            verification: text(machine.verification),
        })
    }

    /// The numbers of hostmux's blocks on this machine.
    ///
    /// # Errors
    ///
    /// Fails if the host's instances cannot all be read.
    pub fn blocks(&self) -> Result<Vec<u64>, AdapterError> {
        let own = self.own(self.deadline())?;
        Ok(own.blocks.into_keys().collect())
    }

    /// Who has the GPUs, and whether a renter can take one.
    ///
    /// # Errors
    ///
    /// Fails if one of the lists cannot be read.
    pub fn owned(&self) -> Result<Owned, AdapterError> {
        let until = self.deadline();
        let own = self.own(until)?;
        let contracts = self.contracts(until)?;
        let search = Call::Offers {
            disk_gb: LEAST_DISK_GB,
        };
        let offers: PricedOffers = self.client.read(&search, until)?;
        let number = self.client.machine();
        let here = offers.offers.iter().filter(|offer| {
            offer.machine_id == Some(number)
                && offer.rentable == Some(true)
                && offer.num_gpus.unwrap_or_default() > 0
        });
        let sizes = here.clone().filter_map(|offer| offer.num_gpus).collect();
        let spaces: Option<Vec<f64>> = here.clone().map(|offer| offer.disk_space).collect();
        let disk_left = spaces.and_then(|spaces| spaces.into_iter().reduce(f64::min));
        let offer = here.max_by_key(|offer| offer.num_gpus);
        let rented = contracts.iter().filter(|contract| contract.is_here());
        let firm = rented.clone().filter(|it| !it.is_pausable());
        let renters = contracts.iter().map(|it| {
            let (kind, state) = (&it.rental_type, &it.state);
            format!("{} {kind:?} {state:?} {:?}", it.id, it.gpu_slots)
        });
        let instances = own.others.values().map(|it| {
            let (wanted, state) = (&it.intended_status, &it.cur_state);
            format!("{} {wanted:?} {state:?} {:?}", it.id, it.num_gpus)
        });
        let mut who: Vec<String> = renters.chain(instances).collect();
        who.sort();
        let others = own.others.values().filter(|it| !it.has_stopped());
        let others = others.map(|it| it.num_gpus.unwrap_or(usize::MAX));
        Ok(Owned {
            own: others.fold(0, usize::saturating_add),
            blocked: own.gpus(),
            blocks: own.blocks.into_keys().collect(),
            others: own.others.into_keys().collect(),
            renters: contracts.len(),
            rented: rented.map(|contract| contract.slots().len()).sum(),
            firm: firm.map(|contract| contract.slots().len()).sum(),
            offer: offer.map(|offer| (offer.num_gpus.unwrap_or_default(), offer.dph_base)),
            sizes,
            disk_left,
            who,
        })
    }

    /// How long Vast's lists may show what was before a change, and how long to wait
    /// between two looks.
    #[must_use]
    pub fn lag(&self) -> (Duration, Duration) {
        (self.settle(), self.client.pace().poll)
    }
}
