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

## When an HMAC key is the right tool

Use an HMAC key only when something other than the `origin` CLI has to reach
the objects and signs its requests with AWS Signature Version 4: a
third-party S3 client, such as one the user already works with, or an
application. It is not needed for a task you can do with `origin s3`.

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
