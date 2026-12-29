//! Every call to Vast's API that hostmux can make, and the one place that makes
//! them.
//!
//! One call runs at a time. Vast wants a pause between two calls of one kind and
//! says how long only once it was too short, so each kind has its own pause,
//! which follows what Vast says.

use std::collections::BTreeMap;
use std::fs;
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::time::Duration;

use serde::Deserialize;
use serde::de::DeserializeOwned;
use serde_json::{Value, json};
use ureq::tls::{Certificate, PemItem, RootCerts, TlsConfig};

use super::key::Key;
use super::probe::missing_permission;
use crate::VERSION;
use crate::adapter::AdapterError;
use crate::clock::Clock;

/// Where Vast's API is. The key goes nowhere else.
pub(super) const ADDRESS: &str = "https://console.vast.ai";

/// Every call: the method, the path and what it is for. `{machine}` is always
/// this machine, and `{instance}` always one that carries hostmux's label.
///
/// Each path ends in a slash. Vast answers some without one with a redirect, and hostmux
/// follows none, because the key would go with it.
///
/// The last two name machine 0 and instance 0, which do not exist. So they can
/// change nothing, whatever the key may do, and Vast's refusal tells which
/// permission the key lacks.
pub const CALLS: &[(&str, &str, &str)] = &[
    (
        "GET",
        "/api/v0/machines/{machine}/",
        "Whether this machine is listed, and how many GPUs Vast counts on it",
    ),
    (
        "GET",
        "/api/v0/machines/{machine}/contracts/",
        "Its renters, running and stored, and the GPUs of each",
    ),
    (
        "GET",
        "/api/v1/instances/",
        "Your own instances, to find hostmux's blocks",
    ),
    (
        "POST",
        "/api/v0/bundles/",
        "The offers of this machine, to make a block from",
    ),
    (
        "PUT",
        "/api/v0/asks/{offer}/",
        "Make a block: rent this machine to yourself, unbilled",
    ),
    ("DELETE", "/api/v0/instances/{instance}/", "Remove a block"),
    (
        "PUT",
        "/api/v0/machines/0/minbid/",
        "Check that the key cannot list or price",
    ),
    (
        "DELETE",
        "/api/v0/instances/0/",
        "Check that the key can make and remove a block",
    ),
];

/// The calls that make a listing. Setup alone makes them, with a key of its own
/// that is forgotten afterwards, and only a build with the feature `vast-listing`
/// can. The coordinator has no way to them.
pub const LISTING_CALLS: &[(&str, &str, &str)] = &[(
    "PUT",
    "/api/v0/machines/create_asks/",
    "Make this machine's listing, or give it new values",
)];

/// One call.
#[derive(Clone, Debug)]
pub(super) enum Call {
    Machine,
    Contracts,
    Instances {
        after: Option<String>,
    },
    Offers {
        disk_gb: u64,
    },
    Create {
        offer: u64,
        body: Value,
    },
    Destroy {
        instance: u64,
    },
    TryToPrice,
    TryToDestroy,
    #[cfg(feature = "vast-listing")]
    List {
        body: Value,
    },
}

impl Call {
    /// Its place in [`CALLS`], with [`LISTING_CALLS`] after them.
    const fn kind(&self) -> usize {
        match self {
            Self::Machine => 0,
            Self::Contracts => 1,
            Self::Instances { .. } => 2,
            Self::Offers { .. } => 3,
            Self::Create { .. } => 4,
            Self::Destroy { .. } => 5,
            Self::TryToPrice => 6,
            Self::TryToDestroy => 7,
            #[cfg(feature = "vast-listing")]
            Self::List { .. } => CALLS.len(),
        }
    }

    /// The method and the path.
    fn row(&self) -> (&'static str, &'static str) {
        let mut rows = CALLS.iter().chain(LISTING_CALLS);
        let row = rows.nth(self.kind()).expect("every kind has a row");
        (row.0, row.1)
    }

