use std::path::PathBuf;

use crate::config::OutputFormat;
use crate::handler;
use crate::handler::id::IdentityCommands;
use crate::handler::mcp::McpCommands;
use crate::handler::s3::S3Cli;
use crate::handler::skill::SkillCommands;
use crate::output::ColorWhen;
use crate::sdk::ServiceCommands;
use clap::{Parser, Subcommand};

#[derive(Parser)]
// `name` is set explicitly because clap derives it from CARGO_PKG_NAME, and
// the crate's name isn't the binary's, `origin`: `--version` would print the
// crate's.
#[command(name = "origin", version, about, long_about = None)]
#[command(arg_required_else_help = true)]
pub struct Cli {
    /// Path of the CLI configuration file to use instead of the default one.
    #[arg(short, long, value_name = "FILE")]
    pub(crate) config: Option<PathBuf>,

    /// Output format. Overrides ORIGINCLOUD_OUTPUT_FORMAT and the profile's
    /// `output-format`; without any of them, `table`,
    /// whether the output goes to a terminal, a pipe or a file.
    #[arg(
        short,
        long,
        value_name = "FORMAT",
        global = true,
        help_heading = "Global options"
    )]
    pub(crate) output: Option<OutputFormat>,

    /// When the `table`, `wide` and `name` formats use colour: `auto` on a
    /// terminal, unless NO_COLOR is set.
    #[arg(
        long,
        value_name = "WHEN",
        default_value = "auto",
        global = true,
        help_heading = "Global options"
    )]
    pub(crate) color: ColorWhen,

    /// Print `table` and `wide` output taller than the terminal as it is,
    /// instead of through ORIGINCLOUD_PAGER, PAGER or `less`.
    #[arg(long, global = true, help_heading = "Global options")]
    pub(crate) no_pager: bool,

    /// Act as this service account, by its full name
    /// (//iam.origincloudapis.eu/organizations/ORG/serviceAccounts/ACCOUNT
    /// or //iam.origincloudapis.eu/projects/PROJECT/serviceAccounts/ACCOUNT),
    /// with its roles alone: the token of the credentials found, which must
    /// be a person's (such as the session of `origin id login`), is
    /// exchanged at the STS for the account's; the person needs
    /// roles/iam.service-account-token-creator on it.
    /// Overrides ORIGINCLOUD_IMPERSONATE_SERVICE_ACCOUNT and the profile's
    /// `impersonate-service-account`; an empty name impersonates no one.
    #[arg(
        long,
        value_name = "SERVICE_ACCOUNT",
        global = true,
        help_heading = "Global options"
    )]
    pub(crate) impersonate_service_account: Option<String>,

    #[command(subcommand)]
    pub(crate) command: Option<Commands>,
}

#[derive(Subcommand)]
#[allow(clippy::large_enum_variant)]
pub(crate) enum Commands {
    /// Authenticate with Origin Cloud Identity.
    #[command(subcommand)]
    Id(IdentityCommands),

    /// Serve Origin Cloud's API to an AI agent over MCP, and add it to
    /// coding agents.
    #[command(subcommand)]
    Mcp(McpCommands),

    /// Install Origin Cloud's agent skills for coding agents, and keep them
    /// current.
    #[command(subcommand)]
    Skill(SkillCommands),

    /// List, upload, download, copy and delete the objects of Object
    /// Storage, with your login.
    ///
    /// The requests go to the region's S3 endpoint with the access token
    /// `origin id token` prints: no HMAC key is needed. For tools that only
    /// sign with SigV4, `origin s3 credentials` prints temporary S3
    /// credentials.
    S3(S3Cli),

    /// The groups generated from the API definitions, one per service, such
    /// as `location` and `pvs`.
    #[command(flatten)]
    Services(ServiceCommands),

    /// Cli configuration.
    #[command(subcommand)]
    Config(handler::config::ConfigCommands),

    /// Complete `origin`'s commands, flags and their values in your shell:
    /// run it on a terminal to see how to install it.
    ///
    /// On a terminal, it says how to install the completion in the shell
    /// (or SHELL's, when none is named); into a file or a pipe, it prints
    /// the script itself, for `> file` or `eval "$(origin completion
    /// bash)"`.
    Completion {
        /// The shell to complete in; SHELL's when not given.
        #[arg(value_enum)]
        shell: Option<clap_complete::Shell>,
    },

    /// Print version and exit.
    Version,
}
