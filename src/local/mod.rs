//! The local interface: HTTP with JSON on a Unix socket, through which a
//! marketplace's own agent asks for GPUs. `api/local/openapi.yaml` describes
//! it, and a test holds this code to that document.

pub mod client;
mod peer;
#[cfg(test)]
mod tests;
#[cfg(feature = "usage")]
mod usage;

use std::cell::Cell;
use std::collections::{BTreeMap, BTreeSet};
use std::fs::{self, Permissions};
use std::io;
use std::os::unix::fs::{FileTypeExt, PermissionsExt};
use std::os::unix::net::{UnixListener, UnixStream};
use std::path::Path;
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::thread;
use std::time::Duration;

use serde::de::Error;
use serde::{Deserialize, Deserializer, Serialize};

use crate::coordinator::book::Kind;
use crate::coordinator::view::View;
use crate::coordinator::{Caller, Coordinator, HoldRequest, Outcome, Refusal};
use crate::http::{self, Request, Unread};
use crate::names::{Class, GpuId, Marketplace, Reference};
use crate::threads;

/// The most disk one hold can ask for.
pub const MOST_DISK_GB: u64 = 1_000_000;
/// The longest that a hold may wait for a displaced renter.
pub const LONGEST_WAIT_S: u64 = 900;

/// Every operation: its method, its path and its name in the document.
pub const OPERATIONS: &[(&str, &str, &str)] = &[
    ("GET", "/v1/status", "getStatus"),
    ("GET", "/v1/gpus", "listGpus"),
    ("POST", "/v1/holds", "createHold"),
    ("POST", "/v1/holds/{id}/release", "releaseHold"),
    ("GET", "/v1/events", "streamEvents"),
    ("GET", "/v1/report", "getReport"),
    #[cfg(feature = "usage")]
    ("GET", "/v1/usage", "getUsage"),
    #[cfg(feature = "usage")]
    ("POST", "/v1/usage/clear", "clearUsage"),
];

/// How much one caller can take of the coordinator.
#[derive(Clone, Copy, Debug)]
pub struct Limits {
    /// How long a request may take to arrive.
    pub read: Duration,
    /// How long the write of an answer, or of one line of a stream, may take, however slowly the
    /// caller reads.
    pub write: Duration,
    /// How often an event stream shows that it is alive.
    pub heartbeat: Duration,
    /// The most connections one user may have open.
    pub connections: usize,
    /// How many of those may be event streams.
    pub streams: usize,
}

impl Default for Limits {
    fn default() -> Self {
        Self {
            read: Duration::from_secs(10),
            write: Duration::from_secs(10),
            heartbeat: Duration::from_secs(15),
            connections: 16,
            streams: 4,
        }
    }
}

#[derive(Clone, Copy, Default)]
struct Open {
    connections: usize,
    streams: usize,
}

/// Serves one coordinator's local interface.
pub struct Server {
    coordinator: Arc<Coordinator>,
    callers: BTreeMap<u32, Caller>,
    limits: Limits,
    open: Mutex<BTreeMap<u32, Open>>,
}

/// Makes the socket, in place of one that an earlier run left behind.
///
/// Its user and group may connect. That alone lets nobody do anything: every
/// connection is also identified by the user that opened it.
///
/// # Errors
///
/// Fails if something other than a socket is at the path.
pub fn bind(path: &Path) -> io::Result<UnixListener> {
    match fs::symlink_metadata(path) {
        Ok(found) if found.file_type().is_socket() => fs::remove_file(path)?,
        Ok(_) => return Err(io::Error::from(io::ErrorKind::AlreadyExists)),
        Err(error) if error.kind() == io::ErrorKind::NotFound => {}
        Err(error) => return Err(error),
    }
    let listener = UnixListener::bind(path)?;
    fs::set_permissions(path, Permissions::from_mode(0o660))?;
    Ok(listener)
}

impl Server {
    /// A server that answers these users and no others.
    #[must_use]
    pub fn new(
        coordinator: Arc<Coordinator>,
        callers: BTreeMap<u32, Caller>,
        limits: Limits,
    ) -> Arc<Self> {
        Arc::new(Self {
            coordinator,
            callers,
            limits,
            open: Mutex::default(),
        })
    }

