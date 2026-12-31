use super::key_of;

const KEY: &str = "0123456789abcdef0123456789abcdef";

#[test]
fn only_vasts_own_command_is_taken_and_only_its_key() {
    let wizard = format!(
        "wget https://s3.amazonaws.com/public.vast.ai/host-installer-wizard-linux-x86_64 -O \
         install-wizard; sudo chmod +x ./install-wizard; wget https://console.vast.ai/install \
         -O install; sudo ./install-wizard --installer-path ./install --api-key {KEY}"
    );
    let plain = format!(
        "wget https://console.vast.ai/install -O install; sudo python3 install {KEY} \
         --interactive"
    );
    for command in [&wizard, &plain] {
        for end in [
            "",
            ";",
            "; history -d $((HISTCMD-1));",
            "; history -d $((HISTCMD-1))\n",
        ] {
            let key = key_of(&format!("  {command}{end}"));
            assert_eq!(key.expect("a command of Vast's").text(), KEY, "{end}");
        }
    }
    let bad = [
        KEY.to_owned(),
        plain.replace("--interactive", "--interactive --no-docker"),
        plain.replace("console.vast.ai", "console.vast.ai.example"),
        plain.replace("https:", "http:"),
        plain.replace(KEY, "0123456..."),
        plain.replace(KEY, "<KEY>"),
        plain.replace(KEY, "0123456789abcdef;id"),
        plain.replace(KEY, "$(id)0123456789abcdef"),
        plain.replace(KEY, "--uninstall-everything"),
        plain.replace(KEY, "0123"),
        format!("{plain}; id"),
        format!("id; {plain}"),
        format!("{plain} {plain}"),
        String::new(),
    ];
    for command in bad {
        let why = key_of(&command).expect_err(&command);
        assert!(!why.contains("0123"), "{why}");
    }
}
