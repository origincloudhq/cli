# iam: workflows

Written by hand; the commands and flags are in [iam.md](iam.md). Read
every output with `--output json`. `--organization` and `--project` take
an id, the last segment of the organization's or project's `name`, except
where the flag is a reference, as `--organization` of `lookup-user` and
`--filter-project` of `list-role-bindings` are, which take the whole name.

## Give a service account or a user a role

A role binding grants one role to one member on its parent: an
organization, or one of its projects. A command takes `--organization` or
`--project` to name that parent, never both. Grant the narrowest role and
parent that does what the user asked. The member is an IAM full name, never an
email address or a display name.

1. The organization:

   ```sh
   origin resourcemanager list-organizations --output json \
     | jq -r '.organizations[] | [.name, .displayName] | @tsv'
   ```

2. The member. A service account, by the name the user knows it by, its
   `displayName`: its full name is `//iam.origincloudapis.eu/` and its
   `name`. An account belongs to an organization or to a project, and the
   organization's list leaves out its projects' accounts: for one of a
   project, list with `--project <project>` instead.

   ```sh
   origin iam list-service-accounts --organization <organization> --output json \
     | jq -r '.serviceAccounts[] | ["//iam.origincloudapis.eu/" + .name, .displayName, .state, .type] | @tsv'
   ```

   A user, by the email address their account verified: their full name
   is `//iam.origincloudapis.eu/` and the `name` the lookup answers. It
   needs `iam.role.assign` in the organization; `NOT_FOUND` means no
   account verified the address, `CONFLICT` that more than one did.

   ```sh
   origin iam lookup-user --email <address> --organization //resourcemanager.origincloudapis.eu/organizations/<organization> --output json \
     | jq -r '"//iam.origincloudapis.eu/" + .name'
   ```

3. The role, `roles/{role}` with a dotted id (`roles/compute.admin`): the
   predefined role that covers what the user asked for and least else.

   ```sh
   origin iam list-roles --output json | jq -r '.roles[] | [.name, .displayName, .description] | @tsv'
   origin iam get-role --role <role> --output json | jq -r '.includedPermissions[]'
   ```

4. What the member holds already. In one project:

   ```sh
   origin iam list-role-bindings --project <project> --member <member> --output json
   origin iam list-role-bindings --organization <organization> --filter-project //resourcemanager.origincloudapis.eu/projects/<project> --member <member> --output json
   ```

   Both list the project's own bindings. The first needs `iam.member.list`
   on the project alone; the second asks through the organization. Neither
   shows the organization's bindings, though those apply in the project
   too: for them, and for those of every project, list without
   `--filter-project`:

   ```sh
   origin iam list-role-bindings --organization <organization> --member <member> --output json
   ```

5. Grant it, on one of the two parents. In one project alone, which needs
   `iam.role.assign` on that project only:

   ```sh
   origin iam create-role-binding --project <project> \
     --member <member> --role <role> --output json
   ```

   Or in the whole organization, every project of it included:

   ```sh
   origin iam create-role-binding --organization <organization> \
     --member <member> --role <role> --output json
   ```

   `<member>` is the full name from step 2. `CONFLICT` means the member
   holds the role on that parent already; `NOT_FOUND` that no account is
   that member. A grant on single resources, such as one service account,
   is a binding whose `--resource` lists their full names.

Taking a role away is `origin iam delete-role-binding`, a delete: ask
first, naming the member, the role and the parent. Give `--role-binding`
the binding's `name` from the list, which includes its parent.

## Check what a caller may do

```sh
origin iam test-iam-permissions --resource projects/<project> --permission pvs.volume.create --output json
```

It answers with the permissions the caller holds out of those asked,
on the organization or a project.

## A service account for a CI job

A `WORKLOAD` service account has no secret: a CI job runs as it through a
federated credential that trusts the job's OIDC token, and logs in with
`origin id login --oidc-token-file <path>` (on GitHub Actions with
`id-token: write`, every command does it on its own).

The account belongs to an organization or to a project; create it on one
of the two:

```sh
origin iam create-service-account --project <project> --display-name <name> --type WORKLOAD --output json
origin iam create-service-account --organization <organization> --display-name <name> --type WORKLOAD --output json
```

Then give it a federated credential for the job's issuer, with a condition
on each claim a token must carry. Name the parent the account belongs to:

```sh
origin iam create-federated-credential --project <project> --service-account <service_account> \
  --display-name <name> --issuer <issuer> --condition <claim>=<value> --output json
origin iam create-federated-credential --organization <organization> --service-account <service_account> \
  --display-name <name> --issuer <issuer> --condition <claim>=<value> --output json
```

`<service_account>` is the account's id, the last segment of its `name`.
The whole `name` works too, and then needs neither `--project` nor
`--organization`; the same goes for the account's keys and HMAC keys.

Then grant it a role with a role binding, as above. The guide for GitHub
Actions:
<https://docs.origincloud.eu/docs/iam/github-actions/index.html.md>.

An `EXTERNAL` service account authenticates with a key instead.
`origin iam create-service-account-key --service-account <service_account> --credentials-file <file>`
writes its private key, returned this once, to the credentials file: the
user runs it, not you, and the file goes straight to the system that uses
it.

## Who did what

```sh
origin iam list-audit-log-entries --organization <organization> --output json
```
