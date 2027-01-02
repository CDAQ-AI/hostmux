//! A simulated machine that is set up, with a real coordinator at its socket.

use std::sync::Arc;

use hostmux::Exit;
use hostmux::adapter::Options;
use hostmux::coordinator::Coordinator;
use hostmux::digest::sha256;
use hostmux::engine::Step;
use hostmux::engine::record::FILE;
use hostmux::engine::simulated::{Item, SimulatedHost};
use hostmux::recipe::{At, Choices, Kit, ReadsKey, Recipe, Setting};
use serde_json::{Value, json};

use crate::support::{self, SETUP, host};

pub const SETTINGS: &str = "/etc/hostmux/coordinator.json";

/// The marketplace that a [`World`] watches. This build has an adapter for it.
struct Watched;

impl Recipe for Watched {
    fn marketplace(&self) -> Option<&str> {
        Some("watched-1")
    }

    fn steps(&self, _: &Choices, _: At<'_>) -> Vec<Step> {
        Vec::new()
    }

    fn can_be_watched(&self, _: &Options, _: ReadsKey<'_>) -> Option<Result<(), String>> {
        Some(Ok(()))
    }

    fn setting(&self, _: &Choices, _: At<'_>) -> Option<Setting> {
        None
    }
}

pub fn kit() -> Kit {
    support::kit_with(false, vec![Box::new(Watched)])
}

/// A machine that is set up.
pub fn ready() -> SimulatedHost {
    let host = host();
    let run = support::run(&host, &kit(), SETUP);
    assert_eq!(run.exit, Exit::Ok, "{}", run.text());
    host.restart();
    host
}

/// The machine with this coordinator at its socket, and settings that name its marketplaces.
pub fn serve(host: &SimulatedHost, coordinator: &Arc<Coordinator>) {
    let (coordinator, digest) = (Arc::clone(coordinator), name_marketplaces(host));
    host.set_coordinator(Some(Arc::new(move |method, path, _| {
        let mut report = serde_json::to_value(coordinator.report()).expect("JSON");
        report["status"]["settings_digest"] = json!(digest);
        match (method, path) {
            ("GET", "/v1/report") => Ok((200, report)),
            ("GET", "/v1/status") => Ok((200, report["status"].clone())),
            _ => panic!("asked to {method} {path}"),
        }
    })));
}

/// Has the machine's settings name the marketplaces of a [`World`]. Returns their digest, by which
/// a coordinator says that it was started with them.
pub fn name_marketplaces(host: &SimulatedHost) -> String {
    let text = host.text(SETTINGS).expect("the settings");
    let mut settings: Value = serde_json::from_str(&text).expect("JSON");
    settings["watched"] = json!([{ "marketplace": "watched-1", "key_file": "/etc/the.key" }]);
    settings["cooperating"] =
        json!([{ "marketplace": "cdaq", "uid": 5 }, { "marketplace": "second", "uid": 6 }]);
    for check in settings["checks"].as_array_mut().expect("the checks") {
        if check["marketplaces"].is_array() {
            check["marketplaces"] = json!(["cdaq"]);
        }
    }
    let settings = settings.to_string();
    // As setup writes them, for root and the coordinator alone.
    host.change(|content| {
        let Some(Item::File(file)) = content.items.get_mut(SETTINGS) else {
            panic!("the settings");
        };
        file.bytes = settings.clone().into_bytes();
    });
    // Alpha is connected no more, and a key that is still there, or on record, would say that
    // something is left.
    let mut record: Value =
        serde_json::from_str(&host.text(FILE).expect("a record")).expect("JSON");
    let rows = record["changes"].as_array_mut().expect("rows");
    rows.retain(|row| row["change"]["path"] != support::KEY_FILE);
    // They are as setup wrote them.
    let mut own = rows.iter_mut();
    let own = own.find(|row| row["change"]["path"] == SETTINGS);
    own.expect("settings")["change"]["text"] = json!(settings);
    host.change(|content| {
        content.items.remove(support::KEY_FILE);
        let Some(Item::File(file)) = content.items.get_mut(FILE) else {
            panic!("a record");
        };
        file.bytes = record.to_string().into_bytes();
    });
    sha256(settings.as_bytes())
}
