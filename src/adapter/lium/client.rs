//! Every call to Lium that hostmux can make, and the one place that makes them.
//!
//! Lium publishes no limit for most of them. It answers 429 with `Retry-After` to whoever asks too
//! often, and nothing is asked before that is over.

use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::time::Duration;

use serde::Deserialize;
use serde::de::DeserializeOwned;
use serde_json::{Value, json};

use crate::adapter::AdapterError;
use crate::adapter::key::Key;
use crate::clock::Clock;
use crate::names::NodeId;
#[cfg(feature = "usage")]
use crate::usage::Day;

/// Where the API for providers is. The key goes nowhere else.
pub(super) const ADDRESS: &str = "https://provider-api.lium.io";
/// Where Lium publishes the prices that it takes for each GPU model. No key goes there.
pub(super) const LIMITS: &str = "https://lium.io";

/// Every call: the method, the path and what it is for.
pub const CALLS: &[(&str, &str, &str)] = &[
    (
        "GET",
        "/executors/{node}",
        "This node: whether it is paused and by which pause, who rents it, its GPUs and its price",
    ),
    (
        "GET",
        "/executors/{node}/pods",
        "The rentals on this node, with their GPUs",
    ),
    (
        "POST",
        "/executors/{node}/new-rentals/pause",
        "Pause new rentals on this node",
    ),
    (
        "DELETE",
        "/executors/{node}/new-rentals/pause?pause_id={pause}",
        "Lift that pause, and no other one",
    ),
    (
        "POST",
        "/executors/{node}/update-price",
        "Only in `hostmux setup`, `add` and `list`: give this node the price that you typed",
    ),
    (
        "GET",
        "https://lium.io/api/machines",
        "Only in `hostmux setup`, `add` and `list`, and without your key: the prices that Lium takes \
         for each GPU model",
    ),
    (
        "GET",
        "/provider-ledger/nodes/daily?from={day}&to={day}",
        "Only with `hostmux usage --earnings`: what each node earned on each day",
    ),
    (
        "GET",
        "/provider-ledger/daily?from={day}&to={day}",
        "Only with `hostmux usage --earnings`: the payments to your account",
    ),
];

/// One call.
#[derive(Clone, Debug)]
pub(super) enum Call {
    Node,
    Pods,
    Pause,
    Resume {
        pause: String,
    },
    Price {
        price: f64,
    },
    Limits,
    #[cfg(feature = "usage")]
    Earned(Day, Day),
    #[cfg(feature = "usage")]
    Paid(Day, Day),
}

impl Call {
    fn row(&self) -> (&'static str, &'static str) {
        let row = match self {
            Self::Node => CALLS[0],
            Self::Pods => CALLS[1],
            Self::Pause => CALLS[2],
            Self::Resume { .. } => CALLS[3],
            Self::Price { .. } => CALLS[4],
            Self::Limits => CALLS[5],
            #[cfg(feature = "usage")]
            Self::Earned(..) => CALLS[6],
            #[cfg(feature = "usage")]
            Self::Paid(..) => CALLS[7],
        };
        (row.0, row.1)
    }

    fn path(&self, node: &NodeId) -> String {
        let path = self.row().1.replace("{node}", node.as_str());
        match self {
            Self::Resume { pause } => path.replace("{pause}", pause),
            #[cfg(feature = "usage")]
            Self::Earned(first, last) | Self::Paid(first, last) => path
                .replacen("{day}", &first.to_string(), 1)
                .replacen("{day}", &last.to_string(), 1),
            _ => path,
        }
    }

    fn body(&self) -> Option<Value> {
        match self {
            // Whoever rents now keeps their price.
            Self::Price { price } => Some(json!({
                "price_per_gpu": price,
                "apply_after_current_rental": true,
            })),
            _ => None,
        }
    }

    fn is_read(&self) -> bool {
        self.row().0 == "GET"
    }
}

/// How long things may take.
#[derive(Clone, Copy, Debug)]
pub struct Pace {
    /// One call of the adapter, whatever it asks of Lium.
    pub call: Duration,
    /// One request.
    pub request: Duration,
    /// Between two looks at something that is about to change.
    pub poll: Duration,
    /// How long after a pause showed a renter may still show who came before it. Lium does not say
    /// how late its answers are, so this is long.
    pub settle: Duration,
    /// How far apart two answers are at the least that count as two.
    pub apart: Duration,
    /// How old an answer may be, as long as two said the same, nothing changes on the machine and
    /// hostmux asked for no change.
    pub every: Duration,
    /// The same while the node is on offer and idle, and no other marketplace is watched that a
    /// renter there would have to be kept from. Lium calls it fine to ask "every few minutes".
    pub idle: Duration,
}

