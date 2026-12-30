//! Who may ask the page anything.
//!
//! The server listens on the loopback address, and that alone keeps nobody out: every user of
//! the machine can reach it, and so can every website that is open in the host's browser. So a
//! request has to name this server as its host, may come from no other site, and has to hold the
//! session that the one-time code of the link was exchanged for.

use std::fs::File;
use std::hint::black_box;
use std::io::{self, Read};
use std::sync::{Mutex, MutexGuard, PoisonError};
use std::time::{Duration, Instant};

use crate::http::Request;

/// How many random bytes are in a secret.
const BYTES: usize = 32;

/// Why a request is not answered.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Refusal {
    /// It names another host, as a request does whose name was made to lead here.
    OtherHost,
    /// Another site sent it.
    OtherSite,
    /// It holds no session.
    NoSession,
    /// The code of its link was used, is too old, or never was one.
    NoCode,
    /// It would change something and does not hold what only our own pages have.
    NoToken,
}

/// What opens the page once.
struct Code {
    text: String,
    until: Instant,
}

/// Lets in the one who opened the link.
pub(super) struct Gate {
    port: u16,
    /// `None` once it was used.
    code: Mutex<Option<Code>>,
    session: String,
    token: String,
}

/// Something that nobody can guess, as text.
pub(super) fn secret() -> io::Result<String> {
    let mut bytes = [0; BYTES];
    File::open("/dev/urandom")?.read_exact(&mut bytes)?;
    Ok(bytes.iter().map(|byte| format!("{byte:02x}")).collect())
}

/// Whether two texts are the same. How long it takes says nothing of where they differ.
pub(super) fn is_same(one: &str, other: &str) -> bool {
    let (one, other) = (one.as_bytes(), other.as_bytes());
    if one.len() != other.len() {
        return false;
    }
    let pairs = one.iter().zip(other);
    let differs = pairs.fold(0, |differs, (one, other)| {
        black_box(differs | (one ^ other))
    });
    black_box(differs) == 0
}

fn locked<T>(what: &Mutex<T>) -> MutexGuard<'_, T> {
    what.lock().unwrap_or_else(PoisonError::into_inner)
}

impl Gate {
    /// A gate with a new code, which is good for so long.
    pub(super) fn new(port: u16, life: Duration) -> io::Result<Self> {
        Ok(Self {
            port,
            code: Mutex::new(Some(Code {
                text: secret()?,
                until: Instant::now() + life,
            })),
            session: secret()?,
            token: secret()?,
        })
    }

    /// The code for the link. `None` if it was used.
    pub(super) fn code(&self) -> Option<String> {
        locked(&self.code).as_ref().map(|code| code.text.clone())
    }

    /// Whether the code was neither used nor can be any more.
    pub(super) fn is_too_late(&self) -> bool {
        let code = locked(&self.code);
        code.as_ref()
            .is_some_and(|code| Instant::now() >= code.until)
    }

    /// What our own forms hold.
    pub(super) fn token(&self) -> &str {
        &self.token
    }

    /// The name of the cookie. Cookies do not keep the ports of one host apart.
    fn cookie(&self) -> String {
        format!("hostmux-{}", self.port)
    }

    /// The header that gives the browser its session.
    pub(super) fn set_cookie(&self) -> String {
        format!(
            "Set-Cookie: {}={}; Path=/; HttpOnly; SameSite=Strict\r\n",
            self.cookie(),
            self.session
        )
    }

    /// Whether a request is for this server and from no other site. It has to be asked for
    /// every request. `is_entrance` is for the link's own page, which can be followed from
    /// anywhere.
    pub(super) fn is_ours(&self, request: &Request, is_entrance: bool) -> Result<(), Refusal> {
        let host = request.header("host").unwrap_or_default();
        // The address of the link alone. `localhost` can lead to another address of this machine,
        // where somebody else may listen on the same port. A browser leaves out the port 80.
        let is_named = host == format!("127.0.0.1:{}", self.port);
        if !is_named && (self.port, host) != (80, "127.0.0.1") {
            return Err(Refusal::OtherHost);
        }
        let is_reading = request.method == "GET";
        let origin = request.header("origin");
        let is_own = origin == Some(&format!("http://{host}"));
        // A browser sends it with everything that is no plain look.
        if !is_own && (request.has_header("origin") || !is_reading) {
            return Err(Refusal::OtherSite);
        }
        // Newer browsers say it of a look too. `none` is a link that the person opened.
        let site = request.header("sec-fetch-site");
        let is_known = matches!(site, Some("same-origin" | "none")) || is_entrance && is_reading;
        if request.has_header("sec-fetch-site") && !is_known {
            return Err(Refusal::OtherSite);
        }
        Ok(())
    }

    /// Whether a request holds the session.
    pub(super) fn has_session(&self, request: &Request) -> Result<(), Refusal> {
        let name = self.cookie();
        let cookies = request.headers.iter();
        let cookies = cookies.filter(|(name, _)| name.eq_ignore_ascii_case("cookie"));
        let mut cookies = cookies.flat_map(|(_, value)| value.split(';'));
        let holds = cookies.any(|cookie| {
            let (known, value) = cookie.trim().split_once('=').unwrap_or_default();
            known == name && is_same(value, &self.session)
        });
        match holds {
            true => Ok(()),
            false => Err(Refusal::NoSession),
        }
    }

    /// Whether a form is one of ours.
    pub(super) fn has_token(&self, given: Option<&String>) -> Result<(), Refusal> {
        match given.is_some_and(|given| is_same(given, &self.token)) {
            true => Ok(()),
            false => Err(Refusal::NoToken),
        }
    }

    /// Takes the code of the link. It is good once, and only for a while.
    pub(super) fn exchange(&self, given: &str) -> Result<(), Refusal> {
        let mut code = locked(&self.code);
        let is_good = code
            .as_ref()
            .is_some_and(|code| is_same(given, &code.text) && Instant::now() < code.until);
        if !is_good {
            return Err(Refusal::NoCode);
        }
        *code = None;
        Ok(())
    }
}
