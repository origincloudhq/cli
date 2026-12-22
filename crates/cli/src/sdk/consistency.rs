//! The SDK's consistency token, kept in a file between invocations.
//!
//! The SDK keeps the token in memory, and every `origin` command is a new
//! process: without the file, a read straight after a write of an earlier
//! command could answer with the state from before it.
//!
//! A token is stored with the principal it was earned as, and only read
//! back for that principal. Configuration names it for an impersonated
//! account and a credentials file. Every other credential says who it is in
//! the token it hands out, so the store goes by the last one handed out,
//! and, before the first call, asks for one itself.

use std::fmt;
use std::path::PathBuf;
use std::sync::{Arc, Mutex, MutexGuard};

use base64::engine::general_purpose::URL_SAFE_NO_PAD;
use base64::Engine as _;
use origincloud_core::credentials::{Credentials, TokenFuture};
use origincloud_core::ConsistencyTokenStore;
use sha2::{Digest, Sha256};
use tokio::runtime::{Handle, RuntimeFlavor};

use crate::config::ConsistencyToken;

/// The credentials and the token store of one client: the store follows who
/// `credentials` turn out to be, unless `principal` says it already.
pub(super) fn keep_in_file(
    credentials: impl Credentials + 'static,
    principal: Option<String>,
) -> (impl Credentials + 'static, Arc<FileStore>) {
    keep_at(ConsistencyToken::path(), credentials, principal)
}

fn keep_at(
    path: PathBuf,
    credentials: impl Credentials + 'static,
    principal: Option<String>,
) -> (Observed, Arc<FileStore>) {
    let observed = Observed {
        inner: Arc::new(credentials),
        seen: Arc::default(),
    };
    let store = FileStore {
        path,
        principal,
        credentials: observed.clone(),
        unwritten: Mutex::default(),
    };
    (observed, Arc::new(store))
}

fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    // Each value is replaced whole, so one a panic left behind is whole.
    mutex.lock().unwrap_or_else(|e| e.into_inner())
}

/// Credentials that note whose token they last handed out.
#[derive(Clone, Debug)]
pub(super) struct Observed {
    inner: Arc<dyn Credentials>,
    seen: Arc<Mutex<Option<String>>>,
}

impl Credentials for Observed {
    fn token(&self) -> TokenFuture<'_> {
        Box::pin(async move {
            let token = self.inner.token().await?;
            *lock(&self.seen) = Some(principal_of(&token));
            Ok(token)
        })
    }
}

/// Who `token` speaks for: its issuer and subject, which stay as the token
/// is renewed. A token that isn't a JWT naming a subject stands for itself,
/// by its digest.
fn principal_of(token: &str) -> String {
    let claimed = token.split('.').nth(1).and_then(|payload| {
        let claims = URL_SAFE_NO_PAD.decode(payload).ok()?;
        let claims: serde_json::Value = serde_json::from_slice(&claims).ok()?;
        let subject = claims["sub"].as_str().filter(|s| !s.is_empty())?;
        let issuer = claims["iss"].as_str().unwrap_or_default();
        Some(format!("{issuer}#{subject}"))
    });
    claimed.unwrap_or_else(|| {
        let digest: String = Sha256::digest(token.as_bytes())
            .iter()
            .map(|byte| format!("{byte:02x}"))
            .collect();
        format!("sha256:{digest}")
    })
}

/// The store of [`ConsistencyToken`]'s file for one client.
pub(super) struct FileStore {
    path: PathBuf,
    principal: Option<String>,
    credentials: Observed,
    /// The token the file couldn't take, so that this process's own reads
    /// still present it.
    unwritten: Mutex<Option<ConsistencyToken>>,
}

/// The token is left out, as the SDK's own store leaves it out.
impl fmt::Debug for FileStore {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("FileStore")
            .field("path", &self.path)
            .finish_non_exhaustive()
    }
}

