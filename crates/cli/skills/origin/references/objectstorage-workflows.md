# objectstorage: workflows

Written by hand; the bucket commands and flags are in
[objectstorage.md](objectstorage.md).

## Work with objects: `origin s3`

`origin s3` lists, uploads, downloads, copies and deletes the objects in
buckets with the CLI's login. Use it for objects: it needs no HMAC key and
no separate S3 client. `origin objectstorage` manages the buckets
themselves. Add `--output json` to every command whose output you read,
except a `cp` to `-`, which writes the object's content to standard output.

All three commands call the region's S3 endpoint,
`https://objectstorage.{region}.origincloud.zone`, so give the bucket's
region: `--region <region>`, else `ORIGINCLOUD_REGION`, else the profile's
region or that of its default zone. `--endpoint <url>` or
`ORIGINCLOUD_S3_ENDPOINT` replaces that endpoint, for a test server: don't
set either unless the user asks.

The MCP server has no tool for objects: run these with the CLI.

## List

```sh
origin s3 ls --output json                                  # the buckets
origin s3 ls s3://<bucket>/<prefix> --output json           # one level
origin s3 ls s3://<bucket>/<prefix> --recursive --output json
```

Buckets come as `.buckets[]` (`name`, `creationDate`), objects as
`.objects[]` (`name`, the `s3://` URL; `key`; `size`; `lastModified`;
`etag`). Without `--recursive`, keys that share a part up to the next `/`
come as one entry with `"prefix": true`. The prefix is matched as text:
`s3://b/logs` also lists `logs-old/`, so end it in `/` to list one
directory.

## Upload, download, copy

`origin s3 cp <source> <destination>` copies one object. Each side is a
local path, `-` (standard input or output) or `s3://<bucket>/<key>`, and at
least one is an `s3://` URL.

```sh
origin s3 cp report.pdf s3://<bucket>/reports/         # upload as reports/report.pdf
origin s3 cp s3://<bucket>/reports/report.pdf .        # download
origin s3 cp s3://<bucket>/a.txt s3://<other>/a.txt    # copy on the server
tar c src | origin s3 cp - s3://<bucket>/src.tar       # from standard input
origin s3 cp s3://<bucket>/notes.txt -                 # to standard output
```

A destination that is a bucket, a local directory, or ends in `/` takes the
source's file name. `cp` has no `--recursive`: for several objects, list
them and copy each.

**`cp` replaces an existing object or file without asking**, and there is no
`--yes` to stop at. Look first (`origin s3 ls s3://<bucket>/<key>`, or the
local path), and when something is there, ask the user before you overwrite
it.

## Delete

`origin s3 rm` **deletes for good**. It refuses without `--yes`, before it
sends anything. List what it would delete first, tell the user, and pass
`--yes` only after they said yes to that in this conversation.

- One object: `origin s3 rm s3://<bucket>/<key> --yes`. List it with
  `origin s3 ls s3://<bucket>/<key>` to check the key.
- `--recursive` deletes every object under the prefix, taken as a directory:
  `s3://b/logs` deletes `logs/…`, not `logs-old/…` and not an object named
  `logs`. With no prefix, `s3://b`, it **empties the whole bucket**. List
  exactly what it takes, with the prefix ending in `/`, and tell the user
  how many objects there are and what they hold:

  ```sh
  origin s3 ls s3://<bucket>/<prefix>/ --recursive --output json
  origin s3 rm s3://<bucket>/<prefix> --recursive --yes --output json
  ```

  It deletes one object after another, so a failure leaves some deleted: the
  error says how many. List again before you go on.

## SigV4 tools: `origin s3 credentials`

The AWS CLI, the AWS SDKs, Terraform's S3 backend and other S3 clients sign
their requests with AWS Signature Version 4 and can't send the CLI's login.
Set them up with `origin s3 credentials`, not with an HMAC key: it hands the
tool temporary credentials (an access key id, a secret and a session token,
valid for an hour) in the form a profile's `credential_process` is read in.
They are printed to the tool and stored nowhere. It needs `origin` 7.3.0 or
later (`origin --version`), on the tool's `PATH`.

**Don't run `origin s3 credentials` yourself**: its output is a secret. Write
it into the tool's configuration and let the tool run it.

The credentials act as a service account:

- A person's own login gets none. Impersonate an account with
  `--impersonate-service-account <full name>`, or the CLI profile's
  `impersonate-service-account`. The person needs
  `roles/iam.service-account-token-creator` on the account, or on its project
  or organization, and the account has to be an active `EXTERNAL` or
  `WORKLOAD` one.
- A service account's credentials file, a CI job's OIDC token and an
  instance's service account need no impersonation.
- The account needs the roles for the objects, such as
  `roles/objectstorage.object-user`
  ([iam workflows](iam-workflows.md)).

Which account to use, and any role to grant, change who can reach the data:
agree them with the user first. The profile, in `~/.aws/config`:

```ini
[profile origin]
credential_process = origin s3 credentials --impersonate-service-account <full name>
region = eu-central1
endpoint_url = https://objectstorage.eu-central1.origincloud.zone
request_checksum_calculation = when_required
response_checksum_validation = when_required
```

`region` and `endpoint_url` name the bucket's region. Leave out
`--impersonate-service-account` where no impersonation is needed. The AWS CLI
takes the profile with `--profile origin`, the SDKs with
`AWS_PROFILE=origin`:

```sh
aws s3 ls --profile origin
```

The tool runs the command again when the credentials expire. The command never
prompts: once the login has expired, the user runs `origin id login` again.

### Terraform's S3 backend

With the profile above, the state lives in a bucket and no key is written
anywhere. The backend takes the endpoint in its own `endpoints`, and
`use_lockfile` needs Terraform 1.10 or later:

```hcl
terraform {
  backend "s3" {
    profile      = "origin"
    bucket       = "my-terraform-state"
    key          = "prod/terraform.tfstate"
    region       = "eu-central1"
    endpoints    = { s3 = "https://objectstorage.eu-central1.origincloud.zone" }
    use_lockfile = true

    # There is no AWS account to check against.
    use_path_style              = true
    skip_credentials_validation = true
    skip_region_validation      = true
    skip_requesting_account_id  = true
    skip_metadata_api_check     = true
    skip_s3_checksum            = true
  }
}
```

The bucket has to exist first, and should have versioning on, so that an
earlier state can be restored. The service account needs to read, write, list
and delete objects in it: the lock is an object that is deleted again.

## When an HMAC key is the right tool

Use an HMAC key only where the CLI can't run as the tool's
`credential_process`, such as an application on a host without `origin`, and
the client signs its requests with AWS Signature Version 4. It is not needed
for a task you can do with `origin s3`, nor for a tool that
[`origin s3 credentials`](#sigv4-tools-origin-s3-credentials) serves.

The key belongs to an `EXTERNAL` service account
([iam workflows](iam-workflows.md) for its role), and the bucket has to
accept HMAC keys, which `get-bucket` shows as `hmacKeyAccess`:

```sh
origin objectstorage get-bucket --bucket <bucket> --output json
origin objectstorage set-bucket-hmac-key-access --bucket <bucket> --hmac-key-access ALLOWED
```

Both change who can reach the data, so agree the account and the bucket with
the user first. `origin iam create-hmac-key --service-account <service_account>`,
which takes the account's `name`, or its id with `--project` or
`--organization`, answers with the secret, once: it is the user's to run, and
its output goes into their client's or application's secret store, never into
the conversation or a file in the repository.
