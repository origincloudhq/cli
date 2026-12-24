//! `origin kubernetes get-credentials`: the cluster's endpoint and CA,
//! written into the kubeconfig `kubectl` reads, with a user that signs in
//! through `get-token`.

use std::path::PathBuf;

use anyhow::{anyhow, bail};
use base64::Engine as _;
use origincloud_kubernetes::v1beta1::{cluster::State, Cluster, ClusterClient, GetClusterRequest};
use serde_json::json;

use super::kubeconfig::{self, Entry};
use super::{full_name, CLUSTER, SERVICE};
use crate::output::{SerializableOutput, SerializationError, Shape};
use crate::sdk::runtime::{api_error, Context};

/// The flags of `get-credentials`.
#[derive(clap::Args, Debug)]
pub struct GetCredentialsArgs {
    /// The project, such as `my-project-123`. Its id, or its full name, `//resourcemanager.origincloudapis.eu/projects/{project}`, or its relative name, `projects/{project}`. `ORIGINCLOUD_PROJECT`, else the profile's `default-project`, when not given.
    #[arg(long = "project", value_name = "PROJECT")]
    pub project: Option<String>,
    /// The region, such as `eu-central1`. `ORIGINCLOUD_REGION`, else the profile's `region`, else the region of the default zone (`ORIGINCLOUD_ZONE` or `default-zone`), when not given.
    #[arg(long = "region", value_name = "REGION")]
    pub region: Option<String>,
    /// The cluster to reach.
    ///
    /// Its id, completed with `--project` and `--region`, or its full name, `//kubernetes.origincloudapis.eu/projects/{project}/regions/{region}/clusters/{cluster}`, or its relative name, `projects/{project}/regions/{region}/clusters/{cluster}`.
    #[arg(value_name = "CLUSTER")]
    pub cluster: String,
    /// The kubeconfig to write into. The first file of `KUBECONFIG`, else `~/.kube/config`, when not given.
    #[arg(long, value_name = "FILE")]
    pub kubeconfig: Option<PathBuf>,
    /// Leave the kubeconfig's current context as it is.
    #[arg(long)]
    pub no_set_current: bool,
}

pub async fn run(
    ctx: &Context<'_>,
    args: GetCredentialsArgs,
) -> anyhow::Result<Box<dyn SerializableOutput>> {
    let name = cluster_name(ctx, &args)?;
    let path = kubeconfig::path(args.kubeconfig.as_deref(), &|variable| {
        std::env::var_os(variable)
    })?;

    let client = ctx.client()?;
    let cluster = ClusterClient::new(client.sdk())
        .get_cluster(GetClusterRequest { name: name.clone() })
        .await
        .map_err(api_error)?;
    check_reachable(&name, &cluster)?;

    let entry_name = entry_name(&name);
    let mut command_args = ctx.invocation_flags()?;
    command_args
        .extend(["kubernetes", "get-token", "--cluster", &full_name(&name)].map(str::to_owned));
    let entry = Entry {
        name: entry_name.clone(),
        server: cluster.endpoint,
        certificate_authority_data: base64::engine::general_purpose::STANDARD
            .encode(cluster.certificate_authority),
        args: command_args,
    };
    kubeconfig::write(&path, &entry, !args.no_set_current)?;

    Ok(Box::new(Written {
        cluster: full_name(&name),
        context: entry_name,
        kubeconfig: path,
        current: !args.no_set_current,
    }))
}

/// The relative name of the cluster the command is given. The errors name
/// `<CLUSTER>`, which here is no flag.
fn cluster_name(ctx: &Context<'_>, args: &GetCredentialsArgs) -> anyhow::Result<String> {
    let positional = |e: anyhow::Error| anyhow!(e.to_string().replace("--cluster", "<CLUSTER>"));
    let mut names = ctx.names(&[
        ("project", args.project.as_deref()),
        ("region", args.region.as_deref()),
    ]);
    names.learn_part("projects/{project}", &["resourcemanager"], "project")?;
    names
        .learn(&[CLUSTER], &[SERVICE], "cluster", Some(&args.cluster))
        .map_err(positional)?;
    names
        .target(&[CLUSTER], &[SERVICE], "cluster", &args.cluster)
        .map_err(positional)
}

/// Refuses a cluster that has no endpoint or CA yet, naming its state.
fn check_reachable(name: &str, cluster: &Cluster) -> anyhow::Result<()> {
    let missing = match (
        cluster.endpoint.is_empty(),
        cluster.certificate_authority.is_empty(),
    ) {
        (false, false) => {
            if !cluster.endpoint.starts_with("https://") {
                bail!(
                    "{} can't be signed in to: its endpoint {:?} isn't an https:// URL, and the \
                     token would travel unencrypted",
                    full_name(name),
                    cluster.endpoint
                );
            }
            return Ok(());
        }
        (true, false) => "no endpoint",
        (false, true) => "no certificate authority",
        (true, true) => "no endpoint and no certificate authority",
    };
    let state = State::try_from(cluster.state).unwrap_or(State::Unspecified);
    bail!(
        "{} can't be reached yet: its state is {}, and it has {missing}. A cluster has both once \
         it has been RUNNING",
        full_name(name),
        state.as_str_name()
    )
}

/// What the cluster's three entries are named:
/// `origin_{project}_{region}_{cluster}`.
fn entry_name(relative: &str) -> String {
    let ids: Vec<&str> = relative.split('/').skip(1).step_by(2).collect();
    format!("origin_{}", ids.join("_"))
}

/// What was written where.
struct Written {
    cluster: String,
    context: String,
    kubeconfig: PathBuf,
    current: bool,
}

impl SerializableOutput for Written {
    fn to_json(&self) -> Result<serde_json::Value, SerializationError> {
        Ok(json!({
            "cluster": self.cluster,
            "context": self.context,
            "kubeconfig": self.kubeconfig.display().to_string(),
            "currentContext": self.current,
        }))
    }

    fn shape(&self) -> Shape {
        let current = if self.current {
            ", and made it the current context"
        } else {
            ""
        };
        Shape::Done(format!(
            "Wrote the context {} to {}{current}.",
            self.context,
            self.kubeconfig.display()
        ))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_entries_are_named_after_the_cluster() {
        assert_eq!(
            entry_name("projects/p-1/regions/eu-central1/clusters/c-2"),
            "origin_p-1_eu-central1_c-2"
        );
    }
}