impl FileStore {
    /// Who the client's calls are made as; `None` when its credentials give
    /// no token, which the call itself then reports.
    fn principal(&self) -> Option<String> {
        if let Some(principal) = &self.principal {
            return Some(principal.clone());
        }
        if let Some(seen) = lock(&self.credentials.seen).clone() {
            return Some(seen);
        }
        // The SDK reads the store before it asks for the call's token, so
        // the first read asks here. The store's methods are synchronous:
        // only a multi-threaded runtime, which `origin` runs on, can wait.
        let runtime = Handle::try_current()
            .ok()
            .filter(|r| r.runtime_flavor() == RuntimeFlavor::MultiThread)?;
        tokio::task::block_in_place(|| runtime.block_on(self.credentials.token())).ok()?;
        lock(&self.credentials.seen).clone()
    }

    /// The token held for `principal`.
    fn held(&self, principal: &str) -> Option<String> {
        lock(&self.unwritten)
            .clone()
            .filter(|t| t.principal == principal)
            .or_else(|| ConsistencyToken::load(&self.path).filter(|t| t.principal == principal))
            .map(|t| t.token)
    }
}

impl ConsistencyTokenStore for FileStore {
    fn get(&self) -> String {
        // With nothing held, who is asking doesn't matter, and no token is
        // fetched to find out.
        if lock(&self.unwritten).is_none() && !self.path.exists() {
            return String::new();
        }
        self.principal()
            .and_then(|principal| self.held(&principal))
            .unwrap_or_default()
    }

    fn set(&self, token: String) {
        let Some(principal) = self.principal() else {
            return;
        };
        // Most answers to reads carry the token they were sent.
        if self.held(&principal).as_ref() == Some(&token) {
            return;
        }
        let token = ConsistencyToken { principal, token };
        let failed = token.save(&self.path).err().map(|error| {
            tracing::debug!(path = %self.path.display(), %error, "storing the consistency token");
            token
        });
        *lock(&self.unwritten) = failed;
    }

    fn remove(&self, refused: &str) {
        if self.get() == refused {
            *lock(&self.unwritten) = None;
            ConsistencyToken::remove(&self.path);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use origincloud_core::credentials::AccessToken;

    fn jwt(claims: &str) -> String {
        format!("header.{}.signature", URL_SAFE_NO_PAD.encode(claims))
    }

    fn client(path: &std::path::Path, token: &str, principal: Option<&str>) -> Arc<FileStore> {
        let principal = principal.map(str::to_owned);
        keep_at(path.to_owned(), AccessToken::new(token), principal).1
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn a_later_client_of_the_same_principal_presents_the_token() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("consistency-token.json");
        let first = jwt(r#"{"iss":"i","sub":"alice","jti":"1"}"#);
        let renewed = jwt(r#"{"iss":"i","sub":"alice","jti":"2"}"#);

        client(&path, &first, None).set("v1.a".to_owned());

        assert_eq!(client(&path, &renewed, None).get(), "v1.a");
        for other in [
            jwt(r#"{"iss":"i","sub":"bob"}"#),
            jwt(r#"{"iss":"j","sub":"alice"}"#),
            "opaque".to_owned(),
        ] {
            assert_eq!(client(&path, &other, None).get(), "", "{other}");
        }
        // An impersonated account over the same login is another principal,
        // whose token takes the file over.
        let account = client(&path, &first, Some("//account"));
        assert_eq!(account.get(), "");
        account.set("v1.b".to_owned());
        assert_eq!(client(&path, &first, None).get(), "");
        assert_eq!(client(&path, "t", Some("//account")).get(), "v1.b");
    }

    #[cfg(unix)]
    #[tokio::test(flavor = "multi_thread")]
    async fn the_file_is_private_and_a_refused_token_leaves_it() {
        use std::os::unix::fs::PermissionsExt;
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("consistency-token.json");
        let store = client(&path, "t", None);
        store.set("v1.a".to_owned());

        let mode = std::fs::metadata(&path).unwrap().permissions().mode();
        assert_eq!(mode & 0o777, 0o600);
        store.remove("v1.other");
        assert_eq!(store.get(), "v1.a");
        store.remove("v1.a");
        assert!(!path.exists());
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn a_file_that_cant_be_written_leaves_the_token_in_the_process() {
        let dir = tempfile::tempdir().unwrap();
        let in_the_way = dir.path().join("file");
        std::fs::write(&in_the_way, "").unwrap();
        let store = client(&in_the_way.join("consistency-token.json"), "t", None);

        store.set("v1.a".to_owned());

        assert_eq!(store.get(), "v1.a");
    }
}
