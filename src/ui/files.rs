//! The files of the page, which are in the program. Nothing is loaded from anywhere else.

use std::collections::BTreeMap;
use std::sync::LazyLock;

use crate::digest::for_browser;

/// A file with the path under which it is served.
pub(super) struct Served {
    pub(super) path: &'static str,
    pub(super) kind: &'static str,
    pub(super) bytes: &'static [u8],
}

const CSS: &str = "text/css; charset=utf-8";
const SCRIPT: &str = "text/javascript; charset=utf-8";
const FONT: &str = "font/woff2";
const DRAWING: &str = "image/svg+xml";

macro_rules! served {
    ($($path:literal, $kind:expr, $file:literal;)*) => {
        &[$(Served { path: $path, kind: $kind, bytes: include_bytes!($file) }),*]
    };
}

/// Every file. CDAQ's marks are in one folder and its colours in another. A fork replaces both.
pub(super) const FILES: &[Served] = served![
    "/files/cdaq-tokens.css", CSS, "files/cdaq/tokens.css";
    "/files/tokens.css", CSS, "files/tokens.css";
    "/files/page.css", CSS, "files/page.css";
    "/files/htmx.js", SCRIPT, "files/htmx/htmx.min.js";
    "/files/inter.woff2", FONT, "files/fonts/inter.woff2";
    "/files/jetbrains-mono.woff2", FONT, "files/fonts/jetbrains-mono.woff2";
    "/files/hostmux.svg", DRAWING, "../../assets/hostmux-mark.svg";
    "/files/sponsor-light.svg", DRAWING, "../../assets/cdaq/cdaq-logo-horizontal-ink.svg";
    "/files/sponsor-dark.svg", DRAWING, "../../assets/cdaq/cdaq-logo-horizontal-paper.svg";
];

/// The scripts that are in the pages themselves, in their order. They decide what a page sends and
/// what it believes, so no page is without them, whatever becomes of a later request.
pub(super) const INLINE: [&str; 2] = [
    include_str!("files/guard.js"),
    include_str!("files/page.js"),
];

/// What the browser compares a script or a style with before it uses it.
pub(super) fn integrity(path: &str) -> &'static str {
    static ALL: LazyLock<BTreeMap<&str, String>> = LazyLock::new(|| {
        let files = FILES.iter();
        let files = files.filter(|file| [CSS, SCRIPT].contains(&file.kind));
        files
            .map(|file| (file.path, for_browser(file.bytes)))
            .collect()
    });
    ALL.get(path).map_or("", String::as_str)
}

/// What the program has of others, each with its licence, for the page that shows them.
pub(super) const LICENCES: &[(&str, &str)] = &[
    ("htmx 4.0.2", include_str!("files/htmx/LICENSE")),
    (
        "CDAQ's design tokens 2.0.0",
        include_str!("files/cdaq/LICENSE"),
    ),
    ("Inter", include_str!("files/fonts/Inter-OFL.txt")),
    (
        "JetBrains Mono",
        include_str!("files/fonts/JetBrainsMono-OFL.txt"),
    ),
];
