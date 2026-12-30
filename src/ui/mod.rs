//! `hostmux ui`: setup as a page in the host's own browser.
//!
//! A small web server inside the tool, on the loopback address and nowhere else. It asks and
//! shows what `setup` does, through [`crate::setup::page`], and knows nothing of marketplaces or
//! of how a machine is changed.

mod files;
mod form;
mod gate;
mod html;
mod pages;
mod proof;
#[cfg(test)]
mod tests;

use std::collections::{BTreeMap, BTreeSet};
use std::io;
use std::net::{Ipv4Addr, Shutdown, TcpListener, TcpStream};
use std::panic::resume_unwind;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Condvar, LazyLock, Mutex, PoisonError};
use std::thread::{self, Scope, ScopedJoinHandle};
use std::time::{Duration, Instant};

use self::gate::{Gate, Refusal};
use self::pages::{Page, Site};
use self::proof::{CHALLENGE, Proof};
use crate::cli::{Exit, Session};
use crate::clock::Clock;
use crate::digest::for_browser;
use crate::engine::host::Look;
use crate::http::{self, Request, Unread};
use crate::recipe::Kit;
use crate::secret::keep_out_of_dumps;
use crate::setup::Hosts;
use crate::setup::page::{Form, Run, Screen, Wizard, Wrong};
use crate::{FIRST_SCREEN_CREDIT, VERSION};

/// How long things may take, and how many there may be.
#[derive(Clone, Copy, Debug)]
pub struct Limits {
    /// How long the link is good.
    pub link: Duration,
    /// How long the server stays with nobody using it.
    pub idle: Duration,
    /// How long a request may take to arrive, and an answer to be taken.
    pub request: Duration,
    /// How many connections there may be at a time.
    pub connections: usize,
    /// How much memory the thread of a connection has for its calls.
    pub stack: usize,
}

impl Default for Limits {
    fn default() -> Self {
        Self {
            link: Duration::from_secs(10 * 60),
            idle: Duration::from_secs(30 * 60),
            request: Duration::from_secs(10),
            connections: 32,
            stack: 2 * 1024 * 1024,
        }
    }
}

/// Why the server ended.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Ended {
    /// The host stopped it from the page.
    Stopped,
    /// Nobody used it for a while.
    Unused,
    /// Nobody opened the link while it was good.
    NotOpened,
}

/// `hostmux ui`: serves setup as a page until nobody uses it any more.
///
/// # Errors
///
/// Fails if the output cannot be written.
pub fn ui(args: &[&str], kit: &Kit, session: &mut Session<'_>) -> io::Result<Exit> {
    // Keys are typed into the page.
    keep_out_of_dumps()?;
    let port = match args {
        [] => Some(0),
        ["--port", port] => port.parse::<u16>().ok().filter(|port| *port > 0),
        _ => None,
    };
    let Some(port) = port else {
        writeln!(
            session.err,
            "hostmux: `ui` was not given options that it knows. A key is never one of them."
        )?;
        writeln!(session.err, "Run `hostmux help ui`.")?;
        return Ok(Exit::Usage);
    };
    // Loopback alone: no option and no setting has it listen anywhere else.
    let listener = match TcpListener::bind((Ipv4Addr::LOCALHOST, port)) {
        Ok(listener) => listener,
        Err(error) => {
            writeln!(
                session.err,
                "hostmux: the page cannot be served on port {port} of this machine: {error}. \
                 Without `--port`, hostmux takes one that is free. Nothing was changed."
            )?;
            return Ok(Exit::Failed);
        }
    };
    let limits = Limits::default();
    let look = session.hosts.look();
    let (hosts, clock, out) = (session.hosts, session.clock, &mut *session.out);
    let ended = serve(&listener, kit, hosts, clock, limits, |link, note| {
        writeln!(out, "hostmux {VERSION}")?;
        writeln!(out, "{FIRST_SCREEN_CREDIT}\n")?;
        let minutes = limits.link.as_secs() / 60;
        writeln!(
            out,
            "Open this in a browser on this machine. It works once, for {minutes} minutes:"
        )?;
        writeln!(out, "\n  {link}\n")?;
        let port = listener.local_addr()?.port();
        writeln!(
            out,
            "If your browser is on another computer, run this there first and leave it running:"
        )?;
        writeln!(out, "\n  {}\n", tunnel(&*look, port))?;
        if let Some(note) = note {
            writeln!(out, "{note}.\n")?;
        }
        let minutes = limits.idle.as_secs() / 60;
        writeln!(
            out,
            "Leave this running while you use the page. It ends {minutes} minutes after the last \
             use."
        )?;
        out.flush()
    })?;
    Ok(match ended {
        Ended::Stopped => {
            writeln!(session.out, "The page was stopped.")?;
            Exit::Ok
        }
        Ended::Unused => {
            writeln!(session.out, "Nobody used the page any more, so it ended.")?;
            Exit::Ok
        }
        Ended::NotOpened => {
            writeln!(
                session.err,
                "hostmux: nobody opened the link while it was good, so the page ended. Run \
                 `hostmux ui` again for a new one. Nothing was changed."
            )?;
            Exit::Attention
        }
    })
}

