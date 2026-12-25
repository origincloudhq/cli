//! `origin s3 credentials`: temporary S3 credentials for tools that only
//! sign with SigV4, as the `credential_process` of an AWS profile. The STS
//! issues them in exchange for a service account's access token. Standard
//! output holds the credentials and nothing else, in every `--output`
//! format; they are kept nowhere.

use anyhow::{anyhow, bail};
use chrono::{DateTime, SecondsFormat, Utc};
use serde::Deserialize;
use serde_json::{json, Value};

use crate::output::{SerializableOutput, SerializationError};
use crate::sdk::credentials;
use crate::sdk::sts::{self, Answer, Refusal};

/// What the exchange asks for instead of an access token.
const CREDENTIALS_TOKEN_TYPE: &str = "urn:origincloud:params:oauth:token-type:s3-credentials";

/// The STS's answer, the fields an S3 client takes. No `Debug`: it holds the
/// secret.
#[derive(Deserialize)]
struct Issued {
    access_key_id: String,
    secret_access_key: String,
    session_token: String,
    expiration: DateTime<Utc>,
}

pub(super) async fn run() -> anyhow::Result<Box<dyn SerializableOutput>> {
    let parameters = [("requested_token_type", CREDENTIALS_TOKEN_TYPE)];
    match sts::exchange::<Issued>(&parameters).await? {
        Answer::Issued(issued) => {
            let issued = issued
                .filter(|i| {
                    [&i.access_key_id, &i.secret_access_key, &i.session_token]
                        .iter()
                        .all(|field| !field.is_empty())
                })
                .ok_or_else(|| {
                    anyhow!("the security token service's answer holds no S3 credentials")
                })?;
            Ok(Box::new(issued))
        }
        Answer::Refused(status, refused) => {
            bail!(
                "{}",
                refusal(status, &refused, credentials::principal().as_deref())
            )
        }
    }
}

/// `account` is the service account the command acts as, where the
/// configuration says which.
fn refusal(status: u16, refused: &Refusal, account: Option<&str>) -> String {
    match (status, refused.error.as_str(), account) {
        (400, "invalid_grant", Some(account)) => format!(
            "the security token service issues no S3 credentials for the token of {account}: the \
             token has expired, or it is of a kind that gets none. Trying again helps only after \
             an expiry; otherwise check that the account is a service account of a project"
        ),
        (400, "invalid_grant", None) => "the security token service issues S3 credentials for the \
             access token of a service account only. It refused this token: a person's login, \
             ORIGINCLOUD_ACCESS_TOKEN, a CI job's token and an instance's credentials are not \
             that, and a token that has expired is refused too. To act as a service account, use \
             --impersonate-service-account (or the profile's impersonate-service-account). If \
             the token has expired, sign in again with `origin id login` or get a new one"
            .to_owned(),
        _ => refused.describe(status),
    }
}

impl Issued {
    /// What the AWS SDKs read from a `credential_process`.
    fn value(&self) -> Value {
        json!({
            "Version": 1,
            "AccessKeyId": self.access_key_id,
            "SecretAccessKey": self.secret_access_key,
            "SessionToken": self.session_token,
            "Expiration": self.expiration.to_rfc3339_opts(SecondsFormat::Secs, true),
        })
    }
}

impl SerializableOutput for Issued {
    fn to_json(&self) -> Result<Value, SerializationError> {
        Ok(self.value())
    }

    /// The same whatever format the profile names.
    fn to_raw(&self) -> Option<String> {
        Some(self.value().to_string())
    }
}
