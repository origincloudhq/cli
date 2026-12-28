//! `origin compute get-instance-serial-output`: what an instance's guest
//! wrote to its serial console.
//!
//! It is the command of `GetInstanceSerialOutput`, written by hand
//! (`commands.toml`'s `extra_command`): the answer is a piece of a byte
//! stream, which the command writes as the guest's output rather than as the
//! answer's fields, and follows with `--follow`.

mod follow;
mod visible;

use std::io::{ErrorKind, Write};

use origincloud_compute::v1beta1::{
    GetInstanceSerialOutputRequest, InstanceClient, InstanceSerialOutput,
};
use origincloud_core::CallOptions;

use crate::config::OutputFormat;
use crate::output::{SerializableOutput, SerializationError};
use crate::sdk::runtime::{self, api_error, Context, ReadClient};
use visible::Visible;

/// The serial output's name.
const PATTERN: &str = "projects/{project}/zones/{zone}/instances/{instance}/serialOutput";

/// The message the API answers with.
const MESSAGE: &str = "origincloud.compute.v1beta1.InstanceSerialOutput";

/// The flags of `get-instance-serial-output`.
#[derive(clap::Args, Debug)]
pub struct GetInstanceSerialOutputArgs {
    /// The project, such as `my-project-123`. Its id, or its full name, `//resourcemanager.origincloudapis.eu/projects/{project}`, or its relative name, `projects/{project}`. `ORIGINCLOUD_PROJECT`, else the profile's `default-project`, when not given.
    #[arg(long = "project", value_name = "PROJECT")]
    pub project: Option<String>,
    /// The zone, such as `eu-central1-az1`. `ORIGINCLOUD_ZONE`, else the profile's `default-zone`, when not given.
    #[arg(long = "zone", value_name = "ZONE")]
    pub zone: Option<String>,
    /// The serial output to read,
    /// `projects/{project}/zones/{zone}/instances/{instance}/serialOutput`.
    ///
    /// Its id, completed with `--project` and `--zone`, or its full name, `//compute.origincloudapis.eu/projects/{project}/zones/{zone}/instances/{instance}/serialOutput`, or its relative name, `projects/{project}/zones/{zone}/instances/{instance}/serialOutput`.
    #[arg(long = "instance", value_name = "INSTANCE")]
    pub instance: String,
    /// The recording to read, as an earlier answer's `recording` or `previousRecording` named it. The current one, or the last one of an instance that doesn't run, when not given.
    #[arg(long = "recording", value_name = "RECORDING")]
    pub recording: Option<String>,
    /// Where to start reading, in bytes from the start of the recording. The recording's last `--max-bytes` when not given.
    #[arg(long = "offset", value_name = "BYTES")]
    pub offset: Option<i64>,
    /// The most bytes one request returns, at most 262144; 65536 when not given.
    #[arg(long = "max-bytes", value_name = "BYTES")]
    pub max_bytes: Option<i32>,
    /// Keep printing what the guest writes, into the next recordings too, until Ctrl-C. With `-o json`, each answer that brings output is one line of JSON.
    #[arg(long = "follow", short = 'f')]
    pub follow: bool,
    /// Write the guest's bytes unchanged, control characters and escape sequences included, whatever the output format. A guest can use them to take over your terminal.
    #[arg(long = "raw")]
    pub raw: bool,
}

/// How the output is written to standard output.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Form {
    /// As text, with what would act on the terminal made visible.
    Visible,
    /// The guest's bytes.
    Raw,
    /// The answers, in their JSON mapping.
    Json,
}

pub async fn run(
    ctx: &Context<'_>,
    args: GetInstanceSerialOutputArgs,
) -> anyhow::Result<Box<dyn SerializableOutput>> {
    let mut names = ctx.names(&[
        ("project", args.project.as_deref()),
        ("zone", args.zone.as_deref()),
    ]);
    names.learn_part("projects/{project}", &["resourcemanager"], "project")?;
    names.learn(
        &[PATTERN],
        &["compute"],
        "instance",
        Some(args.instance.as_str()),
    )?;
    let request = GetInstanceSerialOutputRequest {
        name: names.target(&[PATTERN], &["compute"], "instance", &args.instance)?,
        recording: args.recording.unwrap_or_default(),
        offset: args.offset,
        max_bytes: args.max_bytes.unwrap_or_default(),
    };
    let form = match ctx.output_format() {
        _ if args.raw => Form::Raw,
        OutputFormat::Json => Form::Json,
        OutputFormat::Table | OutputFormat::Wide | OutputFormat::Name => Form::Visible,
    };
    let client = ctx.client()?;
    if args.follow {
        return follow::follow(&client, request, Printer::new(form)).await;
    }
    let answer = read(&client, request, None).await.map_err(api_error)?;
    if form == Form::Json {
        return runtime::json(&answer, MESSAGE);
    }
    let mut printer = Printer::new(form);
    printer.note_truncated(&answer);
    printer.write(&answer.contents)?;
    printer.finish()?;
    Ok(Box::new(Written(0)))
}

/// One read, with the SDK's retries, or in at most `attempts` of them.
async fn read(
    client: &ReadClient,
    request: GetInstanceSerialOutputRequest,
    attempts: Option<u32>,
) -> Result<InstanceSerialOutput, origincloud_core::Error> {
    let mut instances = InstanceClient::new(client.sdk());
    if let Some(attempts) = attempts {
        instances = instances.with_options(CallOptions::new().max_attempts(attempts));
    }
    instances.get_instance_serial_output(request).await
}

/// Standard output, as `form` says; notes go to standard error.
struct Printer {
    form: Form,
    visible: Visible,
    /// Whether whoever read standard output has gone, such as `head`.
    closed: bool,
}

impl Printer {
    fn new(form: Form) -> Self {
        Self {
            form,
            visible: Visible::default(),
            closed: false,
        }
    }

    /// Says that output before the answer's is gone.
    fn note_truncated(&self, answer: &InstanceSerialOutput) {
        if answer.truncated {
            eprintln!(
                "Note: output is missing before byte {} of recording {}: it is no longer kept.",
                answer.start_offset,
                visible::one_line(&answer.recording)
            );
        }
    }

    /// Writes the guest's bytes, unless the answers are what is printed.
    fn write(&mut self, contents: &[u8]) -> anyhow::Result<()> {
        match self.form {
            Form::Raw => self.put(contents),
            Form::Visible => {
                let text = self.visible.push(contents);
                self.put(text.as_bytes())
            }
            Form::Json => Ok(()),
        }
    }

    /// Writes what was held back of a recording that has no more.
    fn finish(&mut self) -> anyhow::Result<()> {
        let text = self.visible.finish();
        self.put(text.as_bytes())
    }

    fn put(&mut self, bytes: &[u8]) -> anyhow::Result<()> {
        if self.closed || bytes.is_empty() {
            return Ok(());
        }
        let mut out = std::io::stdout().lock();
        match out.write_all(bytes).and_then(|()| out.flush()) {
            Ok(()) => Ok(()),
            Err(e) if e.kind() == ErrorKind::BrokenPipe => {
                self.closed = true;
                Ok(())
            }
            Err(e) => Err(anyhow::anyhow!(
                "the serial output couldn't be written to standard output: {e}"
            )),
        }
    }
}

/// A command that has written its output itself, and its exit status.
struct Written(i32);

impl SerializableOutput for Written {
    fn to_json(&self) -> Result<serde_json::Value, SerializationError> {
        Ok(serde_json::Value::Null)
    }

    fn silent(&self) -> bool {
        true
    }

    fn exit_code(&self) -> i32 {
        self.0
    }
}
