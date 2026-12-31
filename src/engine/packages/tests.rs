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

/// The file of a source or a key that is there already is taken only if it is the same, and
/// root's alone.
#[test]
fn a_key_that_somebody_else_can_change_is_not_used() {
    use crate::clock::ManualClock;
    use crate::engine::simulated::{Item, SimulatedHost};

    let packages = Packages::new(What::Docker, "jammy", "");
    for (mode, uid, is_used) in [
        (0o644, 0, true),
        (0o664, 0, false),
        (0o646, 0, false),
        (0o644, 1000, false),
    ] {
        for (path, bytes) in [
            (&packages.key_file, packages.what.key().0.to_vec()),
            (
                &packages.source_file,
                format!("{}\n", packages.source).into_bytes(),
            ),
        ] {
            let host = SimulatedHost::fresh();
            host.change(|content| {
                let file = FileAt {
                    bytes,
                    mode,
                    uid,
                    gid: 0,
                };
                content.items.insert(path.clone(), Item::File(file));
                let directory = Item::Directory(0o700, 0, 0);
                let own = "/var/lib/hostmux-setup".to_owned();
                content.items.insert(own, directory);
            });
            let made = packages.make(&host, &ManualClock::default());
            assert_eq!(made.is_ok(), is_used, "{path} {mode:o} {uid}");
            assert_eq!(host.content().commands.contains("docker"), is_used);
        }
    }
}

/// A cut installation is told by these names. They are written here too, so that none is lost.
#[test]
fn an_installation_is_known_by_what_it_names_and_brings() {
    let own = [
        (
            What::Driver,
            "nvidia-open nvidia-driver-open nvidia-dkms-open nvidia-kernel-common nvidia-firmware \
             libnvidia-cfg1 libnvidia-compute libnvidia-decode libnvidia-encode libnvidia-fbc1 \
             libnvidia-gl libnvidia-gpucomp",
        ),
        (
            What::Docker,
            "docker-ce docker-ce-cli containerd.io docker-buildx-plugin docker-compose-plugin \
             docker-ce-rootless-extras",
        ),
        (
            What::Toolkit,
            "nvidia-container-toolkit nvidia-container-toolkit-base libnvidia-container-tools \
             libnvidia-container1",
        ),
    ];
    for (what, names) in own {
        for name in names.split_ascii_whitespace() {
            for of in [What::Driver, What::Docker, What::Toolkit] {
                assert_eq!(of.is_own(name), of == what, "{name}");
            }
        }
    }
    assert!(!What::Driver.is_own("nvidia-driver-570-open"));
    assert!(!What::Docker.is_own("docker.io"));
}
