# The files of the page

They are in the program, and the page loads nothing from anywhere else.

| File | What it is | From | Licence | SHA-256 |
| --- | --- | --- | --- | --- |
| `htmx/htmx.min.js` | htmx 4.0.2 | `dist/htmx.min.js` of `htmx.org` 4.0.2 on npm, unchanged | Zero-Clause BSD, `htmx/LICENSE` | `fd25ba3fe5e44768756f23862a6daa4f928192199a121e825e882e719bc8aabd` |
| `cdaq/tokens.css` | CDAQ's design tokens 2.0.0: its colours, type and measures | CDAQ, which gave the file to hostmux under this licence. The comments were taken out, and nothing else was changed | Apache-2.0, `cdaq/LICENSE` | `87a8530b8cec5fe3bc59ec571c43678509876248f7018408f18873f9e8426e70` |
| `fonts/inter.woff2` | Inter 4.001, Latin, weights 400 to 700 | `files/inter-latin-opsz-normal.woff2` of `@fontsource-variable/inter` 5.3.0, with `fonttools varLib.instancer … wght=400:700` | SIL OFL 1.1, `fonts/Inter-OFL.txt` | `98895a5c958554931c5ba3b0631aaa3bc4bafb9661ccb45ebb311f1cd180c12c` |
| `fonts/jetbrains-mono.woff2` | JetBrains Mono 2.211, Latin, weights 400 to 500 | `files/jetbrains-mono-latin-wght-normal.woff2` of `@fontsource-variable/jetbrains-mono` 5.3.0, with `fonttools varLib.instancer … wght=400:500` | SIL OFL 1.1, `fonts/JetBrainsMono-OFL.txt` | `a09171d4f10cda571ac87e9674c07b3585874162b7f5ae5039f05304ca139b81` |

Nobody edits these. A newer one is taken whole, with its version and checksum here. A test compares them.

`tokens.css`, `page.css`, `guard.js` and `page.js` are hostmux's own, and so are `usage.css` and `usage.js`, which only a build with the feature `usage` has. `guard.js` and `page.js` are in the pages themselves, and the browser runs them because the policy names their digests.

Nothing is loaded without a digest that the browser compares, because somebody else may have the port once hostmux has ended. A browser compares scripts and styles, and no typefaces or drawings. So hostmux puts the two typefaces, byte for byte, into a style, `/files/typefaces.css`, with the `@font-face` rules that `cdaq/tokens.css` leaves to whoever uses it. `../files.rs` makes that style. The drawings are in the pages themselves. A test holds every page and every style to this.

The marks come from `assets/`, where CDAQ's are in a folder of their own. A fork replaces them, and `cdaq/tokens.css` with a file that gives the same names other values. The licence of the tokens is for the values, and gives nobody a right to CDAQ's name or marks.