    pub(super) fn path(&self, machine: u64) -> String {
        let path = self.row().1.replace("{machine}", &machine.to_string());
        match self {
            Self::Machine => path + "?owner=me",
            Self::Instances { after: None } => path + "?limit=25",
            Self::Instances { after: Some(after) } => {
                format!("{path}?limit=25&after_token={}", escaped(after))
            }
            Self::Create { offer, .. } => path.replace("{offer}", &offer.to_string()),
            Self::Destroy { instance } => path.replace("{instance}", &instance.to_string()),
            Self::Contracts | Self::Offers { .. } | Self::TryToPrice | Self::TryToDestroy => path,
            #[cfg(feature = "vast-listing")]
            Self::List { .. } => path,
        }
    }

    fn body(&self, machine: u64) -> Option<Value> {
        match self {
            Self::Machine | Self::Contracts | Self::Instances { .. } => None,
            Self::Offers { disk_gb } => Some(json!({
                "machine_id": { "eq": machine },
                "type": "on-demand",
                "order": [["score", "desc"]],
                "limit": 64,
                "allocated_storage": disk_gb,
            })),
            Self::Create { body, .. } => Some(body.clone()),
            #[cfg(feature = "vast-listing")]
            Self::List { body } => Some(body.clone()),
            Self::Destroy { .. } | Self::TryToPrice | Self::TryToDestroy => Some(json!({})),
        }
    }

    /// Whether it only reads, so that it can be made again without a thought. What
    /// writes rests on a look, and whoever asks for it looks again first.
    const fn is_read(&self) -> bool {
        self.kind() < 4
    }
}

fn escaped(text: &str) -> String {
    text.bytes()
        .map(|byte| match byte {
            b if b.is_ascii_alphanumeric() => char::from(b).to_string(),
            b => format!("%{b:02X}"),
        })
        .collect()
}

/// How long things may take.
#[derive(Clone, Copy, Debug)]
pub struct Pace {
    /// One call of the adapter, whatever it asks of Vast.
    pub call: Duration,
    /// One request.
    pub request: Duration,
    /// Between two requests of one kind, until Vast says otherwise.
    pub interval: Duration,
    /// Between two looks at something that is about to change.
    pub poll: Duration,
    /// How long after a change Vast's lists may still show what was before it.
    pub settle: Duration,
}

impl Default for Pace {
    fn default() -> Self {
        Self {
            call: Duration::from_secs(38),
            request: Duration::from_secs(4),
            interval: Duration::from_millis(1500),
            poll: Duration::from_millis(1500),
            settle: Duration::from_secs(12),
        }
    }
}

/// The longest pause that hostmux gets used to. A longer one that Vast names is
/// kept once.
pub(super) const LONGEST_PAUSE: Duration = Duration::from_secs(6);

/// The longest wait that is kept, in seconds. Until it is over, nothing of its
/// kind is sent.
const LONGEST_WAIT: f64 = 3600.0;

/// How long hostmux keeps to a pause that Vast asked for. After it, the usual
/// one is tried again.
const PAUSE_IS_KEPT: Duration = Duration::from_secs(600);

/// One kind of call.
#[derive(Clone, Copy)]
struct Lane {
    /// When the last one was made.
    last: Option<Duration>,
    /// When the next one may be made.
    next: Duration,
    /// The pause between two.
    pause: Duration,
    /// Until when that is more than the usual one.
    kept_until: Duration,
}

#[derive(Default)]
struct Traffic {
    lanes: BTreeMap<usize, Lane>,
    /// How long an answer takes, by the slowest of the last few.
    latency: Duration,
}

/// When a call has to be over.
#[derive(Clone, Copy)]
pub(super) struct Limit {
    /// It is not begun after this.
    pub(super) start: Duration,
    /// It returns by this.
    pub(super) end: Duration,
}

impl From<Duration> for Limit {
    fn from(until: Duration) -> Self {
        Self {
            start: until,
            end: until,
        }
    }
}

/// What Vast answered.
pub(super) struct Answer {
    pub(super) status: u16,
    text: String,
}

