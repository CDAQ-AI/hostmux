//! The files of the page, which are in the program. Nothing is loaded from anywhere else.

use std::borrow::Cow;
use std::sync::LazyLock;

use crate::digest::{base64, for_browser};

/// A file with the path under which it is served.
pub(super) struct Served {
    pub(super) path: &'static str,
    pub(super) kind: &'static str,
    pub(super) bytes: Cow<'static, [u8]>,
    /// What the browser compares it with before it uses it.
    pub(super) integrity: String,
}

const CSS: &str = "text/css; charset=utf-8";
const SCRIPT: &str = "text/javascript; charset=utf-8";

/// Every file that a page loads. A browser can check a style and a script, and neither a typeface
/// nor a drawing. So there are none of these here: whoever has the port after hostmux would be
/// asked for them. CDAQ's colours are in a folder of their own, which a fork replaces.
pub(super) static FILES: LazyLock<Vec<Served>> = LazyLock::new(|| {
    let served = |path, kind, bytes: Cow<'static, [u8]>| Served {
        path,
        kind,
        integrity: for_browser(&bytes),
        bytes,
    };
    let style = |path, text: &'static str| served(path, CSS, text.as_bytes().into());
    vec![
        style(
            "/files/cdaq-tokens.css",
            include_str!("files/cdaq/tokens.css"),
        ),
        served("/files/typefaces.css", CSS, typefaces().into_bytes().into()),
        style("/files/tokens.css", include_str!("files/tokens.css")),
        style("/files/page.css", include_str!("files/page.css")),
        served(
            "/files/htmx.js",
            SCRIPT,
            include_bytes!("files/htmx/htmx.min.js").into(),
        ),
        #[cfg(feature = "usage")]
        style("/files/usage.css", include_str!("files/usage.css")),
        #[cfg(feature = "usage")]
        served(
            "/files/usage.js",
            SCRIPT,
            include_bytes!("files/usage.js").into(),
        ),
    ]
});

/// The typefaces that CDAQ's design tokens name, in a style, so that its digest is theirs too.
fn typefaces() -> String {
    let face = |name: &str, weights: &str, file: &[u8]| {
        let file = base64(file);
        format!(
            "@font-face {{\n  font-family: \"{name}\";\n  font-weight: {weights};\n  \
             src: url(\"data:font/woff2;base64,{file}\") format(\"woff2\");\n}}\n"
        )
    };
    let inter = include_bytes!("files/fonts/inter.woff2");
    let mono = include_bytes!("files/fonts/jetbrains-mono.woff2");
    face("Inter", "400 700", inter) + &face("JetBrains Mono", "400 500", mono)
}

/// The drawings, which are in the pages themselves. CDAQ's are in a folder of their own, which a
/// fork replaces.
pub(super) const MARK: &str = include_str!("../../assets/hostmux-mark.svg");
pub(super) const SPONSOR_ON_LIGHT: &str =
    include_str!("../../assets/cdaq/cdaq-logo-horizontal-ink.svg");
pub(super) const SPONSOR_ON_DARK: &str =
    include_str!("../../assets/cdaq/cdaq-logo-horizontal-paper.svg");

/// hostmux's mark for the browser's tab, as an address that holds all of it.
pub(super) static ICON: LazyLock<String> =
    LazyLock::new(|| format!("data:image/svg+xml;base64,{}", base64(MARK.as_bytes())));

/// The scripts that are in the pages themselves, in their order. They decide what a page sends and
/// what it believes, so no page is without them, whatever becomes of a later request.
pub(super) const INLINE: [&str; 2] = [
    include_str!("files/guard.js"),
    include_str!("files/page.js"),
];

/// What the browser compares a file with before it uses it.
pub(super) fn integrity(path: &str) -> &'static str {
    let file = FILES.iter().find(|file| file.path == path);
    file.map_or("", |file| &file.integrity)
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
