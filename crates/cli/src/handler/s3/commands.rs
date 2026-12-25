use std::ffi::OsString;

use clap::{Args, Subcommand};

use crate::confirm::Confirmation;

/// `origin s3`: its options, and the command.
#[derive(Args, Debug)]
pub(crate) struct S3Cli {
    /// Base URL of the S3 endpoint to send the requests to, such as a test
    /// server's, instead of the region's,
    /// `https://objectstorage.{region}.origincloud.zone`. It must be
    /// `https://`, or `http://` to this machine (`localhost`, `127.0.0.1`,
    /// `[::1]`).
    #[arg(
        long,
        value_name = "URL",
        env = "ORIGINCLOUD_S3_ENDPOINT",
        global = true,
        help_heading = "Global options"
    )]
    pub(super) endpoint: Option<String>,

    /// The region whose S3 endpoint is called, such as `eu-central1`.
    /// `ORIGINCLOUD_REGION`, else the profile's `region`, else the region of
    /// the default zone (`ORIGINCLOUD_ZONE` or `default-zone`), when not
    /// given.
    #[arg(
        long,
        value_name = "REGION",
        global = true,
        help_heading = "Global options"
    )]
    pub(super) region: Option<String>,

    #[command(subcommand)]
    pub(super) command: S3Commands,
}

impl S3Cli {
    /// Whether a program reads the command's standard output, such as an AWS
    /// SDK: its errors go to standard error, whatever the output format.
    pub(crate) fn is_exec_plugin(&self) -> bool {
        matches!(self.command, S3Commands::Credentials)
    }
}

#[derive(Subcommand, Debug)]
pub(super) enum S3Commands {
    /// List buckets, or the objects of a bucket.
    ///
    /// Without a URL, the buckets. With `s3://BUCKET[/PREFIX]`, the objects
    /// whose keys start with the prefix, those sharing a part up to the next
    /// `/` shown as that one common prefix.
    Ls {
        /// What to list: `s3://BUCKET[/PREFIX]`; the buckets when not given.
        #[arg(value_name = "URL")]
        url: Option<String>,

        /// List every object under the prefix, without common prefixes.
        #[arg(long, requires = "url")]
        recursive: bool,
    },

    /// Upload, download or copy one object.
    ///
    /// Each side is a local path, `-` (standard input or output) or
    /// `s3://BUCKET/KEY`, and at least one is an `s3://` URL. A destination
    /// ending in `/` (or a local directory, or a bucket alone) takes the
    /// source's file name. An existing object or file is replaced.
    ///
    /// Uploads above 64 MiB, and uploads from standard input, are multipart,
    /// in parts of 16 MiB; one that fails is aborted. A copy between two
    /// `s3://` URLs is made by the server, without downloading.
    Cp {
        /// What to copy: a local path, `-` or `s3://BUCKET/KEY`.
        #[arg(value_name = "SOURCE")]
        source: OsString,

        /// Where to: a local path, `-` or `s3://BUCKET/KEY`.
        #[arg(value_name = "DESTINATION")]
        destination: OsString,
    },

    /// Delete an object, or with `--recursive` every object under a prefix.
    Rm {
        /// The object, `s3://BUCKET/KEY`, or with `--recursive` the prefix,
        /// `s3://BUCKET[/PREFIX]`.
        #[arg(value_name = "URL")]
        url: String,

        /// Delete every object under the prefix, which is taken as a
        /// directory: `s3://b/logs` deletes `logs/…`, not `logs-old/…`.
        #[arg(long)]
        recursive: bool,

        #[command(flatten)]
        confirmation: Confirmation,
    },

    /// Print temporary S3 credentials, for tools that only sign with SigV4.
    ///
    /// The output is what the AWS CLI, the AWS SDKs and Terraform's S3
    /// backend read from a profile's `credential_process`: an access key id,
    /// a secret and a session token, valid for an hour. They are printed to
    /// standard output and stored nowhere; `--output`, `--endpoint` and
    /// `--region` change nothing.
    ///
    /// They act as a service account: give
    /// `--impersonate-service-account`, or use a service account's
    /// credentials file, CI job or instance. A person's own login gets none.
    Credentials,
}