impl Default for Pace {
    fn default() -> Self {
        Self {
            call: Duration::from_secs(38),
            request: Duration::from_secs(5),
            poll: Duration::from_millis(1500),
            settle: Duration::from_secs(12),
            apart: Duration::from_secs(5),
            every: Duration::from_secs(20),
            idle: Duration::from_secs(180),
        }
    }
}

/// The pause after a 429 that does not say how long, and the longest that is believed.
const TOO_SOON: Duration = Duration::from_secs(5);
const LONGEST_PAUSE: Duration = Duration::from_secs(120);

/// The most that is read of an answer.
const LONGEST_ANSWER: u64 = 8 * 1024 * 1024;

/// How an error begins that says that the key's account does not have the node.
pub const NO_SUCH_NODE: &str = "Lium knows no node with this ID";

/// Why a request did not bring what it was for.
#[derive(Debug)]
pub(super) enum Trouble {
    /// It was not asked, or Lium did not look at it: nothing happened.
    NotAsked(String),
    /// It may have done what it was asked.
    Unclear(String),
    /// The pause that is there is not the one that was to be lifted, and stays.
    AnotherPause,
    /// Lium said no, and nothing happened.
    Refused(AdapterError),
}

impl From<Trouble> for AdapterError {
    fn from(trouble: Trouble) -> Self {
        match trouble {
            Trouble::NotAsked(why) | Trouble::Unclear(why) => Self::Unreachable(why),
            Trouble::AnotherPause => Self::Failed("another pause is there".to_owned()),
            Trouble::Refused(error) => error,
        }
    }
}

struct Answer {
    status: u16,
    wait: Option<u64>,
    text: String,
}

/// What Lium says to a request for a pause.
#[derive(Debug, Deserialize)]
pub(super) struct Made {
    pub(super) id: String,
    pub(super) pause_id: Option<String>,
    pub(super) paused_by_this_call: bool,
}

pub(super) struct Client {
    agent: ureq::Agent,
    /// Without an address nobody asks for the limits.
    limits: Option<(ureq::Agent, String)>,
    address: String,
    node: NodeId,
    key: Key,
    clock: Arc<dyn Clock>,
    pace: Pace,
    /// Nothing is asked before this moment.
    next: Mutex<Duration>,
}

impl Client {
    /// `address` is [`ADDRESS`] and `limits` is [`LIMITS`], but for tests, whose double has no TLS.
    pub(super) fn new(
        (address, limits): (&str, Option<&str>),
        node: NodeId,
        key: Key,
        clock: Arc<dyn Clock>,
        pace: Pace,
    ) -> Result<Self, String> {
        let limits = limits.map(|it| Ok::<_, String>((crate::web::agent(it)?, it.to_owned())));
        Ok(Self {
            agent: crate::web::agent(address)?,
            limits: limits.transpose()?,
            address: address.to_owned(),
            node,
            key,
            clock,
            pace,
            next: Mutex::default(),
        })
    }

    pub(super) const fn pace(&self) -> &Pace {
        &self.pace
    }

    pub(super) fn now(&self) -> Duration {
        self.clock.elapsed()
    }

    /// The time of day.
    pub(super) fn today(&self) -> crate::clock::Timestamp {
        self.clock.now()
    }

    /// Waits until this moment, if that leaves time for anything before `until`.
    pub(super) fn wait_until(&self, moment: Duration, until: Duration) -> bool {
        let now = self.now();
        if moment > now {
            if moment >= until {
                return false;
            }
            self.clock.sleep(moment - now);
        }
        true
    }

    /// A text of Lium's, fit to be shown.
    pub(super) fn clean(&self, text: &str) -> String {
        self.key.clean(text)
    }

    fn next(&self) -> MutexGuard<'_, Duration> {
        self.next.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// Makes a call. One that Lium turned away for coming too often is made again if there is the
    /// time, and one that only reads once more if it brought nothing.
    fn send(&self, call: &Call, has_key: bool, until: Duration) -> Result<String, Trouble> {
        let mut has_failed = false;
        loop {
            let next = *self.next();
            if !self.wait_until(next, until) || self.now() >= until {
                let why = "there is not enough time to ask Lium, or it asks hostmux to wait";
                return Err(Trouble::NotAsked(why.to_owned()));
            }
            let left = (until - self.now()).min(self.pace.request);
            let trouble = match self.once(call, has_key, left) {
                Ok(answer) if answer.status == 429 => {
                    let wait = answer.wait.map_or(TOO_SOON, Duration::from_secs);
                    *self.next() = self.now() + wait.clamp(Duration::from_secs(1), LONGEST_PAUSE);
                    continue;
                }
                Ok(answer) => match self.judge(call, &answer) {
                    Ok(()) => return Ok(answer.text),
                    Err(trouble @ Trouble::Unclear(_)) => trouble,
                    Err(trouble) => return Err(trouble),
                },
                Err(why) => Trouble::Unclear(self.key.clean(&why)),
            };
            if !call.is_read() || has_failed {
                return Err(trouble);
            }
            has_failed = true;
        }
    }

