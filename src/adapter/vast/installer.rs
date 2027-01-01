//! Fetching Vast's own installer. Nothing is sent but the request, and nothing is run here.

use std::time::Duration;

use ureq::http::Uri;

use crate::web::{agent, printable};

/// Where Vast's console sends whoever asks for it.
const STORE: &str = "https://s3.amazonaws.com/public.vast.ai/";
/// More than it is long.
const LONGEST: u64 = 2 * 1024 * 1024;
const LIMIT: Duration = Duration::from_secs(60);

/// The installer that Vast's console names, as its bytes. `address` is Vast's own but for tests.
///
/// # Errors
///
/// It did not come, came from elsewhere, or is no script.
pub fn fetch_installer(address: &str) -> Result<Vec<u8>, String> {
    let agent = agent(address)?;
    let mut url = format!("{address}/install");
    for is_first in [true, false] {
        let to: Uri = url.parse().map_err(|_| "its address cannot be used")?;
        let host = to.host().unwrap_or_default().to_owned();
        let failed = |error: ureq::Error| {
            let why = printable(&error.to_string());
            format!("Vast's installer cannot be fetched from {host}: {why}")
        };
        let request = agent.get(to).config().timeout_global(Some(LIMIT)).build();
        let mut answer = request.call().map_err(failed)?;
        match answer.status().as_u16() {
            200 => {
                let body = answer.body_mut().with_config().limit(LONGEST);
                let program = body.read_to_vec().map_err(failed)?;
                return match program.starts_with(b"#!") && std::str::from_utf8(&program).is_ok() {
                    true => Ok(program),
                    false => Err(format!(
                        "what {host} gave for Vast's installer is no script. A login page of this \
                         network can be why"
                    )),
                };
            }
            301 | 302 | 303 | 307 | 308 if is_first => {
                let to = answer.headers().get("location");
                let to = to.and_then(|to| to.to_str().ok()).unwrap_or_default();
                // A double of Vast's sends on to itself.
                if !to.starts_with(STORE) && !to.starts_with(&format!("{address}/")) {
                    return Err(format!(
                        "{host} sent hostmux on for Vast's installer to a place that is not known \
                         as Vast's, so it was not fetched"
                    ));
                }
                to.clone_into(&mut url);
            }
            status => {
                return Err(format!(
                    "Vast's installer cannot be fetched: {host} answered with status {status}"
                ));
            }
        }
    }
    Err("Vast's installer was not fetched: hostmux was sent on too often".to_owned())
}
