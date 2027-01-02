//! Every call to Clore.ai's API that hostmux can make, and the one place that makes them.
//!
//! Clore.ai takes one request a second of a key, whatever it asks for. So there is one pause
//! between any two requests, and one runs at a time.

use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::time::Duration;

use serde::Deserialize;
use serde::de::DeserializeOwned;
use serde_json::{Value, json};

use crate::adapter::AdapterError;
use crate::adapter::key::Key;
use crate::clock::Clock;

/// Where Clore.ai's API is. The key goes nowhere else.
pub(super) const ADDRESS: &str = "https://api.clore.ai";

/// Every call: the method, the path and what it is for.
///
/// Clore.ai has no call that only hides a server. The last one sends the whole listing each time,
/// its prices too.
pub const CALLS: &[(&str, &str, &str)] = &[
    (
        "GET",
        "/v1/my_servers",
        "The names of your servers, to find this one by its number",
    ),
    (
        "GET",
        "/v1/server_config",
        "This server: whether it can be rented, its renters and its listing",
    ),
    (
        "POST",
        "/v1/set_server_settings",
        "Hide this server or show it again, with its listing as it was read. In `hostmux setup`, \
         `add` and `list` also to give it the prices that you typed",
    ),
];

/// One call.
#[derive(Clone, Debug)]
pub(super) enum Call {
    Servers,
    Config { name: String },
    Set { body: Value },
}

impl Call {
    fn row(&self) -> (&'static str, &'static str) {
        let row = match self {
            Self::Servers => CALLS[0],
            Self::Config { .. } => CALLS[1],
            Self::Set { .. } => CALLS[2],
        };
        (row.0, row.1)
    }

    fn body(&self) -> Option<Value> {
        match self {
            Self::Servers => None,
            Self::Config { name } => Some(json!({ "server_name": name })),
            Self::Set { body } => Some(body.clone()),
        }
    }

    const fn is_read(&self) -> bool {
        !matches!(self, Self::Set { .. })
    }
}

/// How long things may take.
#[derive(Clone, Copy, Debug)]
pub struct Pace {
    /// One call of the adapter, whatever it asks of Clore.ai.
    pub call: Duration,
    /// One request.
    pub request: Duration,
    /// Between the answer to one request and the next one.
    pub interval: Duration,
    /// Between two looks at something that is about to change.
    pub poll: Duration,
    /// How long after the server was hidden a renter may still show who came before that.
    /// Clore.ai does not say how late its answers are, so this is long.
    pub settle: Duration,
}

impl Default for Pace {
    fn default() -> Self {
        Self {
            call: Duration::from_secs(38),
            request: Duration::from_secs(5),
            interval: Duration::from_millis(1100),
            poll: Duration::from_millis(1500),
            settle: Duration::from_secs(12),
        }
    }
}

/// The pause after Clore.ai said that a request came too soon: another program asks with the same
/// key, or the two clocks do not agree.
const TOO_SOON: Duration = Duration::from_secs(2);

/// The most that is read of an answer.
const LONGEST_ANSWER: u64 = 8 * 1024 * 1024;

/// Clore.ai's own numbers for how a request went.
const IS_WELL: i64 = 0;
const BAD_TOKEN: i64 = 3;
const CAME_TOO_SOON: i64 = 5;

/// Why a request did not bring what it was for.
#[derive(Debug)]
pub(super) enum Trouble {
    /// It was not asked, or Clore.ai did not look at it: nothing happened.
    NotAsked(String),
    /// It came too soon after another one, and nothing happened.
    TooSoon,
    /// It may have done what it was asked.
    Unclear(String),
    /// Clore.ai said no, and nothing happened.
    Refused(AdapterError),
}

impl From<Trouble> for AdapterError {
    fn from(trouble: Trouble) -> Self {
        match trouble {
            Trouble::NotAsked(why) | Trouble::Unclear(why) => Self::Unreachable(why),
            Trouble::TooSoon => Self::Unreachable(
                "Clore.ai takes one request a second, and another one came first".to_owned(),
            ),
            Trouble::Refused(error) => error,
        }
    }
}

struct Answer {
    status: u16,
    text: String,
}

pub(super) struct Client {
    agent: ureq::Agent,
    address: String,
    key: Key,
    clock: Arc<dyn Clock>,
    pace: Pace,
    /// When the next request may be made. Locked for the whole of a request, so that there is
    /// one at a time.
    next: Mutex<Duration>,
}

