//! Whether the coordinator would come up if it was started now.
//!
//! One that runs has read its settings, its keys and its holds, and goes on whatever becomes
//! of them on the disk. Whoever starts it again asks here first. Everything that a start
//! needs is looked at, as this build does it, and nothing is changed.

use std::cell::RefCell;
use std::path::Path;

use super::machine::{self, NAME, UNIT};
use super::{Kit, REPAIR, Recipe, SETUP_AGAIN};
use crate::adapter::KeyFile;
use crate::coordinator::book;
use crate::engine::Probe;
use crate::engine::change::{Change, SETTINGS_DIRECTORY, fits};
use crate::engine::host::{ENTER, Found, HostError, Kind, Look, READ, Runner, WRITE, group, user};
use crate::engine::record::Record;
use crate::names::Marketplace;
use crate::secret::Secret;
use crate::service::{self, SETTINGS};

/// The longest path that a socket can have.
const LONGEST_SOCKET: usize = 107;

// The ways out. Each works while the coordinator runs and while it does not.
pub(crate) const SETTINGS_ANEW: &str = "`hostmux setup` writes the settings anew. If somebody changed them by \
                             hand, move the file away first. If they name a marketplace in \
                             `cooperating` that is to stay, put the file right instead";
const KEY_ANEW: &str = "Remove it, and run `hostmux setup` again with the key";
/// What is said of the settings while setup refuses.
const SETTINGS_BY_HAND: &str = "Put it right by hand. It belongs to root and to the group hostmux, \
                                and has the rights 640";
const HOLDS_ANEW: &str = "While a coordinator runs, leave it running: it has every hold in memory, \
                          and writes the file again when a hold begins or ends. Once it is \
                          stopped, `hostmux repair --lost-holds` shows what is still known and \
                          begins with a new file";

/// How the host puts a key's file there without setup. A name that is no path is none to repeat.
fn key_by_hand(name: &str) -> String {
    match name.starts_with(SETTINGS_DIRECTORY) {
        true => format!(
            "Put the key there yourself: `install -o {NAME} -g {NAME} -m 600 /dev/stdin {name}` \
             takes the one that you paste, then Enter and Ctrl-D, and only {NAME} can read the file"
        ),
        false => format!(
            "Put the key there yourself, in a file that belongs to {NAME} and that only {NAME} can \
             read"
        ),
    }
}

/// Said of a file of holds that is gone.
pub(super) fn gone(at: &str) -> String {
    format!("{at}, which has every hold, is not there. {HOLDS_ANEW}")
}

/// Said of one that is damaged.
pub(super) fn unusable(at: &str, bytes: &[u8], why: &str) -> String {
    if book::is_newer(bytes) {
        return format!(
            "{at}, which has every hold, is a newer hostmux's: {why}. It is not damaged. Leave it, \
             and put a hostmux in place that reads it, with `hostmux upgrade`"
        );
    }
    format!("{at}, which has every hold, cannot be used: {why}. {HOLDS_ANEW}")
}

/// Said of one that cannot be read, which may hold everything.
pub(crate) fn unread(at: &str, error: &HostError) -> String {
    format!(
        "{at}, which has every hold, cannot be read: {error}. While a coordinator runs, leave it \
         running: it has every hold in memory. Try again, and look at the disk. If it stays so \
         and the coordinator does not run, move the file to another place and keep it. Then \
         `hostmux repair --lost-holds` shows what is known without it"
    )
}

/// Said of something else in its place.
pub(super) fn no_file(at: &str) -> String {
    format!("{at} is no plain file. Move it away first. {HOLDS_ANEW}")
}

/// The machine as it will be once some changes are made.
struct After<'a> {
    look: &'a dyn Look,
    changes: &'a [&'a Change],
    /// Whom the service runs as. `None` if a change makes that user, who has no number yet.
    /// What belongs to whom is then looked at once the user is there.
    runner: Option<Runner>,
    /// Setup's record, for a program that is to take the installed one's place. What setup
    /// wrote for that one is no hindrance then: it is replaced right after the start.
    record: Option<&'a Record>,
    /// Setup refuses, so no way out leads through it.
    is_by_hand: bool,
}