/// The line that leads a browser on another computer here.
fn tunnel(look: &dyn Look, port: u16) -> String {
    let is_plain = |text: &String| {
        let is_known = |c: char| c.is_ascii_alphanumeric() || matches!(c, '.' | '-' | '_' | ':');
        !text.is_empty() && !text.starts_with('-') && text.chars().all(is_known)
    };
    let variable = |name: &str| look.variable(name).filter(is_plain);
    let user = variable("SUDO_USER").or_else(|| variable("USER"));
    let user = user.unwrap_or_else(|| "<your user>".to_owned());
    // The address and the port that the host's own connection came to, if they are known. `sudo`
    // mostly hides them.
    let connection = look.variable("SSH_CONNECTION").unwrap_or_default();
    let mut parts = connection.split(' ').skip(2).map(str::to_owned);
    let (address, own_port) = (parts.next().filter(is_plain), parts.next());
    let through = match own_port.and_then(|port| port.parse::<u16>().ok()) {
        Some(22) | None => String::new(),
        Some(port) => format!("-p {port} "),
    };
    let address = address.unwrap_or_else(|| "<this machine>".to_owned());
    format!(
        "ssh -N -o ExitOnForwardFailure=yes -L 127.0.0.1:{port}:127.0.0.1:{port} \
         {through}{user}@{address}"
    )
}

/// What the server knows beside the answers.
struct Server<'a> {
    site: Site<'a>,
    gate: Gate,
    proof: Proof,
    limits: Limits,
    /// When someone with the session asked for something last.
    used: Mutex<Instant>,
    turn: Mutex<Turn>,
    changed: Condvar,
    /// The connections that are open, by a number of their own.
    open: Mutex<Open>,
    is_awake: AtomicBool,
}

/// What the thread that began the server has to do.
#[derive(Default)]
struct Turn {
    /// A plan that the host said yes to.
    run: Option<Run>,
    over: Option<Ended>,
}

#[derive(Default)]
struct Open {
    last: u64,
    streams: BTreeMap<u64, TcpStream>,
}

/// The place of a connection among those that are open, which is free again once this is dropped.
struct Place<'a>(&'a Mutex<Open>, u64);

impl Drop for Place<'_> {
    fn drop(&mut self) {
        drop(locked(self.0).streams.remove(&self.1));
    }
}

