//! `origin kubernetes get-credentials` and `get-token`: signing in to a
//! managed cluster with the caller's Origin identity.
//!
//! No method of the API stands behind either (`commands.toml`'s
//! `extra_command`). A cluster hands out no static kubeconfig:
//! `get-credentials` writes one whose user runs `get-token`, `kubectl`'s
//! exec credential plugin, which exchanges the CLI's access token at the
//! security token service for one the cluster's API server takes
//! ([`exchange`]). That token is printed to `kubectl` and nowhere else.

mod exchange;
pub mod get_credentials;
pub mod get_token;
mod kubeconfig;

/// The name pattern of a cluster.
const CLUSTER: &str = "projects/{project}/regions/{region}/clusters/{cluster}";

/// The host of a cluster's full name, the audience its tokens are for.
const SERVICE: &str = "kubernetes";

/// The full name of the cluster with the relative name `relative`.
fn full_name(relative: &str) -> String {
    format!("//{SERVICE}.{}/{relative}", origincloud_core::names::DOMAIN)
}
