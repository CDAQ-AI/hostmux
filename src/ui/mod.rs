//! `hostmux ui`: setup as a page in the host's own browser.
//!
//! A small web server inside the tool, on the loopback address and nowhere else. It asks and
//! shows what `setup` does, through [`crate::setup::page`], and knows nothing of marketplaces or
//! of how a machine is changed.

#[cfg(feature = "usage")]
mod charts;
mod files;
mod form;
mod gate;
mod html;
mod live;
mod pages;
mod proof;
mod status;
#[cfg(test)]
mod tests;
#[cfg(feature = "usage")]
mod usage;

use std::collections::{BTreeMap, BTreeSet};
use std::io;
use std::net::{Ipv4Addr, Shutdown, TcpListener, TcpStream};
use std::panic::resume_unwind;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Condvar, LazyLock, Mutex, PoisonError};
use std::thread::{self, Scope, ScopedJoinHandle};
use std::time::{Duration, Instant};

use self::gate::{Gate, Refusal};
use self::live::{Event, Listener, Listeners, Of};
use self::pages::{Page, Site, sentence_case};
use self::proof::{CHALLENGE, Proof, is_fit};
use self::status::OUTDATED;
use crate::cli::{Exit, Session};
use crate::clock::Clock;
use crate::digest::for_browser;
use crate::engine::host::Look;
use crate::engine::program::PROGRAM;
use crate::http::{self, Request, Unread};
use crate::recipe::Kit;
use crate::secret::keep_out_of_dumps;
use crate::setup::Hosts;
use crate::setup::desk::{self, Action, Desk, Talk};
#[cfg(feature = "usage")]
use crate::setup::figures::{self, Figures};
use crate::setup::glance::{self, Glance};
use crate::setup::page::{Form, Run, Screen, Wizard, Wrong};
use crate::{FIRST_SCREEN_CREDIT, VERSION};

