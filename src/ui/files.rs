//! The files of the page, which are in the program. Nothing is loaded from anywhere else.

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
    "/files/page.js", SCRIPT, "files/page.js";
    "/files/htmx.js", SCRIPT, "files/htmx/htmx.min.js";
    "/files/inter.woff2", FONT, "files/fonts/inter.woff2";
    "/files/jetbrains-mono.woff2", FONT, "files/fonts/jetbrains-mono.woff2";
    "/files/hostmux.svg", DRAWING, "../../assets/hostmux-mark.svg";
    "/files/sponsor-light.svg", DRAWING, "../../assets/cdaq/cdaq-logo-horizontal-ink.svg";
    "/files/sponsor-dark.svg", DRAWING, "../../assets/cdaq/cdaq-logo-horizontal-paper.svg";
];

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