/// Serves the page on this listener until it ends. `tell` is given the link, and why nothing can
/// be changed from here if so. What is told there is for the host's terminal alone.
///
/// # Errors
///
/// Fails if the link cannot be made or told.
pub fn serve(
    listener: &TcpListener,
    kit: &Kit,
    hosts: &dyn Hosts,
    clock: Option<&dyn Clock>,
    limits: Limits,
    tell: impl FnOnce(&str, Option<&str>) -> io::Result<()>,
) -> io::Result<Ended> {
    let address = listener.local_addr()?;
    let server = Server {
        site: Site::new(Wizard::new(kit, hosts, clock), &gate::secret()?),
        gate: Gate::new(address.port(), limits.link)?,
        proof: Proof::new()?,
        limits,
        used: Mutex::new(Instant::now()),
        turn: Mutex::default(),
        changed: Condvar::new(),
        open: Mutex::default(),
        is_awake: AtomicBool::new(true),
    };
    let code = server.gate.code().unwrap_or_default();
    let link = format!("http://{address}/open?code={code}");
    tell(&link, server.site.wizard.cannot_change())?;
    let ended = thread::scope(|scope| {
        // Nothing has begun yet, so without it there is only no page.
        let door = thread::Builder::new().spawn_scoped(scope, || {
            // None is detached. `src/threads.rs` says why.
            let mut threads: Vec<ScopedJoinHandle<'_, ()>> = Vec::new();
            while server.is_awake.load(Ordering::SeqCst) {
                match listener.accept() {
                    Ok((stream, _)) if server.is_awake.load(Ordering::SeqCst) => {
                        let (ended, going) =
                            threads.into_iter().partition(ScopedJoinHandle::is_finished);
                        threads = going;
                        join(ended);
                        threads.extend(server.take(scope, stream));
                    }
                    Ok(_) => break,
                    // Mostly that too many files are open, which passes.
                    Err(_) => thread::sleep(Duration::from_millis(50)),
                }
            }
            threads
        })?;
        let ended = server.work(hosts);
        server.is_awake.store(false, Ordering::SeqCst);
        // The other thread waits for a connection, and this is one.
        let _ = TcpStream::connect(address);
        let threads = door.join().unwrap_or_else(|why| resume_unwind(why));
        // Browsers keep some open that they do not use, and nobody waits for those.
        for stream in locked(&server.open).streams.values() {
            let _ = stream.shutdown(Shutdown::Read);
        }
        join(threads);
        Ok::<_, io::Error>(ended)
    })?;
    Ok(ended)
}

fn locked<T>(what: &Mutex<T>) -> std::sync::MutexGuard<'_, T> {
    what.lock().unwrap_or_else(PoisonError::into_inner)
}

fn join(threads: Vec<ScopedJoinHandle<'_, ()>>) {
    for thread in threads {
        // One that panicked has said so, and ends its own connection alone.
        let _ = thread.join();
    }
}

/// An answer to a browser.
struct Reply {
    status: u16,
    /// Each with its end of a line.
    headers: String,
    body: Vec<u8>,
    /// The server ends once this was sent.
    is_last: bool,
}

/// What every answer says: load nothing from anywhere else, take a typeface or a drawing only if it
/// is in a page or a style of ours, run no script but our file and the two that are in our pages,
/// which the browser knows by their digests, and be in no other page's frame.
static GUARDS: LazyLock<String> = LazyLock::new(|| {
    let inline = files::INLINE.map(|script| format!("'{}'", for_browser(script.as_bytes())));
    format!(
        "Content-Security-Policy: default-src 'none'; script-src 'self' {}; style-src 'self'; \
         font-src data:; img-src data:; connect-src 'self'; form-action 'self'; base-uri 'none'; \
         frame-ancestors 'none'\r\n\
         X-Content-Type-Options: nosniff\r\n\
         X-Frame-Options: DENY\r\n\
         Referrer-Policy: same-origin\r\n\
         Cross-Origin-Opener-Policy: same-origin\r\n\
         Cross-Origin-Resource-Policy: same-origin\r\n",
        inline.join(" ")
    )
});

/// The paths of the screens.
const PATHS: &[(&str, Screen)] = &[
    ("/", Screen::Found),
    ("/marketplaces", Screen::Marketplaces),
    ("/keys", Screen::Keys),
    ("/price", Screen::Price),
    ("/priority", Screen::Priority),
    ("/last", Screen::Last),
    ("/review", Screen::Review),
];