impl After<'_> {
    /// What puts a key's file right.
    fn key_anew(&self, name: &str) -> String {
        match self.is_by_hand {
            true => key_by_hand(name),
            false => KEY_ANEW.to_owned(),
        }
    }

    /// What puts the settings right.
    const fn settings_anew(&self) -> &'static str {
        match self.is_by_hand {
            true => SETTINGS_BY_HAND,
            false => SETTINGS_ANEW,
        }
    }

    /// What a change puts into a file, if one does.
    fn put(&self, at: &str) -> Option<&str> {
        self.changes.iter().find_map(|change| match change {
            Change::File { path, text, .. } if path == at => Some(text.as_str()),
            _ => None,
        })
    }

    fn makes_user(&self, of: &str) -> bool {
        let mut changes = self.changes.iter();
        changes.any(|change| matches!(change, Change::User { name, .. } if name == of))
    }

    /// What is in the way of using a file that is there, as the service's user.
    fn may(&self, what: u32, path: &str, name: &str, way_out: &str) -> Result<(), String> {
        let Some(runner) = &self.runner else {
            return Ok(());
        };
        let kept_out = runner.is_kept_out_by(self.look, what, path);
        let Some(at) = kept_out.map_err(|error| format!("{name}: {error}"))? else {
            return Ok(());
        };
        let (at, way_out) = match at == path {
            true => (name.to_owned(), way_out.to_owned()),
            false => (
                at.clone(),
                format!("`chmod 755 {at}` lets everybody enter it"),
            ),
        };
        Err(format!(
            "the user {NAME} cannot use {name}, because of the rights of {at}. {way_out}"
        ))
    }

    /// The settings that the service would read.
    fn settings(&self) -> Result<String, String> {
        if let Some(text) = self.put(SETTINGS) {
            return Ok(text.to_owned());
        }
        let anew = self.settings_anew();
        let found = self.look.find(SETTINGS);
        let bytes = match found.map_err(|error| format!("{SETTINGS}: {error}"))? {
            Found::File(file) => file.bytes,
            Found::Nothing => {
                return Err(format!(
                    "{SETTINGS} is not there. `{SETUP_AGAIN}` writes it"
                ));
            }
            _ => return Err(format!("{SETTINGS} is no plain file. {anew}")),
        };
        self.may(READ, SETTINGS, SETTINGS, anew)?;
        String::from_utf8(bytes).map_err(|_| format!("{SETTINGS} is not text. {anew}"))
    }

    /// A key's file. `None` if a change puts it there.
    fn key(&self, path: &Path) -> Result<Option<KeyFile>, String> {
        let path = path.to_string_lossy();
        let is_put =
            |change: &&Change| matches!(change, Change::Key { path: at, .. } if *at == path);
        if self.changes.iter().any(is_put) {
            return Ok(None);
        }
        // Anywhere else the setting may be the key itself, put in the wrong place.
        let name = match path.starts_with(SETTINGS_DIRECTORY) {
            true => &*path,
            false => "the file that `key_file` names",
        };
        let found = self.look.find(&path);
        let there = match found.map_err(|error| format!("{name}: {error}"))? {
            Found::Nothing => {
                return Err(match self.is_by_hand {
                    true => format!("{name} is not there. {}", key_by_hand(name)),
                    false => {
                        format!("{name} is not there. `{SETUP_AGAIN}` writes it, and needs the key")
                    }
                });
            }
            Found::File(there) => there,
            _ => {
                // `install` would put the key into a directory.
                let first = if self.is_by_hand { "Remove it. " } else { "" };
                let anew = self.key_anew(name);
                return Err(format!("{name} is no plain file. {first}{anew}"));
            }
        };
        let file = KeyFile {
            is_file: true,
            mode: there.mode,
            uid: there.uid,
            user: self.runner.as_ref().map_or(there.uid, Runner::uid),
            bytes: there.bytes,
        };
        // The adapter takes the same steps. Here the file has a name and a way out.
        let text = file.text();
        let key = text.and_then(|text| Secret::new(&text).map_err(str::to_owned));
        key.map_err(|why| format!("{name}: {why}. {}", self.key_anew(name)))?;
        self.may(READ, &path, name, &self.key_anew(name))?;
        Ok(Some(file))
    }

    /// Whether the coordinator could take its directory and read its holds there.
    fn state(&self) -> Result<(), String> {
        let directory = service::STATE_DIRECTORY;
        let failed = |at: &str, error: HostError| format!("{at}: {error}");
        let above = Path::new(directory).parent().unwrap_or(Path::new("/"));
        let above = above.to_string_lossy();
        self.may(ENTER, &above, &above, "`chmod 755` lets everybody enter it")?;
        let whose = self.look.about(directory);
        let whose = whose.map_err(|error| failed(directory, error))?;
        if whose.as_ref().is_some_and(|it| it.kind != Kind::Directory) {
            // The holds are behind it, and only the coordinator that runs may still know them.
            return Err(format!(
                "{directory} is no directory itself, a link for example, and what a start makes of \
                 that is not known. Leave it as it is while the coordinator runs. Once no \
                 marketplace has a renter on this machine, stop the coordinator with `systemctl \
                 stop hostmux`, put a directory there with everything that it leads to, and start \
                 it with `systemctl start hostmux`"
            ));
        }
        // systemd gives its own directory to the service's user and group, with all that is
        // in it, if it is another's. Setup makes the user anew when it is gone, with another
        // number perhaps. The directory's own rights are set at each start.
        let runner = self.runner.as_ref();
        let is_given = whose.is_some_and(|it| {
            runner.is_none_or(|runner| (it.uid, it.gid) != (runner.uid(), runner.gid()))
        });
        // The lock is opened to be written, and so is what a save writes first.
        for (name, what) in [(book::LOCK, WRITE), (book::NEW, WRITE), (book::FILE, READ)] {
            let at = format!("{directory}/{name}");
            let there = self.look.about(&at).map_err(|error| match name {
                book::FILE => unread(&at, &error),
                _ => failed(&at, error),
            })?;
            let Some(mut there) = there else { continue };
            if there.kind != Kind::File {
                return Err(no_file(&at));
            }
            // The one that is there is replaced, and the new one is the service's user's.
            if name == book::FILE && self.changes.contains(&&Change::Holds) {
                continue;
            }
            let Some(runner) = runner else { continue };
            if is_given {
                (there.uid, there.gid) = (runner.uid(), runner.gid());
            }
            if !runner.may(what, &there) {
                return Err(format!(
                    "the user {NAME} cannot use {at}, because of its rights. `chown {NAME}:{NAME} \
                     {at} && chmod 600 {at}` gives it back"
                ));
            }
        }
        self.holds(&format!("{directory}/{}", book::FILE))
    }

    fn holds(&self, holds: &str) -> Result<(), String> {
        if self.changes.contains(&&Change::Holds) {
            return Ok(());
        }
        match self.look.find(holds) {
            Ok(Found::File(file)) => {
                let book = book::read_book(&file.bytes);
                book.map(drop)
                    .map_err(|why| unusable(holds, &file.bytes, &why))
            }
            // It would know of nobody who has a GPU, so it does not start.
            Ok(Found::Nothing) => Err(gone(holds)),
            Ok(_) => Err(no_file(holds)),
            Err(error) => Err(unread(holds, &error)),
        }
    }
}

