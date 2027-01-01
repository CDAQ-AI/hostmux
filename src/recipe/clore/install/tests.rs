use super::token_of;

const TOKEN: &str = "0123456789abcdef.0123456789_abcdef";

#[test]
fn a_token_is_taken_alone_or_out_of_a_command_and_nothing_else_is() {
    let command = format!(
        "bash <(curl -s https://gitlab.com/cloreai-public/hosting-agent-installer/-/raw/main/\
         install.sh) --init-token {TOKEN}"
    );
    let later = format!("/opt/clore-hosting/clore.sh --init-token {TOKEN}\n");
    for text in [TOKEN, &command, &later] {
        assert_eq!(token_of(text).expect("a token").text(), TOKEN, "{text}");
    }
    let bad = [
        String::new(),
        command.replace(TOKEN, ""),
        command.replace(TOKEN, "<token>"),
        command.replace(TOKEN, "$(id)0123456789abcdef"),
        command.replace(TOKEN, "--init-token"),
        command.replace("--init-token", "--onboarding-config"),
        format!("{command} --init-token {TOKEN}"),
        format!("{TOKEN} {TOKEN}"),
        "0123".to_owned(),
    ];
    for text in bad {
        let why = token_of(&text).expect_err(&text);
        assert!(!why.contains("0123"), "{why}");
    }
}
