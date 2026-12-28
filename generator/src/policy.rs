//! The choices the API definitions don't express, from `commands.toml`
//! beside the generator: what a command group's help says, methods left
//! without a command, fields left out of a command, secrets a response
//! shows once, reference fields taking the names of more than one resource
//! type, flags that can't be given together, the columns a list's table
//! shows, and the hand-written groups the
//! generated ones replace; and the changes that can't be undone, from
//! origincloudhq/mcp's `generator/tools.toml`, which holds the one list of
//! them for the MCP tools, the CLI and the agent skills.

use std::path::Path;

use anyhow::{Context, Result};
use serde::Deserialize;

/// `commands.toml`.
#[derive(Debug, Default, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Policy {
    /// The hand-written groups the CLI still has, such as `iam`. A
    /// service named like one, or replacing one, fails generation until it
    /// is retired in the same change.
    #[serde(default)]
    pub hand_written: Vec<String>,
    /// The services replacing a hand-written group under another name,
    /// written before the API has them.
    #[serde(default)]
    pub replacement: Vec<Replacement>,
    /// The hand-written commands the CLI no longer has, with nothing of the
    /// same name in their place, with the reason.
    #[serde(default)]
    #[allow(dead_code)]
    pub retired: Vec<Retired>,
    /// The help of command groups.
    #[serde(default)]
    pub service: Vec<Group>,
    /// Methods left without a command.
    #[serde(default)]
    pub no_command: Vec<NoCommand>,
    /// Commands of a generated group that are written by hand: they make
    /// something of what the API serves.
    #[serde(default)]
    pub extra_command: Vec<ExtraCommand>,
    /// Fields left out of a method's command.
    #[serde(default)]
    pub exclude: Vec<Exclusion>,
    /// Fields whose change can't be undone: setting one needs `--yes`.
    /// They come from origincloudhq/mcp's table, never from
    /// `commands.toml`, which refuses a `[[one_way]]` of its own.
    #[serde(skip)]
    pub one_way: Vec<OneWay>,
    /// Fields of a response holding a secret the API returns in that
    /// response alone.
    #[serde(default)]
    pub shown_once: Vec<ShownOnce>,
    /// Fields of a response holding a secret the API returns in that
    /// response alone, which the command writes to a file.
    #[serde(default)]
    pub to_file: Vec<ToFile>,
    /// String fields of a request a command reads from a file.
    #[serde(default)]
    pub from_file: Vec<FromFile>,
    /// Message fields of a request, holding one `bytes` field, whose value a
    /// command reads from a file or standard input.
    #[serde(default)]
    pub bytes_in: Vec<BytesIn>,
    /// Message fields of a response, holding one `bytes` field, which a
    /// command writes to standard output or a file, byte for byte, and
    /// never prints.
    #[serde(default)]
    pub bytes_out: Vec<BytesOut>,
    /// Enum fields of a request whose flag offers some of the enum's values
    /// only.
    #[serde(default)]
    pub enum_values: Vec<EnumValues>,
    /// Message fields of a request whose `KEY=VALUE` form requires none of
    /// the keys its message requires.
    #[serde(default)]
    pub partial: Vec<Partial>,
    /// Flags of a method that set one field, at any depth, of a message
    /// field of its request.
    #[serde(default)]
    pub shortcut: Vec<Shortcut>,
    /// Free-form object fields a command also takes as a file and
    /// `KEY.PATH=VALUE` settings.
    #[serde(default)]
    pub config_block: Vec<ConfigBlock>,
    /// `bytes` fields of a request taken from a file, or as base64, or
    /// removed.
    #[serde(default)]
    pub bytes_arg: Vec<BytesArg>,
    /// Reference fields that also take the names of another resource type.
    #[serde(default)]
    pub also_names: Vec<AlsoNames>,
    /// Fields of a request at most one of which can be set.
    #[serde(default)]
    pub exclusive: Vec<Exclusive>,
    /// The columns of the table a list of a message is printed as.
    #[serde(default)]
    pub view: Vec<View>,
    /// Fields naming a project that a command takes as `--project`.
    #[serde(default)]
    pub project_flag: Vec<ProjectFlag>,
    /// Enum fields a command defaults.
    #[serde(default)]
    pub default: Vec<Defaulted>,
    /// A time window a command takes with defaults.
    #[serde(default)]
    pub window: Vec<Window>,
}