    /// Whether Lium did what it was asked. Nothing of the answer is repeated but its short name
    /// for what was wrong.
    fn judge(&self, call: &Call, answer: &Answer) -> Result<(), Trouble> {
        let refused = |error| Err(Trouble::Refused(error));
        let status = answer.status;
        let said: Value = serde_json::from_str(&answer.text).unwrap_or_default();
        let code = ["error", "detail"]
            .iter()
            .find_map(|at| said[*at]["code"].as_str());
        // A word such as `price_below_min`. A sentence could repeat what was sent.
        let is_word = |it: &&str| {
            it.len() <= 64 && it.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'_')
        };
        let code = code.filter(is_word).unwrap_or_default();
        let word = match code {
            "" => String::new(),
            code => format!(" {}", self.key.clean(code)),
        };
        let why = format!("Lium answered {status}{word}");
        match status {
            200..=299 => Ok(()),
            300..=399 => refused(AdapterError::Failed(format!(
                "{why}: it has moved an address that hostmux asks. That needs a newer version of \
                 hostmux, and no other key"
            ))),
            401 | 403 => refused(AdapterError::Denied(why)),
            404 => refused(AdapterError::Failed(format!("{NO_SUCH_NODE}. {why}"))),
            // Lium documents this one alone for the end of a pause, and not where its name is.
            409 if matches!(call, Call::Resume { .. }) => Err(Trouble::AnotherPause),
            400..=499 => refused(AdapterError::Failed(why)),
            _ => Err(Trouble::Unclear(why)),
        }
    }

    fn once(&self, call: &Call, has_key: bool, limit: Duration) -> Result<Answer, String> {
        let method = call.row().0;
        let path = call.path(&self.node);
        let (agent, url, has_key) = match (path.strip_prefix(LIMITS), &self.limits) {
            (Some(path), Some((agent, address))) => (agent, format!("{address}{path}"), false),
            (Some(_), None) => return Err("nobody asks for that here".to_owned()),
            (None, _) => (&self.agent, format!("{}{path}", self.address), has_key),
        };
        let bearer = format!("Bearer {}", self.key.text());
        // One type for each request with a body and each without.
        macro_rules! prepared {
            ($request:expr) => {{
                let mut request = $request.header("Accept", "application/json");
                if has_key {
                    request = request.header("Authorization", &bearer);
                }
                request
                    .config()
                    .timeout_global(Some(limit.max(Duration::from_millis(1))))
                    .build()
            }};
        }
        let sent = match (method, call.body()) {
            ("GET", _) => prepared!(agent.get(&url)).call(),
            ("DELETE", _) => prepared!(agent.delete(&url)).call(),
            (_, None) => prepared!(agent.post(&url)).send_empty(),
            (_, Some(body)) => prepared!(agent.post(&url))
                .header("Content-Type", "application/json")
                .send(&body.to_string()),
        };
        let mut response = sent.map_err(|error| error.to_string())?;
        let wait = response.headers().get("retry-after");
        let wait = wait.and_then(|it| it.to_str().ok()?.trim().parse().ok());
        let status = response.status().as_u16();
        let text = response
            .body_mut()
            .with_config()
            .limit(LONGEST_ANSWER)
            .read_to_string()
            .map_err(|error| error.to_string())?;
        Ok(Answer { status, wait, text })
    }

    /// Makes a call that only reads and understands the answer. What it held is in no error.
    pub(super) fn read<T: DeserializeOwned>(
        &self,
        call: &Call,
        until: Duration,
    ) -> Result<T, AdapterError> {
        understood(&self.send(call, true, until)?)
    }

    /// The same as somebody without a key, who is told less.
    pub(super) fn read_as_anybody<T: DeserializeOwned>(
        &self,
        call: &Call,
        until: Duration,
    ) -> Result<T, AdapterError> {
        understood(&self.send(call, false, until)?)
    }

    /// Asks for a pause.
    pub(super) fn pause(&self, until: Duration) -> Result<Made, Trouble> {
        let text = self.send(&Call::Pause, true, until)?;
        // It was made, and nobody knows by whom.
        understood(&text).map_err(|error| Trouble::Unclear(error.to_string()))
    }

    /// Makes a call that changes something and whose answer says no more than that.
    pub(super) fn change(&self, call: &Call, until: Duration) -> Result<(), Trouble> {
        self.send(call, true, until).map(drop)
    }
}

fn understood<T: DeserializeOwned>(text: &str) -> Result<T, AdapterError> {
    serde_json::from_str(text).map_err(|error| {
        AdapterError::Failed(format!(
            "an answer of Lium's is not as expected, at line {} column {}",
            error.line(),
            error.column()
        ))
    })
}