    /// Answers connections, each on a thread of its own, for as long as the
    /// process lives. There are at most as many threads as the known callers'
    /// limits add up to.
    pub fn serve(self: &Arc<Self>, listener: &UnixListener) {
        self.serve_until(listener, &|| false);
    }

    /// The same up to the first connection after `is_over` says yes. That one gets no answer.
    pub fn serve_until(self: &Arc<Self>, listener: &UnixListener, is_over: &dyn Fn() -> bool) {
        loop {
            match listener.accept() {
                Ok(_) if is_over() => return,
                Ok((stream, _)) => self.take(stream),
                // Such as too many open files. It passes when some close, and
                // the pause keeps this from spinning until then.
                Err(_) => thread::sleep(Duration::from_millis(100)),
            }
        }
    }

    fn take(self: &Arc<Self>, stream: UnixStream) {
        // This answer fits in the socket's buffer. If ever it did not, the
        // caller would lose it, and nobody else would wait.
        let turn_away = |status, code, message| {
            let _ = stream.set_nonblocking(true);
            let _ = http::respond(&stream, status, &problem(code, message), self.limits.write);
        };
        let Ok(user) = peer::user(&stream) else {
            return;
        };
        let Some(caller) = self.callers.get(&user).cloned() else {
            let message = "this user is not a marketplace's agent on this machine";
            return turn_away(403, "unknown_caller", message);
        };
        let Some(slot) = Slot::take(self, user) else {
            let message = "this user has too many connections open";
            return turn_away(503, "too_many_connections", message);
        };
        let server = Arc::clone(self);
        // If no thread can start, the connection closes, and the caller treats
        // that as a coordinator that is down.
        let _ = threads::start("caller", move || {
            // A caller that cannot be written to is gone, whatever the reason.
            // Its holds stand, and it can ask again with the same reference.
            let _ = server.answer(&stream, &caller, &slot);
        });
    }

    fn answer(&self, stream: &UnixStream, caller: &Caller, slot: &Slot) -> io::Result<()> {
        let limit = self.limits.write;
        let request = match http::read(stream, self.limits.read) {
            Ok(request) => request,
            Err(unread) => {
                let (status, code, message) = match unread {
                    Unread::Gone => return Ok(()),
                    Unread::TooSlow => (408, "too_slow", "the request did not arrive in time"),
                    Unread::TooLong => (413, "too_long", "the request is too long"),
                    Unread::Malformed(why) => (400, "bad_request", why),
                };
                return http::respond(stream, status, &problem(code, message), limit);
            }
        };
        if (request.method.as_str(), request.path.as_str()) == ("GET", "/v1/events") {
            return self.stream(stream, caller, slot);
        }
        let (status, body) = self.reply(stream, caller, &request);
        http::respond(stream, status, &body, limit)
    }

    fn reply(&self, stream: &UnixStream, caller: &Caller, request: &Request) -> (u16, Vec<u8>) {
        #[cfg(feature = "usage")]
        if let Some(reply) = usage::reply(&self.coordinator, caller, request) {
            return reply.unwrap_or_else(|error| error);
        }
        let release = request
            .path
            .strip_prefix("/v1/holds/")
            .and_then(|rest| rest.strip_suffix("/release"))
            .filter(|id| !id.is_empty() && !id.contains('/'));
        let reply = match (request.method.as_str(), request.path.as_str(), release) {
            ("GET", "/v1/status", _) => Ok(ok(200, &self.coordinator.view(caller).status)),
            ("GET", "/v1/gpus", _) => self.gpus(caller),
            ("GET", "/v1/report", _) => match caller {
                Caller::Host => Ok(ok(200, &self.coordinator.report())),
                Caller::Marketplace(_) => Err(refused(Refusal::Forbidden)),
            },
            ("POST", "/v1/holds", _) => self.create(stream, caller, &request.body),
            ("POST", _, Some(id)) => self.release(caller, id, &request.body),
            (_, "/v1/status" | "/v1/gpus" | "/v1/holds" | "/v1/events" | "/v1/report", _)
            | (_, _, Some(_)) => Err(no_such_method()),
            _ => Err((404, problem("not_found", "there is nothing at this path"))),
        };
        reply.unwrap_or_else(|error| error)
    }