/// A reference to a project, such as a `parent`, that a command takes as
/// `--project` like every other command: an id, completed from
/// `ORIGINCLOUD_PROJECT` and the profile's `default-project`, or the
/// project's full name, instead of a flag taking only a full name.
#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ProjectFlag {
    pub service: String,
    pub method: String,
    /// The field, `parent`.
    pub field: String,
    /// Why, for whoever reads the table.
    #[allow(dead_code)]
    pub why: String,
}

/// An enum field of a request whose flag has a default the API doesn't
/// say: the value, by its name.
#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Defaulted {
    pub service: String,
    pub method: String,
    pub field: String,
    /// The enum value the flag has when not given, such as `RATE`.
    pub value: String,
    /// Why, for whoever reads the table.
    #[allow(dead_code)]
    pub why: String,
}

/// A request's time window, whose three fields (a start and an end, both
/// timestamps, and a period, a duration) a command takes with defaults:
/// the end is now, the start is given as `--start-time` or, relative to
/// the end, `--since`, and the period is the window divided by sixty, but
/// at least a minute.
#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Window {
    pub service: String,
    pub method: String,
    /// The start's field, `start_time`.
    pub start: String,
    /// The end's field, `end_time`.
    pub end: String,
    /// The period's field, `period`.
    pub period: String,
    /// Why, for whoever reads the table.
    #[allow(dead_code)]
    pub why: String,
}

/// The help of a service's command group, when its definitions don't say
/// enough: a package with several services has no one comment to take it
/// from.
#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Group {
    /// The service, as its packages name it: `pvs`.
    pub name: String,
    /// The group's line in `origin --help`.
    pub about: String,
    /// What `origin {name} --help` adds below it.
    #[serde(default)]
    pub details: String,
}

/// A service replacing a hand-written group although it isn't named like
/// it, such as `resourcemanager` replacing `admin`.
#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Replacement {
    /// The hand-written group, such as `admin`.
    pub group: String,
    /// The service, as its package names it, such as `resourcemanager`.
    pub service: String,
}

/// A hand-written command the CLI no longer has, which no command of the
/// same name replaces.
#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
#[allow(dead_code)]
pub struct Retired {
    /// The hand-written group, such as `admin`.
    pub group: String,
    /// Its command, such as `register-organisation`; none for a group that
    /// is one command, such as `version`.
    #[serde(default)]
    pub command: String,
    /// Why nothing replaces it, and what to use instead.
    pub why: String,
}

/// A method left without a command.
#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct NoCommand {
    /// The service, as its packages name it: `pvs`, or `longrunning` for
    /// the operation methods every group has.
    pub service: String,
    /// The method, such as `GetVolume`.
    pub method: String,
    /// Why, for whoever reads the table.
    #[allow(dead_code)]
    pub why: String,
}

/// A field left out of a method's command.
#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Exclusion {
    /// The service, as its packages name it: `pvs`.
    pub service: String,
    /// The method, such as `ImportVolume`.
    pub method: String,
    /// The field, as a path from the request, such as
    /// `volume.source_snapshot`.
    pub field: String,
    /// Why, for whoever reads the table.
    #[allow(dead_code)]
    pub why: String,
}

/// The part of origincloudhq/mcp's `generator/tools.toml` the CLI uses:
/// its `[[one_way]]` list. Its other tables are the MCP tools' own.
#[derive(Debug, Default, Deserialize)]
pub struct McpTable {
    #[serde(default)]
    pub one_way: Vec<OneWay>,
}

/// A field whose change can't be undone, or a method whose every call
/// can't be, as origincloudhq/mcp's table lists it; what else an entry says
/// there is the tools' business.
#[derive(Debug, Deserialize)]
pub struct OneWay {
    pub service: String,
    pub method: String,
    /// The field, as a path from the request, such as `volume.size_gib`;
    /// none for the method as a whole, whose command needs `--yes`
    /// whatever its flags.
    #[serde(default)]
    pub field: Option<String>,
    /// The refusal's verb: `refusing to {verb} volume …`.
    pub verb: String,
    /// What can't be undone, for someone deciding whether to go on.
    pub consequence: String,
}

