use super::{LONGEST, Value, read};

#[test]
fn texts_lists_and_fields_keep_their_lines_and_their_text() {
    let root =
        read("# A comment\na: 0.10\nb:\n  - 'x'\n  - \"true\"\nc: { d: true }\n").expect("YAML");
    let fields = root.known("it", &["a", "b", "c"]).expect("fields");
    let a = fields.need("a").expect("a");
    assert_eq!((a.line, a.text("a")), (2, Ok("0.10")));
    let list = fields.need("b").expect("b").list("b").expect("a list");
    assert_eq!((list[1].line, list[1].text("it")), (5, Ok("true")));
    // In quotation marks it is a text and no yes.
    assert!(list[1].truth("it").is_err());
    let c = fields.need("c").expect("c").known("c", &["d"]);
    let c = c.expect("fields");
    assert_eq!(c.need("d").expect("d").truth("d"), Ok(true));
    assert!(c.need("e").is_err());
}

#[test]
fn nothing_counts_as_an_empty_list_and_as_no_fields() {
    for text in ["a:", "a: ~", "a: null"] {
        let root = read(text).expect("YAML");
        let Value::Fields(fields) = &root.value else {
            panic!("{text}");
        };
        let a = &fields[0].1;
        assert_eq!(a.list("a"), Ok(&[][..]));
        assert_eq!(a.fields("a"), Ok(&[][..]));
        assert!(a.text("a").is_err() && a.truth("a").is_err());
    }
}

#[test]
fn what_is_not_read_is_refused_with_its_line_and_without_its_text() {
    let long = "x".repeat(LONGEST + 1);
    let deep = format!("{}secret{}", "[".repeat(9), "]".repeat(9));
    for (text, line) in [
        ("", 1),
        ("# only a comment\n", 1),
        ("a: 1\nsecret: [\n", 3),
        ("a: 1\n\tsecret: 2\n", 2),
        ("a: 1\na: secret\n", 2),
        ("a: 1\n---\nsecret: 2\n", 3),
        ("a: 1\nb: &x secret\n", 2),
        ("a: 1\nb: *secret\n", 2),
        ("a: 1\nb: !!str secret\n", 2),
        ("a: 1\n? [secret]\n: 2\n", 2),
        (long.as_str(), 1),
        (deep.as_str(), 1),
    ] {
        let wrong = read(text).expect_err(text);
        assert!(wrong.line.abs_diff(line) <= 1, "{text:.40}: {wrong}");
        assert!(!wrong.to_string().contains("secret"), "{wrong}");
    }
    let root = read("a: 1\nsecret: 2\n").expect("YAML");
    let wrong = root.known("it", &["a"]).expect_err("an unknown field");
    assert_eq!(
        wrong.to_string(),
        "line 2: this is not a field of it, which has `a`"
    );
}

/// The bomb that aliases make is refused before it grows.
#[test]
fn aliases_cannot_grow_a_file() {
    let bomb = "a: &a [x, x]\nb: &b [*a, *a]\nc: &c [*b, *b]\n";
    assert_eq!(read(bomb).expect_err("a bomb").line, 1);
}