    fn gpus(&self, caller: &Caller) -> Reply {
        let gpus = self
            .coordinator
            .view(caller)
            .gpus
            .ok_or_else(|| refused(Refusal::MachineUnreadable))?;
        Ok(ok(200, &serde_json::json!({ "gpus": gpus })))
    }

    fn create(&self, stream: &UnixStream, caller: &Caller, body: &[u8]) -> Reply {
        let request = read_body::<CreateHold>(body)?.check()?;
        let hold = self
            .coordinator
            .create_hold_while(caller, &request, &|| peer::is_there(stream))
            .map_err(refused)?;
        Ok(ok(201, &hold))
    }

    fn release(&self, caller: &Caller, id: &str, body: &[u8]) -> Reply {
        let outcome = if body.is_empty() {
            None
        } else {
            read_body::<ReleaseHold>(body)?.outcome
        };
        let hold = self
            .coordinator
            .release_hold(caller, id, outcome)
            .map_err(refused)?;
        Ok(ok(200, &hold))
    }

    /// Sends the caller's whole view, and again each time it changes. Nothing
    /// is queued: a caller that reads slowly gets the latest view next, and one
    /// that does not read at all is let go once a write has waited too long.
    fn stream(&self, stream: &UnixStream, caller: &Caller, slot: &Slot) -> io::Result<()> {
        let limit = self.limits.write;
        if !slot.become_stream() {
            let message = "this user has too many event streams open";
            return http::respond(
                stream,
                503,
                &problem("too_many_connections", message),
                limit,
            );
        }
        let mut view = self.coordinator.view(caller);
        http::begin_stream(stream, "", limit)?;
        send(stream, &Event::State(&view), limit)?;
        loop {
            match self
                .coordinator
                .next_view(caller, &view, self.limits.heartbeat)
            {
                Some(next) => {
                    view = next;
                    send(stream, &Event::State(&view), limit)?;
                }
                // This also finds a reader that has gone.
                None => send(stream, &Event::Heartbeat, limit)?,
            }
        }
    }

    fn open(&self) -> MutexGuard<'_, BTreeMap<u32, Open>> {
        // The counts are right after every statement that changes them.
        self.open.lock().unwrap_or_else(PoisonError::into_inner)
    }
}

/// One connection's place among those its user may have open.
struct Slot {
    server: Arc<Server>,
    user: u32,
    streams: Cell<bool>,
}

impl Slot {
    fn take(server: &Arc<Server>, user: u32) -> Option<Self> {
        let mut open = server.open();
        let count = open.entry(user).or_default();
        if count.connections >= server.limits.connections {
            return None;
        }
        count.connections += 1;
        Some(Self {
            server: Arc::clone(server),
            user,
            streams: Cell::new(false),
        })
    }

    fn become_stream(&self) -> bool {
        let mut open = self.server.open();
        let count = open.entry(self.user).or_default();
        if count.streams >= self.server.limits.streams {
            return false;
        }
        count.streams += 1;
        self.streams.set(true);
        true
    }
}

impl Drop for Slot {
    fn drop(&mut self) {
        let mut open = self.server.open();
        let count = open.entry(self.user).or_default();
        count.connections -= 1;
        if self.streams.get() {
            count.streams -= 1;
        }
    }
}

/// One line of the event stream.
#[derive(Serialize)]
#[serde(tag = "type", rename_all = "snake_case")]
enum Event<'a> {
    State(&'a View),
    Heartbeat,
}

fn send(stream: &UnixStream, event: &Event, limit: Duration) -> io::Result<()> {
    let mut line = json(event);
    line.push(b'\n');
    http::write_all(stream, &line, limit)
}

/// An answer, or the answer that says why there is none.
type Reply = Result<(u16, Vec<u8>), (u16, Vec<u8>)>;

fn json(value: &impl Serialize) -> Vec<u8> {
    serde_json::to_vec(value).expect("every answer has text for its keys")
}

fn ok(status: u16, value: &impl Serialize) -> (u16, Vec<u8>) {
    (status, json(value))
}

fn problem(code: &str, message: &str) -> Vec<u8> {
    json(&serde_json::json!({ "error": { "code": code, "message": message } }))
}