/// A command of a generated group that is written by hand: one no method of
/// the API stands behind, or the command of a `method` whose answer the
/// generator can't present. The group's `Commands` has a variant for it, and
/// `run` hands it to `handler`.
#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ExtraCommand {
    /// The service whose group has the command, such as `network`.
    pub service: String,
    /// The command's name, in kebab case.
    pub name: String,
    /// The `Commands` variant, in camel case.
    pub variant: String,
    /// The path of the type of its flags, a `clap::Args`.
    pub args: String,
    /// The path of its function, `async fn(&Context, Args) ->
    /// anyhow::Result<Box<dyn SerializableOutput>>`.
    pub handler: String,
    /// Its help: a summary, a blank line and what more it says.
    pub help: String,
    /// The method it is the command of, such as `GetInstanceSerialOutput`,
    /// which then gets no generated one.
    #[serde(default)]
    pub method: Option<String>,
    /// Why it isn't generated.
    #[allow(dead_code)]
    pub why: String,
}

/// A field of a method's response holding a secret the API returns in that
/// response alone, such as a generated private key: the command says so on
/// standard error when the response carries one.
#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ShownOnce {
    pub service: String,
    pub method: String,
    /// The field of the response, such as `private_key`.
    pub field: String,
    /// What standard error says: that it can't be had again, and how to
    /// keep it.
    pub notice: String,
    /// What standard error says when the field is empty, as it is in the
    /// answer to a repeated request: that the secret isn't there, and why.
    /// Only for a method answering with an operation.
    #[serde(default)]
    pub when_empty: Option<String>,
}

/// A string field of a method's response holding a secret the API returns
/// in that response alone, such as a service account key's credentials
/// file: the command writes it to the file its flag names, never to
/// standard output.
#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ToFile {
    pub service: String,
    pub method: String,
    /// The field of the response, such as `credentials_file`.
    pub field: String,
    /// The flag naming the file, without its dashes: `credentials-file`.
    pub flag: String,
    /// What the file holds, as standard error names it: `the key's
    /// credentials file`.
    pub what: String,
    /// The flag's help.
    pub help: String,
}

/// A message field of a request holding one `bytes` field, such as a secret
/// version's payload: the command takes the bytes from a file, or from
/// standard input with `-`, never from an argument, where they would be in
/// the shell's history and every process listing. The message's own flags
/// are left out.
#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct BytesIn {
    pub service: String,
    pub method: String,
    /// The message field of the request, such as `payload`.
    pub field: String,
    /// The flag naming the file, without its dashes: `data-file`.
    pub flag: String,
    /// Why, for whoever reads the table.
    #[allow(dead_code)]
    pub why: String,
}

/// A message field of a response holding one `bytes` field, such as a secret
/// version's payload: the command writes the bytes, byte for byte, to
/// standard output, or to the file its flag names, and prints nothing of
/// them besides.
#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct BytesOut {
    pub service: String,
    pub method: String,
    /// The message field of the response, such as `payload`.
    pub field: String,
    /// The flag naming the file, without its dashes: `out-file`.
    pub flag: String,
    /// What the bytes are, as standard error names them: `the payload`.
    pub what: String,
    /// Why, for whoever reads the table.
    #[allow(dead_code)]
    pub why: String,
}

/// An enum field of a request whose flag offers `values` only, because the
/// others make no sense for the command, such as a key created `DELETED`.
#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct EnumValues {
    pub service: String,
    pub method: String,
    /// The field, a path from the request, such as `key.state`.
    pub field: String,
    /// The values the flag offers, as the enum names them, in this order.
    pub values: Vec<String>,
    /// Why, for whoever reads the table.
    #[allow(dead_code)]
    pub why: String,
}

/// A string field of a request itself a command reads from a file, or from
/// standard input, rather than the command line, where it would be in the
/// shell's history and every process listing: its flag is `--{field}-file`.
#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct FromFile {
    pub service: String,
    pub method: String,
    /// The field of the request, such as `token`.
    pub field: String,
    /// Why, for whoever reads the table.
    #[allow(dead_code)]
    pub why: String,
}

/// A message field of a request that sets some of the message's fields,
/// not all it requires: an override of another message's. The message's
/// `REQUIRED` fields are required where it is created, not here.
#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Partial {
    pub service: String,
    pub method: String,
    /// The field of the request, such as `launch_template_data`.
    pub field: String,
    /// Why, for whoever reads the table.
    #[allow(dead_code)]
    pub why: String,
}

