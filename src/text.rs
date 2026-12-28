//! Text from outside, made fit to be shown.

/// Makes a text from outside fit for a terminal and a log. Some characters turn the
/// text after them round, move the cursor or cannot be seen.
pub(crate) fn printable(text: &str) -> String {
    let is_unseen = |c| {
        matches!(
            c,
            '\u{ad}'
                | '\u{61c}'
                | '\u{180e}'
                | '\u{200b}'..='\u{200f}'
                | '\u{2028}'..='\u{202e}'
                | '\u{2060}'..='\u{206f}'
                | '\u{feff}'
                | '\u{e0000}'..='\u{e007f}'
        )
    };
    let text = text.chars();
    let text = text.map(|c| {
        if c.is_control() || is_unseen(c) {
            ' '
        } else {
            c
        }
    });
    text.collect()
}

#[cfg(test)]
mod tests {
    use super::printable;

    #[test]
    fn what_cannot_be_seen_or_moves_the_cursor_becomes_a_space() {
        let unseen = [
            '\0',
            '\u{1b}',
            '\n',
            '\u{85}',
            '\u{ad}',
            '\u{61c}',
            '\u{180e}',
            '\u{200b}',
            '\u{200f}',
            '\u{2028}',
            '\u{202e}',
            '\u{2060}',
            '\u{2066}',
            '\u{206f}',
            '\u{feff}',
            '\u{e0000}',
            '\u{e0041}',
            '\u{e007f}',
        ];
        for c in unseen {
            let shown = printable(&format!("a{c}b"));
            assert_eq!(shown, "a b", "U+{:04X}", u32::from(c));
        }
        let plain = "GPU 0: 5 \u{20ac}, na\u{ef}ve, \u{65e5}\u{672c}";
        assert_eq!(printable(plain), plain);
    }
}
