use std::io::IsTerminal;
use std::process::exit;

use crate::config::{ClientProfile, OutputFormat};
use crate::handler;
use crate::handler::mcp::McpCommands;
use crate::output::{self, CommandResult, SerializableOutput, SerializationError};
use crate::root_command::{Cli, Commands};
use clap::Parser;
use serde::Serialize;
use serde_json::Value;

pub async fn run() -> ! {
    // `origin __commands`, the command tree as JSON for tools, is no command
    // of the tree itself: clap's help and the completion scripts list hidden
    // subcommands too, and this one is for no one to type.
    let mut args = std::env::args_os().skip(1);
    if args
        .next()
        .is_some_and(|a| a == handler::command_tree::NAME)
        && args.next().is_none()
    {
        exit(handler::command_tree::run());
    }

    let cli = Cli::parse();
    cli.color.apply();
    let mut profile = ClientProfile::load(cli.config.as_deref());
    if let Some(output) = cli.output {
        profile.output_format = Some(output);
    }
    if let Some(service_account) = cli.impersonate_service_account.clone() {
        profile.impersonate_by_flag(service_account);
    }
    crate::sdk::credentials::configure(&profile);

    let printing = Printing {
        profile: &profile,
        no_pager: cli.no_pager,
    };

    // After an upgrade, once, a word on the agent skills it made outdated:
    // on a terminal only, and never in `json`, nor beside the commands that
    // are about the skills, or whose output is for a program.
    let quiet = matches!(
        cli.command,
        None | Some(Commands::Skill(_))
            | Some(Commands::Mcp(McpCommands::Serve(_)))
            | Some(Commands::Completion { .. })
    );
    if !quiet
        && output::format_for_stdout(profile.output_format) != OutputFormat::Json
        && std::io::stdout().is_terminal()
        && std::io::stderr().is_terminal()
    {
        handler::skill::notice();
    }

    match cli.command {
        None => exit(0),
        Some(Commands::Id(id_cmd)) => {
            printing.exit_with(handler::id::run_identity_command(&profile, id_cmd).await)
        }
        // The MCP session owns standard output: nothing is printed on it.
        Some(Commands::Mcp(McpCommands::Serve(args))) => {
            match handler::mcp::run_mcp_command(&profile, args).await {
                Ok(()) => exit(0),
                Err(err) => {
                    eprintln!("origin mcp: {err:#}");
                    exit(1);
                }
            }
        }
        Some(Commands::Mcp(cmd)) => printing.exit_with(handler::mcp::run_install_command(
            cli.config.as_deref(),
            cmd,
        )),
        Some(Commands::Skill(cmd)) => printing.exit_with(handler::skill::run_skill_command(cmd)),
        Some(Commands::S3(cmd)) => {
            let plugin = cmd.is_exec_plugin();
            printing.exit_as(plugin, handler::s3::run_s3_command(&profile, cmd).await)
        }
        Some(Commands::Services(cmd)) => {
            let plugin = crate::sdk::is_exec_plugin(&cmd);
            printing.exit_as(plugin, crate::sdk::run(&profile, cmd).await)
        }
        Some(Commands::Config(cmd)) => printing.exit_with(
            handler::config::run_config_command(&profile, cli.config.as_deref(), cmd).await,
        ),
        // How to install the script, or the script, in no format.
        Some(Commands::Completion { shell }) => exit(handler::completion::run(shell)),
        Some(Commands::Version) => printing.exit_with(Ok(Box::new(CliReleaseInfo::default()))),
    }
}

#[derive(Serialize)]
struct CliReleaseInfo {
    version: String,
}

impl Default for CliReleaseInfo {
    fn default() -> Self {
        CliReleaseInfo {
            version: String::from(env!("CARGO_PKG_VERSION")),
        }
    }
}

impl SerializableOutput for CliReleaseInfo {
    fn to_json(&self) -> Result<Value, SerializationError> {
        Ok(serde_json::to_value(self).expect("serialization failed"))
    }
}

/// How a command's output is printed: in the profile's format, through
/// the pager unless `--no-pager`.
struct Printing<'a> {
    profile: &'a ClientProfile,
    no_pager: bool,
}

impl Printing<'_> {
    /// [`Self::exit_with`], but for a command another program runs for a
    /// credential (`plugin`): nothing but the credential goes to its
    /// standard output, so an error goes to standard error.
    fn exit_as(&self, plugin: bool, result: anyhow::Result<Box<dyn SerializableOutput>>) -> ! {
        match result {
            Err(err) if plugin => {
                eprintln!("origin: {err:#}");
                exit(1);
            }
            result => self.exit_with(result),
        }
    }

    fn exit_with(&self, result: anyhow::Result<Box<dyn SerializableOutput>>) -> ! {
        let output = match result {
            Ok(output) => output,
            // `err.to_string()` is a curated rendering, not a Rust `Debug`
            // dump: the SDK's errors carry the server's message, code and
            // request id. A refusal of the API's adds what it said of
            // it, for `json`.
            Err(err) => Box::new(match err.downcast_ref::<output::Refused>() {
                Some(refused) => CommandResult::Refused(err.to_string(), refused.refusal.clone()),
                None => CommandResult::Failure(err.to_string()),
            }),
        };

        match self.print(output) {
            Ok(code) => exit(code),
            Err(err) => {
                eprintln!("Failed to render response: {err}");
                exit(2);
            }
        }
    }

    fn print(&self, output: Box<dyn SerializableOutput>) -> anyhow::Result<i32> {
        if output.silent() {
            return Ok(output.exit_code());
        }
        let format = output::format_for_stdout(self.profile.output_format);
        let printed = output::render(format, output.as_ref(), &output::Context::current())?;
        if format == OutputFormat::Json || output.to_raw().is_some() {
            // Byte for byte as it was: nothing in it for `anstream` to strip.
            print!("{}", printed.out);
            eprint!("{}", printed.err);
        } else {
            crate::pager::print(&printed.out, self.no_pager);
            anstream::eprint!("{}", printed.err);
        }
        Ok(output.exit_code())
    }
}
