//! What a page is told while it is open: one stream for each page, on the thread of its connection.
//!
//! An event has no HTML and changes nothing by itself. It says when the machine was looked at last,
//! and what the page would be drawn from now, as a digest. A page that was drawn from something else
//! asks for itself again, through the same check as every answer. So nothing is queued for a slow
//! page, an event that is lost does no harm, and there is one place that makes a page.
//!
//! The coordinator has a stream of its own at `/v1/events`, which says who holds what. It is not
//! used here, because a page also shows blocks, problems, alerts and earnings, which it leaves out.

use std::sync::{Mutex, MutexGuard, PoisonError};
use std::time::{Duration, Instant};

use serde::Serialize;

/// Where a page listens.
pub(super) const PATH: &str = "/live";

/// Which page listens.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Of {
    /// How the machine stands.
    Status,
    /// What it was used for.
    #[cfg(feature = "usage")]
    Usage,
}

impl Of {
    /// Reads the part of the address after its `?`.
    pub(super) fn read(query: &str) -> Option<Self> {
        match query {
            "of=status" => Some(Self::Status),
            #[cfg(feature = "usage")]
            "of=usage" => Some(Self::Usage),
            _ => None,
        }
    }
}

/// One thing that a page is told.
#[derive(Debug, Serialize)]
pub(super) struct Event {
    /// When the machine was looked at.
    pub(super) at: String,
    /// What to say of that. If nothing is known now, why.
    pub(super) says: String,
    /// What the page would be drawn from. Nothing if that is not known now, and then the page keeps
    /// what it has and says how old it is.
    pub(super) seen: Option<String>,
    /// How long each GPU of the card has been as it is, in seconds. Nothing for one of which that
    /// is not known.
    pub(super) lasts: Vec<Option<u64>>,
    /// The stream ends with this, and the page begins a new one.
    pub(super) again: bool,
}

/// Who listens: how many pages, and when somebody with the session was there last.
pub(super) struct Listeners(Mutex<(usize, Instant)>);

impl Listeners {
    pub(super) fn new() -> Self {
        Self(Mutex::new((0, Instant::now())))
    }

    fn known(&self) -> MutexGuard<'_, (usize, Instant)> {
        self.0.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// Somebody uses the page now.
    pub(super) fn are_there(&self) {
        self.known().1 = Instant::now();
    }

    /// Whether nobody used the page for so long. A page that listens is in use.
    pub(super) fn are_gone_for(&self, long: Duration) -> bool {
        let (count, used) = *self.known();
        count == 0 && used.elapsed() >= long
    }

    /// A place for one more, if there are fewer than `most`.
    pub(super) fn one_more(&self, most: usize) -> Option<Listener<'_>> {
        let mut known = self.known();
        (known.0 < most).then(|| {
            known.0 += 1;
            Listener(self)
        })
    }
}

/// The place of one page, which is free again once this is dropped.
pub(super) struct Listener<'a>(&'a Listeners);

impl Drop for Listener<'_> {
    fn drop(&mut self) {
        let mut known = self.0.known();
        // How long nobody uses the page is counted from here.
        *known = (known.0.saturating_sub(1), Instant::now());
    }
}
