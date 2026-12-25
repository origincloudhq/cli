//! The security token service's token endpoint (RFC 8693), for the
//! exchanges that aren't part of the API definitions, so the SDK has no
//! method for them: a cluster's token (`cluster_access/`) and temporary S3
//! credentials (`origin s3 credentials`).
//!
//! No token or secret is ever put into an error: they say what was refused,
//! never what was sent or answered with.

use std::time::Duration;

use anyhow::{anyhow, bail, Context as _};
use serde::de::DeserializeOwned;
use serde::Deserialize;

use super::credentials;
use super::runtime::{api_error, check_endpoint_as};

/// Where the security token service is, when not at its own host.
const ENV_STS_ENDPOINT: &str = "ORIGINCLOUD_STS_ENDPOINT";

/// The most times an exchange is sent while the STS can't answer it.
const ATTEMPTS: u32 = 3;

/// The pause before the second attempt, doubled before the third.
const FIRST_PAUSE: Duration = Duration::from_millis(200);

const TIMEOUT: Duration = Duration::from_secs(30);

const GRANT: &str = "urn:ietf:params:oauth:grant-type:token-exchange";
const ACCESS_TOKEN_TYPE: &str = "urn:ietf:params:oauth:token-type:access_token";

/// What the STS says of an exchange it refuses (RFC 6749 §5.2).
#[derive(Default, Deserialize)]
pub(crate) struct Refusal {
    #[serde(default)]
    pub error: String,
    #[serde(default)]
    pub error_description: String,
}

impl Refusal {
    /// The refusal in words, for one the caller has none of its own for.
    pub fn describe(&self, status: u16) -> String {
        match self.error.as_str() {
            "invalid_request" => format!(
                "the security token service refused the request: {}",
                // The STS's words reach a terminal: no escape sequences.
                self.error_description
                    .chars()
                    .filter(|c| !c.is_control())
                    .collect::<String>()
            ),
            "" => format!("the security token service answered with HTTP {status}"),
            error => format!("the security token service answered with HTTP {status}: {error}"),
        }
    }
}

/// How the STS answered an exchange.
pub(crate) enum Answer<T> {
    /// `None` when the answer of a success isn't a `T`.
    Issued(Option<T>),
    Refused(u16, Refusal),
}

/// Exchanges the access token of the CLI's credentials, the impersonated
/// service account's when one is named, at the STS, with the fields
/// `parameters` adds to say what for.
pub(crate) async fn exchange<T: DeserializeOwned>(
    parameters: &[(&str, &str)],
) -> anyhow::Result<Answer<T>> {
    let endpoint = match std::env::var(ENV_STS_ENDPOINT)
        .ok()
        .filter(|v| !v.is_empty())
    {
        Some(endpoint) => check_endpoint_as(ENV_STS_ENDPOINT, &endpoint)?,
        None => origincloud_core::credentials::STS_ENDPOINT.to_owned(),
    };
    let subject = credentials::credentials()
        .map_err(api_error)?
        .token()
        .await
        .map_err(|e| anyhow!(credentials::describe(&e)))?;

    let url = format!("{}/v1/token", endpoint.trim_end_matches('/'));
    // No redirect is followed: it would send the token on with it.
    let http = reqwest::Client::builder()
        .user_agent(format!("origin-cli/{}", env!("CARGO_PKG_VERSION")))
        .redirect(reqwest::redirect::Policy::none())
        .timeout(TIMEOUT)
        .build()?;
    let mut form = vec![
        ("grant_type", GRANT),
        ("subject_token", subject.as_str()),
        ("subject_token_type", ACCESS_TOKEN_TYPE),
    ];
    form.extend_from_slice(parameters);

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
            // serde_json's message can quote the body, which holds a secret.
            return Ok(Answer::Issued(response.json().await.ok()));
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
        let refusal = response.json().await.unwrap_or_default();
        return Ok(Answer::Refused(status.as_u16(), refusal));
    }
}