impl Client {
    /// `address` is [`ADDRESS`], but for tests, whose double has no TLS.
    pub(super) fn new(
        address: &str,
        key: Key,
        clock: Arc<dyn Clock>,
        pace: Pace,
    ) -> Result<Self, String> {
        Ok(Self {
            agent: crate::web::agent(address)?,
            address: address.to_owned(),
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
    #[cfg(feature = "usage")]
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

    fn next(&self) -> MutexGuard<'_, Duration> {
        self.next.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// Waits until the next request may be made, so that it goes out right after that.
    pub(super) fn wait_for_turn(&self, until: Duration) -> bool {
        let turn = *self.next();
        self.wait_until(turn, until)
    }

    /// Makes a call. One that only reads is made again if it came too soon, and once if it brought
    /// nothing. One that changes something is not: what it was made for can be over by then.
    fn send(&self, call: &Call, until: Duration) -> Result<String, Trouble> {
        let mut next = self.next();
        let mut has_failed = false;
        loop {
            if !self.wait_until(*next, until) || self.now() >= until {
                let why = "there is not enough time to ask Clore.ai, which takes one request a \
                           second";
                return Err(Trouble::NotAsked(why.to_owned()));
            }
            let left = (until - self.now()).min(self.pace.request);
            let sent = self.once(call, left);
            *next = self.now() + self.pace.interval;
            let trouble = match sent {
                Ok(answer) => match self.judge(&answer) {
                    Ok(()) => return Ok(answer.text),
                    Err(Trouble::TooSoon) => {
                        *next = self.now() + TOO_SOON.max(self.pace.interval);
                        match call.is_read() {
                            true => continue,
                            false => return Err(Trouble::TooSoon),
                        }
                    }
                    Err(trouble @ Trouble::Refused(_)) => return Err(trouble),
                    Err(trouble) => trouble,
                },
                Err(why) => Trouble::Unclear(self.key.clean(&why)),
            };
            if !call.is_read() || has_failed {
                return Err(trouble);
            }
            has_failed = true;
        }
    }

    /// Whether Clore.ai did what it was asked, by its own number in the answer. Without one,
    /// nobody knows. Nothing of the answer is repeated but its short name for what was wrong: it
    /// can hold a token.
    fn judge(&self, answer: &Answer) -> Result<(), Trouble> {
        #[derive(Deserialize)]
        struct Said {
            code: i64,
            error: Option<Value>,
        }
        let refused = |error| Err(Trouble::Refused(error));
        let status = answer.status;
        if (300..400).contains(&status) {
            return refused(AdapterError::Failed(format!(
                "Clore.ai answered {status}: it has moved an address that hostmux asks. That needs \
                 a newer version of hostmux, and no other key"
            )));
        }
        if status == 429 {
            return Err(Trouble::TooSoon);
        }
        let unclear = || Err(Trouble::Unclear(format!("Clore.ai answered {status}")));
        if status >= 500 {
            return unclear();
        }
        let Ok(said) = serde_json::from_str::<Said>(&answer.text) else {
            return match status {
                401 | 403 => refused(AdapterError::Denied(format!("Clore.ai answered {status}"))),
                400..500 => refused(AdapterError::Failed(format!("Clore.ai answered {status}"))),
                _ => Err(Trouble::Unclear(
                    "an answer of Clore.ai's is not as expected".to_owned(),
                )),
            };
        };
        match said.code {
            IS_WELL if status == 200 => Ok(()),
            IS_WELL => unclear(),
            CAME_TOO_SOON => Err(Trouble::TooSoon),
            BAD_TOKEN => refused(AdapterError::Denied(
                "Clore.ai does not know the key".to_owned(),
            )),
            code => {
                let error = said.error.as_ref().and_then(Value::as_str);
                // A word such as `amount_too_low`. A sentence could repeat what was sent.
                let is_word = |it: &&str| {
                    it.len() <= 64 && it.bytes().all(|b| b.is_ascii_lowercase() || b == b'_')
                };
                let word = error.filter(is_word).map(|it| self.key.clean(it));
                let word = word.map(|it| format!(" {it}")).unwrap_or_default();
                let why = format!("Clore.ai answered with its code {code}{word}");
                // Its database failed. What came of a change then is not said.
                match code {
                    1 => Err(Trouble::Unclear(why)),
                    _ => refused(AdapterError::Failed(why)),
                }
            }
        }
    }

    fn once(&self, call: &Call, limit: Duration) -> Result<Answer, String> {
        let (method, path) = call.row();
        let url = format!("{}{path}", self.address);
        let body = call.body().map(|body| body.to_string());
        let headers = [
            ("auth", self.key.text()),
            ("Accept", "application/json"),
            ("Content-Type", "application/json"),
        ];
        // One type for each request with a body and each without.
        macro_rules! prepared {
            ($request:expr) => {{
                let mut request = $request;
                for (name, value) in headers {
                    request = request.header(name, value);
                }
                request
                    .config()
                    .timeout_global(Some(limit.max(Duration::from_millis(1))))
                    .build()
            }};
        }
        let agent = &self.agent;
        let sent = match (method, body) {
            ("GET", None) => prepared!(agent.get(&url)).call(),
            // Clore.ai reads the server's name from the body of a GET.
            ("GET", Some(body)) => prepared!(agent.get(&url)).force_send_body().send(&body),
            (_, body) => prepared!(agent.post(&url)).send(&body.unwrap_or_default()),
        };
        let mut response = sent.map_err(|error| error.to_string())?;
        let status = response.status().as_u16();
        let text = response
            .body_mut()
            .with_config()
            .limit(LONGEST_ANSWER)
            .read_to_string()
            .map_err(|error| error.to_string())?;
        Ok(Answer { status, text })
    }

    /// Makes a call that only reads and understands the answer. What it held is in no error.
    pub(super) fn read<T: DeserializeOwned>(
        &self,
        call: &Call,
        until: Duration,
    ) -> Result<T, AdapterError> {
        let text = self.send(call, until)?;
        serde_json::from_str(&text).map_err(|error| {
            AdapterError::Failed(format!(
                "an answer of Clore.ai's is not as expected, at line {} column {}",
                error.line(),
                error.column()
            ))
        })
    }

    /// Gives the server these settings. It is asked once.
    pub(super) fn set(&self, body: Value, until: Duration) -> Result<(), Trouble> {
        self.send(&Call::Set { body }, until).map(drop)
    }
}