/// A flag that sets one field of a message field of a request, however deep
/// in it, so that the common case needs no `KEY=VALUE` pairs or JSON:
/// `--subnet` of `LaunchInstance` sets the subnet of the first network
/// interface of its `launch_template_data`. The message's own flags and the
/// shortcut can't both set the field, or its parent.
#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Shortcut {
    pub service: String,
    pub method: String,
    /// The message field of the request, such as `launch_template_data`.
    pub field: String,
    /// The flag, without its dashes: `subnet`.
    pub flag: String,
    /// The field it sets, as a path from the message through its fields,
    /// each a message, a oneof's member or a list of messages (whose first
    /// element is meant): `network_interfaces.spec.subnet`. A list at the
    /// end (`security_groups`) makes the flag repeatable.
    pub path: String,
    /// Flags, without their dashes, that can't be given with it.
    #[serde(default)]
    pub conflicts_with: Vec<String>,
    /// For a `bytes` field at the end of the path: the most bytes it may
    /// hold. The flag then takes a path, or `-` for standard input
    /// (`--user-data`), and its base64 form is a flag of its own
    /// (`--user-data-base64`); the two exclude each other, and more than
    /// this many decoded bytes are refused before anything is sent.
    #[serde(default)]
    pub bytes_max: Option<usize>,
}

/// A `google.protobuf.Struct` field of a method's request, whose keys the
/// API doesn't define (`image_config`), which its command also takes as data:
/// `--{field}-file`, a YAML or JSON file, and `--{field}`, repeatable
/// `KEY.PATH=VALUE` settings applied over it.
#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ConfigBlock {
    pub service: String,
    pub method: String,
    /// The field of the request, or of the resource it carries, that is the
    /// block or holds it: `image_config` or `launch_template_data`.
    pub field: String,
    /// The block's field of that message, when `field` isn't the block
    /// itself: `image_config`.
    #[serde(default)]
    pub within: Option<String>,
}

/// A top-level `bytes` field of a request that the command takes from a
/// file or standard input (`--{flag}`), as base64 (`--{flag}-base64`), or
/// empties (`--{remove}`): exactly one of the three. More than `max_bytes`
/// decoded bytes are refused before anything is sent.
#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct BytesArg {
    pub service: String,
    pub method: String,
    /// The field of the request, such as `user_data`.
    pub field: String,
    /// The flag naming the file, without its dashes: `user-data`.
    pub flag: String,
    /// The flag that empties the field, without its dashes: `remove`.
    pub remove: String,
    /// What the field's emptiness does, for the remove flag's help.
    pub remove_help: String,
    /// The most bytes the field may hold, decoded.
    pub max_bytes: usize,
    /// What to tell when the API refuses the request with
    /// `FAILED_PRECONDITION`, added to its message.
    pub precondition_hint: String,
    /// Why, for whoever reads the table.
    #[allow(dead_code)]
    pub why: String,
}

/// A reference field that also takes the names of a resource type other
/// than the one its `google.api.resource_reference` declares, which can
/// name one type only: its flag takes a whole name of either, and an id
/// still completes to the declared type's pattern.
#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct AlsoNames {
    /// The field, by its full name, wherever it is a flag or a key:
    /// `origincloud.compute.v1beta1.Instance.image`.
    pub field: String,
    /// The other resource type, such as
    /// `compute.origincloudapis.eu/PublicImage`.
    pub resource: String,
    /// Why, for whoever reads the table.
    #[allow(dead_code)]
    pub why: String,
}

/// Fields of a request at most one of which can be set, although the API
/// definitions don't say so with a `oneof`, which an existing field can't
/// join without breaking the wire format: their flags are an argument
/// group, so that clap refuses them together before anything is sent.
#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Exclusive {
    pub service: String,
    pub method: String,
    /// The fields, as paths from the request, such as
    /// `role_binding.project`; two or more.
    pub fields: Vec<String>,
    /// Why, for whoever reads the table.
    #[allow(dead_code)]
    pub why: String,
}

/// The columns of the `table` a list of a message is printed as, which
/// would otherwise be every field the message defines that fits in a cell.
/// `wide` shows those after these.
#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct View {
    /// The service, as its packages name it: `compute`.
    pub service: String,
    /// The message, as the package names it: `Instance`.
    pub message: String,
    /// The fields, as paths from the message through messages and lists of
    /// them, such as `interface_addresses.ipv4_address`, in order.
    pub columns: Vec<String>,
}

impl Policy {
    /// `commands.toml` at `path`, with the one-way changes of
    /// origincloudhq/mcp's `tools.toml` at `mcp_table`.
    pub fn load(path: &Path, mcp_table: &Path) -> Result<Self> {
        let mut policy: Self = read(path)?;
        let table: McpTable = read(mcp_table)?;
        policy.one_way = table.one_way;
        Ok(policy)
    }

