//! `origin kubernetes get-token`: `kubectl`'s exec credential plugin
//! (`client.authentication.k8s.io/v1`). Standard output holds the
//! `ExecCredential` and nothing else, in every `--output` format; the token
//! is kept nowhere.

use anyhow::anyhow;
use chrono::{DateTime, SecondsFormat, Utc};
use serde_json::{json, Value};

use super::{exchange, full_name, CLUSTER, SERVICE};
use crate::output::{SerializableOutput, SerializationError};
use crate::sdk::runtime::{full_reference, Context};

/// The flags of `get-token`.
#[derive(clap::Args, Debug)]
pub struct GetTokenArgs {
    /// The cluster the token is for, by its full name, `//kubernetes.origincloudapis.eu/projects/{project}/regions/{region}/clusters/{cluster}`.
    #[arg(long = "cluster", value_name = "CLUSTER")]
    pub cluster: String,
}

pub async fn run(
    _ctx: &Context<'_>,
    args: GetTokenArgs,
) -> anyhow::Result<Box<dyn SerializableOutput>> {
    let cluster = full_reference(&[CLUSTER], &[SERVICE], "--cluster", &args.cluster)?;
    // The name the service knows, whatever form of the host was given.
    let relative = cluster
        .splitn(4, '/')
        .nth(3)
        .ok_or_else(|| anyhow!("--cluster: {cluster:?} has no relative name"))?;
    let cluster = full_name(relative);

    // Counted from before the request: never later than the token's own end.
    let asked = Utc::now();
    let exchanged = exchange::exchange(&cluster).await?;
    Ok(Box::new(ExecCredential {
        expires: asked + chrono::Duration::seconds(exchanged.expires_in.into()),
        token: exchanged.access_token,
    }))
}

struct ExecCredential {
    token: String,
    expires: DateTime<Utc>,
}

impl ExecCredential {
    fn value(&self) -> Value {
        json!({
            "apiVersion": "client.authentication.k8s.io/v1",
            "kind": "ExecCredential",
            "status": {
                "token": self.token,
                "expirationTimestamp": self.expires.to_rfc3339_opts(SecondsFormat::Secs, true),
            },
        })
    }
}

impl SerializableOutput for ExecCredential {
    fn to_json(&self) -> Result<Value, SerializationError> {
        Ok(self.value())
    }

    /// What `kubectl` reads, whatever format the profile names.
    fn to_raw(&self) -> Option<String> {
        Some(self.value().to_string())
    }
}