/// How long things may take, and how many there may be.
#[derive(Clone, Copy, Debug)]
pub struct Limits {
    /// How long the link is good.
    pub link: Duration,
    /// How long the server stays with nobody using it.
    pub idle: Duration,
    /// How long a look at the machine is good for. However many pages are open, the coordinator is
    /// asked once in this time, and each page that listens is told once.
    pub look: Duration,
    /// How long one stream goes on. The page then begins the next one. So whoever went away without
    /// a word, as a computer that sleeps behind a tunnel, does not keep the server up for ever.
    pub stream: Duration,
    /// How many pages can listen at a time. A browser opens six connections to one address and no
    /// more, and some have to be left for what a page asks.
    pub listeners: usize,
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
            look: Duration::from_secs(3),
            stream: Duration::from_secs(5 * 60),
            listeners: 4,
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
        writeln!(
            out,
            "If that line then says `administratively prohibited`, this machine's `sshd` does not \
             allow it. `hostmux help ui` says what you can do.\n"
        )?;
        if let Some(note) = note {
            writeln!(out, "{note}.\n")?;
        }
        let minutes = limits.idle.as_secs() / 60;
        writeln!(
            out,
            "Leave this running while you use the page. It ends {minutes} minutes after the last \
             use. An open page that keeps itself current is a use."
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
    kit: &'a Kit,
    look: Box<dyn Look>,
    clock: Option<&'a dyn Clock>,
    /// The day-two command that is open.
    desk: Desk,
    /// How the machine stood when it was looked at last, for every page that asks.
    seen: Mutex<Option<(Instant, Arc<Glance>)>>,
    /// What was asked of the rental record last, with when that was.
    #[cfg(feature = "usage")]
    figures: Mutex<Vec<(Asked, Instant, Answered)>>,
    newer: Mutex<Newer>,
    /// This program was the installed one, and is it no more.
    program: Mutex<Installed>,
    gate: Gate,
    proof: Proof,
    limits: Limits,
    /// The pages that are told of changes, and when someone with the session was there last.
    listeners: Listeners,
    turn: Mutex<Turn>,
    changed: Condvar,
    /// The connections that are open, by a number of their own.
    open: Mutex<Open>,
    is_awake: AtomicBool,
}

/// A stretch of the rental record that a page asks for.
#[cfg(feature = "usage")]
#[derive(Clone, Copy, PartialEq, Eq)]
enum Asked {
    Period(figures::Period),
    Day(crate::usage::Day),
}

/// What the coordinator said to that, or why it did not.
#[cfg(feature = "usage")]
type Answered = Result<Arc<Figures>, String>;

/// How long an answer waits for a command to ask or end, so that no page is shown in between.
const SETTLES: Duration = Duration::from_millis(700);

/// Whether there is a newer version, which is asked for at most once between two changes.
#[derive(Default)]
struct Newer {
    was_asked: bool,
    says: Option<String>,
}

/// Whether this program is the one that is installed.
#[derive(Clone, Copy, Default, PartialEq, Eq)]
enum Installed {
    /// It never was, or that could not be told.
    #[default]
    Never,
    /// It is.
    This,
    /// Another one took its place.
    Another,
}

/// What the thread that began the server has to do.
#[derive(Default)]
struct Turn {
    /// A plan that the host said yes to.
    run: Option<Run>,
    /// A day-two command.
    talk: Option<Arc<Talk>>,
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
        kit,
        look: hosts.look(),
        clock,
        desk: Desk::default(),
        seen: Mutex::default(),
        #[cfg(feature = "usage")]
        figures: Mutex::default(),
        newer: Mutex::default(),
        program: Mutex::default(),
        gate: Gate::new(address.port(), limits.link)?,
        proof: Proof::new()?,
        limits,
        listeners: Listeners::new(),
        turn: Mutex::default(),
        changed: Condvar::new(),
        open: Mutex::default(),
        is_awake: AtomicBool::new(true),
    };
    server.see_program();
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

/// What a connection gets.
enum Given<'a> {
    Reply(Reply),
    /// It is told of each look at the machine from here on.
    Stream(Told<'a>),
}

/// A page that listens.
struct Told<'a> {
    of: Of,
    /// What the page asked to have proven.
    challenge: String,
    /// Its place among those that do.
    _place: Listener<'a>,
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
                self.has_changed();
                turn = locked(&self.turn);
                continue;
            }
            if let Some(talk) = turn.talk.take() {
                drop(turn);
                talk.go(self.kit, hosts, self.clock, &|| self.is_alone());
                // What was answered to setup was for the machine as it was.
                if talk.was_answered() {
                    self.site.wizard.forget();
                }
                self.has_changed();
                turn = locked(&self.turn);
                continue;
            }
            // A run that was said yes to is on its way here. A command that is on its way when the
            // page is stopped has done nothing yet, and is not begun any more.
            if !self.site.wizard.is_running() {
                if let Some(over) = turn.over {
                    return over;
                }
                if self.gate.is_too_late() {
                    return Ended::NotOpened;
                }
                if self.listeners.are_gone_for(self.limits.idle) {
                    return Ended::Unused;
                }
            }
            // Only once somebody was let in, and never while a page waits for it.
            if self.gate.code().is_none() && !locked(&self.newer).was_asked {
                drop(turn);
                let says = glance::look_for_newer(&*self.look, self.kit);
                *locked(&self.newer) = Newer {
                    was_asked: true,
                    says,
                };
                turn = locked(&self.turn);
                continue;
            }
            let waited = self.changed.wait_timeout(turn, beat);
            turn = waited.unwrap_or_else(PoisonError::into_inner).0;
        }
    }

    /// Whether nobody is there to answer a question any more.
    fn is_alone(&self) -> bool {
        locked(&self.turn).over.is_some() || self.listeners.are_gone_for(self.limits.idle)
    }

    /// After something that can have changed the machine, nothing that was seen before is good.
    fn has_changed(&self) {
        self.see_program();
        *locked(&self.seen) = None;
        #[cfg(feature = "usage")]
        locked(&self.figures).clear();
        *locked(&self.newer) = Newer::default();
        // How long nobody uses the page is counted from the end of a run.
        self.listeners.are_there();
    }

    /// Looks which hostmux is installed. An older one, as this may be after an upgrade, would plan
    /// with what it knows, and setup would put it back in its place.
    fn see_program(&self) -> Installed {
        let mut program = locked(&self.program);
        *program = match (*program, self.look.is_this_program(PROGRAM)) {
            (_, Ok(true)) => Installed::This,
            (Installed::This | Installed::Another, Ok(false)) => Installed::Another,
            (known, _) => known,
        };
        *program
    }

    /// Why nothing can be changed from here, if so.
    fn cannot_change(&self) -> Option<&'static str> {
        let own = self.site.wizard.cannot_change();
        own.or_else(|| (*locked(&self.program) == Installed::Another).then_some(OUTDATED))
    }

    /// How the machine stands. Whoever asks while another looks waits for that look.
    fn glance(&self) -> Arc<Glance> {
        self.look_again().1
    }

    /// The same with when that was seen.
    fn look_again(&self) -> (Instant, Arc<Glance>) {
        let mut seen = locked(&self.seen);
        if let Some((at, glance)) = &*seen {
            if at.elapsed() < self.limits.look {
                return (*at, glance.clone());
            }
        }
        // An upgrade at a terminal can have put another program there.
        self.see_program();
        let glance = Arc::new(glance::glance(&*self.look, self.kit, self.clock));
        let at = Instant::now();
        *seen = Some((at, glance.clone()));
        (at, glance)
    }

    /// What the rental record says. As with [`Self::glance`], whoever asks while another does waits
    /// for that answer, so however many pages are open, the coordinator is asked once. Only what was
    /// asked after the last look at the machine is good, or a page would have the holds of now with
    /// the hours of before, and would not know it.
    #[cfg(feature = "usage")]
    fn figures(&self, asked: Asked, looked: Instant) -> Answered {
        let mut known = locked(&self.figures);
        known.retain(|(_, at, _)| *at >= looked && at.elapsed() < self.limits.look);
        if let Some((.., told)) = known.iter().find(|it| it.0 == asked) {
            return told.clone();
        }
        let (look, kit, clock) = (&*self.look, self.kit, self.clock);
        let began = Instant::now();
        let told = match asked {
            Asked::Period(period) => figures::of_period(look, kit, clock, period),
            Asked::Day(day) => figures::figures(look, kit, clock, day, day),
        };
        let told = told.map(Arc::new);
        known.push((asked, began, told.clone()));
        told
    }

    /// The page on usage, or its table for a spreadsheet.
    #[cfg(feature = "usage")]
    fn usage(&self, request: &Request, path: &str, query: &str) -> Reply {
        let asked = usage::Asked::read(query);
        // It has the names of the GPUs, and who has them now.
        let (looked, glance) = self.look_again();
        let told = self.figures(Asked::Period(asked.period), looked);
        let it = match told {
            Ok(it) => it,
            Err(why) => {
                // Nobody is to keep a page as the table.
                let status = if path == usage::CSV { 503 } else { 200 };
                return self.page(request, status, &usage::silent(&asked, &why));
            }
        };
        if path == usage::CSV {
            let (name, body) = usage::csv(&asked, &it);
            return Reply {
                status: 200,
                headers: format!(
                    "Content-Type: text/csv; charset=utf-8\r\nCache-Control: no-store\r\n\
                     Content-Disposition: attachment; filename=\"{name}\"\r\n"
                ),
                body,
                is_last: false,
            };
        }
        let opened = asked
            .day(&it)
            .map(|day| self.figures(Asked::Day(day), looked));
        let opened = match opened.transpose() {
            Ok(opened) => opened,
            Err(why) => return self.page(request, 200, &usage::silent(&asked, &why)),
        };
        let page = usage::usage(&self.at_desk(), asked, &it, opened.as_deref(), &glance);
        self.page(request, 200, &page)
    }

    /// What the pages of a machine that is set up are made with.
    fn at_desk(&self) -> status::Desk<'_> {
        let at_work = match self.desk.talk() {
            _ if self.site.wizard.is_running() => Some(("/run", "Setup".to_owned())),
            Some(talk) if talk.shown().end.is_none() => {
                Some(("/doing", talk.shown().action.command()))
            }
            _ => None,
        };
        status::Desk {
            kit: self.kit,
            token: self.gate.token(),
            cannot_change: self.cannot_change(),
            at_work,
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
                Ok(request) => match self.answer(&request) {
                    Given::Reply(reply) => Some(self.proven(&request, reply)),
                    Given::Stream(told) => return self.tell_all(&stream, &told),
                },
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

    /// Tells a page of each look at the machine, until it goes away, the server ends or the stream
    /// has gone on for long enough. Only the last look is told, so nothing waits for a slow page,
    /// and one that takes nothing any more is left.
    fn tell_all(&self, stream: &TcpStream, told: &Told<'_>) {
        let limit = self.limits.request;
        if http::begin_stream(stream, &GUARDS, limit).is_err() {
            return;
        }
        let ends = Instant::now() + self.limits.stream;
        for number in 0.. {
            let (looked, mut event) = self.event(told.of);
            if !self.is_awake.load(Ordering::SeqCst) {
                return;
            }
            event.again = Instant::now() >= ends;
            // It has no key that is not text, so it can always be written.
            let Ok(event_text) = serde_json::to_string(&event) else {
                return;
            };
            let proof = self
                .proof
                .of_event(&told.challenge, number, event_text.as_bytes());
            let line = format!("{proof} {event_text}\n");
            if http::write_all(stream, line.as_bytes(), limit).is_err() || event.again {
                return;
            }
            // At the end of the server the reading half is shut, which ends this at once.
            let next = (looked + self.limits.look).saturating_duration_since(Instant::now());
            if !http::is_still_there(stream, next.max(Duration::from_millis(1))) {
                return;
            }
        }
    }

    /// What there is to tell now, and when the machine was looked at for it.
    fn event(&self, of: Of) -> (Instant, Event) {
        let (looked, glance) = self.look_again();
        let event = match of {
            Of::Status => {
                let page = self.status(&glance);
                Event {
                    at: glance.at.to_string(),
                    says: status::as_of(&glance),
                    seen: page.live.and_then(|live| live.seen),
                    lasts: Vec::new(),
                    again: false,
                }
            }
            #[cfg(feature = "usage")]
            Of::Usage => {
                let today = Asked::Day(crate::usage::Day::of(glance.at));
                let known = usage::now(&glance).and_then(|says| {
                    let seen = usage::seen(&glance, &*self.figures(today, looked)?);
                    Ok((says, seen))
                });
                let gone_s = looked.elapsed().as_secs();
                let lasts = glance.gpus.iter().flatten();
                let lasts = lasts.map(|gpu| Some(gpu.lasts_s? + gone_s)).collect();
                let (says, seen, lasts) = match known {
                    Ok((says, seen)) => (says, Some(seen), lasts),
                    Err(why) => (usage::sentence_of(&why), None, Vec::new()),
                };
                Event {
                    at: glance.at.to_string(),
                    says,
                    seen,
                    lasts,
                    again: false,
                }
            }
        };
        (looked, event)
    }

    /// The page on how the machine stands.
    fn status(&self, glance: &Glance) -> Page {
        let newer = locked(&self.newer).says.clone();
        self.at_desk().status(glance, newer.as_deref())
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

    /// Answers a request. A page that wants to be told of changes passes the same guards as every
    /// other request, and has to ask for the proof.
    fn answer(&self, request: &Request) -> Given<'_> {
        let (path, query) = request.path.split_once('?').unwrap_or((&request.path, ""));
        let reply = self.reply(request, path, query);
        if path != live::PATH || reply.status != 200 {
            return Given::Reply(reply);
        }
        let challenge = request.header(CHALLENGE).filter(|it| is_fit(it));
        let (Some(of), Some(challenge)) = (Of::read(query), challenge) else {
            return Given::Reply(self.refused(400));
        };
        match self.listeners.one_more(self.limits.listeners) {
            Some(place) => Given::Stream(Told {
                of,
                challenge: challenge.to_owned(),
                _place: place,
            }),
            None => Given::Reply(self.refused(503)),
        }
    }

    /// Who asks is looked at before what is asked.
    fn reply(&self, request: &Request, path: &str, query: &str) -> Reply {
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
        // A page that loads itself again without scripts is not somebody who uses it: nobody can
        // say whether it is still looked at. One that listens is, for as long as it does.
        if path != pages::NOW {
            self.listeners.are_there();
        }
        match form {
            #[cfg(feature = "usage")]
            None if [usage::PATH, usage::CSV].contains(&path) => self.usage(request, path, query),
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
        let to = match glance::is_set_up(&*self.look) {
            true => "/status",
            false => "/",
        };
        if self.gate.has_session(request).is_ok() {
            return away(to, "");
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
                        self.listeners.are_there();
                        self.tell(|_| {});
                        away(to, &self.gate.set_cookie())
                    }
                    Err(refusal) => self.refusal(request, refusal),
                }
            }
        }
    }

    fn look(&self, request: &Request, path: &str) -> Reply {
        let wizard = &self.site.wizard;
        // What a page asks before it sends a form, and that somebody may listen.
        if [live::PATH, "/alive"].contains(&path) {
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
        let desk = || self.at_desk();
        let shown = match path {
            "/status" | "/now" => {
                if path == "/status" {
                    self.see_program();
                }
                Some(self.status(&self.glance()))
            }
            "/change" => Some(desk().change(&self.glance(), None, &Form::new())),
            "/add" => Some(desk().add(&wizard.marketplaces(), &self.glance())),
            "/rehearse" => Some(desk().rehearse()),
            "/changes" => {
                let said = desk::changes(&*self.look);
                Some(status::changes(&said))
            }
            "/doing" => match self.desk.talk() {
                Some(talk) => Some(desk().doing(&talk.shown(), None)),
                None => return away("/status", ""),
            },
            _ => None,
        };
        if let Some(page) = shown {
            return self.page(request, 200, &page);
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
            if !self.desk.clear() {
                return away("/doing", "");
            }
            let mut reply = self.page(request, 200, &pages::stopped());
            reply.is_last = true;
            return reply;
        }
        match path {
            "/do" => return self.begin(request, form),
            "/answer" | "/leave" => return self.take_answer(request, path, form),
            _ => {}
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
            Screen::Review if wizard.is_running() => return away("/run", ""),
            Screen::Review if self.see_program() == Installed::Another => {
                return self.page(request, 403, &self.at_desk().refuses());
            }
            Screen::Review if self.desk.is_at_work() => return away("/doing", ""),
            Screen::Review => match wizard.agree(form) {
                Ok(run) => {
                    // One that only waits for an answer would keep setup waiting too.
                    self.desk.clear();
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

    /// Begins a day-two command.
    fn begin(&self, request: &Request, form: &Form) -> Reply {
        if self.site.wizard.is_running() {
            return away("/run", "");
        }
        self.see_program();
        if self.cannot_change().is_some() {
            return self.page(request, 403, &self.at_desk().refuses());
        }
        let action = match Action::read(form, self.kit) {
            Ok(action) => action,
            Err(wrong) => {
                let page = self.at_desk().change(&self.glance(), Some(wrong), form);
                return self.page(request, 422, &page);
            }
        };
        let Ok(once) = gate::secret() else {
            return self.refused(500);
        };
        let Some(talk) = self.desk.begin(action, &once) else {
            return self.page(request, 409, &self.at_desk().waits());
        };
        self.tell(|turn| turn.talk = Some(talk.clone()));
        talk.settles(SETTLES);
        away("/doing", "")
    }

    /// Hands an answer to the command that waits for it, or ends that one.
    fn take_answer(&self, request: &Request, path: &str, form: &Form) -> Reply {
        let Some(talk) = self.desk.talk() else {
            return away("/status", "");
        };
        // The question can have been open while another hostmux was installed. What this one would
        // do then is no longer what is right for the machine.
        if path == "/answer" && self.see_program() == Installed::Another {
            talk.leave();
            return self.page(request, 403, &self.at_desk().refuses());
        }
        let given = |name: &str| form.get(name).map_or("", String::as_str);
        let taken = match path {
            "/leave" => talk.leave_it(given("question")),
            _ => talk.answer(given("question"), given("answer")),
        };
        if let Err(why) = taken {
            let page = self.at_desk().doing(&talk.shown(), Some(why));
            return self.page(request, 422, &page);
        }
        talk.settles(SETTLES);
        away("/doing", "")
    }

    /// A page, or its part for htmx.
    fn page(&self, request: &Request, status: u16, page: &Page) -> Reply {
        let is_part = request.header("hx-request-type") == Some("partial");
        let path = request.path.split('?').next().unwrap_or_default();
        let mut headers = "Content-Type: text/html; charset=utf-8\r\nCache-Control: no-store\r\n\
                           Vary: HX-Request-Type\r\n"
            .to_owned();
        let current = request.header("hx-current-url").unwrap_or_default();
        // The path alone, which is one of ours if there is a page, or the address that the page
        // has for itself.
        let (path, current) = match page.address() {
            Some(address) => (address, current),
            None => (path, current.split('?').next().unwrap_or_default()),
        };
        let is_there = current.ends_with(path);
        // One that asks for itself again is where it was, whatever its address says.
        let asks_again = request.header("hx-source") == Some("input#poll")
            && page.live.as_ref().is_some_and(|live| live.seen.is_some());
        let is_new = path != pages::NOW && !asks_again && (path == "/" || !is_there);
        if is_part && status == 200 && request.method == "GET" && is_new {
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
