//! `origin s3`: the objects of Object Storage, through its S3 endpoint,
//! with the CLI's own access token as `Authorization: Bearer`. Nothing is
//! signed: the endpoint refuses a token beside a SigV4 signature, so no
//! AWS SDK is used either. Buckets are another API, whose commands are
//! generated. `credentials.rs` is the exception: it gets temporary S3
//! credentials for other tools, which do sign.
//!
//! - `commands.rs` is the command tree, `dispatch.rs` runs it;
//! - `location.rs` reads what a command is given, such as `s3://bucket/key`;
//! - `api.rs` holds the operations of the endpoint and their XML,
//!   `client.rs` how a request is sent, retried and refused;
//! - `transfer.rs` moves content: uploads, downloads and copies.

mod api;
mod client;
mod commands;
mod credentials;
mod dispatch;
mod location;
mod transfer;

pub(crate) use commands::S3Cli;
pub(crate) use dispatch::run_s3_command;