impl Answer {
    /// All of it. It can hold a key, so it is looked through and never shown.
    pub(super) fn text(&self) -> &str {
        &self.text
    }
}

/// Why there is no answer.
pub(super) enum Silence {
    /// It was not asked, or refused to look at the request: nothing happened.
    NotAsked(String),
    /// It may have done what it was asked.
    Unclear(String),
}

impl From<Silence> for AdapterError {
    fn from(silence: Silence) -> Self {
        match silence {
            Silence::NotAsked(why) | Silence::Unclear(why) => Self::Unreachable(why),
        }
    }
}

pub(super) struct Client {
    agent: ureq::Agent,
    address: String,
    machine: u64,
    key: Key,
    clock: Arc<dyn Clock>,
    pace: Pace,
    /// Locked for the whole of a call, so that there is one at a time.
    traffic: Mutex<Traffic>,
}

/// The files in which the common Linux distributions, and macOS, keep the
/// certificates they trust.
const TRUSTED: &[&str] = &[
    "/etc/ssl/certs/ca-certificates.crt",
    "/etc/pki/tls/certs/ca-bundle.crt",
    "/etc/ssl/ca-bundle.pem",
    "/etc/pki/ca-trust/extracted/pem/tls-ca-bundle.pem",
    "/etc/ssl/cert.pem",
];

fn trusted() -> Result<Vec<Certificate<'static>>, String> {
    let bundle = TRUSTED
        .iter()
        .find_map(|path| fs::read(path).ok())
        .ok_or_else(|| format!("no trusted certificates in any of {}", TRUSTED.join(", ")))?;
    let found: Vec<_> = ureq::tls::parse_pem(&bundle)
        .filter_map(|item| match item {
            Ok(PemItem::Certificate(certificate)) => Some(certificate),
            _ => None,
        })
        .collect();
    if found.is_empty() {
        return Err("the system's file of trusted certificates holds none".to_owned());
    }
    Ok(found)
}

#[expect(
    deprecated,
    reason = "rustls prefers a provider with post-quantum key exchange, whose C library needs \
              cmake to build. ring is still maintained and Vast's API accepts it"
)]
fn cryptography() -> Arc<rustls::crypto::CryptoProvider> {
    Arc::new(rustls::crypto::ring::default_provider())
}

impl Client {
    /// `address` is [`ADDRESS`], but for tests, whose double has no TLS.
    pub(super) fn new(
        address: &str,
        machine: u64,
        key: Key,
        clock: Arc<dyn Clock>,
        pace: Pace,
    ) -> Result<Self, String> {
        let is_secure = address.starts_with("https:");
        let mut config = ureq::Agent::config_builder()
            .http_status_as_error(false)
            .https_only(is_secure)
            // The key goes to Vast and is not carried on to anywhere else.
            .max_redirects(0)
            .max_redirects_will_error(false)
            .proxy(None)
            .user_agent(format!("hostmux/{VERSION}"));
        if is_secure {
            let tls = TlsConfig::builder()
                .root_certs(RootCerts::from(trusted()?))
                .unversioned_rustls_crypto_provider(cryptography())
                .build();
            config = config.tls_config(tls);
        }
        Ok(Self {
            agent: config.build().new_agent(),
            address: address.to_owned(),
            machine,
            key,
            clock,
            pace,
            traffic: Mutex::default(),
        })
    }

    pub(super) const fn machine(&self) -> u64 {
        self.machine
    }

    pub(super) const fn pace(&self) -> &Pace {
        &self.pace
    }

    pub(super) fn now(&self) -> Duration {
        self.clock.elapsed()
    }

    /// Waits a moment before the next look, if there is time for another.
    pub(super) fn wait(&self, how_long: Duration, until: Duration) -> bool {
        let has_time = self.now() + how_long < until;
        if has_time {
            self.clock.sleep(how_long);
        }
        has_time
    }

    pub(super) fn clean(&self, text: &str) -> String {
        self.key.clean(text)
    }

