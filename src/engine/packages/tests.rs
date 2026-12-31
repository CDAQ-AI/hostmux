use super::*;

#[test]
fn a_version_is_taken_from_the_publisher_alone() {
    let offered = "\
 docker-ce | 5:99.0 | http://archive.ubuntu.com/ubuntu noble/universe amd64 Packages
 docker-ce | 5:28.1~u | https://download.docker.com/linux/ubuntu noble/stable amd64 Packages
 docker-ce | 5:28.0~u | https://download.docker.com/linux/ubuntu noble/stable amd64 Packages
 docker-ce-cli | 5:28.9;id | https://download.docker.com/linux/ubuntu noble/stable amd64 Packages
";
    let of = |name| newest(offered, name, DOCKER.address);
    assert_eq!(of("docker-ce"), Some("5:28.1~u"));
    assert_eq!(of("docker-ce-cli"), None, "that is no version");
    assert_eq!(of("containerd.io"), None);
}

#[test]
fn nothing_that_is_there_is_removed_or_upgraded() {
    let fine = "Inst docker-ce (5:28 Docker CE:noble [amd64])\nConf docker-ce (5:28 x [amd64])";
    assert_eq!(objection(fine), None);
    for bad in [
        "Remv containerd [1.7]",
        "Inst libc6 [2.39-0ubuntu8] (2.39-0ubuntu9 Ubuntu:24.04 [amd64])",
    ] {
        let why = objection(&format!("{fine}\n{bad}")).expect(bad);
        assert!(why.contains(bad.split(' ').nth(1).unwrap_or_default()));
    }
}

#[test]
fn the_password_of_a_proxy_is_not_shown() {
    let said = lines("Reading\nE: Failed to fetch http://me:planted@proxy:3128/x  404\n");
    assert_eq!(said, "E: Failed to fetch http://(hidden)@proxy:3128/x 404");
}
