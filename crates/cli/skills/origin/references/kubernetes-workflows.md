# kubernetes: workflows

Written by hand; the cluster and node pool commands and flags are in
[kubernetes.md](kubernetes.md).

## Sign kubectl in: `origin kubernetes get-credentials`

A cluster is signed in to with the Origin identity, not with a static
kubeconfig:

```sh
origin kubernetes get-credentials <cluster> --project <project> --region <region>
kubectl get nodes
```

`<cluster>` is the cluster's id, with `--project` and `--region` as every
command takes them, or its full name,
`//kubernetes.origincloudapis.eu/projects/{project}/regions/{region}/clusters/{cluster}`.
`origin kubernetes list-clusters --output json` lists them.

It merges a cluster, a user and a context named
`origin_<project>_<region>_<cluster>` into the kubeconfig (`--kubeconfig`,
else the first file of `KUBECONFIG`, else `~/.kube/config`), keeping every
other entry, though not the file's comments. It **makes that context the
current one**, so later `kubectl` commands reach this cluster: pass
`--no-set-current` when the user works with another, and then name the context
(`kubectl --context origin_<project>_<region>_<cluster> …`). Run it again when
the cluster's endpoint changes. A cluster that hasn't been `RUNNING` yet is
refused.

**No token is written.** The context's user runs `origin kubernetes get-token`
as `kubectl`'s exec credential plugin, so `origin` must be on the `PATH` of
whatever runs `kubectl`. Don't run `get-token` yourself: it prints a token.
It signs in with the credentials the other commands use: the login session,
`ORIGINCLOUD_ACCESS_TOKEN`, a service account's credentials file, a CI job's
OIDC token or an instance's service account. A `--config` or
`--impersonate-service-account` given to `get-credentials` is kept for it. It
never prompts: once the login has expired, the user runs `origin id login`
again.

The identity needs `roles/kubernetes.admin`, `roles/kubernetes.developer`,
`roles/kubernetes.viewer` or `roles/owner`, on the cluster or its project
([iam workflows](iam-workflows.md)). A role change shows at the next token; a
token already issued keeps its access for at most an hour.

Don't use `get-break-glass-credentials` to set up `kubectl`: its kubeconfig
signs in as cluster administrator.