impl Kit {
    /// Whether the coordinator would come up if it was started once these changes are made
    /// too. See [`crate::engine::change::ComesUp`].
    ///
    /// # Errors
    ///
    /// Says what is in the way, or what cannot be told.
    pub fn comes_up(&self, look: &dyn Look, changes: &[&Change]) -> Result<(), String> {
        self.would_come_up(look, changes, None, false)
    }

    /// The same with what is on the disk now, for a host whom setup refuses: what is missing is
    /// put there without it.
    ///
    /// # Errors
    ///
    /// Says what is in the way, or what cannot be told.
    pub(crate) fn comes_up_by_hand(&self, look: &dyn Look) -> Result<(), String> {
        self.would_come_up(look, &[], None, true)
    }

    /// The same if this program was in the place of the one that is installed, with the files
    /// that are there.
    ///
    /// # Errors
    ///
    /// Says what is in the way, or what cannot be told.
    pub fn takes_over(&self, look: &dyn Look, record: &Record) -> Result<(), String> {
        self.would_come_up(look, &[], Some(record), false)
    }

    fn would_come_up(
        &self,
        look: &dyn Look,
        changes: &[&Change],
        record: Option<&Record>,
        is_by_hand: bool,
    ) -> Result<(), String> {
        // Only of this very program is it known what it makes of the files.
        let program = match record {
            None => machine::program(look),
            Some(_) => machine::place(look),
        };
        match program {
            Probe::Blocked(why) | Probe::Unknown(why) => return Err(why),
            Probe::Satisfied | Probe::Needed(_) => {}
        }
        let mut after = After::new(look, changes)?;
        after.record = record;
        after.is_by_hand = is_by_hand;
        let anew = after.settings_anew();
        let program = machine::PROGRAM;
        let way_out = format!("`chmod 755 {program}` lets everybody run it");
        after.may(ENTER, program, program, &way_out)?;
        let text = after.settings()?;
        // The settings are right if only the file that they name is not.
        let of_the_key = RefCell::new(None);
        let read_key = |path: &Path| {
            let key = after.key(path);
            key.inspect_err(|why| drop(of_the_key.replace(Some(why.clone()))))
        };
        let adapter = |name: &Marketplace, options: &_| {
            let recipe: Option<&dyn Recipe> = self.recipe(name.as_str());
            recipe?.can_be_watched(options, &read_key)
        };
        let read = service::would_read(&text, &adapter);
        let read = read.map_err(|why| {
            let key = of_the_key.take();
            key.unwrap_or_else(|| format!("{SETTINGS}: {why}. {anew}"))
        })?;
        // Neither is repeated: each may be a key that was put in the wrong place. What the
        // service's file closes to it is all but these two.
        if read.state_directory != Path::new(service::STATE_DIRECTORY) {
            return Err(format!(
                "{SETTINGS}: `state_directory` is not {}, and the service can write nowhere else. \
                 {anew}",
                service::STATE_DIRECTORY
            ));
        }
        let run = Path::new(service::SOCKET).parent();
        if read.socket.parent() != run || read.socket.as_os_str().len() > LONGEST_SOCKET {
            return Err(format!(
                "{SETTINGS}: `socket` is not right in the directory of {}, where alone the service \
                 can make it and an agent can reach it. {anew}",
                service::SOCKET
            ));
        }
        let known = self.kept();
        let is_known = |step: &String| known.iter().any(|(_, kept)| kept.step == step);
        if !read.steps.iter().all(is_known) {
            return Err(format!(
                "{SETTINGS}: `checks` names a step that this build of hostmux does not know. \
                 {anew}"
            ));
        }
        after.state()?;
        // Last, because `repair` puts it right once nothing else is in the way.
        after.unit()
    }
}

