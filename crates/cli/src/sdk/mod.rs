//! The command groups generated from the API definitions, one per service
//! (`origin pvs`, `origin location`, ...), calling the Rust SDK. The
//! generator (`generator/`) writes `generated/`: a file per service, and
//! `services.rs`, which makes each a group of `origin`. `runtime.rs` holds
//! what the generated commands share, and the clients of `origin mcp
//! serve`, `nested.rs` what the flags of nested messages and JSON values add
//! to it, `config_block.rs` the flags of a configuration block; `credentials.rs` hands the SDK the CLI's login session, and
//! `consistency.rs` keeps its consistency token between invocations, and
//! `sts.rs` asks the security token service for what the API definitions
//! have no method for.

mod cluster_access;
mod config_block;
mod consistency;
pub(crate) mod credentials;
mod nested;
mod runtime;
mod serial_output;
pub(crate) mod sts;
mod vpn_config;

pub(crate) use runtime::{check_endpoint, full_reference, read_value_file};

// Included rather than declared as modules, so that rustfmt leaves the
// generated code as the generator wrote it.
mod generated {
    include!("generated/services.rs");
}

pub(crate) use generated::{run, ServiceCommands};
pub(crate) use runtime::{mcp_client, session_client};

/// Whether `command` is run by a program that reads standard output, such as
/// `kubectl`: its errors go to standard error, whatever the output format.
pub(crate) fn is_exec_plugin(command: &ServiceCommands) -> bool {
    matches!(
        command,
        ServiceCommands::Kubernetes(cli)
            if matches!(cli.command, generated::kubernetes::Commands::GetToken(_))
    )
}