fn no_such_method() -> (u16, Vec<u8>) {
    let message = "this path does not take that method";
    (405, problem("method_not_allowed", message))
}

fn bad(message: &str) -> (u16, Vec<u8>) {
    (400, problem("bad_request", message))
}

fn refused(refusal: Refusal) -> (u16, Vec<u8>) {
    let (status, code) = match refusal {
        Refusal::Forbidden => (403, "forbidden"),
        Refusal::UnknownGpu => (409, "unknown_gpu"),
        Refusal::GpuHeld => (409, "gpu_held"),
        Refusal::GpuBusy => (409, "gpu_busy"),
        Refusal::IdleGpusAvailable => (409, "idle_gpus_available"),
        Refusal::DisplacementTimedOut => (409, "displacement_timed_out"),
        Refusal::BlockUnconfirmed => (409, "block_unconfirmed"),
        Refusal::SharingFailed => (409, "sharing_failed"),
        Refusal::HoldConflicted => (409, "hold_conflicted"),
        Refusal::CallerGone => (409, "caller_gone"),
        Refusal::ReferenceInUse => (409, "ref_in_use"),
        Refusal::InProgress => (409, "in_progress"),
        Refusal::UnknownHold => (404, "unknown_hold"),
        Refusal::NotARehearsal => (400, "bad_request"),
        Refusal::NeedsRepair => (503, "repair_needed"),
        Refusal::MarketplaceUnavailable => (503, "marketplace_unavailable"),
        Refusal::MachineUnreadable => (503, "machine_unreadable"),
        Refusal::StorageFailed => (500, "storage_failed"),
    };
    (status, problem(code, &refusal.to_string()))
}

fn read_body<'a, T: Deserialize<'a>>(body: &'a [u8]) -> Result<T, (u16, Vec<u8>)> {
    serde_json::from_slice(body).map_err(|error| bad(&error.to_string()))
}

/// Reads a whole number however it is written: in JSON, `5.0` is the integer 5.
fn whole<'de, D: Deserializer<'de>>(from: D) -> Result<u64, D::Error> {
    let number = serde_json::Number::deserialize(from)?;
    if let Some(whole) = number.as_u64() {
        return Ok(whole);
    }
    match number.as_f64() {
        // Beyond this every number is whole, and far over any limit here.
        #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
        Some(value) if value.fract() == 0.0 && (0.0..=9e15).contains(&value) => Ok(value as u64),
        _ => Err(D::Error::custom("a number here is whole and not negative")),
    }
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct CreateHold {
    gpus: Vec<GpuId>,
    #[serde(deserialize_with = "whole")]
    disk_gb: u64,
    #[serde(rename = "ref")]
    reference: Reference,
    class: Class,
    #[serde(default)]
    standing: bool,
    #[serde(default)]
    rehearsal: bool,
    #[serde(default, deserialize_with = "whole")]
    wait_s: u64,
    marketplace: Option<Marketplace>,
}

impl CreateHold {
    fn check(self) -> Result<HoldRequest, (u16, Vec<u8>)> {
        let count = self.gpus.len();
        let gpus: BTreeSet<GpuId> = self.gpus.into_iter().collect();
        if gpus.is_empty() || gpus.len() != count {
            return Err(bad("`gpus` must name at least one GPU, and each one once"));
        }
        if self.disk_gb > MOST_DISK_GB {
            return Err(bad("`disk_gb` is more than a hold can ask for"));
        }
        if self.wait_s > LONGEST_WAIT_S {
            return Err(bad("`wait_s` is longer than a hold may wait"));
        }
        let kind = match (self.standing, self.rehearsal) {
            (false, false) => Kind::Renter,
            (true, false) => Kind::Standing,
            (false, true) => Kind::Rehearsal,
            (true, true) => return Err(bad("a hold is not both standing and a rehearsal")),
        };
        Ok(HoldRequest {
            gpus,
            disk_gb: self.disk_gb,
            reference: self.reference,
            class: self.class,
            kind,
            marketplace: self.marketplace,
            wait: Duration::from_secs(self.wait_s),
        })
    }
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct ReleaseHold {
    outcome: Option<Outcome>,
}
