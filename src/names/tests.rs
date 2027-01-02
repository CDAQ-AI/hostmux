use super::{GpuId, MachineId, MachineKind, Marketplace, NodeId, Reference};

#[test]
fn names_are_checked_when_they_are_made() {
    let long = "a".repeat(200);
    for good in ["cdaq", "market-2", &long[..32]] {
        assert!(Marketplace::try_from(good).is_ok(), "{good}");
    }
    for bad in ["", "Cdaq", "a b", "a/b", "é", "a\n", &long[..33]] {
        assert!(Marketplace::try_from(bad).is_err(), "{bad:?}");
    }
    assert!(GpuId::try_from("GPU-1f0c9d3e-aa").is_ok());
    for bad in ["", "0", "GPU-", "GPU-a b", "GPU-a,b", "gpu-1", "MIG-1"] {
        assert!(GpuId::try_from(bad).is_err(), "{bad:?}");
    }
    for good in ["lease_1", "a:b.c-d", &long[..128]] {
        assert!(Reference::try_from(good).is_ok(), "{good}");
    }
    for bad in ["", "a b", "a\"b", "a/b", &long[..129]] {
        assert!(Reference::try_from(bad).is_err(), "{bad:?}");
    }
}

#[test]
fn a_bad_name_is_refused_when_it_is_read_from_json() {
    assert!(serde_json::from_str::<Marketplace>("\"cdaq\"").is_ok());
    let error = serde_json::from_str::<Marketplace>("\"../x\"").expect_err("a bad name");
    assert!(error.to_string().contains("lowercase"), "{error}");
}

/// A marketplace's ID for a machine is a number above 0 or a UUID, and nothing else.
#[test]
fn a_machines_id_is_a_number_or_a_uuid() {
    let node = "0a1b2c3d-0000-4000-8000-000000000001";
    for (text, is_number) in [("12", true), (" 12 ", true), (node, false)] {
        let id = MachineId::typed(text).expect(text);
        assert_eq!(id.number().is_some(), is_number);
        assert_eq!(id.node().is_some(), !is_number);
        let json = serde_json::to_string(&id).expect("JSON");
        assert_eq!(serde_json::from_str::<MachineId>(&json).expect("an ID"), id);
    }
    for bad in [
        "",
        "0",
        "-1",
        "1.5",
        "0a1b2c3d",
        &node[1..],
        &node.replace('a', "/"),
    ] {
        assert!(MachineId::typed(bad).is_none(), "{bad}");
    }
    assert!(NodeId::try_from(node.to_uppercase()).is_err());
    for (kind, good, bad) in [
        (MachineKind::Number, "12", node),
        (MachineKind::Node, node, "12"),
    ] {
        assert!(kind.typed(good).is_some() && kind.typed(bad).is_none());
    }
}