    pub fn group(&self, service: &str) -> Option<&Group> {
        self.service.iter().find(|g| g.name == service)
    }

    /// The hand-written groups `service` collides with or replaces, which
    /// are still there.
    pub fn superseded(&self, service: &str) -> Vec<&str> {
        self.hand_written
            .iter()
            .filter(|h| {
                *h == service
                    || self
                        .replacement
                        .iter()
                        .any(|r| r.service == service && r.group == **h)
            })
            .map(String::as_str)
            .collect()
    }

    pub fn no_command(&self, service: &str, method: &str) -> bool {
        self.no_command
            .iter()
            .any(|n| n.service == service && n.method == method)
    }

    pub fn excluded(&self, service: &str, method: &str, field: &str) -> bool {
        self.exclude
            .iter()
            .any(|e| e.service == service && e.method == method && e.field == field)
    }

    pub fn one_way(&self, service: &str, method: &str, field: &str) -> Option<&OneWay> {
        self.one_way.iter().find(|o| {
            o.service == service && o.method == method && o.field.as_deref() == Some(field)
        })
    }

    /// The entry making every call of a method one-way, which names no
    /// field.
    pub fn one_way_method(&self, service: &str, method: &str) -> Option<&OneWay> {
        self.one_way
            .iter()
            .find(|o| o.service == service && o.method == method && o.field.is_none())
    }

    pub fn read_from_file(&self, service: &str, method: &str, field: &str) -> bool {
        self.from_file
            .iter()
            .any(|f| f.service == service && f.method == method && f.field == field)
    }

    pub fn bytes_in(&self, service: &str, method: &str, field: &str) -> Option<&BytesIn> {
        self.bytes_in
            .iter()
            .find(|b| b.service == service && b.method == method && b.field == field)
    }

    pub fn bytes_out(&self, service: &str, method: &str) -> Option<&BytesOut> {
        self.bytes_out
            .iter()
            .find(|b| b.service == service && b.method == method)
    }

    pub fn project_flag(&self, service: &str, method: &str, field: &str) -> bool {
        self.project_flag
            .iter()
            .any(|p| p.service == service && p.method == method && p.field == field)
    }

    /// The value the enum field `field` has when its flag isn't given.
    pub fn default_value(&self, service: &str, method: &str, field: &str) -> Option<&str> {
        self.default
            .iter()
            .find(|d| d.service == service && d.method == method && d.field == field)
            .map(|d| d.value.as_str())
    }

    pub fn window(&self, service: &str, method: &str) -> Option<&Window> {
        self.window
            .iter()
            .find(|w| w.service == service && w.method == method)
    }

    /// The shortcut flags of the message field `field` of `method`.
    pub fn shortcuts(&self, service: &str, method: &str, field: &str) -> Vec<&Shortcut> {
        self.shortcut
            .iter()
            .filter(|s| s.service == service && s.method == method && s.field == field)
            .collect()
    }

    /// The configuration block `field` of `method` is or holds.
    pub fn config_block(&self, service: &str, method: &str, field: &str) -> Option<&ConfigBlock> {
        self.config_block
            .iter()
            .find(|c| c.service == service && c.method == method && c.field == field)
    }

    pub fn bytes_arg(&self, service: &str, method: &str, field: &str) -> Option<&BytesArg> {
        self.bytes_arg
            .iter()
            .find(|b| b.service == service && b.method == method && b.field == field)
    }

    pub fn partial(&self, service: &str, method: &str, field: &str) -> bool {
        self.partial
            .iter()
            .any(|p| p.service == service && p.method == method && p.field == field)
    }

    /// The fields of `method` at most one of which can be set, by group.
    pub fn exclusive(&self, service: &str, method: &str) -> Vec<&Exclusive> {
        self.exclusive
            .iter()
            .filter(|e| e.service == service && e.method == method)
            .collect()
    }

    /// Whether `method`'s command is written by hand.
    pub fn written_by_hand(&self, service: &str, method: &str) -> bool {
        self.extra_commands(service)
            .iter()
            .any(|e| e.method.as_deref() == Some(method))
    }

    /// The hand-written commands of `service`'s group.
    pub fn extra_commands(&self, service: &str) -> Vec<&ExtraCommand> {
        self.extra_command
            .iter()
            .filter(|e| e.service == service)
            .collect()
    }

