//! Fetching Clore.ai's own installer. Nothing is sent but the request, and nothing is run here.

use std::time::Duration;

use crate::web::{agent, printable};

/// Where Clore.ai publishes it, and the address there, of the channel that it calls stable.
pub const PUBLISHER: &str = "https://gitlab.com";
/// Its path there.
pub const INSTALLER: &str = "/cloreai-public/hosting-agent-installer/-/raw/main/install.sh";
/// More than a script is long.
const LONGEST: u64 = 2 * 1024 * 1024;
const LIMIT: Duration = Duration::from_secs(60);

/// The installer that Clore.ai's documents name, as its bytes. `publisher` is [`PUBLISHER`] but
/// for tests.
///
/// # Errors
///
/// It did not come, came from elsewhere, or is no script.
pub fn fetch_installer(publisher: &str) -> Result<Vec<u8>, String> {
    let url = format!("{publisher}{INSTALLER}");
    let failed = |error: ureq::Error| {
        let why = printable(&error.to_string());
        format!("Clore.ai's installer cannot be fetched from {publisher}: {why}")
    };
    let agent = agent(publisher)?;
    let request = agent.get(&url).config().timeout_global(Some(LIMIT)).build();
    let mut answer = request.call().map_err(failed)?;
    match answer.status().as_u16() {
        200 => {}
        status @ 300..=399 => {
            return Err(format!(
                "{publisher} answered with status {status} and sends hostmux to another place for \
                 Clore.ai's installer, so it was not fetched"
            ));
        }
        status => {
            return Err(format!(
                "Clore.ai's installer cannot be fetched: {publisher} answered with status {status}"
            ));
        }
    }
    let body = answer.body_mut().with_config().limit(LONGEST);
    let program = body.read_to_vec().map_err(failed)?;
    match program.starts_with(b"#!") && std::str::from_utf8(&program).is_ok() {
        true => Ok(program),
        false => Err(format!(
            "what {publisher} gave for Clore.ai's installer is no script. A login page of this \
             network can be why"
        )),
    }
}
