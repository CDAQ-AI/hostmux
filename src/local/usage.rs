//! The host's questions about the rental record.

use super::{Reply, bad, ok, problem, refused};
use crate::coordinator::{Caller, Coordinator, Refusal};
use crate::http::Request;
use crate::usage::{Day, KEPT_DAYS};

/// How many days an answer is about if nobody says it.
const DAYS: u64 = 30;

/// The answer to a request at one of these paths. `None` for any other.
pub(super) fn reply(of: &Coordinator, caller: &Caller, request: &Request) -> Option<Reply> {
    let (path, query) = match request.path.split_once('?') {
        Some((path, query)) => (path, Some(query)),
        None => (request.path.as_str(), None),
    };
    let reply = match (request.method.as_str(), path) {
        ("GET", "/v1/usage") | ("POST", "/v1/usage/clear") if !caller.is_host() => {
            Err(refused(Refusal::Forbidden))
        }
        ("GET", "/v1/usage") => read(of, query.unwrap_or_default()),
        ("POST", "/v1/usage/clear") if query.is_none() => clear(of),
        (_, "/v1/usage") => Err(super::no_such_method()),
        (_, "/v1/usage/clear") if query.is_none() => Err(super::no_such_method()),
        _ => return None,
    };
    Some(reply)
}

fn unreadable(error: &std::io::Error) -> (u16, Vec<u8>) {
    let why = format!("the rental record cannot be read or removed: {error}");
    (500, problem("usage_failed", &why))
}

fn no_record() -> (u16, Vec<u8>) {
    let why = "this coordinator keeps no rental record";
    (404, problem("not_found", why))
}

fn read(of: &Coordinator, query: &str) -> Reply {
    let (usage, everyone) = of.usage().ok_or_else(no_record)?;
    let (mut from, mut to) = (None, None);
    for part in query.split('&').filter(|part| !part.is_empty()) {
        let (name, value) = part.split_once('=').unwrap_or((part, ""));
        let place = match name {
            "from" => &mut from,
            "to" => &mut to,
            _ => return Err(bad("a period has `from` and `to`, and nothing else")),
        };
        let day = Day::try_from(value.to_owned()).map_err(|why| bad(&why.to_string()))?;
        if place.replace(day).is_some() {
            return Err(bad("`from` and `to` are each given once"));
        }
    }
    let to = to.unwrap_or_else(|| usage.today());
    let from = from.unwrap_or_else(|| to.back(DAYS - 1));
    if from > to {
        return Err(bad("`from` is after `to`"));
    }
    if to.number() - from.number() >= KEPT_DAYS {
        return Err(bad("a period has 400 days at the most"));
    }
    let answer = usage.answer(from, to, everyone);
    Ok(ok(200, &answer.map_err(|error| unreadable(&error))?))
}

fn clear(of: &Coordinator) -> Reply {
    let (usage, _) = of.usage().ok_or_else(no_record)?;
    usage.clear().map_err(|error| unreadable(&error))?;
    Ok(ok(200, &serde_json::json!({ "cleared": true })))
}
