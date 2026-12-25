//! The security token service's exchange of the caller's access token for
//! one the cluster's API server takes ([`crate::sdk::sts`]).

use anyhow::{anyhow, bail};
use serde::Deserialize;

use crate::sdk::sts::{self, Answer, Refusal};

/// The token the cluster takes, and how long it lives.
#[derive(Deserialize)]
pub struct Exchanged {
    pub access_token: String,
    pub expires_in: u32,
}

/// Exchanges the caller's access token at the STS for a token of the
/// cluster whose full name is `cluster`.
pub async fn exchange(cluster: &str) -> anyhow::Result<Exchanged> {
    match sts::exchange::<Exchanged>(&[("audience", cluster)]).await? {
        Answer::Issued(exchanged) => exchanged
            .filter(|e| !e.access_token.is_empty() && e.expires_in > 0)
            .ok_or_else(|| {
                anyhow!("the security token service's answer holds no token and lifetime")
            }),
        Answer::Refused(status, refused) => bail!("{}", refusal(status, &refused, cluster)),
    }
}

fn refusal(status: u16, refused: &Refusal, cluster: &str) -> String {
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
        _ => refused.describe(status),
    }
}