/// The path of a screen.
fn path_of(screen: Screen) -> &'static str {
    let found = PATHS.iter().find(|(_, known)| *known == screen);
    found.map_or("/", |(path, _)| path)
}

/// For an answer that is no page.
const PLAIN: &str = "Content-Type: text/plain; charset=utf-8\r\nCache-Control: no-store\r\n";

impl Server<'_> {
    /// Does what the host says yes to, until the page is stopped or nobody uses it.
    fn work(&self, hosts: &dyn Hosts) -> Ended {
        let beat = (self.limits.idle.min(self.limits.link) / 4).min(Duration::from_secs(5));
        let mut turn = locked(&self.turn);
        loop {
            if let Some(run) = turn.run.take() {
                drop(turn);
                self.site.wizard.go(run, hosts);
                // How long nobody uses the page is counted from the end of a run.
                *locked(&self.used) = Instant::now();
                turn = locked(&self.turn);
                continue;
            }
            // One that was said yes to is on its way here.
            if !self.site.wizard.is_running() {
                if let Some(over) = turn.over {
                    return over;
                }
                if self.gate.is_too_late() {
                    return Ended::NotOpened;
                }
                if locked(&self.used).elapsed() >= self.limits.idle {
                    return Ended::Unused;
                }
            }
            let waited = self.changed.wait_timeout(turn, beat);
            turn = waited.unwrap_or_else(PoisonError::into_inner).0;
        }
    }

    fn tell(&self, change: impl FnOnce(&mut Turn)) {
        change(&mut locked(&self.turn));
        self.changed.notify_all();
    }

    /// Answers one connection on a thread of its own. With too many open, it is closed.
    fn take<'scope>(
        &'scope self,
        scope: &'scope Scope<'scope, '_>,
        stream: TcpStream,
    ) -> Option<ScopedJoinHandle<'scope, ()>> {
        let known = stream.try_clone().ok()?;
        let place = {
            let mut open = locked(&self.open);
            if open.streams.len() >= self.limits.connections {
                return None;
            }
            open.last += 1;
            let number = open.last;
            open.streams.insert(number, known);
            Place(&self.open, number)
        };
        let connection = thread::Builder::new().stack_size(self.limits.stack);
        let started = connection.spawn_scoped(scope, move || {
            // Both this and the stream have to go for the connection to end, also after a panic.
            let _place = place;
            let reply = match http::read(&stream, self.limits.request) {
                Ok(request) => Some(self.proven(&request, self.answer(&request))),
                // Browsers open connections ahead and never use them.
                Err(Unread::Gone | Unread::TooSlow) => None,
                Err(Unread::TooLong) => Some(self.refused(413)),
                Err(Unread::Malformed(_)) => Some(self.refused(400)),
            };
            if let Some(reply) = reply {
                let headers = format!("{}{}", *GUARDS, reply.headers);
                let _ = http::respond_with(
                    &stream,
                    reply.status,
                    &headers,
                    &reply.body,
                    self.limits.request,
                );
                if reply.is_last {
                    self.tell(|turn| turn.over = Some(Ended::Stopped));
                }
            }
        });
        // The system may have no thread to give. Then this connection closes, and a run, which is
        // in the same process, goes on.
        started.ok()
    }

    /// Has an answer to the session show that it is ours, if it was asked to.
    fn proven(&self, request: &Request, mut reply: Reply) -> Reply {
        let is_ours = self.gate.is_ours(request, false).is_ok();
        if let Some(challenge) = request.header(CHALLENGE) {
            if is_ours && self.gate.has_session(request).is_ok() {
                if let Some(proof) = self.proof.of(challenge, reply.status, &reply.body) {
                    reply
                        .headers
                        .push_str(&format!("Hostmux-Proof: {proof}\r\n"));
                }
            }
        }
        reply
    }

    /// Answers a request. Who asks is looked at before what is asked.
    fn answer(&self, request: &Request) -> Reply {
        let (path, query) = request.path.split_once('?').unwrap_or((&request.path, ""));
        let is_entrance = path == "/open";
        if let Err(refusal) = self.gate.is_ours(request, is_entrance) {
            return self.refusal(request, refusal);
        }
        let form = match request.method.as_str() {
            "GET" => None,
            "POST" => {
                let kind = request.header("content-type").unwrap_or_default();
                let kind = kind.split(';').next().unwrap_or_default().trim();
                if !kind.eq_ignore_ascii_case("application/x-www-form-urlencoded") {
                    return self.refused(415);
                }
                match form::read(&request.body) {
                    Some(form) => Some(form),
                    None => return self.refused(400),
                }
            }
            _ => return self.refused(405),
        };
        if is_entrance {
            return self.entrance(request, query, form.as_ref());
        }
        if let Some(file) = files::FILES.iter().find(|file| file.path == path) {
            return match form {
                None => Reply {
                    status: 200,
                    headers: format!(
                        "Content-Type: {}\r\nCache-Control: private, max-age=600\r\n",
                        file.kind
                    ),
                    body: file.bytes.to_vec(),
                    is_last: false,
                },
                Some(_) => self.refused(405),
            };
        }
        if let Err(refusal) = self.gate.has_session(request) {
            return self.refusal(request, refusal);
        }
        // The page's own script seals what it sends. Without scripts, a form comes as it is.
        let form = match form.as_ref().and_then(|form| form.get("sealed")) {
            None => form,
            Some(sealed) => match self.proof.open(path, sealed).as_deref().map(form::read) {
                Some(Some(form)) => Some(form),
                _ => return self.refused(400),
            },
        };
        *locked(&self.used) = Instant::now();
        match form {
            None => self.look(request, path),
            Some(form) => match self.gate.has_token(form.get("token")) {
                Ok(()) => self.take_form(request, path, &form),
                Err(refusal) => self.refusal(request, refusal),
            },
        }
    }

    /// The page behind the link. To open it uses the code, and that takes a click, so that
    /// nothing that only fetches the link does. It also lets the browser hold the session at
    /// once, wherever the link was clicked.
    fn entrance(&self, request: &Request, query: &str, form: Option<&Form>) -> Reply {
        if self.gate.has_session(request).is_ok() {
            return away("/", "");
        }
        match form {
            None => {
                let given = form::read(query.as_bytes()).unwrap_or_default();
                let code = given.get("code").map_or("", String::as_str);
                self.page(request, 200, &pages::entrance(code))
            }
            Some(form) => {
                let code = form.get("code").map_or("", String::as_str);
                match self.gate.exchange(code) {
                    Ok(()) => {
                        *locked(&self.used) = Instant::now();
                        away("/", &self.gate.set_cookie())
                    }
                    Err(refusal) => self.refusal(request, refusal),
                }
            }
        }
    }

    fn look(&self, request: &Request, path: &str) -> Reply {
        let wizard = &self.site.wizard;
        // What a page asks before it sends a form.
        if path == "/alive" {
            return Reply {
                status: 200,
                headers: PLAIN.to_owned(),
                body: b"hostmux\n".to_vec(),
                is_last: false,
            };
        }
        if path == "/run" {
            return match wizard.run() {
                Some(run) => self.page(request, 200, &pages::run(&run)),
                None => away("/", ""),
            };
        }
        if path == "/licences" {
            return self.page(request, 200, &pages::licences());
        }
        let Some((_, screen)) = PATHS.iter().find(|(known, _)| *known == path) else {
            return self.page(request, 404, &pages::nowhere());
        };
        if wizard.is_running() {
            return away("/run", "");
        }
        self.screen(request, *screen, 200, None, &[])
    }

    /// Shows a screen, or leads to the one that has to be answered first.
    fn screen(
        &self,
        request: &Request,
        screen: Screen,
        status: u16,
        form: Option<&Form>,
        wrongs: &[Wrong],
    ) -> Reply {
        let wizard = &self.site.wizard;
        let open = wizard.open(screen);
        if open != screen {
            return away(path_of(open), "");
        }
        let page = self.site.screen(screen, form, wrongs, self.gate.token());
        // To make the plan can show that a key is missing for it.
        let open = wizard.open(screen);
        if open != screen {
            return away(path_of(open), "");
        }
        self.page(request, status, &page)
    }

    fn take_form(&self, request: &Request, path: &str, form: &Form) -> Reply {
        let wizard = &self.site.wizard;
        if path == "/stop" {
            // A run is not left half-way by a click.
            if wizard.is_running() {
                return away("/run", "");
            }
            let mut reply = self.page(request, 200, &pages::stopped());
            reply.is_last = true;
            return reply;
        }
        let Some((_, screen)) = PATHS.iter().find(|(known, _)| *known == path) else {
            return self.page(request, 404, &pages::nowhere());
        };
        let taken = match screen {
            Screen::Found => return self.refused(405),
            Screen::Marketplaces => {
                let ticked = form.keys().filter_map(|name| name.strip_prefix("of:"));
                let ticked: BTreeSet<String> = ticked.map(str::to_owned).collect();
                wizard.choose(&ticked)
            }
            Screen::Keys => wizard.give(form),
            Screen::Price => wizard.set_prices(form),
            Screen::Priority => wizard.set_priority(form),
            Screen::Last => wizard.set_last(form),
            Screen::Review => match wizard.agree(form) {
                Ok(run) => {
                    self.tell(|turn| turn.run = Some(run));
                    return away("/run", "");
                }
                Err(wrongs) => Err(wrongs),
            },
        };
        match taken {
            Ok(()) => away(path_of(wizard.next()), ""),
            // Another tab started a run.
            Err(_) if wizard.is_running() => away("/run", ""),
            Err(wrongs) => self.screen(request, *screen, 422, Some(form), &wrongs),
        }
    }

    /// A page, or its part for htmx.
    fn page(&self, request: &Request, status: u16, page: &Page) -> Reply {
        let is_part = request.header("hx-request-type") == Some("partial");
        let path = request.path.split('?').next().unwrap_or_default();
        let mut headers = "Content-Type: text/html; charset=utf-8\r\nCache-Control: no-store\r\n\
                           Vary: HX-Request-Type\r\n"
            .to_owned();
        let current = request.header("hx-current-url").unwrap_or_default();
        // The path alone, which is one of ours if there is a page.
        let is_there = current
            .split('?')
            .next()
            .is_some_and(|it| it.ends_with(path));
        if is_part && status == 200 && request.method == "GET" && (path == "/" || !is_there) {
            headers.push_str(&format!("HX-Push-Url: {path}\r\n"));
        }
        let html = match is_part {
            true => self.site.part(page),
            false => self.site.whole(page, self.gate.token(), self.proof.key()),
        };
        Reply {
            status,
            headers,
            body: html.into_text().into_bytes(),
            is_last: false,
        }
    }

    /// An answer to what is no request of a browser that uses the page.
    fn refused(&self, status: u16) -> Reply {
        Reply {
            status,
            headers: PLAIN.to_owned(),
            body: b"hostmux does not answer this request.\n".to_vec(),
            is_last: false,
        }
    }

    /// Says why somebody is not let in. It says nothing of the machine.
    fn refusal(&self, request: &Request, refusal: Refusal) -> Reply {
        match refusal {
            Refusal::OtherHost | Refusal::OtherSite => self.refused(403),
            Refusal::NoSession | Refusal::NoCode | Refusal::NoToken => {
                self.page(request, 403, &pages::no_way_in())
            }
        }
    }
}

/// Leads to another path of ours.
fn away(path: &str, more: &str) -> Reply {
    Reply {
        status: 303,
        headers: format!("Location: {path}\r\nCache-Control: no-store\r\n{more}"),
        body: Vec::new(),
        is_last: false,
    }
}