    fn traffic(&self) -> MutexGuard<'_, Traffic> {
        self.traffic.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// How long an answer takes.
    pub(super) fn latency(&self) -> Duration {
        self.traffic().latency
    }

    /// The pause between two calls of this kind.
    pub(super) fn pause(&self, call: &Call) -> Duration {
        let traffic = self.traffic();
        let lane = traffic.lanes.get(&call.kind());
        lane.map_or(self.pace.interval, |lane| lane.pause)
    }

    /// How long it is until Vast takes a call of this kind.
    pub(super) fn rest(&self, call: &Call) -> Duration {
        let traffic = self.traffic();
        let lane = traffic.lanes.get(&call.kind());
        lane.map_or(Duration::ZERO, |lane| lane.next.saturating_sub(self.now()))
    }

    /// Makes a call and gives the answer, whatever its status. One that only reads
    /// is made again if it came too soon.
    pub(super) fn send(&self, call: &Call, limit: impl Into<Limit>) -> Result<Answer, Silence> {
        let Limit { start, end } = limit.into();
        let mut traffic = self.traffic();
        let Traffic { lanes, latency } = &mut *traffic;
        let usual = self.pace.interval;
        let lane = lanes.entry(call.kind()).or_insert(Lane {
            last: None,
            next: Duration::ZERO,
            pause: usual,
            kept_until: Duration::ZERO,
        });
        let mut has_failed = false;
        loop {
            let pause = lane.next.saturating_sub(self.now());
            if self.now() + pause >= start {
                return Err(Silence::NotAsked(
                    "there is not enough time to ask Vast, which wants a pause between requests"
                        .to_owned(),
                ));
            }
            if !pause.is_zero() {
                self.clock.sleep(pause);
            }
            let begun = self.now();
            let left = end.saturating_sub(begun).min(self.pace.request);
            let last = lane.last.replace(begun);
            let sent = self.once(call, left);
            let now = self.now();
            *latency = (now - begun).max(*latency * 3 / 4);
            if now > lane.kept_until {
                lane.pause = usual;
            }
            lane.next = now + lane.pause;
            match sent {
                // More searches than Vast allows. No pause within reach helps.
                Ok(answer) if answer.text.contains("search_quota_exceeded") => return Ok(answer),
                Ok(answer) if answer.status == 429 => {
                    // It did not look at the request.
                    let since_last = last.map_or(Duration::ZERO, |last| begun - last);
                    let (wait, pause) = match (threshold(&answer.text), retry_after(&answer.text)) {
                        (Some(pause), _) => (pause, pause),
                        // This much more than the pause that was too short.
                        (None, Some(more)) => (more, since_last.min(lane.pause) + more),
                        (None, None) => {
                            let pause = (lane.pause * 2).max(Duration::from_secs(1));
                            (pause.min(LONGEST_PAUSE), pause)
                        }
                    };
                    lane.pause = pause.min(LONGEST_PAUSE);
                    lane.kept_until = now + PAUSE_IS_KEPT;
                    lane.next = now + wait;
                    if !call.is_read() {
                        return Ok(answer);
                    }
                }
                Ok(answer) if answer.status >= 500 && call.is_read() && !has_failed => {
                    has_failed = true;
                }
                Ok(answer) => return Ok(answer),
                Err(why) => {
                    if !call.is_read() || has_failed {
                        return Err(Silence::Unclear(self.clean(&why)));
                    }
                    has_failed = true;
                }
            }
        }
    }