    pub fn shown_once(&self, service: &str, method: &str) -> Vec<&ShownOnce> {
        self.shown_once
            .iter()
            .filter(|s| s.service == service && s.method == method)
            .collect()
    }

    /// The values the flag of `field` of `method` offers, when not all.
    pub fn enum_values(&self, service: &str, method: &str, field: &str) -> Option<&[String]> {
        self.enum_values
            .iter()
            .find(|e| e.service == service && e.method == method && e.field == field)
            .map(|e| e.values.as_slice())
    }

    pub fn to_file(&self, service: &str, method: &str) -> Option<&ToFile> {
        self.to_file
            .iter()
            .find(|t| t.service == service && t.method == method)
    }

    /// Every `(service, method, field)` the one-way changes name, the field
    /// a path from the request, empty for a method as a whole.
    pub fn one_way_entries(&self) -> impl Iterator<Item = (&str, &str, &str)> {
        self.one_way.iter().map(|o| {
            (
                o.service.as_str(),
                o.method.as_str(),
                o.field.as_deref().unwrap_or(""),
            )
        })
    }

    /// Every `(service, method, field)` `commands.toml` names, the field a
    /// path from the request; the field is empty for a method left without
    /// a command. The fields of `shown_once` and `to_file`, which are a
    /// response's, aren't among them: generation fails for one the response
    /// doesn't have.
    pub fn entries(&self) -> impl Iterator<Item = (&str, &str, &str)> {
        let no_command = self
            .no_command
            .iter()
            .map(|n| (n.service.as_str(), n.method.as_str(), ""));
        let exclude = self
            .exclude
            .iter()
            .map(|e| (e.service.as_str(), e.method.as_str(), e.field.as_str()));
        let from_file = self
            .from_file
            .iter()
            .map(|f| (f.service.as_str(), f.method.as_str(), f.field.as_str()));
        let bytes_in = self
            .bytes_in
            .iter()
            .map(|f| (f.service.as_str(), f.method.as_str(), f.field.as_str()));
        let enum_values = self
            .enum_values
            .iter()
            .map(|e| (e.service.as_str(), e.method.as_str(), e.field.as_str()));
        let partial = self
            .partial
            .iter()
            .map(|p| (p.service.as_str(), p.method.as_str(), p.field.as_str()));
        let shortcut = self
            .shortcut
            .iter()
            .map(|p| (p.service.as_str(), p.method.as_str(), p.field.as_str()));
        let config_block = self
            .config_block
            .iter()
            .map(|c| (c.service.as_str(), c.method.as_str(), c.field.as_str()));
        let bytes_arg = self
            .bytes_arg
            .iter()
            .map(|p| (p.service.as_str(), p.method.as_str(), p.field.as_str()));
        let exclusive = self.exclusive.iter().flat_map(|e| {
            e.fields
                .iter()
                .map(move |f| (e.service.as_str(), e.method.as_str(), f.as_str()))
        });
        let project_flag = self
            .project_flag
            .iter()
            .map(|p| (p.service.as_str(), p.method.as_str(), p.field.as_str()));
        let default = self
            .default
            .iter()
            .map(|d| (d.service.as_str(), d.method.as_str(), d.field.as_str()));
        let window = self.window.iter().flat_map(|w| {
            [&w.start, &w.end, &w.period]
                .into_iter()
                .map(move |f| (w.service.as_str(), w.method.as_str(), f.as_str()))
        });
        no_command
            .chain(exclude)
            .chain(from_file)
            .chain(bytes_in)
            .chain(enum_values)
            .chain(partial)
            .chain(shortcut)
            .chain(config_block)
            .chain(bytes_arg)
            .chain(exclusive)
            .chain(project_flag)
            .chain(default)
            .chain(window)
    }
}