impl<'a> After<'a> {
    fn new(look: &'a dyn Look, changes: &'a [&'a Change]) -> Result<Self, String> {
        let mut after = Self {
            look,
            changes,
            runner: None,
            record: None,
            is_by_hand: false,
        };
        let failed = |error: HostError| error.0;
        if group(look, "docker").map_err(failed)?.is_none() {
            return Err(
                "there is no group docker, which the service runs in. `groupadd --system docker` \
                 makes it, and `chgrp docker /run/docker.sock` gives it Docker's socket again"
                    .to_owned(),
            );
        }
        if !after.makes_user(NAME) {
            let (user, own) = (user(look, NAME), group(look, NAME));
            if !fits(
                user.map_err(failed)?.as_ref(),
                own.map_err(failed)?.as_ref(),
            ) {
                return Err(format!(
                    "the user {NAME}, whom the service runs as, is not there as setup makes it. `{REPAIR}` \
                     makes it if it is gone, and says otherwise what to do"
                ));
            }
            after.runner = Runner::named(look, NAME, &["docker"]).map_err(failed)?;
        }
        Ok(after)
    }

    /// Whether systemd's file is this build's. What the service does with another one is not
    /// known.
    fn unit(&self) -> Result<(), String> {
        if self.put(UNIT).is_some() {
            return Ok(());
        }
        let failed = |error: HostError| format!("{UNIT}: {error}");
        match self.look.find(UNIT).map_err(failed)? {
            Found::File(file) if file.bytes == machine::UNIT_TEXT.as_bytes() => Ok(()),
            Found::File(file)
                if self
                    .record
                    .is_some_and(|record| record.wrote(UNIT, &file.bytes)) =>
            {
                Ok(())
            }
            Found::Nothing => Err(format!("{UNIT} is not there. `{REPAIR}` writes it")),
            _ => Err(format!(
                "{UNIT} is not as this build of hostmux writes it, so what the service does cannot \
                 be told. `{REPAIR}` writes it anew, or says what is in the way"
            )),
        }
    }
}
