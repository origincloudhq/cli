//! The security token service's token exchange (RFC 8693): the caller's
//! access token for one the cluster's API server takes. It isn't part of the
//! API definitions, so the SDK has no method for it.
//!
//! Neither token is ever put into an error: they say what was refused, never
//! what was sent or answered with.

use std::time::Duration;

use anyhow::{anyhow, bail, Context as _};
use serde::Deserialize;

/// The most times the exchange is sent while the STS can't answer it.
const ATTEMPTS: u32 = 3;

/// The pause before the second attempt, doubled before the third.
const FIRST_PAUSE: Duration = Duration::from_millis(200);

const TIMEOUT: Duration = Duration::from_secs(30);

const GRANT: &str = "urn:ietf:params:oauth:grant-type:token-exchange";
const SUBJECT_TYPE: &str = "urn:ietf:params:oauth:token-type:access_token";

/// The token the cluster takes, and how long it lives.
#[derive(Deserialize)]
pub struct Exchanged {
    pub access_token: String,
    pub expires_in: u32,
}

#[derive(Default, Deserialize)]
struct Refused {
    #[serde(default)]
    error: String,
    #[serde(default)]
    error_description: String,
}

/// Exchanges `subject_token` at the STS at `endpoint` for a token of the
/// cluster whose full name is `cluster`.
pub async fn exchange(
    endpoint: &str,
    cluster: &str,
    subject_token: &str,
) -> anyhow::Result<Exchanged> {
    let url = format!("{}/v1/token", endpoint.trim_end_matches('/'));
    // No redirect is followed: it would send the token on with it.
    let http = reqwest::Client::builder()
        .user_agent(format!("origin-cli/{}", env!("CARGO_PKG_VERSION")))
        .redirect(reqwest::redirect::Policy::none())
        .timeout(TIMEOUT)
        .build()?;
    let form = [
        ("grant_type", GRANT),
        ("audience", cluster),
        ("subject_token", subject_token),
        ("subject_token_type", SUBJECT_TYPE),
    ];

    let mut attempt = 1;
    loop {
        let response = http
            .post(&url)
            .form(&form)
            .send()
            .await
            .with_context(|| format!("asking the security token service at {url}"))?;
        let status = response.status();
        if status.is_success() {
            // serde_json's message can quote the body, which holds a token.
            let exchanged: Option<Exchanged> = response.json().await.ok();
            return exchanged
                .filter(|e| !e.access_token.is_empty() && e.expires_in > 0)
                .ok_or_else(|| {
                    anyhow!("the security token service's answer holds no token and lifetime")
                });
        }
        if status.as_u16() == 503 {
            if attempt == ATTEMPTS {
                bail!(
                    "the security token service is temporarily unavailable ({ATTEMPTS} attempts): \
                     try again shortly"
                );
            }
            tokio::time::sleep(FIRST_PAUSE * 2u32.pow(attempt - 1)).await;
            attempt += 1;
            continue;
        }
        let refused: Refused = response.json().await.unwrap_or_default();
        bail!("{}", refusal(status.as_u16(), &refused, cluster));
    }
}

fn refusal(status: u16, refused: &Refused, cluster: &str) -> String {
    match (status, refused.error.as_str()) {
        (403, "access_denied") => format!(
            "no access to {cluster}: it takes roles/kubernetes.admin, roles/kubernetes.developer, \
             roles/kubernetes.viewer or roles/owner, on the cluster or its project"
        ),
        (400, "invalid_target") => format!(
            "the security token service knows no cluster {cluster}: it isn't a cluster's full name \
             in a region the service serves"
        ),
        (400, "invalid_grant") => "the security token service doesn't accept your access token, \
             which may have expired: log in again with `origin id login`"
            .to_owned(),
        (400, "invalid_request") => format!(
            "the security token service refused the request: {}",
            refused.error_description
        ),
        (_, "") => format!("the security token service answered with HTTP {status}"),
        (_, error) => {
            format!("the security token service answered with HTTP {status}: {error}")
        }
    }
}