fn read<T: serde::de::DeserializeOwned>(path: &Path) -> Result<T> {
    let text =
        std::fs::read_to_string(path).with_context(|| format!("reading {}", path.display()))?;
    toml::from_str(&text).with_context(|| format!("reading {}", path.display()))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_table_parses_and_answers_by_service() {
        let policy: Policy = toml::from_str(
            r#"
            [[service]]
            name = "pvs"
            about = "Volumes"

            [[no_command]]
            service = "longrunning"
            method = "WaitOperation"
            why = "x"

            [[exclude]]
            service = "pvs"
            method = "ImportVolume"
            field = "volume.source_snapshot"
            why = "y"

            [[shown_once]]
            service = "compute"
            method = "CreateKeyPair"
            field = "private_key"
            notice = "z"

            [[to_file]]
            service = "iam"
            method = "CreateServiceAccountKey"
            field = "credentials_file"
            flag = "credentials-file"
            what = "t"
            help = "h"

            [[from_file]]
            service = "sts"
            method = "AssumeServiceAccount"
            field = "token"
            why = "v"

            [[bytes_in]]
            service = "secretmanager"
            method = "AddSecretVersion"
            field = "payload"
            flag = "data-file"
            why = "p"

            [[bytes_out]]
            service = "secretmanager"
            method = "AccessSecretVersion"
            field = "payload"
            flag = "out-file"
            what = "the payload"
            why = "q"

            [[enum_values]]
            service = "kms"
            method = "UpdateKey"
            field = "key.state"
            values = ["ENABLED", "DISABLED"]
            why = "t"

            [[partial]]
            service = "compute"
            method = "LaunchInstance"
            field = "launch_template_data"
            why = "u"

            [[exclusive]]
            service = "iam"
            method = "ListRoleBindings"
            fields = ["project", "service_account"]
            why = "e"

            [[also_names]]
            field = "origincloud.compute.v1beta1.Instance.image"
            resource = "compute.origincloudapis.eu/PublicImage"
            why = "w"

            [[shortcut]]
            service = "compute"
            method = "LaunchInstance"
            field = "launch_template_data"
            flag = "image"
            path = "image"
            conflicts_with = ["image-family"]

            [[view]]
            service = "compute"
            message = "Instance"
            columns = ["name", "state"]
            "#,
        )
        .unwrap();
        assert_eq!(policy.shown_once("compute", "CreateKeyPair")[0].notice, "z");
        assert!(policy.shown_once("compute", "GetKeyPair").is_empty());
        assert_eq!(
            policy
                .to_file("iam", "CreateServiceAccountKey")
                .map(|t| t.flag.as_str()),
            Some("credentials-file")
        );
        assert!(policy.to_file("iam", "GetServiceAccountKey").is_none());
        assert_eq!(policy.view[0].columns, ["name", "state"]);
        assert_eq!(policy.group("pvs").unwrap().about, "Volumes");
        assert!(policy.no_command("longrunning", "WaitOperation"));
        assert!(!policy.no_command("pvs", "WaitOperation"));
        assert!(policy.excluded("pvs", "ImportVolume", "volume.source_snapshot"));
        assert!(!policy.excluded("other", "ImportVolume", "volume.source_snapshot"));
        assert_eq!(
            policy.enum_values("kms", "UpdateKey", "key.state"),
            Some(&["ENABLED".to_owned(), "DISABLED".to_owned()][..])
        );
        assert!(policy
            .enum_values("kms", "CreateKey", "key.state")
            .is_none());
        assert_eq!(
            policy
                .bytes_in("secretmanager", "AddSecretVersion", "payload")
                .map(|b| b.flag.as_str()),
            Some("data-file")
        );
        assert!(policy
            .bytes_out("secretmanager", "AddSecretVersion")
            .is_none());
        assert_eq!(
            policy
                .bytes_out("secretmanager", "AccessSecretVersion")
                .map(|b| b.what.as_str()),
            Some("the payload")
        );
        assert!(policy.read_from_file("sts", "AssumeServiceAccount", "token"));
        assert!(!policy.read_from_file("sts", "AssumeServiceAccount", "lifetime"));
        let shortcuts = policy.shortcuts("compute", "LaunchInstance", "launch_template_data");
        assert_eq!(shortcuts[0].conflicts_with, ["image-family"]);
        assert!(policy
            .shortcuts("compute", "CreateInstance", "launch_template_data")
            .is_empty());
        assert!(policy.partial("compute", "LaunchInstance", "launch_template_data"));
        assert!(!policy.partial("compute", "CreateInstance", "launch_template_data"));
        assert_eq!(
            policy.exclusive("iam", "ListRoleBindings")[0].fields,
            ["project", "service_account"]
        );
        assert!(policy.exclusive("iam", "CreateRoleBinding").is_empty());
        assert_eq!(policy.entries().count(), 9);
        let defaults: Policy = toml::from_str(
            r#"
            [[project_flag]]
            service = "observability"
            method = "QueryTimeSeries"
            field = "parent"
            why = "w"

            [[default]]
            service = "observability"
            method = "QueryTimeSeries"
            field = "statistic"
            value = "RATE"
            why = "w"

            [[window]]
            service = "observability"
            method = "QueryTimeSeries"
            start = "start_time"
            end = "end_time"
            period = "period"
            why = "w"
            "#,
        )
        .unwrap();
        assert!(defaults.project_flag("observability", "QueryTimeSeries", "parent"));
        assert!(!defaults.project_flag("observability", "QueryTimeSeries", "resource"));
        assert_eq!(
            defaults.default_value("observability", "QueryTimeSeries", "statistic"),
            Some("RATE")
        );
        assert!(defaults
            .window("observability", "QueryTimeSeries")
            .is_some());
        assert!(defaults.window("observability", "Other").is_none());
        assert_eq!(defaults.entries().count(), 5);
        assert_eq!(
            policy.also_names[0].resource,
            "compute.origincloudapis.eu/PublicImage"
        );
        // Every entry says why.
        assert!(
            toml::from_str::<Policy>("[[no_command]]\nservice = \"pvs\"\nmethod = \"X\"\n")
                .is_err()
        );
    }

    const ONE_WAY: &str = r#"
        [[one_way]]
        service = "pvs"
        method = "UpdateVolume"
        field = "volume.size_gib"
        verb = "grow"
        consequence = "A volume never shrinks back."
    "#;

    /// The one-way changes come from origincloudhq/mcp's table, whose other
    /// tables the CLI ignores; `commands.toml` can't hold a list of its own.
    #[test]
    fn the_one_way_changes_are_the_mcp_table_s() {
        let table: McpTable = toml::from_str(&format!(
            "[[no_tool]]\nservice = \"iam\"\nmethod = \"X\"\nwhy = \"y\"\n{ONE_WAY}"
        ))
        .unwrap();
        assert_eq!(table.one_way.len(), 1);
        assert_eq!(table.one_way[0].verb, "grow");

        let dir = tempfile::tempdir().unwrap();
        let (commands, mcp) = (
            dir.path().join("commands.toml"),
            dir.path().join("tools.toml"),
        );
        std::fs::write(&commands, "hand_written = []\n").unwrap();
        std::fs::write(&mcp, ONE_WAY).unwrap();
        let policy = Policy::load(&commands, &mcp).unwrap();
        let entry = policy
            .one_way("pvs", "UpdateVolume", "volume.size_gib")
            .unwrap();
        assert_eq!(entry.consequence, "A volume never shrinks back.");
        assert_eq!(policy.one_way_entries().count(), 1);
        assert_eq!(policy.entries().count(), 0);

        std::fs::write(&commands, ONE_WAY).unwrap();
        assert!(Policy::load(&commands, &mcp).is_err());
        // An entry without the CLI's verb fails, rather than a refusal
        // without one.
        std::fs::write(&commands, "").unwrap();
        std::fs::write(&mcp, ONE_WAY.replace("verb = \"grow\"", "")).unwrap();
        assert!(Policy::load(&commands, &mcp).is_err());
    }

    /// An entry without a field makes the method one-way as a whole, apart
    /// from the field-by-field entries.
    #[test]
    fn a_one_way_entry_without_a_field_is_the_method_s() {
        let dir = tempfile::tempdir().unwrap();
        let (commands, mcp) = (
            dir.path().join("commands.toml"),
            dir.path().join("tools.toml"),
        );
        std::fs::write(&commands, "").unwrap();
        std::fs::write(
            &mcp,
            format!(
                "{ONE_WAY}\n[[one_way]]\nservice = \"kms\"\nmethod = \"RetireEncryptionContext\"\n\
                 verb = \"retire\"\nconsequence = \"Never again.\"\n"
            ),
        )
        .unwrap();
        let policy = Policy::load(&commands, &mcp).unwrap();
        let entry = policy
            .one_way_method("kms", "RetireEncryptionContext")
            .unwrap();
        assert_eq!(entry.verb, "retire");
        assert!(policy.one_way_method("pvs", "UpdateVolume").is_none());
        assert!(policy
            .one_way("kms", "RetireEncryptionContext", "")
            .is_none());
        let entries: Vec<_> = policy.one_way_entries().collect();
        assert_eq!(
            entries,
            [
                ("pvs", "UpdateVolume", "volume.size_gib"),
                ("kms", "RetireEncryptionContext", "")
            ]
        );
    }
}
