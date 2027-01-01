use super::without_secrets;

#[test]
fn what_may_be_a_secret_is_not_in_a_line() {
    let key = "abc-short";
    for (line, shown) in [
        ("installing docker-ce 5:28.1", "installing docker-ce 5:28.1"),
        ("key=abc-short!", "key=(hidden)!"),
        ("id 0123456789abcdef0123456789abcdef é", "id (hidden) é"),
        ("{'k':'sk_0123456789abcdefghijkl'}", "{'k':'(hidden)'}"),
        ("https://u:p@host/a", "https://(hidden)@host/a"),
    ] {
        assert_eq!(without_secrets(line, Some(key)), shown);
    }
}
