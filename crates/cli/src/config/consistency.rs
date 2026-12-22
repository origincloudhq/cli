//! `consistency-token.json`, beside the session: the consistency token the
//! last answer carried, so that the next `origin` invocation's reads show
//! this one's writes. It says which principal earned it, and a token is
//! only ever read back for that principal.

use std::io::ErrorKind;
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};

use super::file_io::safe_file;
use super::session::data_path;

const FILE_NAME: &str = "consistency-token.json";

/// Hand-written `Debug` keeps the token out of it.
#[derive(Clone, Serialize, Deserialize)]
pub(crate) struct ConsistencyToken {
    pub principal: String,
    pub token: String,
}

impl std::fmt::Debug for ConsistencyToken {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("ConsistencyToken")
            .field("principal", &self.principal)
            .finish_non_exhaustive()
    }
}

impl ConsistencyToken {
    /// Where the CLI keeps it.
    pub fn path() -> PathBuf {
        data_path(FILE_NAME)
    }

    /// The token stored at `path`; `None` when there is none, or the file
    /// can't be read or parsed: a lost token only means a read that may be
    /// a moment behind, never a failed command.
    pub fn load(path: &Path) -> Option<Self> {
        let read = std::fs::read(path)
            .and_then(|data| serde_json::from_slice(&data).map_err(std::io::Error::other));
        match read {
            Ok(stored) => Some(stored),
            Err(error) => {
                if error.kind() != ErrorKind::NotFound {
                    tracing::debug!(path = %path.display(), %error, "ignoring the consistency token");
                }
                None
            }
        }
    }

    /// Stores it at `path`, atomically and readable by its owner only.
    pub fn save(&self, path: &Path) -> std::io::Result<()> {
        safe_file(path, self)
    }

    /// Forgets the token stored at `path`.
    pub fn remove(path: &Path) {
        if let Err(error) = std::fs::remove_file(path) {
            if error.kind() != ErrorKind::NotFound {
                tracing::debug!(path = %path.display(), %error, "removing the consistency token");
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_corrupt_file_reads_as_none() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join(FILE_NAME);
        assert!(ConsistencyToken::load(&path).is_none());
        for content in ["", "{", "[1]", r#"{"principal":"p"}"#] {
            std::fs::write(&path, content).unwrap();
            assert!(ConsistencyToken::load(&path).is_none(), "{content:?}");
        }
    }
}
