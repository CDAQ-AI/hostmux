//! Who has the GPUs, as the rental record is told it.

use std::collections::BTreeMap;

use super::State;
use super::book::{Kind, Phase, Rental};
use crate::usage::lines::Span;
use crate::usage::record::Who;

/// The holds that were granted, and the renters that the last look found. A renter whom it
/// missed has gone as far as the record goes, and is there again if the next one finds them.
///
/// hostmux sees on which GPUs a watched marketplace has renters, and not which of them belong to
/// one contract. So each GPU is a rental of its own there. Where it does not see which GPUs they
/// have, that is each one that nobody else has.
pub(super) fn who(state: &State) -> Who {
    let mut open = BTreeMap::new();
    let holds = state.book.holds.iter();
    for hold in holds.filter(|hold| hold.phase == Phase::Granted) {
        let span = Span {
            id: hold.id.clone(),
            marketplace: hold.marketplace.clone(),
            gpus: hold.gpus.iter().cloned().collect(),
            class: hold.class,
            kind: hold.kind,
            since: hold.since,
        };
        open.insert(span.id.clone(), span);
    }
    for rental in state.renters().filter(|it| !is_anothers(state, it)) {
        let span = Span {
            id: format!("{}/{}/{}", rental.marketplace, rental.gpu, rental.since),
            marketplace: rental.marketplace.clone(),
            gpus: vec![rental.gpu.clone()],
            class: rental.class,
            kind: Kind::Renter,
            since: rental.since,
        };
        open.insert(span.id.clone(), span);
    }
    let is_known = state.is_read && state.machine_error.is_none();
    let gpus = state.reading.gpus.iter().map(|gpu| gpu.id.clone());
    Who {
        gpus: is_known.then(|| gpus.collect()),
        open,
    }
}

/// Whether this is only a GPU that a renter could have, and somebody else surely has it.
fn is_anothers(state: &State, rental: &Rental) -> bool {
    let mut holds = state.holds_on(&rental.gpu);
    let mut rentals = state.rentals_on(&rental.gpu);
    rental.unplaced
        && (holds.any(|it| it.has_someone() && it.marketplace != rental.marketplace)
            || rentals.any(|it| !it.unplaced && it.marketplace != rental.marketplace))
}