    fn once(&self, call: &Call, limit: Duration) -> Result<Answer, String> {
        let url = format!("{}{}", self.address, call.path(self.machine));
        let body = call.body(self.machine).map(|body| body.to_string());
        let headers = [
            ("Authorization", self.key.header()),
            ("Accept", "application/json".to_owned()),
            ("Content-Type", "application/json".to_owned()),
        ];
        // One type for each request with a body and each without.
        macro_rules! prepared {
            ($request:expr) => {{
                let mut request = $request;
                for (name, value) in &headers {
                    request = request.header(*name, value);
                }
                request
                    .config()
                    .timeout_global(Some(limit.max(Duration::from_millis(1))))
                    .build()
            }};
        }
        let agent = &self.agent;
        let body = body.unwrap_or_default();
        let sent = match call.row().0 {
            "GET" => prepared!(agent.get(&url)).call(),
            "POST" => prepared!(agent.post(&url)).send(&body),
            "PUT" => prepared!(agent.put(&url)).send(&body),
            _ => prepared!(agent.delete(&url)).force_send_body().send(&body),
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

    /// Makes a call that only reads and understands the answer.
    pub(super) fn read<T: DeserializeOwned>(
        &self,
        call: &Call,
        limit: impl Into<Limit>,
    ) -> Result<T, AdapterError> {
        let answer = self.send(call, limit)?;
        if answer.status != 200 {
            return Err(self.refused(&answer));
        }
        self.understood(&answer)
    }

    /// Takes an answer apart. What it held is not in the error: an answer can
    /// hold a key.
    pub(super) fn understood<T: DeserializeOwned>(
        &self,
        answer: &Answer,
    ) -> Result<T, AdapterError> {
        serde_json::from_str(&answer.text).map_err(|error| {
            AdapterError::Failed(format!(
                "an answer of Vast's is not as expected, at line {} column {}",
                error.line(),
                error.column()
            ))
        })
    }

    /// What an answer that is not a success means.
    pub(super) fn refused(&self, answer: &Answer) -> AdapterError {
        let why = self.said(answer);
        match answer.status {
            401 => AdapterError::Denied(why),
            403 if missing_permission(answer.text()).is_some() => AdapterError::Denied(why),
            // It is counted as a word against the key. Whether it is one, it does not say.
            403 => AdapterError::Denied(format!("{UNEXPLAINED} {why}")),
            status @ 300..=399 => AdapterError::Failed(format!(
                "Vast answered {status}: it has moved an address that hostmux asks. That needs a newer \
                 version of hostmux, and no other key"
            )),
            status if status >= 500 => {
                AdapterError::Unreachable(format!("Vast answered {status} {why}"))
            }
            status => AdapterError::Failed(format!("Vast answered {status} {why}")),
        }
    }

    /// Vast's own words in a refusal, fit for a log.
    pub(super) fn said(&self, answer: &Answer) -> String {
        #[derive(Deserialize)]
        struct Said {
            msg: Option<String>,
            message: Option<String>,
            error: Option<String>,
        }
        let said: Option<Said> = serde_json::from_str(&answer.text).ok();
        let words = said.and_then(|said| said.msg.or(said.message).or(said.error));
        self.clean(&words.unwrap_or_default())
    }
}

/// The start of a refusal that names no permission and not the key either.
pub(super) const UNEXPLAINED: &str = "Vast answered 403";

/// The most that is read of an answer.
const LONGEST_ANSWER: u64 = 8 * 1024 * 1024;

/// The pause that Vast asks for, as in "endpoint threshold=4.5".
pub(super) fn threshold(text: &str) -> Option<Duration> {
    let (_, after) = text.split_once("threshold=")?;
    let number: String = after
        .chars()
        .take_while(|c| c.is_ascii_digit() || *c == '.')
        .collect();
    pause_of(number.trim_end_matches('.').parse().ok()?)
}

/// The wait that Vast asks for in its other refusal of the same kind, as in
/// `"retry_after": 1`.
pub(super) fn retry_after(text: &str) -> Option<Duration> {
    let answer: Value = serde_json::from_str(text).ok()?;
    pause_of(answer.get("retry_after")?.as_f64()?)
}

fn pause_of(seconds: f64) -> Option<Duration> {
    // A little more, since the two clocks do not agree on when a call was.
    (seconds >= 0.0)
        .then(|| Duration::from_secs_f64(seconds.min(LONGEST_WAIT)) + Duration::from_millis(100))
}
