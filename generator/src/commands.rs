//! A command per method: its flags, from the method's request message, and
//! the code that builds the request from them and calls the SDK.
//!
//! The scheme, which the README describes for users:
//!
//! - The command is the method's name in kebab case: `CreateVolume` is
//!   `create-volume`.
//! - A resource name is given as its parts. Each variable of a name
//!   pattern other than the resource's own id is a flag shared by every
//!   name the command builds (`--project`, `--zone`); the resource's id is
//!   the flag named after the resource (`--volume`), or after the field for
//!   a reference inside the request (`--source-snapshot`). That flag also
//!   takes a whole name, whose parts then fill in the shared flags: of any
//!   of the resource's name patterns, and of those `[[also_names]]` adds;
//!   an id completes to the first.
//! - A parent whose resource has several name patterns, each parent of which
//!   is a resource at the root (`organizations/{organization}`,
//!   `projects/{project}`), is one flag per parent, in a clap group allowing
//!   one; the group is required when the parent is. Neither is defaulted
//!   from the environment or the profile. A list's filter of the same name
//!   as one of them is `--filter-{name}`. A parent nested deeper, such as a
//!   service account's keys', is named by its parts as below.
//! - A name, or a parent, of several patterns that differ only in the
//!   resource at their root (`organizations/{organization}/serviceAccounts/…`,
//!   `projects/{project}/serviceAccounts/…`) takes a flag per root, at most
//!   one of them; its bare ids are completed into the pattern of the one
//!   given, by its flag or by a whole name. None is defaulted.
//! - Each other field of the request, and of the resource it carries, is a
//!   flag named after it. Output-only fields are left out, and so is the
//!   resource's name, which its parts make.
//! - An update is a partial update: a flag given sets its field and adds
//!   it to `update_mask`, and at least one is required. A map or a list is
//!   replaced whole: its repeatable flag (`--tag KEY=VALUE`) and its
//!   `--no-` flag (`--no-tags`), which names the empty set, exclude each
//!   other, so emptying it is only reachable by name.
//! - A boolean takes its value explicitly (`--flag true|false`).
//! - A delete requires `--yes`, checked before any request is built.
//! - A method answering with an operation waits for it, unless
//!   `--no-wait`; a list method lists every page, unless `--page-size` or
//!   `--page-token` asks for one.
//! - A name field without a resource reference takes its pattern from the
//!   method's HTTP binding, each `*` named after the collection before it:
//!   `{name=projects/*/zones/*/operations/*}` is
//!   `projects/{project}/zones/{zone}/operations/{operation}`, given as
//!   `--operation`.
//! - A duration is given as `30s`, `2m`, `1m30s` or `7d`.
//! - The methods of the operations package (`origincloud.longrunning`) are
//!   commands of every group whose methods answer with operations, sent to
//!   that group's host, which serves its operations. A method answering
//!   with the operation as it is after waiting up to its `timeout` is
//!   called again until the operation is done, or until `--timeout`, a
//!   deadline of the command's, passes; it exits with status 1 when the
//!   operation failed or isn't done.
//! - A name field without a resource reference takes its help from its
//!   pattern, not from its comment, which describes it as one string.

use std::cell::RefCell;
use std::collections::{BTreeMap, BTreeSet};
use std::fmt::Write as _;

use anyhow::{Context as _, Result};
use heck::{ToKebabCase, ToSnakeCase, ToUpperCamelCase};
use prost_reflect::{
    DescriptorPool, DynamicMessage, FieldDescriptor, Kind, MessageDescriptor, MethodDescriptor,
    Value,
};

use crate::docs::{self, Comments, Vocabulary};
use crate::policy::{BytesArg, BytesIn, Policy};

pub(crate) const OPERATION: &str = "google.longrunning.Operation";
pub(crate) const EMPTY: &str = "google.protobuf.Empty";
pub(crate) const FIELD_MASK: &str = "google.protobuf.FieldMask";
pub(crate) const DURATION: &str = "google.protobuf.Duration";
const TIMESTAMP: &str = "google.protobuf.Timestamp";
/// What a method answering with a file rather than JSON answers with.
const HTTP_BODY: &str = "google.api.HttpBody";

/// The service whose package holds every service's operation methods:
/// `origincloud.longrunning.{version}`. Each service serves them at its own
/// host, for the operations its methods answer with.
pub const OPERATIONS: &str = "longrunning";

/// The Rust type of a duration flag, and what its help says of its form.
const DURATION_TYPE: &str = "::origincloud_core::protobuf::Duration";
const DURATION_FORMAT: &str = "\n\nSuch as `30s`, `1m`, `12h` or `7d`.";

/// The Rust type of a timestamp flag, and what its help says of its form.
const TIMESTAMP_TYPE: &str = "::origincloud_core::protobuf::Timestamp";
const TIMESTAMP_FORMAT: &str = "\n\nAs RFC 3339, such as `2026-11-01T12:00:00Z`.";

// `google.api.FieldBehavior` values.
pub(crate) const REQUIRED: i32 = 2;
const UNORDERED_LIST: i32 = 6;
pub(crate) const OUTPUT_ONLY: i32 = 3;
pub(crate) const IMMUTABLE: i32 = 5;
pub(crate) const IDENTIFIER: i32 = 8;

/// The generated commands of one group, and the methods left without one.
pub struct Generated {
    pub code: String,
    pub skipped: Vec<String>,
    /// Whether the group has the operation methods' commands.
    pub operations: bool,
    /// Whether a list of the group looks up the zones, at the location
    /// service, when given no `--zone`.
    pub lists_zones: bool,
}

/// What every method's generation shares.
struct Cx<'a> {
    pool: &'a DescriptorPool,
    comments: &'a Comments,
    policy: &'a Policy,
    /// The package whose methods these are.
    package: &'a str,
    /// The service the package names, as `commands.toml` does: `pvs`, or
    /// `longrunning` for the operation methods.
    own: &'a str,
    /// The group the commands are in, the service's name in its host and in
    /// a zone's `services`: `pvs`.
    service: &'a str,
    /// The SDK module of the package: `::origincloud_pvs::v1beta1`.
    sdk: String,
    /// For the operation methods, the expression of the group's endpoint,
    /// which serves its operations: the `&Service` of one of its clients.
    host: Option<String>,
    /// The functions parsing nested messages' `KEY=VALUE,...` forms, by
    /// name, each written once in the group's code.
    helpers: &'a RefCell<BTreeMap<String, String>>,
    /// The name patterns and singular names of the package's resources, by
    /// resource type.
    resources: BTreeMap<String, Resource>,
    /// The resources a reference field's names may also be of, by the
    /// field's full name, from `[[also_names]]`.
    also: BTreeMap<String, Vec<Resource>>,
    /// Every field name of the package, for the help text.
    fields: BTreeSet<String>,
    /// [`operation_locations`] of the group's service.
    locations: BTreeSet<&'static str>,
    /// The command creating each message of the package that one creates,
    /// by the message's full name: `origin compute create-instance`.
    creates: BTreeMap<String, String>,
    /// The columns of the table of each message `commands.toml` has a view
    /// of, as JSON paths, by the message's full name.
    views: BTreeMap<String, Vec<String>>,
}

#[derive(Clone)]
struct Resource {
    /// The name pattern an id completes to: the first the resource
    /// declares.
    pattern: String,
    /// The other patterns a whole name may have: the rest the resource
    /// declares, and those of the types `[[also_names]]` adds for a field.
    others: Vec<String>,
    singular: String,
    /// The services whose hosts its full names have: the domain of its type
    /// (`pvs` for `pvs.origincloudapis.eu/Volume`), and those of the types
    /// `[[also_names]]` adds.
    services: Vec<String>,
    /// The part the command's own target is the id of, when the command has
    /// one: a parent of the pattern the id is completed from, like the
    /// command's scope flags (`Build::scoped`).
    target: Option<String>,
    /// Whether an id completes into whichever of the patterns, which differ
    /// in their location alone, has its location given: the operations of a
    /// service with zonal and regional ones ([`operation_locations`]).
    either_location: bool,
}

impl Resource {
    /// Every pattern a whole name may have, the one an id completes to
    /// first.
    fn patterns(&self) -> Vec<&str> {
        std::iter::once(self.pattern.as_str())
            .chain(self.others.iter().map(String::as_str))
            .collect()
    }

    /// The patterns as the runtime's `Names` takes them: `&["…", "…"]`.
    fn patterns_arg(&self) -> String {
        format!("&{:?}", self.patterns())
    }

    /// Whether the runtime completes an id of the resource: one pattern, whose
    /// parents are all of the command's scope.
    fn completable(&self) -> bool {
        let parts = variables(&self.pattern);
        self.others.is_empty()
            && parts[..parts.len().saturating_sub(1)].iter().all(|v| {
                matches!(v.as_str(), "project" | "zone" | "region")
                    || self.target.as_deref() == Some(v.as_str())
            })
    }

    /// The services as the runtime takes them: `&["…"]`.
    fn services_arg(&self) -> String {
        format!("&{:?}", self.services)
    }

    /// The resource, also taking whole names of `other`'s patterns, on its
    /// service's host.
    fn also_taking(mut self, other: &[Resource]) -> Self {
        for o in other {
            for p in o.patterns() {
                if p != self.pattern && !self.others.iter().any(|q| q == p) {
                    self.others.push(p.to_owned());
                }
            }
            for service in &o.services {
                if !self.services.contains(service) {
                    self.services.push(service.clone());
                }
            }
        }
        self
    }
}

/// One command: its clap variant, its arguments struct and its handler.
struct Command {
    name: String,
    variant: String,
    /// The type of its flags.
    args: String,
    handler: String,
    doc: String,
    code: String,
    /// Whether, given no `--zone`, it lists every zone the location service
    /// says offers the service.
    lists_zones: bool,
}

/// The service a package names: `pvs` for `origincloud.pvs.v1beta1`.
pub(crate) fn service_of(package: &str) -> &str {
    package.split('.').nth(1).unwrap_or_default()
}

/// The Rust SDK module of a package: `::origincloud_pvs::v1beta1`, and
/// `::origincloud_core::longrunning::v1beta1` for the operations package,
/// which the core crate holds.
pub(crate) fn sdk_module(package: &str) -> String {
    let version = package.rsplit('.').next().unwrap_or_default();
    let service = service_of(package);
    if service == OPERATIONS {
        format!("::origincloud_core::{service}::{version}")
    } else {
        format!("::origincloud_{service}::{version}")
    }
}

/// The client type of a service: `VolumeClient` for `VolumeService`.
pub(crate) fn client_name(service: &prost_reflect::ServiceDescriptor) -> String {
    format!(
        "{}Client",
        service
            .name()
            .strip_suffix("Service")
            .unwrap_or(service.name())
    )
}

/// The services of `package`, in file order.
pub(crate) fn services_of(
    pool: &DescriptorPool,
    package: &str,
) -> Vec<prost_reflect::ServiceDescriptor> {
    let mut files: Vec<_> = pool
        .files()
        .filter(|f| f.package_name() == package)
        .collect();
    files.sort_by(|a, b| a.name().cmp(b.name()));
    files.iter().flat_map(|f| f.services()).collect()
}

/// The commands of the group of `package`: one per method of its services,
/// and, when one of them answers with an operation, one per method of the
/// operations package `operations`.
pub fn generate(
    pool: &DescriptorPool,
    comments: &Comments,
    policy: &Policy,
    package: &str,
    operations: Option<&str>,
) -> Result<Generated> {
    let service = service_of(package);
    let fields = |package: &str| -> BTreeSet<String> {
        pool.all_messages()
            .filter(|m| m.package_name() == package)
            .flat_map(|m| m.fields().map(|f| f.name().to_owned()).collect::<Vec<_>>())
            .collect()
    };
    let helpers = RefCell::new(BTreeMap::new());
    let services = services_of(pool, package);
    let mut creates = BTreeMap::new();
    for method in services.iter().flat_map(|s| s.methods()) {
        if method.name().starts_with("Create") && !policy.no_command(service, method.name()) {
            let made = operation_result(pool, &method).unwrap_or_else(|| method.output());
            creates.insert(
                made.full_name().to_owned(),
                format!("origin {service} {}", method.name().to_kebab_case()),
            );
        }
    }
    let views = views(pool, policy, package)?;
    let cx = Cx {
        pool,
        comments,
        policy,
        package,
        own: service,
        service,
        sdk: sdk_module(package),
        host: None,
        helpers: &helpers,
        resources: resources(pool),
        also: also_names(pool, policy)?,
        fields: fields(package),
        locations: operation_locations(pool, &services),
        creates,
        views,
    };

    let mut commands: Vec<Command> = Vec::new();
    let mut skipped = Vec::new();
    for s in &services {
        for method in s.methods() {
            if policy.no_command(service, method.name())
                || policy.written_by_hand(service, method.name())
            {
                continue;
            }
            match command(&cx, &method) {
                Ok(command) => commands.push(command),
                Err(why) => skipped.push(format!("{}: {why}", method.full_name())),
            }
        }
    }

    // The operation methods, at the host of the group's first service.
    let answers_with_operations = services
        .iter()
        .flat_map(|s| s.methods())
        .any(|m| operation_result(pool, &m).is_some());
    let mut with_operations = false;
    if let (true, Some(operations)) = (answers_with_operations, operations) {
        let ops = Cx {
            package: operations,
            own: OPERATIONS,
            sdk: sdk_module(operations),
            host: Some("&service(client.sdk())".to_owned()),
            fields: fields(operations),
            ..cx
        };
        for s in services_of(pool, operations) {
            for method in s.methods() {
                if policy.no_command(OPERATIONS, method.name()) {
                    continue;
                }
                let name = method.name().to_kebab_case();
                if commands.iter().any(|c| c.name == name) {
                    skipped.push(format!(
                        "{}: the service has a method of its own named {}",
                        method.full_name(),
                        method.name()
                    ));
                    continue;
                }
                match command(&ops, &method) {
                    Ok(command) => {
                        commands.push(command);
                        with_operations = true;
                    }
                    Err(why) => skipped.push(format!("{}: {why}", method.full_name())),
                }
            }
        }
    }

    // The commands written by hand, which no method stands behind.
    for e in policy.extra_commands(service) {
        if commands.iter().any(|c| c.name == e.name) {
            return Err(anyhow::anyhow!(
                "commands.toml's extra_command {} is the name of a generated command",
                e.name
            ));
        }
        commands.push(Command {
            name: e.name.clone(),
            variant: e.variant.clone(),
            args: e.args.clone(),
            handler: e.handler.clone(),
            doc: e.help.clone(),
            code: String::new(),
            lists_zones: false,
        });
    }

    let mut code = String::new();
    code.push_str(
        "#[allow(unused_imports)]\n\
         use crate::sdk::runtime::{\n\
             api_error, api_error_hinted, bytes_arg_value, bytes_shortcut_values, deadline_after, deleted, duration, json, list_json, names_any, pace, passed,\n\
             read_bytes_file, read_value_file, reference, shown_once, shown_once_or, success, tags, wait, wait_for,\n\
             waited, waiting, zones,\n\
             ConfirmedClient, ByteSink, SecretFile, streamed,\n\
             Context, Listing, ReadClient, OPERATION,\n\
         };\n\
         #[allow(unused_imports)]\n\
         use crate::confirm;\n\
         #[allow(unused_imports)]\n\
         use crate::handler::tag_args::TagArg;\n\
         use crate::output::SerializableOutput;\n\n",
    );
    code.push_str(&docs::attributes(
        &format!("The commands of every method of `{package}`."),
        "",
    ));
    code.push_str("#[derive(clap::Subcommand, Debug)]\npub enum Commands {\n");
    for c in &commands {
        let long = c
            .doc
            .split("\n\n")
            .map(|p| p.split_whitespace().collect::<Vec<_>>().join(" "))
            .collect::<Vec<_>>()
            .join("\n\n");
        writeln!(
            code,
            "    #[command(name = {:?}, about = {:?}, long_about = {:?})]\n    {}({}),",
            c.name,
            docs::summary(&c.doc),
            long,
            c.variant,
            c.args
        )?;
    }
    code.push_str("}\n\n");
    code.push_str(&docs::attributes("Runs `command`.", ""));
    code.push_str(
        "pub async fn run(ctx: &Context<'_>, command: Commands) -> anyhow::Result<Box<dyn SerializableOutput>> {\n    match command {\n",
    );
    for c in &commands {
        writeln!(
            code,
            "        Commands::{}(args) => {}(ctx, args).await,",
            c.variant, c.handler
        )?;
    }
    code.push_str("    }\n}\n\n");
    // The group's endpoint: that of its first service's client, which every
    // client of the package shares, and which serves its operations.
    if let Some(first) = services.first() {
        code.push_str(&docs::attributes(
            "The endpoint the group's calls go to, which also serves its operations.",
            "",
        ));
        writeln!(
            code,
            "pub(crate) fn service(client: &::origincloud_core::Client) -> ::origincloud_core::Service {{ {}::{}::new(client).service().clone() }}\n",
            cx.sdk,
            client_name(first)
        )?;
    }
    for c in &commands {
        code.push_str(&c.code);
        code.push('\n');
    }
    for helper in helpers.borrow().values() {
        code.push_str(helper);
        code.push('\n');
    }
    // What the flags of nested messages, JSON values, timestamps and
    // unordered lists use, for a group that uses some.
    let used: Vec<&str> = [
        "json_arg",
        "key_bool",
        "key_duration",
        "key_enum",
        "key_scalar",
        "key_timestamp",
        "key_values",
        "notice_replaced",
        "notice_reset",
        "required_keys",
        "shortcut_reference",
        "timestamp",
        "unique",
        "unknown_key",
        "with_shortcuts",
        "config_block",
        "with_config_block",
    ]
    .into_iter()
    .filter(|f| {
        code.contains(&format!("{f}("))
            || code.contains(&format!("{f}::<"))
            || code.contains(&format!("= {f}"))
    })
    .chain(
        ["JsonArg", "Keyed", "Shortcut"]
            .into_iter()
            .filter(|t| code.contains(&format!("{t}<")) || code.contains(&format!("{t} {{"))),
    )
    .collect();
    if !used.is_empty() {
        code.push_str(&format!(
            "#[allow(unused_imports)]\nuse crate::sdk::runtime::{{{}}};\n",
            used.join(", ")
        ));
    }

    Ok(Generated {
        code: unparse(&code)?,
        skipped,
        operations: with_operations,
        lists_zones: commands.iter().any(|c| c.lists_zones),
    })
}

/// `code`, formatted, once it parses.
pub(crate) fn unparse(code: &str) -> Result<String> {
    let file = syn::parse_file(code)
        .map_err(|e| anyhow::anyhow!("the generated code doesn't parse: {e}\n{code}"))?;
    Ok(prettyplease::unparse(&file))
}

/// A command group: `origin {service}`.
pub struct Group {
    pub service: String,
    /// Its line in `origin --help`.
    pub about: String,
    /// What `origin {service} --help` says below it.
    pub details: String,
    /// The host its calls go to, such as `pvs.origincloudapis.eu`.
    pub host: String,
    /// Whether, with a region, its calls go to the region's host,
    /// `pvs.{region}.origincloudapis.eu`, as the SDK's clients say.
    pub regional: bool,
    /// Whether a list of it looks up the zones at the location service.
    pub lists_zones: bool,
    /// Whether it is a service of the tests only, compiled with the
    /// `test-services` feature alone.
    pub test: bool,
}

/// The group of `package`: its help from `commands.toml`, or from the
/// comment of its only service.
pub fn group(
    pool: &DescriptorPool,
    comments: &Comments,
    policy: &Policy,
    package: &str,
    regional: bool,
    lists_zones: bool,
    test: bool,
) -> Group {
    let service = service_of(package);
    let services = services_of(pool, package);
    let host = services
        .iter()
        .find_map(|s| {
            let ext = pool.get_extension_by_name("google.api.default_host")?;
            let options = s.options();
            options
                .has_extension(&ext)
                .then(|| options.get_extension(&ext).as_str().map(str::to_owned))
                .flatten()
        })
        .unwrap_or_default();
    let (about, details) = match (policy.group(service), services.as_slice()) {
        (Some(g), _) => (g.about.clone(), g.details.clone()),
        (None, [only]) => {
            let fields = BTreeMap::new();
            let names = BTreeSet::new();
            let text = docs::help(
                comments.leading(only.parent_file().name(), only.path()),
                &Vocabulary {
                    flags: &fields,
                    fields: &names,
                },
            );
            let mut paragraphs = text.splitn(2, "\n\n");
            let first = paragraphs.next().unwrap_or_default();
            let summary = docs::summary(first);
            let joined = first.split_whitespace().collect::<Vec<_>>().join(" ");
            let rest_of_first = joined
                .strip_prefix(&summary)
                .unwrap_or_default()
                .trim_start_matches('.')
                .trim()
                .to_owned();
            let mut details: Vec<String> = Vec::new();
            if !rest_of_first.is_empty() {
                details.push(rest_of_first);
            }
            details.extend(paragraphs.next().map(str::to_owned));
            (summary, details.join("\n\n"))
        }
        _ => (format!("The {service} service"), String::new()),
    };
    Group {
        service: service.to_owned(),
        about: about.trim_end_matches('.').to_owned(),
        details,
        host,
        regional,
        lists_zones,
        test,
    }
}

/// The environment variable of a group's `--endpoint`:
/// `ORIGINCLOUD_PVS_ENDPOINT`. Each group has its own, so that redirecting
/// one service's calls leaves the others' alone.
fn endpoint_variable(service: &str) -> String {
    format!(
        "ORIGINCLOUD_{}_ENDPOINT",
        service.to_uppercase().replace('-', "_")
    )
}

/// The help of a group's `--endpoint`.
fn endpoint_doc(g: &Group, groups: &[Group]) -> String {
    let mut doc = String::from("Base URL to send the calls to, such as a test server's");
    if g.host.is_empty() {
        doc.push_str(", instead of the service's own host.");
    } else if g.regional {
        let (label, rest) = g.host.split_once('.').unwrap_or((&g.host, ""));
        let _ = write!(
            doc,
            ", instead of the service's own host: `https://{}`, or `https://{label}.{{region}}.{rest}` \
             when the profile names a `region`.",
            g.host
        );
    } else {
        let _ = write!(
            doc,
            ", instead of the service's own host, `https://{}`, the same in every region.",
            g.host
        );
    }
    doc.push_str(
        " It must be `https://`, or `http://` to this machine (`localhost`, `127.0.0.1`, \
         `[::1]`).",
    );
    if g.lists_zones {
        if let Some(location) = groups.iter().find(|l| l.service == "location") {
            let _ = write!(
                doc,
                " A list without `--zone` looks up the zones at the location service, not here; \
                 `{}` sends that lookup elsewhere.",
                endpoint_variable(&location.service)
            );
        }
    }
    doc
}

/// The groups, as subcommands of `origin` with their `--endpoint`, what the
/// runtime knows of each, and the code that runs a command of one.
pub fn services(groups: &[Group]) -> Result<String> {
    let mut code = String::new();
    code.push_str(
        "use crate::config::ClientProfile;\n\
         use crate::output::SerializableOutput;\n\
         use crate::sdk::runtime::{Context, Group};\n\n",
    );
    // A test service's group is compiled with the `test-services` feature
    // alone.
    let gate = |g: &Group| {
        if g.test {
            "#[cfg(feature = \"test-services\")]\n"
        } else {
            ""
        }
    };
    for g in groups {
        code.push_str(&docs::attributes(&format!("`origin {}`.", g.service), ""));
        code.push_str(gate(g));
        // A service's methods may all end alike (`GetRoute`, `UpdateRoute`),
        // and one's flags outweigh another's.
        code.push_str("#[allow(clippy::enum_variant_names, clippy::large_enum_variant)]\n");
        writeln!(
            code,
            "pub mod {} {{ include!({:?}); }}",
            ident(&g.service),
            format!("{}.rs", g.service)
        )?;
        code.push_str(&docs::attributes(
            &format!("What the runtime knows of `origin {}`.", g.service),
            "",
        ));
        code.push_str(gate(g));
        writeln!(
            code,
            "pub(crate) static {}: Group = Group {{ name: {:?}, endpoint_variable: {:?}, regional: {}, service: {}::service }};",
            g.service.to_uppercase().replace('-', "_"),
            g.service,
            endpoint_variable(&g.service),
            g.regional,
            ident(&g.service)
        )?;
    }
    let listed = |with_tests: bool| -> Vec<String> {
        groups
            .iter()
            .filter(|g| with_tests || !g.test)
            .map(|g| format!("&{}", g.service.to_uppercase().replace('-', "_")))
            .collect()
    };
    if groups.iter().any(|g| g.test) {
        for (gate, with_tests) in [
            ("not(feature = \"test-services\")", false),
            ("feature = \"test-services\"", true),
        ] {
            code.push_str(&docs::attributes("Every generated group.", ""));
            writeln!(
                code,
                "#[cfg({gate})]\n#[allow(dead_code)]\npub(crate) static GROUPS: &[&Group] = &[{}];",
                listed(with_tests).join(", ")
            )?;
        }
    } else {
        code.push_str(&docs::attributes("Every generated group.", ""));
        writeln!(
            code,
            "#[allow(dead_code)]\npub(crate) static GROUPS: &[&Group] = &[{}];",
            listed(false).join(", ")
        )?;
    }
    code.push_str(&docs::attributes(
        "The command groups generated from the API definitions, one per service.",
        "",
    ));
    code.push_str(
        "#[derive(clap::Subcommand, Debug)]\n#[allow(clippy::large_enum_variant)]\npub enum ServiceCommands {\n",
    );
    for g in groups {
        let variant = g.service.to_upper_camel_case();
        let long = if g.details.is_empty() {
            format!("{}.", g.about)
        } else {
            format!("{}.\n\n{}", g.about, g.details)
        };
        let long = long
            .split("\n\n")
            .map(|p| p.split_whitespace().collect::<Vec<_>>().join(" "))
            .collect::<Vec<_>>()
            .join("\n\n");
        if g.test {
            code.push_str("    #[cfg(feature = \"test-services\")]\n");
        }
        writeln!(
            code,
            "    #[command(name = {:?}, about = {:?}, long_about = {:?})]\n    {variant}({variant}Cli),",
            g.service, g.about, long
        )?;
    }
    code.push_str("}\n\n");
    for g in groups {
        let variant = g.service.to_upper_camel_case();
        code.push_str(&docs::attributes(
            &format!("`origin {}`: its options, and the command.", g.service),
            "",
        ));
        code.push_str(gate(g));
        writeln!(
            code,
            "#[derive(clap::Args, Debug)]\npub struct {variant}Cli {{"
        )?;
        code.push_str(&docs::attributes(&endpoint_doc(g, groups), "    "));
        writeln!(
            code,
            "    #[arg(long, value_name = \"URL\", env = {:?}, global = true, help_heading = \"Global options\")]\n    pub endpoint: Option<String>,\n    #[command(subcommand)]\n    pub command: {}::Commands,\n}}\n",
            endpoint_variable(&g.service),
            ident(&g.service)
        )?;
    }
    code.push_str(&docs::attributes("Runs `command`.", ""));
    code.push_str(
        "pub async fn run(profile: &ClientProfile, command: ServiceCommands) -> anyhow::Result<Box<dyn SerializableOutput>> {\n    match command {\n",
    );
    for g in groups {
        if g.test {
            code.push_str("        #[cfg(feature = \"test-services\")]\n");
        }
        writeln!(
            code,
            "        ServiceCommands::{}(cli) => {{ let ctx = Context::new(profile, &{}, cli.endpoint.as_deref())?; {}::run(&ctx, cli.command).await }}",
            g.service.to_upper_camel_case(),
            g.service.to_uppercase().replace('-', "_"),
            ident(&g.service)
        )?;
    }
    code.push_str("    }\n}\n");
    unparse(&code)
}

/// Every resource the pool declares, by type.
/// The views `commands.toml` has of `package`'s messages: the columns of
/// each, as JSON paths, by the message's full name. A view of a message
/// the package doesn't have, or naming a field the message doesn't have,
/// fails generation.
fn views(
    pool: &DescriptorPool,
    policy: &Policy,
    package: &str,
) -> Result<BTreeMap<String, Vec<String>>> {
    let service = service_of(package);
    let mut views = BTreeMap::new();
    for view in policy.view.iter().filter(|v| v.service == service) {
        let name = format!("{package}.{}", view.message);
        let message = pool.get_message_by_name(&name).with_context(|| {
            format!(
                "commands.toml has a view of {service} {}, which {package} doesn't have",
                view.message
            )
        })?;
        let columns = view
            .columns
            .iter()
            .map(|path| {
                match path.split_once(':') {
                    Some((field, part)) => name_part(pool, &message, field, part),
                    None => json_path(&message, path),
                }
                .with_context(|| {
                    format!(
                        "commands.toml's view of {service} {} names {path}, which isn't a field \
                         of it that fits in a cell",
                        view.message
                    )
                })
            })
            .collect::<Result<Vec<_>>>()?;
        anyhow::ensure!(
            !columns.is_empty(),
            "commands.toml's view of {service} {} has no columns",
            view.message
        );
        views.insert(name, columns);
    }
    Ok(views)
}

/// The column `{field}:{part}` of `message`: the `{part}` of the resource
/// name `field` holds, `name:project` for the project of a
/// `projects/{project}/roleBindings/{role_binding}`. The message's resource
/// must have a pattern with the part.
fn name_part(
    pool: &DescriptorPool,
    message: &MessageDescriptor,
    field: &str,
    part: &str,
) -> Option<String> {
    let field = message.get_field_by_name(field)?;
    let resource = message_extension(pool, &message.options(), "google.api.resource")?;
    let patterns = resource.get_field_by_name("pattern")?;
    let has_part = patterns.as_list()?.iter().any(|p| {
        p.as_str()
            .is_some_and(|p| variables(p).iter().any(|v| v == part))
    });
    (field.name() == "name" && has_part).then(|| format!("{}:{part}", field.json_name()))
}

/// The JSON path of the proto `path` from `message`, through messages and
/// lists of them, to a field that isn't a message, unless one with a JSON
/// form of a single value (a timestamp, a duration): `interfaceAddresses.
/// ipv4Address` for `interface_addresses.ipv4_address`.
fn json_path(message: &MessageDescriptor, path: &str) -> Option<String> {
    let mut message = message.clone();
    let mut json = Vec::new();
    let mut steps = path.split('.').peekable();
    while let Some(step) = steps.next() {
        let field = message.get_field_by_name(step)?;
        json.push(field.json_name().to_owned());
        match field.kind() {
            Kind::Message(next) if steps.peek().is_some() && !field.is_map() => message = next,
            Kind::Message(m)
                if steps.peek().is_none()
                    && !field.is_map()
                    && ![TIMESTAMP, DURATION].contains(&m.full_name()) =>
            {
                return None
            }
            _ if steps.peek().is_some() => return None,
            _ => {}
        }
    }
    Some(json.join("."))
}

/// The service a resource type is of: the domain before
/// `.origincloudapis.eu`, `pvs` for `pvs.origincloudapis.eu/Volume`.
fn service_of_type(t: &str) -> &str {
    t.split(['.', '/']).next().unwrap_or_default()
}

/// The full name form of `pattern` on `service`'s host:
/// `//pvs.origincloudapis.eu/projects/{project}/…`.
fn full_form(service: &str, pattern: &str) -> String {
    format!("//{service}.origincloudapis.eu/{pattern}")
}

/// The name parts that are shorthand for the command's own target, ids
/// whose resource isn't the target's service's: a parent's flag, such as
/// `--security-group`, takes a whole name of the pattern up to it as well.
/// One of them that is a resource of its own at the root of the pattern,
/// such as `organizations/{organization}`, takes that resource's whole
/// name, on its service's host, as well; the others, such as the zone of
/// `projects/{project}/zones/{zone}`, stay ids.
const SHORTHAND: [&str; 4] = ["project", "zone", "region", "organization"];

/// The service of each resource whose name is one part at the root of a
/// pattern, by the pattern: `resourcemanager` for `projects/{project}`.
fn root_resources(resources: &BTreeMap<String, Resource>) -> BTreeMap<String, String> {
    resources
        .values()
        .filter(|r| variables(&r.pattern).len() == 1 && r.pattern.split('/').count() == 2)
        .map(|r| (r.pattern.clone(), r.services[0].clone()))
        .collect()
}

fn resources(pool: &DescriptorPool) -> BTreeMap<String, Resource> {
    let mut out = BTreeMap::new();
    // A resource no message is the type of, such as a key's version, is
    // declared by its file (`google.api.resource_definition`); its
    // singular name defaults to its type's.
    let definitions = pool.get_extension_by_name("google.api.resource_definition");
    let declared = pool.files().flat_map(|file| {
        let options = file.options();
        let list = definitions
            .as_ref()
            .filter(|ext| options.has_extension(ext))
            .map(|ext| options.get_extension(ext).into_owned());
        match list {
            Some(Value::List(values)) => values
                .into_iter()
                .filter_map(|v| match v {
                    Value::Message(m) => Some((m, None)),
                    _ => None,
                })
                .collect::<Vec<_>>(),
            _ => Vec::new(),
        }
    });
    let from_messages = pool.all_messages().filter_map(|message| {
        let resource = message_extension(pool, &message.options(), "google.api.resource")?;
        Some((resource, Some(message.name().to_snake_case())))
    });
    for (resource, message_name) in declared.chain(from_messages) {
        let text = |name: &str| {
            resource
                .get_field_by_name(name)
                .and_then(|v| v.as_str().map(str::to_owned))
                .unwrap_or_default()
        };
        // Every pattern it declares; an id completes to the first.
        let mut patterns: Vec<String> = match resource.get_field_by_name("pattern").as_deref() {
            Some(Value::List(patterns)) => patterns
                .iter()
                .filter_map(|p| p.as_str().map(str::to_owned))
                .collect(),
            _ => Vec::new(),
        };
        let pattern = if patterns.is_empty() {
            String::new()
        } else {
            patterns.remove(0)
        };
        let t = text("type");
        let mut singular = text("singular");
        if singular.is_empty() {
            singular = message_name
                .unwrap_or_else(|| t.rsplit('/').next().unwrap_or_default().to_snake_case());
        }
        out.insert(
            t.clone(),
            Resource {
                pattern,
                others: patterns,
                singular,
                services: vec![service_of_type(&t).to_owned()],
                target: None,
                either_location: false,
            },
        );
    }
    out
}

/// The patterns each reference field of `[[also_names]]` also takes, by the
/// field's full name: those of the resource type the entry adds. An entry
/// naming a field that isn't a reference to a declared type, or a type the
/// API doesn't declare, fails generation, so that none silently stops
/// applying.
fn also_names(
    pool: &DescriptorPool,
    policy: &Policy,
) -> anyhow::Result<BTreeMap<String, Vec<Resource>>> {
    let resources = resources(pool);
    let mut out: BTreeMap<String, Vec<Resource>> = BTreeMap::new();
    for entry in &policy.also_names {
        let refused = |why: &str| {
            anyhow::anyhow!(
                "generator/commands.toml: [[also_names]] field = {:?}: {why}",
                entry.field
            )
        };
        let (message, name) = entry
            .field
            .rsplit_once('.')
            .ok_or_else(|| refused("not a field's full name"))?;
        let field = pool
            .get_message_by_name(message)
            .and_then(|m| m.get_field_by_name(name))
            .ok_or_else(|| refused("the API has no such field"))?;
        match reference(pool, &field) {
            Some((t, false)) if resources.contains_key(&t) => {}
            _ => {
                return Err(refused(
                    "not a reference to a resource type the API declares",
                ))
            }
        }
        let resource = resources.get(&entry.resource).ok_or_else(|| {
            refused(&format!(
                "the API declares no resource type {}",
                entry.resource
            ))
        })?;
        out.entry(entry.field.clone())
            .or_default()
            .push(resource.clone());
    }
    Ok(out)
}

/// The resource `field` refers to by its type, taking whole names of the
/// patterns `[[also_names]]` adds for it too; `None` for a child type, or a
/// type the API doesn't declare.
fn referenced(cx: &Cx<'_>, field: &FieldDescriptor) -> Option<Resource> {
    match reference(cx.pool, field)? {
        (t, false) => cx.resources.get(&t).cloned().map(|r| {
            r.also_taking(
                cx.also
                    .get(field.full_name())
                    .map(Vec::as_slice)
                    .unwrap_or_default(),
            )
        }),
        (_, true) => None,
    }
}

pub(crate) fn message_extension(
    pool: &DescriptorPool,
    options: &DynamicMessage,
    name: &str,
) -> Option<DynamicMessage> {
    let ext = pool.get_extension_by_name(name)?;
    if !options.has_extension(&ext) {
        return None;
    }
    match options.get_extension(&ext).into_owned() {
        Value::Message(m) => Some(m),
        _ => None,
    }
}

pub(crate) fn behaviors(pool: &DescriptorPool, field: &FieldDescriptor) -> Vec<i32> {
    let Some(ext) = pool.get_extension_by_name("google.api.field_behavior") else {
        return Vec::new();
    };
    let options = field.options();
    if !options.has_extension(&ext) {
        return Vec::new();
    }
    match options.get_extension(&ext).into_owned() {
        Value::List(values) => values.iter().filter_map(Value::as_enum_number).collect(),
        _ => Vec::new(),
    }
}

/// The resource type a field refers to: `(type, is child_type)`.
fn reference(pool: &DescriptorPool, field: &FieldDescriptor) -> Option<(String, bool)> {
    let r = message_extension(pool, &field.options(), "google.api.resource_reference")?;
    for (name, child) in [("type", false), ("child_type", true)] {
        if let Some(t) = r
            .get_field_by_name(name)
            .and_then(|v| v.as_str().map(str::to_owned))
            .filter(|t| !t.is_empty())
        {
            return Some((t, child));
        }
    }
    None
}

/// The resource a request's `name` field names: the one its reference
/// declares, or the one the method's HTTP binding implies.
fn named_resource(cx: &Cx<'_>, m: &MethodDescriptor, field: &FieldDescriptor) -> Option<Resource> {
    match reference(cx.pool, field) {
        Some(_) => referenced(cx, field),
        None => http_resource(cx, m, field.name()),
    }
}

/// A path field's resource as the templates of its HTTP rule have it, the
/// field declaring no type: a resource of the method's own service. In
/// `/v1beta1/{name=projects/*/zones/*/operations/*}:wait`, each `*` is
/// named after the collection before it, in the singular, as
/// `projects/{project}/zones/{zone}/operations/{operation}`. Every binding
/// gives a pattern a whole name may have; an id completes into the one of a
/// location the service's operations are in ([`operation_locations`]), or,
/// when they are in both, of whichever is given. `None` when the rule's
/// primary binding doesn't have that shape.
fn http_resource(cx: &Cx<'_>, m: &MethodDescriptor, field: &str) -> Option<Resource> {
    let rule = message_extension(cx.pool, &m.options(), "google.api.http")?;
    let mut patterns = vec![binding_pattern(&rule, field)?];
    if let Some(more) = rule.get_field_by_name("additional_bindings") {
        for binding in more.as_list().into_iter().flatten() {
            let Some(pattern) = binding.as_message().and_then(|b| binding_pattern(b, field)) else {
                continue;
            };
            if !patterns.contains(&pattern) {
                patterns.push(pattern);
            }
        }
    }
    let in_use =
        |p: &String| location_of(p).is_some_and(|location| cx.locations.contains(location));
    // Stable: the order of the bindings decides among equals.
    patterns.sort_by_key(|p| !in_use(p));
    let either_location = patterns.iter().filter(|p| in_use(p)).count() > 1;
    let pattern = patterns.remove(0);
    let singular = leaf_of(&pattern);
    Some(Resource {
        pattern,
        others: patterns,
        singular,
        services: vec![cx.service.to_owned()],
        target: None,
        either_location,
    })
}

/// The path template of an HTTP binding, whatever its verb.
fn binding_path(binding: &DynamicMessage) -> Option<String> {
    ["get", "put", "post", "delete", "patch"]
        .iter()
        .filter(|verb| binding.has_field_by_name(verb))
        .find_map(|verb| binding.get_field_by_name(verb)?.as_str().map(str::to_owned))
}

/// The name pattern a binding's template gives the path field `field`.
fn binding_pattern(binding: &DynamicMessage, field: &str) -> Option<String> {
    let path = binding_path(binding)?;
    let template = path
        .split_once(&format!("{{{field}="))?
        .1
        .split_once('}')?
        .0;
    pattern_of_template(template)
}

/// The location part of a name pattern or a path template under a project,
/// `projects/{project}/zones/{zone}/...`: `zone` or `region`.
fn location_of(pattern: &str) -> Option<&'static str> {
    match pattern.split('/').nth(2)? {
        "zones" => Some("zone"),
        "regions" => Some("region"),
        _ => None,
    }
}

/// Where the operations of `services` are: the locations in the paths of
/// their methods answering with one, which names its operation there. The
/// SDK's regional services aren't these: a service with a host per region,
/// such as pvs, may have zonal resources.
fn operation_locations(
    pool: &DescriptorPool,
    services: &[prost_reflect::ServiceDescriptor],
) -> BTreeSet<&'static str> {
    services
        .iter()
        .flat_map(|s| s.methods())
        .filter(|m| operation_result(pool, m).is_some())
        .filter_map(|m| {
            let rule = message_extension(pool, &m.options(), "google.api.http")?;
            let path = binding_path(&rule)?;
            // `/{version}/projects/...`, or `/{version}/{parent=projects/...}`.
            let start = path.find("projects/")?;
            location_of(&path[start..])
        })
        .collect()
}

/// `projects/*/zones/*` as `projects/{project}/zones/{zone}`; `None` for a
/// template that isn't collections each followed by one `*`.
fn pattern_of_template(template: &str) -> Option<String> {
    let segments: Vec<&str> = template.split('/').collect();
    if !segments.len().is_multiple_of(2) {
        return None;
    }
    let mut out = Vec::new();
    for pair in segments.chunks(2) {
        let (collection, star) = (pair[0], pair[1]);
        let literal = !collection.is_empty()
            && collection
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || b == b'_');
        if !literal || star != "*" {
            return None;
        }
        out.push(collection.to_owned());
        out.push(format!("{{{}}}", singular(collection).to_snake_case()));
    }
    Some(out.join("/"))
}

/// The message an operation's result is, for a method answering with an
/// operation.
pub(crate) fn operation_result(
    pool: &DescriptorPool,
    m: &MethodDescriptor,
) -> Option<MessageDescriptor> {
    let info = message_extension(pool, &m.options(), "google.longrunning.operation_info")?;
    let name = info
        .get_field_by_name("response_type")?
        .as_str()?
        .to_owned();
    let name = if name.contains('.') {
        name
    } else {
        format!("{}.{name}", m.parent_file().package_name())
    };
    pool.get_message_by_name(&name)
}

/// The variables of a name pattern, in order: `projects/{project}/zones/{zone}`
/// has `project` and `zone`.
fn variables(pattern: &str) -> Vec<String> {
    pattern
        .split('/')
        .filter_map(|s| s.strip_prefix('{').and_then(|s| s.strip_suffix('}')))
        .map(str::to_owned)
        .collect()
}

/// The pattern of the parent of a resource with `pattern`: without its last
/// collection and id.
fn parent_pattern(pattern: &str) -> String {
    let segments: Vec<&str> = pattern.split('/').collect();
    segments[..segments.len().saturating_sub(2)].join("/")
}

const KEYWORDS: &[&str] = &[
    "abstract", "as", "async", "await", "become", "box", "break", "const", "continue", "crate",
    "do", "dyn", "else", "enum", "extern", "false", "final", "fn", "for", "gen", "if", "impl",
    "in", "let", "loop", "macro", "match", "mod", "move", "mut", "override", "priv", "pub", "ref",
    "return", "self", "static", "struct", "super", "trait", "true", "try", "type", "typeof",
    "unsafe", "unsized", "use", "virtual", "where", "while", "yield",
];

/// A Rust field name: `size_gib`, or `r#type` for a keyword.
fn ident(name: &str) -> String {
    let snake = name.to_snake_case();
    if KEYWORDS.contains(&snake.as_str()) {
        format!("r#{snake}")
    } else {
        snake
    }
}

/// The clap id of an argument: its field name without `r#`.
fn arg_id(ident: &str) -> &str {
    ident.trim_start_matches("r#")
}

/// The singular of a map's or a list's field name, for its repeatable
/// flag: `tags` is `tag`, `addresses` is `address`, `policies` is `policy`.
fn singular(name: &str) -> String {
    if let Some(stem) = name.strip_suffix("ies").filter(|s| !s.is_empty()) {
        return format!("{stem}y");
    }
    if let Some(stem) = name.strip_suffix("es") {
        if ["s", "x", "z", "ch", "sh"]
            .iter()
            .any(|end| stem.ends_with(end))
        {
            return stem.to_owned();
        }
    }
    if name.ends_with("ss") || name.ends_with("us") {
        return name.to_owned();
    }
    name.strip_suffix('s')
        .filter(|s| !s.is_empty())
        .unwrap_or(name)
        .to_owned()
}

/// How a field's value comes from the command line.
#[derive(Clone)]
enum Kind2 {
    /// A number or a string, as its Rust type.
    Scalar(&'static str),
    Bool,
    /// An enum, by the Rust path of its type and its values' names.
    Enum(String, Vec<String>),
    /// `map<string, string>`, as `--{singular} KEY=VALUE`.
    Map,
    /// A repeated scalar, enum or resource name, as `--{singular} VALUE`,
    /// repeated.
    List(Elem),
    /// A resource name, from its id or whole name.
    Reference(Resource),
    /// `google.protobuf.Duration`, as `30s`, `2m`, `1m30s` or `7d`.
    Duration,
    /// `google.protobuf.Timestamp`, as RFC 3339.
    Timestamp,
    /// A number, a string, a boolean or an enum with explicit presence
    /// (proto3 `optional`): set, or unset.
    Optional(Box<Kind2>),
    /// A nested message: `--{field} KEY=VALUE,...` and `--{field}-json`.
    Message(Nested),
    /// A repeated nested message: `--{singular} KEY=VALUE,...`, repeated,
    /// and `--{field}-json`.
    Messages(Nested),
    /// `bytes`, as `--{field}-file PATH`: the file's content, byte for byte.
    Bytes,
}

impl Kind2 {
    /// Whether it is `bytes`, with explicit presence or without.
    fn is_bytes(&self) -> bool {
        match self {
            Kind2::Bytes => true,
            Kind2::Optional(inner) => inner.is_bytes(),
            _ => false,
        }
    }
}

/// An element of a repeated scalar field.
#[derive(Clone)]
enum Elem {
    Scalar(&'static str),
    Enum(String, Vec<String>),
    Reference(Resource),
}

/// A nested message's flags: the keys of its `KEY=VALUE,...` form, and its
/// JSON form, which every message field has.
#[derive(Clone)]
struct Nested {
    /// The message's full name, by which the JSON flag checks its value.
    full_name: String,
    /// The message's Rust type.
    rust: String,
    /// The keys, in field order.
    keys: Vec<Key>,
    /// The fields only the JSON form sets: messages, lists and maps.
    json_only: Vec<String>,
    /// The function parsing the `KEY=VALUE,...` form, when there is one:
    /// when a field can be a key and none that can't is required.
    parser: Option<String>,
    /// The parser of a field `commands.toml` lists under `[[partial]]`: its
    /// name and its code, which checks no key is required.
    partial: Option<(String, String)>,
    /// Whether it is a well-known type, such as a struct, whose JSON is a
    /// form of its own rather than an object of its fields.
    well_known: bool,
    /// The message's one field, when that is a repeated scalar: the
    /// message is set by that field's repeatable flag.
    flat: Option<Flat>,
}

/// The one field of a single-list message (`BasicRecordData.values`),
/// which the message's field takes as its own repeatable flag.
#[derive(Clone)]
struct Flat {
    /// The field's name, whose singular is the flag.
    name: String,
    /// The field's Rust name.
    ident: String,
    elem: Elem,
    /// The field's comment as the proto has it, which is the flag's help.
    comment: String,
    /// Whether the API keeps the list unordered.
    unordered: bool,
    /// Whether the message has fields besides it (output only ones), which
    /// the request leaves at their defaults.
    others: bool,
}

/// One key of a nested message's `KEY=VALUE,...` form.
#[derive(Clone)]
struct Key {
    /// The field's name, which is the key.
    name: String,
    /// The field's Rust name.
    ident: String,
    kind: Kind2,
    required: bool,
    /// The field's comment.
    comment: String,
}

/// The Rust type of a number or a string.
fn scalar_type(kind: &Kind) -> Option<&'static str> {
    Some(match kind {
        Kind::String => "String",
        Kind::Int32 | Kind::Sint32 | Kind::Sfixed32 => "i32",
        Kind::Int64 | Kind::Sint64 | Kind::Sfixed64 => "i64",
        Kind::Uint32 | Kind::Fixed32 => "u32",
        Kind::Uint64 | Kind::Fixed64 => "u64",
        Kind::Float => "f32",
        Kind::Double => "f64",
        _ => return None,
    })
}

/// The Rust path of a type of package `package` in the SDK: its package's
/// module, then its path there.
fn sdk_type(package: &str, full_name: &str) -> Result<String, String> {
    if package == "google.protobuf" {
        let name = full_name.rsplit('.').next().unwrap_or_default();
        return Ok(format!("::origincloud_core::protobuf::{name}"));
    }
    if !package.starts_with("origincloud.") {
        return Err(format!(
            "{full_name} is in the package {package}, which the SDK has no module for"
        ));
    }
    Ok(format!(
        "{}::{}",
        sdk_module(package),
        rust_type_path(package, full_name)
    ))
}

fn enum_kind(e: &prost_reflect::EnumDescriptor) -> Result<(String, Vec<String>), String> {
    let values = e
        .values()
        .filter(|v| v.number() != 0)
        .map(|v| v.name().to_owned())
        .collect();
    Ok((sdk_type(e.package_name(), e.full_name())?, values))
}

/// The expression taking a `bytes` field out of `response`: a field with
/// explicit presence is an `Option` in the SDK.
fn taken(field: &FieldDescriptor) -> String {
    let name = ident(field.name());
    if field.supports_presence() {
        format!("response.{name}.take().unwrap_or_default()")
    } else {
        format!("::std::mem::take(&mut response.{name})")
    }
}

/// `kind`, an enum offering only the values `commands.toml`'s `enum_values`
/// names for the field at `path` of the method, when it names any.
fn narrowed(cx: &Cx<'_>, method: &str, path: &str, kind: Kind2) -> Result<Kind2, String> {
    let Some(offered) = cx.policy.enum_values(cx.own, method, path) else {
        return Ok(kind);
    };
    match kind {
        Kind2::Enum(enum_path, values) => {
            if let Some(unknown) = offered.iter().find(|v| !values.contains(v)) {
                return Err(format!(
                    "commands.toml's enum_values for {path} names {unknown}, which isn't a \
                     value of its enum"
                ));
            }
            Ok(Kind2::Enum(enum_path, offered.to_vec()))
        }
        Kind2::Optional(inner) => Ok(Kind2::Optional(Box::new(narrowed(
            cx, method, path, *inner,
        )?))),
        _ => Err(format!(
            "commands.toml's enum_values names {path}, which isn't an enum"
        )),
    }
}

fn kind(cx: &Cx<'_>, field: &FieldDescriptor) -> Result<Kind2, String> {
    match field.containing_oneof() {
        // A oneof's members are flags of the oneof's group: see `oneof_flags`.
        Some(oneof) if !oneof.is_synthetic() => Err(format!(
            "the field {} is in the oneof {}, which only a request's or a resource's own fields \
             can be",
            field.name(),
            oneof.name()
        )),
        // Explicit presence (proto3 `optional`).
        Some(_) => match kind_of(cx, field)? {
            k @ (Kind2::Scalar(_)
            | Kind2::Bool
            | Kind2::Enum(..)
            | Kind2::Bytes
            | Kind2::Reference(_)) => Ok(Kind2::Optional(Box::new(k))),
            // Already set or unset.
            k @ (Kind2::Duration | Kind2::Timestamp | Kind2::Message(_)) => Ok(k),
            _ => Err(format!(
                "the optional field {} is a list or a map, which isn't supported",
                field.name()
            )),
        },
        None => kind_of(cx, field),
    }
}

/// A field's kind, whatever oneof it is in.
fn kind_of(cx: &Cx<'_>, field: &FieldDescriptor) -> Result<Kind2, String> {
    // A reference to a type the API doesn't declare, such as one of a
    // package not published yet, has no pattern to complete an id with:
    // it is a string, the whole name.
    let referenced = referenced(cx, field);
    if field.is_map() {
        let Kind::Message(entry) = field.kind() else {
            return Err(format!("the map {} has no entry", field.name()));
        };
        let (k, v) = (entry.map_entry_key_field(), entry.map_entry_value_field());
        return if k.kind() == Kind::String && v.kind() == Kind::String {
            Ok(Kind2::Map)
        } else {
            Err(format!(
                "the map {} isn't map<string, string>",
                field.name()
            ))
        };
    }
    if field.is_list() {
        if let Some(r) = referenced {
            return Ok(Kind2::List(Elem::Reference(r)));
        }
        return match field.kind() {
            Kind::Message(m) => Ok(Kind2::Messages(nested(cx, &m)?)),
            Kind::Enum(e) => {
                let (path, values) = enum_kind(&e)?;
                Ok(Kind2::List(Elem::Enum(path, values)))
            }
            other => scalar_type(&other)
                .map(|t| Kind2::List(Elem::Scalar(t)))
                .ok_or_else(|| format!("the list {} is a list of {other:?}", field.name())),
        };
    }
    if let Some(r) = referenced {
        return Ok(Kind2::Reference(r));
    }
    Ok(match field.kind() {
        Kind::Bool => Kind2::Bool,
        Kind::Message(m) if m.full_name() == DURATION => Kind2::Duration,
        Kind::Message(m) if m.full_name() == TIMESTAMP => Kind2::Timestamp,
        Kind::Message(m) => Kind2::Message(nested(cx, &m)?),
        Kind::Enum(e) => {
            let (path, values) = enum_kind(&e)?;
            Kind2::Enum(path, values)
        }
        Kind::Bytes => Kind2::Bytes,
        other => Kind2::Scalar(
            scalar_type(&other)
                .ok_or_else(|| format!("the field {} is a {other:?}", field.name()))?,
        ),
    })
}

/// The kind of a nested message's field as a key of its `KEY=VALUE,...`
/// form: a number, a string, a boolean, an enum, a duration or a resource
/// name; `None` for what only its JSON form sets.
fn key_kind(cx: &Cx<'_>, field: &FieldDescriptor) -> Option<Kind2> {
    match field.containing_oneof() {
        // A oneof's members only the JSON form sets.
        Some(oneof) if !oneof.is_synthetic() => None,
        Some(_) => match key_kind_of(cx, field)? {
            k @ (Kind2::Scalar(_) | Kind2::Bool | Kind2::Enum(..)) => {
                Some(Kind2::Optional(Box::new(k)))
            }
            k @ (Kind2::Duration | Kind2::Timestamp) => Some(k),
            _ => None,
        },
        None => key_kind_of(cx, field),
    }
}

fn key_kind_of(cx: &Cx<'_>, field: &FieldDescriptor) -> Option<Kind2> {
    if field.is_list() || field.is_map() {
        return None;
    }
    if let Some(resource) = referenced(cx, field) {
        return Some(Kind2::Reference(resource));
    }
    match field.kind() {
        Kind::Bool => Some(Kind2::Bool),
        Kind::Message(m) if m.full_name() == DURATION => Some(Kind2::Duration),
        Kind::Message(m) if m.full_name() == TIMESTAMP => Some(Kind2::Timestamp),
        Kind::Message(_) => None,
        Kind::Enum(e) => enum_kind(&e).ok().map(|(p, v)| Kind2::Enum(p, v)),
        other => scalar_type(&other).map(Kind2::Scalar),
    }
}

/// A message's fields as its `KEY=VALUE,...` form sees them.
struct FieldsAsKeys {
    /// The fields that can be keys, in field order.
    keys: Vec<Key>,
    /// The fields only the JSON form sets: messages, lists and maps.
    json_only: Vec<String>,
    /// The keys the form requires.
    required: Vec<String>,
    /// Whether a field only the JSON form sets is required.
    required_json_only: bool,
}

impl FieldsAsKeys {
    /// Whether the message has a `KEY=VALUE,...` form: when a field can be
    /// a key and none that can't is required. Otherwise its JSON flag is
    /// its one flag.
    fn has_pairs_form(&self) -> bool {
        !self.keys.is_empty() && !self.required_json_only
    }
}

/// `m`'s fields as keys of its `KEY=VALUE,...` form, or as fields only its
/// JSON form sets.
fn fields_as_keys(cx: &Cx<'_>, m: &MessageDescriptor) -> FieldsAsKeys {
    let mut out = FieldsAsKeys {
        keys: Vec::new(),
        json_only: Vec::new(),
        required: Vec::new(),
        required_json_only: false,
    };
    // The well-known types (a timestamp, a struct) have no keys: their JSON
    // is their one form.
    if m.package_name().starts_with("google.") {
        return out;
    }
    for f in m.fields() {
        let fb = behaviors(cx.pool, &f);
        if fb.contains(&OUTPUT_ONLY) {
            continue;
        }
        match key_kind(cx, &f) {
            Some(kind) => {
                if fb.contains(&REQUIRED) {
                    out.required.push(f.name().to_owned());
                }
                out.keys.push(Key {
                    name: f.name().to_owned(),
                    ident: ident(f.name()),
                    kind,
                    required: fb.contains(&REQUIRED),
                    comment: docs::plain(cx.comments.leading(f.parent_file().name(), f.path())),
                });
            }
            None => {
                out.required_json_only |= fb.contains(&REQUIRED);
                out.json_only.push(f.name().to_owned());
            }
        }
    }
    out
}

/// A nested message's keys, and the function parsing its `KEY=VALUE,...`
/// form, which is added to the group's code once.
fn nested(cx: &Cx<'_>, m: &MessageDescriptor) -> Result<Nested, String> {
    let rust = sdk_type(m.package_name(), m.full_name())?;
    let fields = fields_as_keys(cx, m);
    let pairs = fields.has_pairs_form();
    let FieldsAsKeys {
        keys,
        json_only,
        required,
        ..
    } = fields;
    let parser = pairs.then(|| {
        let local = rust_type_path(m.package_name(), m.full_name())
            .replace("::", "_")
            .to_snake_case();
        format!("parse_{local}")
    });
    let mut partial = None;
    if let Some(parser) = &parser {
        let mut arms = Vec::new();
        for key in &keys {
            let (name, id) = (&key.name, &key.ident);
            let (kind, present) = match &key.kind {
                Kind2::Optional(inner) => (inner.as_ref(), true),
                other => (other, false),
            };
            let value = match kind {
                Kind2::Scalar("String") | Kind2::Reference(_) => "value.to_owned()".to_owned(),
                Kind2::Scalar(ty) => format!("key_scalar::<{ty}>({name:?}, value)?"),
                Kind2::Bool => format!("key_bool({name:?}, value)?"),
                Kind2::Duration => format!("Some(key_duration({name:?}, value)?)"),
                Kind2::Timestamp => format!("Some(key_timestamp({name:?}, value)?)"),
                Kind2::Enum(path, values) => format!(
                    "key_enum({name:?}, value, &[{}], |v| {path}::from_str_name(v).map(|e| e as i32))?",
                    values.iter().map(|v| format!("{v:?}")).collect::<Vec<_>>().join(", ")
                ),
                _ => unreachable!("a key is a scalar, an enum, a duration or a name"),
            };
            let value = if present {
                format!("Some({value})")
            } else {
                value
            };
            arms.push(format!("{name:?} => out.{id} = {value},"));
        }
        let quoted = |names: &mut dyn Iterator<Item = &String>| {
            names
                .map(|n| format!("{n:?}"))
                .collect::<Vec<_>>()
                .join(", ")
        };
        let all = quoted(&mut keys.iter().map(|k| &k.name));
        let json = quoted(&mut json_only.iter());
        let needed = quoted(&mut required.iter());
        // The same parser, named `name`, requiring the keys `needed` lists.
        let code_of = |name: &str, needed: &str| {
            format!(
                "/// A `{rust}` from its `KEY=VALUE,...` form; a key that is a field only the\n\
                 /// JSON form sets says so, naming `json_flag`.\n\
                 fn {name}(text: &str, json_flag: &str) -> ::core::result::Result<Keyed<{rust}>, String> {{\n\
                     let pairs = key_values(text)?;\n\
                     let mut out = <{rust}>::default();\n\
                     for (key, value) in &pairs {{\n\
                         let value = value.as_str();\n\
                         match key.as_str() {{\n\
                             {}\n\
                             other => return Err(unknown_key(other, &[{all}], &[{json}], json_flag)),\n\
                         }}\n\
                     }}\n\
                     required_keys(&pairs, &[{needed}])?;\n\
                     Ok(Keyed {{ value: out, given: pairs.into_iter().map(|(key, _)| key).collect() }})\n\
                 }}\n",
                arms.join("\n")
            )
        };
        partial = Some((
            format!("{parser}_partial"),
            code_of(&format!("{parser}_partial"), ""),
        ));
        let code = code_of(parser, &needed);
        cx.helpers.borrow_mut().insert(parser.clone(), code);
    }
    Ok(Nested {
        full_name: m.full_name().to_owned(),
        rust,
        keys,
        json_only,
        parser,
        partial,
        well_known: m.package_name().starts_with("google."),
        flat: flat_list(cx, m),
    })
}

/// `m`'s one field, when it has exactly one that isn't output only and that
/// is a repeated scalar, enum or resource name: such a message is no more
/// than its list, so its field is that list's repeatable flag.
fn flat_list(cx: &Cx<'_>, m: &MessageDescriptor) -> Option<Flat> {
    if m.package_name().starts_with("google.") {
        return None;
    }
    let mut fields = m
        .fields()
        .filter(|f| !behaviors(cx.pool, f).contains(&OUTPUT_ONLY));
    let f = fields.next()?;
    if fields.next().is_some() || !f.is_list() || f.is_map() || f.containing_oneof().is_some() {
        return None;
    }
    let Ok(Kind2::List(elem)) = kind_of(cx, &f) else {
        return None;
    };
    let unordered = behaviors(cx.pool, &f).contains(&UNORDERED_LIST);
    let mut comment = cx
        .comments
        .leading(f.parent_file().name(), f.path())
        .trim_end()
        .to_owned();
    if unordered {
        comment.push_str("\n\nThe API doesn't keep their order, and each must be unique.");
    }
    Some(Flat {
        name: f.name().to_owned(),
        ident: ident(f.name()),
        elem,
        comment,
        unordered,
        others: m.fields().count() > 1,
    })
}

/// The flattened list of the message `field` holds, when it is a single
/// message with a single list.
fn flat_of(cx: &Cx<'_>, field: &FieldDescriptor) -> Option<Flat> {
    match field.kind() {
        Kind::Message(m) if !field.is_list() && !field.is_map() => flat_list(cx, &m),
        _ => None,
    }
}

/// `kind`, a message field `commands.toml` lists under `[[partial]]`, with
/// the keys its message requires no longer required, and its parser the
/// one that checks none.
fn partial(cx: &Cx<'_>, kind: Kind2, field: &FieldDescriptor) -> Result<Kind2, String> {
    let Kind2::Message(mut n) = kind else {
        return Err(format!(
            "{} is [[partial]], but isn't a message with a KEY=VALUE form",
            field.full_name()
        ));
    };
    let Some((name, code)) = n.partial.take() else {
        return Err(format!(
            "{} is [[partial]], but isn't a message with a KEY=VALUE form",
            field.full_name()
        ));
    };
    cx.helpers.borrow_mut().insert(name.clone(), code);
    n.parser = Some(name);
    for key in &mut n.keys {
        key.required = false;
    }
    Ok(Kind2::Message(n))
}

/// The path of a type relative to its package's module: `Volume`, or
/// `volume::State` for one nested in a message.
pub(crate) fn rust_type_path(package: &str, full_name: &str) -> String {
    let local = full_name
        .strip_prefix(package)
        .and_then(|rest| rest.strip_prefix('.'))
        .unwrap_or(full_name);
    let parts: Vec<&str> = local.split('.').collect();
    let (last, outer) = parts.split_last().expect("a type has a name");
    let mut path: Vec<String> = outer.iter().map(|m| m.to_snake_case()).collect();
    path.push(last.to_upper_camel_case());
    path.join("::")
}

/// One flag of a command.
#[derive(Clone)]
struct Flag {
    ident: String,
    long: String,
    doc: String,
    ty: String,
    attrs: Vec<String>,
}

impl Flag {
    fn render(&self, out: &mut String) {
        let mut attrs = vec![format!("long = {:?}", self.long)];
        if self.attrs.iter().any(|a| a.starts_with("help = ")) {
            // A one-line help of its own: the doc is the long help, each
            // paragraph on one line.
            let long = self
                .doc
                .split("\n\n")
                .map(|p| p.split_whitespace().collect::<Vec<_>>().join(" "))
                .collect::<Vec<_>>()
                .join("\n\n");
            attrs.push(format!("long_help = {long:?}"));
        } else {
            out.push_str(&docs::attributes(&self.doc, "    "));
        }
        attrs.extend(self.attrs.iter().cloned());
        let _ = writeln!(
            out,
            "    #[arg({})]\n    pub {}: {},",
            attrs.join(", "),
            self.ident,
            self.ty
        );
    }
}

/// A command's flags and the statements building its request, as they are
/// gathered.
#[derive(Default)]
struct Build {
    flags: Vec<Flag>,
    /// The shared name parts, in order of first use.
    components: Vec<String>,
    /// The flags taking a whole name that gives a name part, by the part:
    /// such a part can come from one of them instead of its own flag.
    whole_names: BTreeMap<String, Vec<String>>,
    /// The name pattern each part a parent's flag sets ends, and the
    /// service it is of: `projects/{project}/regions/{region}/securityGroups/{security_group}`
    /// for `security_group`. Such a flag takes a whole name of it.
    parents: BTreeMap<String, (Vec<String>, String)>,
    /// [`root_resources`]: the shorthand parts that take a whole name of
    /// their own resource.
    roots: BTreeMap<String, String>,
    /// The part the command's own target is the id of (`key` for `--key`),
    /// once its flag is added: the name it resolves to is the variable
    /// `name`.
    target: Option<String>,
    /// Statements learning name parts from whole names given.
    learn: Vec<String>,
    /// Statements before the request.
    prelude: Vec<String>,
    /// Field initializers of the request.
    request: Vec<String>,
    /// The help of the flag of each part that is one of several parents
    /// the command takes one of ([`parent_patterns`]), by the part.
    alternatives: BTreeMap<String, String>,
    /// The parts naming the root of a name of several patterns that differ
    /// in it alone ([`alternative_roots`]), of which at most one is given.
    alternative_roots: Vec<String>,
    /// The flag field of a request field not named after it, by the
    /// field's name: a list's filter named as one of its parents
    /// (`filter_project` for `project`).
    renamed: BTreeMap<String, String>,
    /// The flags each request field is set by, for the help.
    vocabulary: BTreeMap<String, String>,
    /// The ids of the flags of an update, at least one of which is needed.
    update_ids: Vec<String>,
    /// The flags of each oneof, by its name: at most one is given.
    oneofs: Vec<(String, Vec<String>, bool)>,
}

impl Build {
    /// `resource`, a reference of the command's request, with the command's
    /// target among the parts its id is completed with: a key version
    /// beside the key, `--key-version` with `--key`.
    fn scoped(&self, resource: &Resource) -> Resource {
        Resource {
            target: self.target.clone(),
            ..resource.clone()
        }
    }

    fn add_flag(&mut self, flag: Flag) -> Result<(), String> {
        if self.flags.iter().any(|f| f.long == flag.long)
            || self
                .components
                .iter()
                .any(|c| c.to_kebab_case() == flag.long)
        {
            return Err(format!("two fields would both be the flag --{}", flag.long));
        }
        self.flags.push(flag);
        Ok(())
    }

    /// Adds the name parts of `pattern`, of `service`, but `leaf`. A part
    /// that isn't shorthand is a parent's: its flag takes a whole name of
    /// the pattern up to it, which gives the parts before it.
    fn add_components(&mut self, pattern: &str, service: &str, leaf: Option<&str>) {
        let segments: Vec<&str> = pattern.split('/').collect();
        for (i, segment) in segments.iter().enumerate() {
            let Some(var) = segment.strip_prefix('{').and_then(|s| s.strip_suffix('}')) else {
                continue;
            };
            if Some(var) == leaf {
                continue;
            }
            if !self.components.iter().any(|c| c == var) {
                self.components.push(var.to_owned());
            }
            if self.parents.contains_key(var) {
                continue;
            }
            let prefix = segments[..=i].join("/");
            if SHORTHAND.contains(&var) {
                if let Some(owner) = self.roots.get(&prefix) {
                    let owner = owner.clone();
                    self.parents.insert(var.to_owned(), (vec![prefix], owner));
                }
                continue;
            }
            for before in variables(&prefix).into_iter().filter(|v| v != var) {
                self.gives(&before, &var.to_kebab_case());
            }
            self.parents
                .insert(var.to_owned(), (vec![prefix], service.to_owned()));
        }
    }

    /// Adds what `patterns`, which differ in their `roots` alone, have in
    /// common once each is added: the roots, of which at most one is given,
    /// and each parent's flag taking a whole name of any of the patterns.
    fn add_alternative_roots(&mut self, patterns: &[&str], roots: &[String], leaf: Option<&str>) {
        for var in variables(patterns[0]).into_iter().skip(1) {
            if Some(var.as_str()) == leaf || roots.contains(&var) {
                continue;
            }
            let end = format!("{{{var}}}");
            let prefixes = patterns
                .iter()
                .filter_map(|p| p.find(&end).map(|i| p[..i + end.len()].to_owned()))
                .collect();
            if let Some(parent) = self.parents.get_mut(&var) {
                parent.0 = prefixes;
                for root in roots {
                    self.gives(root, &var.to_kebab_case());
                }
            }
        }
        // The roots' flags side by side.
        for pair in roots.windows(2) {
            if let Some(i) = self.components.iter().position(|c| *c == pair[1]) {
                let root = self.components.remove(i);
                let after = self.components.iter().position(|c| *c == pair[0]);
                self.components.insert(after.map_or(i, |a| a + 1), root);
            }
        }
        if self.alternative_roots.is_empty() {
            self.alternative_roots = roots.to_vec();
            let ids = roots.iter().map(|v| arg_id(&ident(v)).to_owned()).collect();
            self.oneofs.push(("parent".to_owned(), ids, false));
        }
    }

    /// Records that a whole name given to `--{flag}` gives the part `var`.
    fn gives(&mut self, var: &str, flag: &str) {
        let flags = self.whole_names.entry(var.to_owned()).or_default();
        if !flags.iter().any(|f| f == flag) {
            flags.push(flag.to_owned());
        }
    }

    /// Adds the name parts of the command's own target, `pattern` of
    /// `service`, but its last, `leaf`, which `flag` takes, by its id or as
    /// a whole name giving the others.
    fn add_target(&mut self, pattern: &str, service: &str, leaf: &str, flag: &str) {
        self.add_components(pattern, service, Some(leaf));
        for var in variables(pattern).into_iter().filter(|v| v != leaf) {
            self.gives(&var, flag);
        }
    }
}

/// The help of a name part's flag. The defaults of `--project`, `--zone`
/// and `--region` are the runtime's (`Context::names`), in its order: the
/// environment before the profile.
/// The name parts with a default, from the environment or the profile.
const DEFAULTED: [&str; 3] = ["project", "zone", "region"];

fn component_doc(var: &str) -> String {
    match var {
        "project" => "The project, such as `my-project-123`. `ORIGINCLOUD_PROJECT`, else the \
                      profile's `default-project`, when not given."
            .to_owned(),
        "zone" => "The zone, such as `eu-central1-az1`. `ORIGINCLOUD_ZONE`, else the profile's \
                   `default-zone`, when not given."
            .to_owned(),
        "region" => "The region, such as `eu-central1`. `ORIGINCLOUD_REGION`, else the profile's \
                     `region`, else the region of the default zone (`ORIGINCLOUD_ZONE` or \
                     `default-zone`), when not given."
            .to_owned(),
        other => format!("The `{{{other}}}` part of the resource names the command builds."),
    }
}

/// `forms` joined for help: "a", "a or b", "a, b or c".
fn join_forms(forms: Vec<String>) -> String {
    match forms.as_slice() {
        [first @ .., last] if !first.is_empty() => format!("{} or {last}", first.join(", ")),
        _ => forms.join(""),
    }
}

/// The full names of `resource`, for help: "`//…`", of any of its patterns.
fn full_forms(resource: &Resource) -> String {
    join_forms(
        resource
            .patterns()
            .iter()
            .map(|p| format!("`{}`", full_form(&resource.services[0], p)))
            .collect(),
    )
}

/// The forms of `resource`'s whole names, full then relative, for help:
/// "its full name, `//…`, or its relative name, `…`", each of any of its
/// patterns.
fn whole_forms(resource: &Resource) -> String {
    let relative = join_forms(
        resource
            .patterns()
            .iter()
            .map(|p| format!("`{p}`"))
            .collect(),
    );
    format!(
        "its full name, {}, or its relative name, {relative}",
        full_forms(resource)
    )
}

/// The help of the flag of the command's own target, of `resource`: its id,
/// completed into its first pattern with the other parts' flags, or a whole
/// name of any of its patterns.
fn target_doc(comment: &str, resource: &Resource, leaf: &str, roots: Option<&[String]>) -> String {
    let mut others: Vec<String> = variables(&resource.pattern)
        .into_iter()
        .filter(|v| v != leaf)
        .map(|v| format!("`--{}`", v.to_kebab_case()))
        .collect();
    if let Some(roots) = roots {
        let flags: Vec<String> = roots
            .iter()
            .map(|v| format!("`--{}`", v.to_kebab_case()))
            .collect();
        // In place of the first pattern's own one of them.
        if let Some(own) = others.iter_mut().find(|other| flags.contains(other)) {
            *own = join_forms(flags);
        }
    }
    let id = if others.is_empty() {
        "Its id".to_owned()
    } else {
        format!("Its id, completed with {}", others.join(" and "))
    };
    with_comment(comment, format!("{id}, or {}.", whole_forms(resource)))
}

/// Around the parents of a reference's pattern in its help, until the
/// command's flags are known (`completed_with`).
const SCOPE_OPEN: &str = "\u{2}";
const SCOPE_CLOSE: &str = "\u{3}";

/// `doc` with each of its scope markers, the parents of a reference's
/// pattern, said as the command has them: "with `--project` and `--zone`",
/// naming only the flags in `components`, the region by `--zone` when the
/// command has no `--region`; "from the profile's defaults" when it has
/// none of them.
fn completed_with(doc: &str, components: &[String]) -> String {
    let mut out = String::new();
    let mut rest = doc;
    while let Some((before, tail)) = rest.split_once(SCOPE_OPEN) {
        let (parents, after) = tail.split_once(SCOPE_CLOSE).expect("a closed marker");
        out.push_str(before);
        let has = |v: &str| components.iter().any(|c| c == v);
        let mut flags: Vec<String> = Vec::new();
        for var in parents.split(',') {
            let flag = match var {
                "region" if !has("region") && has("zone") => "zone",
                v if has(v) => v,
                _ => continue,
            };
            let flag = format!("`--{}`", flag.to_kebab_case());
            if !flags.contains(&flag) {
                flags.push(flag);
            }
        }
        if flags.is_empty() {
            out.push_str("from the profile's defaults");
        } else {
            let last = flags.pop().expect("a flag");
            let all = if flags.is_empty() {
                last
            } else {
                format!("{} and {last}", flags.join(", "))
            };
            let _ = write!(out, "with {all}");
        }
        rest = after;
    }
    out.push_str(rest);
    out
}

/// The help of a flag referring to a resource of `resource`'s type: its full
/// name, sent as given, and where the command can complete one: a catalog
/// entry (no parent) takes its id or relative name, a resource whose
/// parents are all of the command's scope its id, completed with
/// `--project`, `--zone` and `--region`.
fn reference_doc(comment: &str, resource: &Resource) -> String {
    if resource.services.len() > 1 {
        let hosts: Vec<String> = resource
            .services
            .iter()
            .map(|s| format!("`{s}.origincloudapis.eu`"))
            .collect();
        return with_comment(
            comment,
            format!(
                "Its full name, on {}, `//{{host}}/{{name}}`, such as `{}`; not a relative name or \
                 an id.",
                hosts.join(" or "),
                full_form(&resource.services[0], &resource.pattern)
            ),
        );
    }
    let forms = full_forms(resource);
    if !resource.others.is_empty() || !resource.completable() {
        return with_comment(
            comment,
            format!("Its full name, {forms}; not a relative name or an id."),
        );
    }
    let parents = variables(&resource.pattern);
    let parents = &parents[..parents.len() - 1];
    let how = if parents.is_empty() {
        format!(
            "Its id or its relative name, `{}`, or its full name, {forms}.",
            resource.pattern
        )
    } else {
        // Which of these the command has as flags is known when its flags
        // are: `completed_with` puts them in.
        format!(
            "Its id, completed {SCOPE_OPEN}{}{SCOPE_CLOSE}, or its full name, {forms}. A resource \
             of another scope takes its full name.",
            parents.join(",")
        )
    };
    with_comment(comment, how)
}

fn with_comment(comment: &str, how: String) -> String {
    if comment.is_empty() {
        how
    } else {
        format!("{comment}\n\n{how}")
    }
}

/// The runtime's check of `value`, a `&str` expression, given to `source`
/// as a reference to a resource of `resource`'s type: the name to send, or
/// an error. `reference(&[…], &["pvs"], "--volume", value)`.
fn reference_call(resource: &Resource, source: &str, value: &str) -> String {
    // An id completed with the command's target: the id the target's name
    // ends with.
    let names = match &resource.target {
        Some(var) if variables(&resource.pattern).iter().any(|v| v == var) => {
            format!("&names.with_target({var:?}, name.rsplit('/').next().unwrap_or_default())")
        }
        _ => "&names".to_owned(),
    };
    format!(
        "reference({names}, {}, {}, {source:?}, {value})",
        resource.patterns_arg(),
        resource.services_arg()
    )
}

/// The help of the flag of a parent's part, such as `--security-group` of
/// a rule: its id, completed with the parts before it, or a whole name of
/// one of `patterns`, which end with it, on `service`'s host; `roots` are
/// the parts of which one completes its id.
fn parent_doc(var: &str, patterns: &[String], roots: &[String], service: &str) -> String {
    let what = var.replace('_', " ");
    let flag = |v: &String| format!("`--{}`", v.to_kebab_case());
    let mut before: Vec<String> = variables(&patterns[0])
        .into_iter()
        .filter(|v| v != var)
        .map(|v| flag(&v))
        .collect();
    if patterns.len() > 1 {
        before[0] = join_forms(roots.iter().map(flag).collect());
    }
    let id = if before.is_empty() {
        format!("The {what}: its id")
    } else {
        format!(
            "The {what}: its id, completed with {}",
            before.join(" and ")
        )
    };
    let full = patterns
        .iter()
        .map(|p| format!("`{}`", full_form(service, p)))
        .collect();
    let relative = patterns.iter().map(|p| format!("`{p}`")).collect();
    format!(
        "{id}, or its full name, {}, or its relative name, {}.",
        join_forms(full),
        join_forms(relative)
    )
}

/// The help of a shorthand part that is a resource of its own at the root
/// of the pattern, `pattern`, of `service`: [`component_doc`]'s, with the
/// whole names it takes as well.
fn root_doc(var: &str, pattern: &str, service: &str) -> String {
    let forms = format!(
        "Its id, or its full name, `{}`, or its relative name, `{pattern}`.",
        full_form(service, pattern)
    );
    match component_doc(var).split_once(". ") {
        // The example, the forms, then where it comes from when not given.
        Some((example, defaults)) => format!("{example}. {forms} {defaults}"),
        None => format!("The {}. {forms}", var.replace('_', " ")),
    }
}

/// The help of the flag of `var`, one of the roots of which at most one is
/// given; `resource` is its pattern and service, when the API declares it.
fn alternative_root_doc(var: &str, resource: Option<&(Vec<String>, String)>, b: &Build) -> String {
    let flag = |v: &String| format!("`--{}`", v.to_kebab_case());
    let others = b
        .alternative_roots
        .iter()
        .filter(|v| *v != var)
        .map(flag)
        .collect();
    let mut whole: Vec<String> = Vec::new();
    for root in &b.alternative_roots {
        for f in b.whole_names.get(root).into_iter().flatten() {
            let f = flag(f);
            if !whole.contains(&f) {
                whole.push(f);
            }
        }
    }
    let forms = resource
        .map(|(patterns, service)| {
            format!(
                ", or its full name, `{}`, or its relative name, `{}`",
                full_form(service, &patterns[0]),
                patterns[0]
            )
        })
        .unwrap_or_default();
    format!(
        "The {}: its id{forms}. Give this or {}, unless {} is given a whole name, which has it.",
        var.replace('_', " "),
        join_forms(others),
        join_forms(whole)
    )
}

/// The patterns of the parents `request`'s `parent` may name, when the
/// command takes one flag per parent: its resource has several patterns,
/// and every parent is a resource at the root, `{collection}/{id}`. A
/// pattern at the root itself (`roles/{role}`) has no parent. `None` for
/// any other parent, which takes the first pattern's.
fn parent_patterns(cx: &Cx<'_>, request: &MessageDescriptor) -> Option<Vec<String>> {
    let field = request.get_field_by_name("parent")?;
    let (t, child) = reference(cx.pool, &field)?;
    let resource = cx.resources.get(&t).filter(|_| child)?;
    root_parents(&resource.patterns())
}

/// [`parent_patterns`] of a resource with `patterns`.
fn root_parents(patterns: &[&str]) -> Option<Vec<String>> {
    if patterns.len() < 2 {
        return None;
    }
    let mut parents: Vec<String> = Vec::new();
    for parent in patterns.iter().map(|p| parent_pattern(p)) {
        if parent.is_empty() || parents.contains(&parent) {
            continue;
        }
        if parent.split('/').count() != 2 || variables(&parent).len() != 1 {
            return None;
        }
        parents.push(parent);
    }
    (!parents.is_empty()).then_some(parents)
}

/// Adds the flags of `patterns`, the parents of which one is given, of
/// `service`, in a group of which one is required when `required`, and
/// returns their parts.
fn alternative_parents(
    b: &mut Build,
    patterns: &[String],
    service: &str,
    required: bool,
) -> Vec<String> {
    let vars: Vec<String> = patterns.iter().map(|p| leaf_of(p)).collect();
    for pattern in patterns {
        b.add_components(pattern, service, None);
    }
    for (var, pattern) in vars.iter().zip(patterns) {
        // The service the part's whole names are of: its own, when it is a
        // resource of the API.
        let owner = b.parents.get(var).map_or(service, |(_, owner)| owner);
        let others: Vec<String> = vars
            .iter()
            .filter(|v| *v != var)
            .map(|v| format!("`--{}`", v.to_kebab_case()))
            .collect();
        let choice = match (others.is_empty(), required) {
            (true, _) => String::new(),
            (false, true) => format!(" Give this or {}.", join_forms(others)),
            (false, false) => format!(" Give this, {}, or neither.", join_forms(others)),
        };
        let doc = format!(
            "The parent {}: its id, or its full name, `{}`, or its relative name, `{pattern}`.{choice}",
            var.replace('_', " "),
            full_form(owner, pattern)
        );
        b.alternatives.insert(var.clone(), doc);
    }
    let ids = vars.iter().map(|v| arg_id(&ident(v)).to_owned()).collect();
    b.oneofs.push(("parent".to_owned(), ids, required));
    vars
}

/// The root parts of `patterns` that differ in the resource at their root
/// alone, `{collection}/{id}`, with the same segments after it:
/// `organization` and `project` of a service account's. `None` for any
/// other patterns.
fn alternative_roots(patterns: &[&str]) -> Option<Vec<String>> {
    if patterns.len() < 2 {
        return None;
    }
    let mut roots: Vec<String> = Vec::new();
    let mut rest = None;
    for pattern in patterns {
        let (_, after) = pattern.split_once('/')?;
        let (id, after) = after.split_once('/')?;
        let root = id.strip_prefix('{')?.strip_suffix('}')?.to_owned();
        if roots.contains(&root) || *rest.get_or_insert(after) != after {
            return None;
        }
        roots.push(root);
    }
    Some(roots)
}

/// The patterns of the parents of `resource`'s patterns, each once.
fn parents_of(resource: &Resource) -> Vec<String> {
    let mut out: Vec<String> = Vec::new();
    for parent in resource.patterns().into_iter().map(parent_pattern) {
        if !parent.is_empty() && !out.contains(&parent) {
            out.push(parent);
        }
    }
    out
}

fn leaf_of(pattern: &str) -> String {
    variables(pattern).pop().unwrap_or_default()
}

/// A one-way field a command sets: the flag, and what the table says.
struct OneWayUse {
    ident: String,
    long: String,
    /// Whether the flag's value is an `Option`, given or not.
    optional: bool,
    verb: String,
    consequence: String,
}

fn command(cx: &Cx<'_>, m: &MethodDescriptor) -> Result<Command, String> {
    if m.is_client_streaming() || m.is_server_streaming() {
        return Err("streaming methods aren't supported".to_owned());
    }
    if m.output().full_name() == HTTP_BODY {
        return Err(format!(
            "it answers with a file ({HTTP_BODY}), which no command can print yet"
        ));
    }
    let request = m.input();
    let result = operation_result(cx.pool, m);
    // Only the operation methods answer with an operation they didn't
    // start, which they print as it is.
    if m.output().full_name() == OPERATION && result.is_none() && cx.host.is_none() {
        return Err("it answers with an operation but names no response_type".to_owned());
    }
    // Answering with the operation as it is after waiting up to `timeout`:
    // called again until it is done, unless `--timeout` is given.
    let waits = cx.host.is_some()
        && m.output().full_name() == OPERATION
        && result.is_none()
        && request
            .get_field_by_name("timeout")
            .is_some_and(|f| matches!(f.kind(), Kind::Message(ref k) if k.full_name() == DURATION));
    let client = client_name(m.parent_service());
    let destructive = m.name().starts_with("Delete");
    // A method every call of which can't be undone, as a delete can't: its
    // command needs `--yes` whatever its flags.
    let whole_one_way = cx.policy.one_way_method(cx.own, m.name());
    let update = request
        .get_field_by_name("update_mask")
        .is_some_and(|f| matches!(f.kind(), Kind::Message(ref k) if k.full_name() == FIELD_MASK));
    let paging = request.get_field_by_name("page_token").is_some();
    let response = m.output();
    let list = paging.then(|| list_field(&response)).flatten();
    let excluded = |path: &str| cx.policy.excluded(cx.own, m.name(), path);
    let file = m.parent_file();
    let file = file.name();
    let comment = |field: &FieldDescriptor| {
        let mut text = cx
            .comments
            .leading(field.parent_message().parent_file().name(), field.path())
            .trim_end()
            .to_owned();
        if behaviors(cx.pool, field).contains(&UNORDERED_LIST) {
            text.push_str("\n\nThe API doesn't keep their order, and each must be unique.");
        }
        text
    };

    let mut b = Build {
        roots: root_resources(&cx.resources),
        ..Build::default()
    };
    // The kind of resource the command acts on, and the expression of its
    // name, for a refusal.
    let mut target: Option<(String, String)> = None;
    let mut body_updates: Option<Vec<String>> = None;
    let mut one_way: Vec<OneWayUse> = Vec::new();
    let mut precondition_hint: Option<String> = None;
    // The help of the fields of a time window, whose flags are made once
    // all of them are known.
    let mut window_docs: BTreeMap<String, String> = BTreeMap::new();
    // The parent pattern of a list that pages through every zone.
    let mut zonal_parent: Option<String> = None;

    // A list's filter by what is also one of the parents it takes, such as
    // `project`, is named apart from the parent's flag.
    let parents = parent_patterns(cx, &request);
    if list.is_some() {
        for var in parents.iter().flatten().map(|p| leaf_of(p)) {
            if request.get_field_by_name(&var).is_some() {
                b.renamed.insert(var.clone(), format!("filter_{var}"));
            }
        }
    }

    // A first pass for the vocabulary of the help: which flag sets which
    // field. A field of the resource the command has no flag for, as the
    // second pass decides, is left to be named as the JSON it prints names
    // it: an output-only one, such as a generated key, a create's own
    // name, and an update's immutable fields.
    for field in request.fields() {
        if excluded(field.name()) {
            continue;
        }
        if let Some(body) = body_message(cx, &field) {
            for f in body.fields() {
                let fb = behaviors(cx.pool, &f);
                if excluded(&format!("{}.{}", field.name(), f.name()))
                    || fb.contains(&OUTPUT_ONLY)
                    || (update && fb.contains(&IMMUTABLE))
                {
                    continue;
                }
                if fb.contains(&IDENTIFIER) {
                    // An update's resource flag, `--volume`.
                    if let Some(r) = resource_of(cx, &body).filter(|_| update) {
                        b.vocabulary
                            .insert(f.name().to_owned(), leaf_of(&r.pattern).to_kebab_case());
                    }
                    continue;
                }
                b.vocabulary.insert(f.name().to_owned(), flag_name(cx, &f));
            }
        } else if field.name() == "name" {
            if let Some(r) = named_resource(cx, m, &field) {
                b.vocabulary
                    .insert("name".to_owned(), leaf_of(&r.pattern).to_kebab_case());
            }
        } else if cx.policy.read_from_file(cx.own, m.name(), field.name()) {
            b.vocabulary
                .insert(field.name().to_owned(), file_long(&field));
        } else if let Some(entry) = cx.policy.bytes_in(cx.own, m.name(), field.name()) {
            b.vocabulary
                .insert(field.name().to_owned(), entry.flag.clone());
        } else if let Some(entry) = cx.policy.bytes_arg(cx.own, m.name(), field.name()) {
            b.vocabulary
                .insert(field.name().to_owned(), entry.flag.clone());
        } else if field.name() == "parent" && cx.policy.project_flag(cx.own, m.name(), "parent") {
            b.vocabulary
                .insert("parent".to_owned(), "project".to_owned());
        } else if field.name() != "parent" && field.name() != "update_mask" {
            let flag = match b.renamed.get(field.name()) {
                Some(renamed) => renamed.to_kebab_case(),
                None => flag_name(cx, &field),
            };
            b.vocabulary.insert(field.name().to_owned(), flag);
        }
    }
    let vocabulary = b.vocabulary.clone();
    let help = |text: &str| {
        docs::help(
            text,
            &Vocabulary {
                flags: &vocabulary,
                fields: &cx.fields,
            },
        )
    };

    for field in request.fields() {
        let name = field.name().to_owned();
        let fid = ident(&name);
        let required = behaviors(cx.pool, &field).contains(&REQUIRED);

        // A oneof's members, at its first, whichever of them are excluded.
        if let Some(oneof) = field.containing_oneof().filter(|o| !o.is_synthetic()) {
            if oneof
                .fields()
                .next()
                .is_some_and(|first| first.number() == field.number())
            {
                let members: Vec<FieldDescriptor> =
                    oneof.fields().filter(|m| !excluded(m.name())).collect();
                let docs: Vec<String> = members.iter().map(|m| help(&comment(m))).collect();
                if !members.is_empty() {
                    let var = oneof_flags(cx, &mut b, &oneof, &members, &docs, None)?;
                    b.request.push(init(&ident(oneof.name()), &var));
                }
            }
            continue;
        }

        if (name == "update_mask" && update) || excluded(&name) {
            continue;
        }

        if let Some(w) = cx.policy.window(cx.own, m.name()) {
            if [&w.start, &w.end, &w.period].contains(&&name) {
                window_docs.insert(name.clone(), help(&comment(&field)));
                continue;
            }
        }

        if let Some(body) = body_message(cx, &field) {
            let resource = resource_of(cx, &body)
                .ok_or_else(|| format!("{} declares no resource", body.full_name()))?;
            let body_ty = format!(
                "{}::{}",
                cx.sdk,
                rust_type_path(cx.package, body.full_name())
            );
            let local = ident(&name);
            let mut inits = Vec::new();
            let mut updates = Vec::new();
            for f in body.fields() {
                let path = format!("{name}.{}", f.name());
                let fb = behaviors(cx.pool, &f);
                // A oneof's members, at its first.
                if let Some(oneof) = f.containing_oneof().filter(|o| !o.is_synthetic()) {
                    if oneof
                        .fields()
                        .next()
                        .is_some_and(|first| first.number() == f.number())
                    {
                        let members: Vec<FieldDescriptor> = oneof
                            .fields()
                            .filter(|m| {
                                !excluded(&format!("{name}.{}", m.name()))
                                    && !behaviors(cx.pool, m).contains(&OUTPUT_ONLY)
                                    && !(update && behaviors(cx.pool, m).contains(&IMMUTABLE))
                            })
                            .collect();
                        let docs: Vec<String> = members.iter().map(|m| help(&comment(m))).collect();
                        if !members.is_empty() {
                            if update {
                                updates.push(oneof_flags(
                                    cx,
                                    &mut b,
                                    &oneof,
                                    &members,
                                    &docs,
                                    Some(&local),
                                )?);
                            } else {
                                let var = oneof_flags(cx, &mut b, &oneof, &members, &docs, None)?;
                                inits.push(init(&ident(oneof.name()), &var));
                            }
                        }
                    }
                    continue;
                }
                if fb.contains(&OUTPUT_ONLY) || excluded(&path) {
                    continue;
                }
                if fb.contains(&IDENTIFIER) {
                    if !update {
                        continue;
                    }
                    let leaf = leaf_of(&resource.pattern);
                    let what = resource.singular.to_snake_case().replace('_', " ");
                    let expr =
                        leaf_name(&mut b, &resource, &leaf, &format!("The {what} to change."))?;
                    b.prelude.push(format!("let name = {expr};"));
                    target = Some((resource.singular.clone(), "name".to_owned()));
                    inits.push(format!("{}: name.clone()", ident(f.name())));
                    continue;
                }
                if update && fb.contains(&IMMUTABLE) {
                    continue;
                }
                let k = narrowed(cx, m.name(), &path, kind(cx, &f)?)?;
                let field_required = !update && fb.contains(&REQUIRED);
                let unordered = fb.contains(&UNORDERED_LIST);
                if update {
                    updates.push(update_field(
                        &mut b,
                        &f,
                        &k,
                        &local,
                        fb.contains(&REQUIRED),
                        unordered,
                        &help(&comment(&f)),
                    )?);
                } else {
                    let expr = value(
                        &mut b,
                        &f,
                        &k,
                        field_required,
                        unordered,
                        &help(&comment(&f)),
                    )?;
                    inits.push(init(&ident(f.name()), &expr));
                    shortcut_flags(cx, &mut b, m.name(), &path, &f, &ident(f.name()), &comment)?;
                    config_block_flags(cx, &mut b, m.name(), &path, &f, &ident(f.name()))?;
                }
                if let Some(entry) = cx.policy.one_way(cx.own, m.name(), &path) {
                    one_way.push(one_way_use(
                        &mut b,
                        &f,
                        &k,
                        update || !field_required,
                        entry,
                    )?);
                }
            }
            let mut literal = inits.clone();
            if inits.len() < struct_fields(&body) {
                // `{ ..Default::default() }` when no field comes before it.
                literal.push("..::core::default::Default::default()".to_owned());
            }
            let binding = if update { "let mut" } else { "let" };
            b.prelude.push(format!(
                "{binding} {local} = {body_ty} {{ {} }};",
                literal.join(", ")
            ));
            b.request.push(format!("{fid}: Some({local})"));
            body_updates = Some(updates);
            continue;
        }

        // One flag per parent the resource may have, of which one is given.
        if let Some(patterns) = parents.as_ref().filter(|_| name == "parent") {
            let service = reference(cx.pool, &field)
                .and_then(|(t, _)| cx.resources.get(&t))
                .map(|r| r.services[0].clone())
                .ok_or("a parent without its resource")?;
            let vars = alternative_parents(&mut b, patterns, &service, required);
            let mut branches = Vec::new();
            for (i, (var, pattern)) in vars.iter().zip(patterns).enumerate() {
                let compose = format!("names.name({pattern:?})?");
                branches.push(if required && i + 1 == vars.len() {
                    format!("{{ {compose} }}")
                } else {
                    format!("if args.{}.is_some() {{ {compose} }}", ident(var))
                });
            }
            if !required {
                branches.push("{ String::new() }".to_owned());
            }
            b.prelude
                .push(format!("let {fid} = {};", branches.join(" else ")));
            // A one-way method acting on its parent's children names it in
            // its refusal.
            if whole_one_way.is_some() && target.is_none() {
                target = Some(("parent".to_owned(), format!("request.{fid}")));
            }
            b.request.push(fid);
            continue;
        }

        // A reference to a type the API doesn't declare, such as one of a
        // package not published yet, is a string flag taking the whole name,
        // as in a request's body; a parent can't be, it has no pattern.
        let referenced = match reference(cx.pool, &field) {
            Some((t, child)) => match cx.resources.get(&t) {
                Some(resource) if child => Some((resource.clone(), child)),
                Some(_) => referenced(cx, &field).map(|r| (r, child)),
                None if child => {
                    return Err(format!("{name} is a child of the unknown type {t}"));
                }
                None => None,
            },
            None => None,
        };
        if name == "parent" && cx.policy.project_flag(cx.own, m.name(), &name) {
            // The project the command acts in, as every command takes it.
            b.add_components("projects/{project}", "resourcemanager", None);
            b.prelude.push(format!(
                "let {fid} = names.name(\"projects/{{project}}\")?;"
            ));
            b.request.push(fid);
            continue;
        }
        if let Some((resource, child)) = referenced {
            if child {
                let pattern = parent_pattern(&resource.pattern);
                if pattern.is_empty() {
                    continue;
                }
                let parents = parents_of(&resource);
                let parents: Vec<&str> = parents.iter().map(String::as_str).collect();
                if let Some(roots) = alternative_roots(&parents) {
                    for parent in &parents {
                        b.add_components(parent, &resource.services[0], None);
                    }
                    b.add_alternative_roots(&parents, &roots, None);
                    if whole_one_way.is_some() && target.is_none() {
                        target = Some((leaf_of(&pattern), format!("request.{fid}")));
                    }
                    b.prelude
                        .push(format!("let {fid} = names.name_any(&{parents:?})?;"));
                    b.request.push(fid);
                    continue;
                }
                b.add_components(&pattern, &resource.services[0], None);
                if list.is_some() && variables(&pattern).iter().any(|v| v == "zone") {
                    // Set per zone, once the zones are known.
                    zonal_parent = Some(pattern);
                    b.request.push(format!("{fid}: String::new()"));
                } else {
                    // A one-way method acting on its children, such as a
                    // batch of a zone's record sets, names the parent in its
                    // refusal.
                    if whole_one_way.is_some() && target.is_none() {
                        target = Some((leaf_of(&pattern), format!("request.{fid}")));
                    }
                    b.prelude
                        .push(format!("let {fid} = names.name({pattern:?})?;"));
                    b.request.push(fid);
                }
                continue;
            }
            if name == "name" {
                let leaf = leaf_of(&resource.pattern);
                let expr = leaf_name(&mut b, &resource, &leaf, &help(&comment(&field)))?;
                target = Some((resource.singular.clone(), "request.name".to_owned()));
                b.prelude.push(format!("let {fid} = {expr};"));
                b.request.push(fid);
                continue;
            }
        } else if name == "name" {
            if let Some(resource) = http_resource(cx, m, &name) {
                // The field's comment describes the name as one string; the
                // flag takes it by its parts too, which its help says.
                let leaf = leaf_of(&resource.pattern);
                let what = format!("The {}.", resource.singular.replace('_', " "));
                let expr = leaf_name(&mut b, &resource, &leaf, &what)?;
                target = Some((resource.singular.clone(), "request.name".to_owned()));
                b.prelude.push(format!("let {fid} = {expr};"));
                b.request.push(fid);
                continue;
            }
        }

        let mut k = kind(cx, &field)?;
        if cx.policy.partial(cx.own, m.name(), &name) {
            k = partial(cx, k, &field)?;
        }
        let mut doc = help(&comment(&field));
        if name == "page_size" || name == "page_token" {
            doc.push_str("\n\nWithout `--page-size` or `--page-token`, every page is listed.");
            if zonal_parent.is_some() {
                doc.push_str(" Either needs `--zone`.");
            }
        }
        if name == "request_id" {
            doc.push_str(" One is generated when not given.");
        }
        let unordered = behaviors(cx.pool, &field).contains(&UNORDERED_LIST);
        let expr = if cx.policy.read_from_file(cx.own, m.name(), &name) {
            if !matches!(k, Kind2::Scalar("String")) {
                return Err(format!(
                    "{} is read from a file ([[from_file]]), but isn't a string",
                    field.full_name()
                ));
            }
            file_flag(&mut b, &field, &k, required, &doc)?
        } else if let Some(entry) = cx.policy.bytes_in(cx.own, m.name(), &name) {
            bytes_in_flag(&mut b, &field, &k, required, entry, &doc)?
        } else if let Some(entry) = cx.policy.bytes_arg(cx.own, m.name(), &name) {
            precondition_hint = Some(entry.precondition_hint.clone());
            bytes_arg_flags(&mut b, &field, &k, entry, &doc)?
        } else if let Some(default) = cx.policy.default_value(cx.own, m.name(), &name) {
            if !matches!(k, Kind2::Enum(..)) {
                return Err(format!(
                    "{} has a [[default]], but isn't an enum",
                    field.full_name()
                ));
            }
            // As a required flag, whose value is always there: the default.
            let expr = value(&mut b, &field, &k, true, unordered, &doc)?;
            let flag = b
                .flags
                .iter_mut()
                .find(|f| f.ident == fid)
                .ok_or("a defaulted enum without its flag")?;
            flag.attrs.push(format!("default_value = {default:?}"));
            expr
        } else {
            value(&mut b, &field, &k, required, unordered, &doc)?
        };
        if name == "timeout" && waits {
            // The flag is a deadline of the command's: each call waits a
            // minute at most, as the API allows, and the command calls again
            // until the operation is done or the deadline passes.
            if let Some(flag) = b.flags.iter_mut().find(|f| f.ident == fid) {
                flag.doc = "How long to wait for the operation, such as `30s` or `5m`. Without \
                            it, the command waits as long as the operation takes. When it passes \
                            first, the command prints the operation as it is and exits with \
                            status 1."
                    .to_owned();
            }
        }
        if let Some(renamed) = b.renamed.get(&name) {
            // The API refuses a filter by the parent it is listed under.
            let flag = b
                .flags
                .iter_mut()
                .find(|f| &f.ident == renamed)
                .ok_or_else(|| format!("{name} shares a parent's name and isn't one flag"))?;
            flag.attrs.push(format!("conflicts_with = {name:?}"));
        }
        shortcut_flags(cx, &mut b, m.name(), field.name(), &field, &fid, &comment)?;
        config_block_flags(cx, &mut b, m.name(), field.name(), &field, &fid)?;
        b.request.push(init(&fid, &expr));
        if let Some(entry) = cx.policy.one_way(cx.own, m.name(), &name) {
            one_way.push(one_way_use(&mut b, &field, &k, !required, entry)?);
        }
    }

    // A time window: its end defaults to now, its start is `--start-time` or
    // `--since`, its period is derived from its length.
    if let Some(w) = cx.policy.window(cx.own, m.name()) {
        let mut take = |field: &str| {
            window_docs.remove(field).ok_or_else(|| {
                format!(
                    "[[window]] of {} names {field}, which has no flag",
                    m.name()
                )
            })
        };
        let (start_doc, end_doc, period_doc) = (take(&w.start)?, take(&w.end)?, take(&w.period)?);
        let timestamp = |doc: String, field: &str, note: &str, mut attrs: Vec<String>| {
            attrs.splice(
                0..0,
                ["value_name = \"TIME\"", "value_parser = timestamp"].map(str::to_owned),
            );
            Flag {
                ident: ident(field),
                long: field.to_kebab_case(),
                doc: format!("{doc}{TIMESTAMP_FORMAT}{note}"),
                ty: format!("Option<{TIMESTAMP_TYPE}>"),
                attrs,
            }
        };
        b.add_flag(timestamp(
            start_doc,
            &w.start,
            " Give this or `--since`.",
            vec![
                "required_unless_present = \"since\"".to_owned(),
                "conflicts_with = \"since\"".to_owned(),
            ],
        ))?;
        b.add_flag(Flag {
            ident: "since".to_owned(),
            long: "since".to_owned(),
            doc: format!(
                "How long before the end of the window it starts, instead of `--{}`.\n\nSuch as \
                 `1h`, `30m` or `2h30m`.",
                w.start.to_kebab_case()
            ),
            ty: format!("Option<{DURATION_TYPE}>"),
            attrs: vec![
                "value_name = \"DURATION\"".to_owned(),
                "value_parser = duration".to_owned(),
            ],
        })?;
        b.add_flag(timestamp(
            end_doc,
            &w.end,
            " Now when not given.",
            Vec::new(),
        ))?;
        b.add_flag(Flag {
            ident: ident(&w.period),
            long: w.period.to_kebab_case(),
            doc: format!(
                "{period_doc}{DURATION_FORMAT} When not given, the window's length divided by \
                 60, but at least `60s`."
            ),
            ty: format!("Option<{DURATION_TYPE}>"),
            attrs: vec![
                "value_name = \"DURATION\"".to_owned(),
                "value_parser = duration".to_owned(),
            ],
        })?;
        let (start, end, period) = (ident(&w.start), ident(&w.end), ident(&w.period));
        b.prelude.push(format!(
            "let ({start}, {end}, {period}) = crate::sdk::runtime::time_window(args.{start}, \
             args.since, args.{end}, args.{period})?;"
        ));
        for field in [start, end, period] {
            b.request.push(format!("{field}: Some({field})"));
        }
    }

    // Fields at most one of which can be set: their flags are a group, as
    // a oneof's are.
    for entry in cx.policy.exclusive(cx.own, m.name()) {
        if entry.fields.len() < 2 {
            return Err(format!(
                "[[exclusive]] of {} names fewer than two fields",
                m.name()
            ));
        }
        let mut ids = Vec::new();
        let mut names = Vec::new();
        for path in &entry.fields {
            let last = path.rsplit('.').next().unwrap_or(path);
            let flag = b
                .vocabulary
                .get(last)
                .and_then(|long| b.flags.iter().find(|f| &f.long == long))
                .ok_or_else(|| {
                    format!(
                        "[[exclusive]] names {path} of {}, which has no flag",
                        m.name()
                    )
                })?;
            ids.push(arg_id(&flag.ident).to_owned());
            names.push(last.to_owned());
        }
        b.oneofs.push((names.join("_or_"), ids, false));
    }

    // The update's statements, and its mask.
    if update {
        let updates = body_updates.ok_or("an update without a resource")?;
        if b.update_ids.is_empty() {
            return Err("an update with no field to change".to_owned());
        }
        b.prelude
            .push("let mut paths: Vec<String> = Vec::new();".to_owned());
        b.prelude.extend(updates);
        b.request.push(
            "update_mask: Some(::origincloud_core::protobuf::FieldMask { paths })".to_owned(),
        );
    }
    if !one_way.is_empty() && (destructive || list.is_some()) {
        return Err("a delete or a list with one-way fields isn't supported".to_owned());
    }
    if whole_one_way.is_some() && (destructive || list.is_some() || waits || !one_way.is_empty()) {
        return Err(
            "a one-way method that is a delete, a list or an operation method, or has one-way \
             fields too, isn't supported"
                .to_owned(),
        );
    }

    let request_ty = format!("{}::{}", cx.sdk, request.name());
    let total = struct_fields(&request);
    let rest = if b.request.len() < total {
        ", ..::core::default::Default::default()"
    } else {
        ""
    };
    let variant = m.name().to_owned();
    let handler = m.name().to_snake_case();
    let args = format!("{variant}Args");
    let what = |singular: &str| singular.to_snake_case().replace('_', " ");

    // The call: the client, and the wrapper the SDK is reached through.
    let output_ty = match &result {
        Some(r) => format!("::origincloud_core::Operation<{}>", type_of(cx, r)),
        None => type_of(cx, &response),
    };
    // What a list prints its items as: their message, the view's columns,
    // the parents listed and the command creating one.
    let unpaged_list =
        items_field(&response).filter(|_| list.is_none() && m.name().starts_with("List"));
    let listed_parent = match request.get_field_by_name("parent") {
        Some(f) if f.kind() == Kind::String && !f.is_list() => "vec![request.parent.clone()]",
        _ => "Vec::new()",
    };
    let listing = |items: &str, parents: &str| -> Result<String, String> {
        let field = response
            .get_field_by_name(items.trim_start_matches("r#"))
            .ok_or_else(|| format!("its response has no field {items}"))?;
        let Kind::Message(item) = field.kind() else {
            return Err(format!("{items} of its response isn't a list of messages"));
        };
        let columns: Vec<String> = cx
            .views
            .get(item.full_name())
            .map(|v| v.iter().map(|c| format!("{c:?}")).collect())
            .unwrap_or_default();
        let create = match cx.creates.get(item.full_name()) {
            Some(command) => format!("Some({command:?})"),
            None => "None".to_owned(),
        };
        let parents = if parents == "parents" {
            parents.to_owned()
        } else {
            format!("parents: {parents}")
        };
        Ok(format!(
            "Listing {{ field: {:?}, item: Some({:?}), columns: &[{}], {parents}, create: {create} }}",
            field.json_name(),
            item.full_name(),
            columns.join(", ")
        ))
    };
    let deleted = |what_deleted: &str| format!("Ok(deleted({what_deleted:?}, &deleted_name))\n");
    let done = || -> String {
        match &target {
            Some((singular, _)) if destructive => deleted(&what(singular)),
            _ => "Ok(success())\n".to_owned(),
        }
    };

    let mut call = String::new();
    // The `bytes` fields of a plain response written to a file or standard
    // output when their flag is given: (the field, its flag, what it is).
    let mut byte_outs: Vec<(String, String, String)> = Vec::new();
    // A message of the response holding one `bytes` field, written out
    // (`bytes_out`): the message's field, its field of bytes, what they are.
    let mut payload_out: Option<(String, String, String)> = None;
    // A one-way method is refused without `--yes` before anything else,
    // before a file its flags name is claimed.
    if let Some(entry) = whole_one_way {
        let (singular, target_expr) = target
            .clone()
            .ok_or_else(|| "a one-way method without a resource name".to_owned())?;
        let _ = writeln!(
            call,
            "let confirmed = confirm::require(args.confirmation, confirm::Destructive {{ verb: {:?}, what: {:?}, target: &{target_expr}, consequence: {:?} }})?;",
            entry.verb,
            what(&singular),
            entry.consequence
        );
    }
    if destructive {
        let (singular, target_expr) = target
            .clone()
            .ok_or_else(|| "a delete without a resource name".to_owned())?;
        // A delete answering with nothing says what it deleted, by name; one
        // answering with the resource (a soft delete) prints it.
        let says_deleted = match &result {
            _ if waits => false,
            Some(r) => r.full_name() == EMPTY,
            None => list.is_none() && response.full_name() == EMPTY,
        };
        let _ = writeln!(
            call,
            "let confirmed = confirm::require(args.confirmation, confirm::Destructive {{ verb: \"delete\", what: {:?}, target: &{target_expr}, consequence: {:?} }})?;\n\
             {}\
             let client = ctx.confirmed_client(confirmed)?;\n\
             let response = call_{handler}(&client, request).await.map_err(api_error)?;",
            what(&singular),
            delete_consequence(m),
            if says_deleted {
                format!("let deleted_name = {target_expr}.clone();\n")
            } else {
                String::new()
            }
        );
    } else if !one_way.is_empty() {
        let (singular, target_expr) = target
            .clone()
            .ok_or_else(|| "a one-way change without a resource name".to_owned())?;
        call.push_str("let mut one_way: Vec<(&str, String, &str)> = Vec::new();\n");
        for u in &one_way {
            if u.optional {
                let _ = writeln!(
                    call,
                    "if let Some(value) = &args.{} {{ one_way.push(({:?}, format!(\"--{} {{value}}\"), {:?})); }}",
                    u.ident, u.verb, u.long, u.consequence
                );
            } else {
                let _ = writeln!(
                    call,
                    "one_way.push(({:?}, format!(\"--{} {{}}\", args.{}), {:?}));",
                    u.verb, u.long, u.ident, u.consequence
                );
            }
        }
        let _ = writeln!(
            call,
            "let response = if one_way.is_empty() {{\n\
                 let client = ctx.client()?;\n\
                 call_{handler}(&client, request).await\n\
             }} else {{\n\
                 let changes: Vec<&str> = one_way.iter().map(|o| o.1.as_str()).collect();\n\
                 let consequences: Vec<&str> = one_way.iter().map(|o| o.2).collect();\n\
                 let confirmed = confirm::require(args.confirmation, confirm::Destructive {{ verb: one_way[0].0, what: {:?}, target: &format!(\"{{}} ({{}})\", {target_expr}, changes.join(\", \")), consequence: &consequences.join(\" \") }})?;\n\
                 let client = ctx.confirmed_client(confirmed)?;\n\
                 call_{handler}_confirmed(&client, request).await\n\
             }}.map_err(api_error)?;",
            what(&singular)
        );
    } else if waits {
        let _ = writeln!(
            call,
            "let client = ctx.client()?;\n\
             let deadline = args.timeout.map(deadline_after).transpose()?;\n\
             let mut request = request;\n\
             let mut spinner = None;\n\
             let response = loop {{\n\
                 let started = ::std::time::Instant::now();\n\
                 if let Some(deadline) = deadline {{ request.timeout = Some(wait_for(deadline)); }}\n\
                 let response = call_{handler}(&client, request.clone()).await.map_err(api_error)?;\n\
                 if response.done || deadline.is_some_and(passed) {{ break response; }}\n\
                 if spinner.is_none() {{ spinner = Some(waiting(ctx, &response)); }}\n\
                 pace(started, deadline).await;\n\
             }};\n\
             drop(spinner);"
        );
    } else if list.is_none() {
        if unpaged_list.is_some() {
            call.push_str(&format!("let listed: Vec<String> = {listed_parent};\n"));
        }
        // A secret written to a file claims the file before the request: a
        // file that can't be written is refused while nothing has been
        // created yet.
        if let Some(entry) = cx.policy.to_file(cx.own, m.name()) {
            let ident = ident(&entry.flag.to_snake_case());
            b.flags.push(Flag {
                ident: ident.clone(),
                long: entry.flag.clone(),
                doc: entry.help.clone(),
                ty: "::std::path::PathBuf".to_owned(),
                attrs: vec![format!(
                    "value_name = {:?}",
                    entry.flag.to_snake_case().to_uppercase()
                )],
            });
            b.flags.push(Flag {
                ident: "overwrite".to_owned(),
                long: "overwrite".to_owned(),
                doc: format!(
                    "Replace the file `--{}` names when it exists, once the response is in.",
                    entry.flag
                ),
                ty: "bool".to_owned(),
                attrs: Vec::new(),
            });
            let _ = writeln!(
                call,
                "let secret_file = SecretFile::claim(&args.{ident}, args.overwrite, {:?})?;",
                entry.flag
            );
        }
        // A `bytes` field of the response, which isn't a secret written to
        // a file, is the counterpart of `--{field}-file`: `--{field}-out`
        // writes it, byte for byte, to a file or, for `-`, to standard
        // output. The file is claimed before the request, as a secret's is.
        if result.is_none() && unpaged_list.is_none() && response.full_name() != EMPTY {
            let secret = cx
                .policy
                .to_file(cx.own, m.name())
                .map(|e| e.field.as_str());
            for field in response.fields() {
                if field.kind() != Kind::Bytes
                    || field.is_list()
                    || field.is_map()
                    || Some(field.name()) == secret
                {
                    continue;
                }
                let flag = format!("{}-out", field.name().to_kebab_case());
                let ident = ident(&flag.to_snake_case());
                if b.flags.iter().any(|f| f.ident == ident) {
                    return Err(format!(
                        "the flag --{flag} of the response's {} is a flag of the request",
                        field.name()
                    ));
                }
                let what = field.name().replace('_', " ");
                b.flags.push(Flag {
                    ident: ident.clone(),
                    long: flag.clone(),
                    doc: format!(
                        "Write the response's {what}, byte for byte, to this file, or to \
                         standard output for `-`, instead of printing it in base64 with the \
                         rest of the response. The file is created readable by you alone; an \
                         existing file is refused unless `--overwrite` is given. For `-`, \
                         nothing else is printed."
                    ),
                    ty: "Option<::std::path::PathBuf>".to_owned(),
                    attrs: vec!["value_name = \"PATH\"".to_owned()],
                });
                let _ = writeln!(
                    call,
                    "let sink_{ident} = args.{ident}.as_deref().map(|path| ByteSink::claim(path, args.overwrite, {flag:?})).transpose()?;"
                );
                byte_outs.push((field.name().to_owned(), ident, what));
            }
            if !byte_outs.is_empty() {
                // One `--overwrite` covers every file the command writes.
                let mut files: Vec<String> = byte_outs
                    .iter()
                    .map(|(_, ident, _)| format!("`--{}`", ident.replace('_', "-")))
                    .collect();
                if let Some(entry) = cx.policy.to_file(cx.own, m.name()) {
                    files.insert(0, format!("`--{}`", entry.flag));
                }
                let doc = format!(
                    "Replace a file {} names when it exists, once the response is in.",
                    files.join(" or ")
                );
                match b.flags.iter_mut().find(|f| f.ident == "overwrite") {
                    Some(flag) => flag.doc = doc,
                    None => b.flags.push(Flag {
                        ident: "overwrite".to_owned(),
                        long: "overwrite".to_owned(),
                        doc,
                        ty: "bool".to_owned(),
                        attrs: Vec::new(),
                    }),
                }
            }
        }
        // A message of the response holding one `bytes` field, such as a
        // secret version's payload, is never printed: its bytes go, byte for
        // byte, to standard output or to `--{flag}`'s file, claimed before
        // the request is sent.
        if let Some(entry) = cx.policy.bytes_out(cx.own, m.name()) {
            let field = response
                .get_field_by_name(&entry.field)
                .filter(|f| only_bytes(f).is_some())
                .ok_or_else(|| {
                    format!(
                        "commands.toml's bytes_out names {}, which isn't a message of its \
                         response with one bytes field",
                        entry.field
                    )
                })?;
            if result.is_some() || unpaged_list.is_some() || response.full_name() == EMPTY {
                return Err(
                    "commands.toml's bytes_out is only for a method answering with its response"
                        .to_owned(),
                );
            }
            let flag_ident = ident(&entry.flag.to_snake_case());
            if b.flags
                .iter()
                .any(|f| f.ident == flag_ident || f.ident == "overwrite")
            {
                return Err(format!(
                    "the flag --{} of the response's {} is a flag of the request",
                    entry.flag, entry.field
                ));
            }
            b.flags.push(Flag {
                ident: flag_ident.clone(),
                long: entry.flag.clone(),
                doc: format!(
                    "Write the {what}, byte for byte, to this file instead of standard output, \
                     where it goes without this flag, and is never printed with the rest of \
                     the response. The file is created readable by you alone; an existing file \
                     is refused unless `--overwrite` is given.",
                    what = entry.what.trim_start_matches("the ")
                ),
                ty: "Option<::std::path::PathBuf>".to_owned(),
                attrs: vec!["value_name = \"PATH\"".to_owned()],
            });
            b.flags.push(Flag {
                ident: "overwrite".to_owned(),
                long: "overwrite".to_owned(),
                doc: format!(
                    "Replace the file `--{}` names when it exists, once the response is in.",
                    entry.flag
                ),
                ty: "bool".to_owned(),
                attrs: Vec::new(),
            });
            let _ = writeln!(
                call,
                "let sink = match args.{flag_ident}.as_deref() {{ Some(path) => ByteSink::claim(path, args.overwrite, {:?})?, None => ByteSink::Stdout }};",
                entry.flag
            );
            let inner = only_bytes(&field).expect("checked above");
            payload_out = Some((ident(field.name()), ident(inner.name()), entry.what.clone()));
        }
        let client = if whole_one_way.is_some() {
            "ctx.confirmed_client(confirmed)?"
        } else {
            "ctx.client()?"
        };
        let mapped = match &precondition_hint {
            Some(hint) => format!("|e| api_error_hinted(e, \"FAILED_PRECONDITION\", {hint:?})"),
            None => "api_error".to_owned(),
        };
        let _ = writeln!(
            call,
            "let client = {client};\nlet response = call_{handler}(&client, request).await.map_err({mapped})?;"
        );
    }

    // What the command prints.
    let mut tail = String::new();
    match (&result, &list) {
        _ if waits => tail.push_str("Ok(waited(&response))\n"),
        (Some(r), _) => {
            b.flags.push(Flag {
                ident: "no_wait".to_owned(),
                long: "no-wait".to_owned(),
                doc: "Print the operation as soon as the API accepts it, instead of waiting \
                      until it is done."
                    .to_owned(),
                ty: "bool".to_owned(),
                attrs: Vec::new(),
            });
            tail.push_str(
                "let mut operation = response;\nif args.no_wait { return json(operation.raw(), OPERATION); }\n",
            );
            if r.full_name() == EMPTY {
                tail.push_str("wait(ctx, &mut operation).await?;\n");
                tail.push_str(&done());
            } else {
                tail.push_str("let result = wait(ctx, &mut operation).await?;\n");
                // A secret the finished operation's result carries this
                // once is said so, beside the result.
                for entry in cx.policy.shown_once(cx.own, m.name()) {
                    let field = r
                        .get_field_by_name(&entry.field)
                        .filter(|f| f.kind() == Kind::String && !f.is_list())
                        .ok_or_else(|| {
                            format!(
                                "commands.toml's shown_once names {}, which isn't a string of \
                                 its operation's result",
                                entry.field
                            )
                        })?;
                    let _ = writeln!(
                        tail,
                        "shown_once_or(&result.{}, {:?}, {:?});",
                        ident(field.name()),
                        entry.notice,
                        entry.when_empty.as_deref().unwrap_or_default()
                    );
                }
                let _ = writeln!(tail, "json(&result, {:?})", r.full_name());
            }
        }
        (None, Some(items)) => {
            let response_ty = format!("{}::{}", cx.sdk, response.name());
            let listed = listing(items, "listed")?;
            let all = listing(items, "parents")?;
            let pages = format!(
                "let mut items = Vec::new();\n\
                 for parent in &parents {{\n\
                     let mut request = request.clone();\n\
                     request.parent = parent.clone();\n\
                     loop {{\n\
                         let page = call_{handler}(&client, request.clone()).await.map_err(api_error)?;\n\
                         items.extend(page.{items});\n\
                         if page.next_page_token.is_empty() {{ break; }}\n\
                         request.page_token = page.next_page_token;\n\
                     }}\n\
                 }}\n\
                 list_json(&{response_ty} {{ {items}: items, ..::core::default::Default::default() }}, {all})"
            );
            // A list in every zone sets the parent of each; any other pages
            // through the request as its flags made it, with a parent, other
            // filters, or neither (a top-level collection).
            match &zonal_parent {
                Some(pattern) => {
                    let _ = writeln!(
                        tail,
                        "let client = ctx.client()?;\n\
                         let paging = args.page_size.is_some() || args.page_token.is_some();\n\
                         let parents: Vec<String> = match args.zone.as_deref() {{\n\
                             Some(_) => vec![names.name({pattern:?})?],\n\
                             None => {{\n\
                                 if paging {{ anyhow::bail!(\"--page-size and --page-token list one page of one zone: they need --zone\"); }}\n\
                                 names.check_without({pattern:?}, \"zone\")?;\n\
                                 let mut parents = Vec::new();\n\
                                 for zone in zones(ctx, {service:?}).await? {{\n\
                                     parents.push(names.with_part(\"zone\", &zone).name({pattern:?})?);\n\
                                 }}\n\
                                 parents\n\
                             }}\n\
                         }};\n\
                         if paging {{\n\
                             let mut request = request;\n\
                             request.parent = parents.into_iter().next().unwrap_or_default();\n\
                             let listed = vec![request.parent.clone()];\n\
                             let page = call_{handler}(&client, request).await.map_err(api_error)?;\n\
                             return list_json(&page, {listed});\n\
                         }}\n\
                         {pages}",
                        service = cx.service
                    );
                }
                None => {
                    let _ = writeln!(
                        tail,
                        "let client = ctx.client()?;\n\
                         let listed: Vec<String> = {listed_parent};\n\
                         if args.page_size.is_some() || args.page_token.is_some() {{\n\
                             let page = call_{handler}(&client, request).await.map_err(api_error)?;\n\
                             return list_json(&page, {listed});\n\
                         }}\n\
                         let mut request = request;\n\
                         let mut items = Vec::new();\n\
                         loop {{\n\
                             let page = call_{handler}(&client, request.clone()).await.map_err(api_error)?;\n\
                             items.extend(page.{items});\n\
                             if page.next_page_token.is_empty() {{ break; }}\n\
                             request.page_token = page.next_page_token;\n\
                         }}\n\
                         list_json(&{response_ty} {{ {items}: items, ..::core::default::Default::default() }}, {listed})"
                    );
                }
            }
        }
        (None, None) if response.full_name() == EMPTY => {
            tail.push_str("let _ = response;\n");
            tail.push_str(&done());
        }
        (None, None) => match &unpaged_list {
            Some(items) => {
                let _ = writeln!(tail, "list_json(&response, {})", listing(items, "listed")?);
            }
            None => {
                // A secret shown this once is said so, beside the response.
                for entry in cx.policy.shown_once(cx.own, m.name()) {
                    let field = response
                        .get_field_by_name(&entry.field)
                        .filter(|f| f.kind() == Kind::String && !f.is_list())
                        .ok_or_else(|| {
                            format!(
                                "commands.toml's shown_once names {}, which isn't a string of \
                                 its response",
                                entry.field
                            )
                        })?;
                    let _ = writeln!(
                        tail,
                        "shown_once(&response.{}, {:?});",
                        ident(field.name()),
                        entry.notice
                    );
                }
                // A secret written to a file leaves the printed response.
                let to_file = cx.policy.to_file(cx.own, m.name());
                if to_file.is_some() || !byte_outs.is_empty() {
                    tail.push_str("let mut response = response;\n");
                }
                let named = response
                    .get_field_by_name("name")
                    .filter(|f| f.kind() == Kind::String && !f.is_list())
                    .map(|_| "&response.name")
                    .unwrap_or("\"\"");
                if let Some(entry) = to_file {
                    let field = response
                        .get_field_by_name(&entry.field)
                        .filter(|f| matches!(f.kind(), Kind::String | Kind::Bytes) && !f.is_list())
                        .ok_or_else(|| {
                            format!(
                                "commands.toml's to_file names {}, which isn't a string or \
                                 bytes of its response",
                                entry.field
                            )
                        })?;
                    let _ = if field.kind() == Kind::Bytes {
                        writeln!(
                            tail,
                            "secret_file.write_bytes(&{}, {:?}, {named})?;",
                            taken(&field),
                            entry.what
                        )
                    } else {
                        writeln!(
                            tail,
                            "secret_file.write(::std::mem::take(&mut response.{}), {:?}, {named})?;",
                            ident(field.name()),
                            entry.what
                        )
                    };
                }
                if let Some((message, bytes, what)) = &payload_out {
                    // The bytes leave the printed response either way.
                    tail.push_str("let mut response = response;\n");
                    let _ = writeln!(
                        tail,
                        "let payload = response.{message}.take().map(|p| p.{bytes}).unwrap_or_default();\n\
                         if sink.is_stdout() {{\n\
                             sink.write(&payload, {what:?}, \"\")?;\n\
                             return Ok(streamed());\n\
                         }}\n\
                         sink.write(&payload, {what:?}, \"\")?;"
                    );
                }
                if !byte_outs.is_empty() {
                    tail.push_str("let mut streamed_out = false;\n");
                }
                for (field, flag, what) in &byte_outs {
                    let _ = writeln!(
                        tail,
                        "if let Some(sink) = sink_{flag} {{\n\
                             streamed_out |= sink.is_stdout();\n\
                             sink.write(&{}, {:?}, {named})?;\n\
                         }}",
                        taken(
                            &response
                                .get_field_by_name(field)
                                .expect("a field of the response")
                        ),
                        format!("the {what}")
                    );
                }
                if !byte_outs.is_empty() {
                    tail.push_str("if streamed_out { return Ok(streamed()); }\n");
                }
                let _ = writeln!(tail, "json(&response, {:?})", response.full_name());
            }
        },
    }
    if cx.policy.to_file(cx.own, m.name()).is_some() && !tail.contains("secret_file.write") {
        return Err(
            "commands.toml's to_file is only for a method answering with its response, \
             not a list, an operation or nothing"
                .to_owned(),
        );
    }
    let shown = tail.contains("shown_once(") || tail.contains("shown_once_or(");
    if !shown && !cx.policy.shown_once(cx.own, m.name()).is_empty() {
        return Err(
            "commands.toml's shown_once is only for a method answering with its response, \
             or with an operation whose result holds the field, not a list or nothing"
                .to_owned(),
        );
    }

    if destructive || !one_way.is_empty() || whole_one_way.is_some() {
        b.flags.push(Flag {
            ident: "confirmation".to_owned(),
            long: String::new(),
            doc: String::new(),
            ty: "confirm::Confirmation".to_owned(),
            attrs: Vec::new(),
        });
    }

    // The arguments struct.
    let mut code = String::new();
    code.push_str(&docs::attributes(
        &format!("The flags of `{}`.", m.name().to_kebab_case()),
        "",
    ));
    code.push_str("#[derive(clap::Args, Debug)]\n");
    if update {
        let ids: Vec<String> = b.update_ids.iter().map(|i| format!("{i:?}")).collect();
        let _ = writeln!(
            code,
            "#[command(group(clap::ArgGroup::new(\"changes\").required(true).multiple(true).args([{}])))]",
            ids.join(", ")
        );
    }
    for (oneof, ids, required) in &b.oneofs {
        let ids: Vec<String> = ids.iter().map(|i| format!("{i:?}")).collect();
        let required = if *required { ".required(true)" } else { "" };
        let _ = writeln!(
            code,
            "#[command(group(clap::ArgGroup::new({oneof:?}){required}.multiple(false).args([{}])))]",
            ids.join(", ")
        );
    }
    let _ = writeln!(code, "pub struct {args} {{");
    for var in &b.components {
        let mut attrs = vec![format!("value_name = {:?}", var.to_uppercase())];
        let doc = if let Some(doc) = b.alternatives.get(var) {
            doc.clone()
        } else if b.alternative_roots.contains(var) {
            alternative_root_doc(var, b.parents.get(var), &b)
        } else if var == "zone" && zonal_parent.is_some() {
            "The zone to list, such as `eu-central1-az1`. Without it, every zone that offers \
             the service is listed, in catalog order; the profile's `default-zone` isn't used \
             for lists."
                .to_owned()
        } else {
            let own = match b.parents.get(var) {
                Some((pattern, service)) if SHORTHAND.contains(&var.as_str()) => {
                    root_doc(var, &pattern[0], service)
                }
                Some((patterns, service)) => {
                    parent_doc(var, patterns, &b.alternative_roots, service)
                }
                None => component_doc(var),
            };
            if DEFAULTED.contains(&var.as_str()) {
                own
            } else if let Some(flags) = b.whole_names.get(var) {
                // Only the runtime knows whether one of them is given a
                // whole name, which gives the part.
                let flags: Vec<String> = flags.iter().map(|f| format!("`--{f}`")).collect();
                format!(
                    "{own} Needed unless {} is given a whole name, which has it.",
                    flags.join(" or ")
                )
            } else {
                // Nothing else gives it: clap requires it, and the usage
                // line shows it.
                attrs.push("required = true".to_owned());
                own
            }
        };
        Flag {
            ident: ident(var),
            long: var.to_kebab_case(),
            doc,
            ty: "Option<String>".to_owned(),
            attrs,
        }
        .render(&mut code);
    }
    for flag in &b.flags {
        if flag.ident == "confirmation" {
            code.push_str(
                "    #[command(flatten)]\n    pub confirmation: confirm::Confirmation,\n",
            );
        } else {
            let mut flag = flag.clone();
            let scope: Vec<String> = b.components.iter().chain(&b.target).cloned().collect();
            flag.doc = completed_with(&flag.doc, &scope);
            flag.render(&mut code);
        }
    }
    code.push_str("}\n\n");

    // The handler.
    let used = !b.flags.is_empty() || !b.components.is_empty();
    let _ = writeln!(
        code,
        "async fn {handler}(ctx: &Context<'_>, {}: {args}) -> anyhow::Result<Box<dyn SerializableOutput>> {{",
        if used { "args" } else { "_args" }
    );
    let parts: Vec<String> = b
        .components
        .iter()
        .map(|v| format!("({v:?}, args.{}.as_deref())", ident(v)))
        .collect();
    // A parent's flag given a whole name gives the parts before it, first,
    // so that the target's whole name is checked against them.
    let mut parents: Vec<(&String, &(Vec<String>, String))> = b
        .components
        .iter()
        .filter_map(|var| Some((var, b.parents.get(var)?)))
        .collect();
    // A part's whole name is checked against those of the parts before it,
    // once they are ids.
    parents.sort_by_key(|(_, (patterns, _))| variables(&patterns[0]).len());
    let parent_parts: Vec<String> = parents
        .into_iter()
        .map(|(var, (patterns, service))| match patterns.as_slice() {
            [pattern] => format!("names.learn_part({pattern:?}, &[{service:?}], {var:?})?;"),
            _ => format!("names.learn_part_any(&{patterns:?}, &[{service:?}], {var:?})?;"),
        })
        .collect();
    b.learn.splice(0..0, parent_parts);
    let uses_names = !b.components.is_empty()
        || !b.learn.is_empty()
        || b.prelude.iter().any(|p| p.contains("reference(&names"));
    if uses_names {
        let mutable = if b.learn.is_empty() { "" } else { "mut " };
        let _ = writeln!(
            code,
            "let {mutable}names = ctx.names(&[{}]);",
            parts.join(", ")
        );
        for l in &b.learn {
            code.push_str(l);
            code.push('\n');
        }
        if !b.alternative_roots.is_empty() {
            let _ = writeln!(code, "names.one_of(&{:?})?;", b.alternative_roots);
        }
    }
    for p in &b.prelude {
        code.push_str(p);
        code.push('\n');
    }
    let _ = writeln!(
        code,
        "let request = {request_ty} {{ {}{rest} }};",
        b.request.join(", ")
    );
    code.push_str(&call);
    code.push_str(&tail);
    code.push_str("}\n\n");

    // The wrappers: the only places the SDK's method is called. A delete's,
    // and a one-way method's, takes the confirmed client; a method with
    // one-way fields has one for each client, the unconfirmed one refusing a
    // one-way change.
    let endpoint = cx.host.as_deref().unwrap_or("client.sdk()");
    let sdk_call = format!(
        "{}::{client}::new({endpoint}).{handler}(request).await",
        cx.sdk
    );
    let wrapper = |name: &str, client_ty: &str, guard: &str| {
        format!(
            "async fn {name}(client: &{client_ty}, request: {request_ty}) -> ::core::result::Result<{output_ty}, ::origincloud_core::Error> {{\n{guard}{sdk_call}\n}}\n\n"
        )
    };
    if destructive || whole_one_way.is_some() {
        code.push_str(&wrapper(&format!("call_{handler}"), "ConfirmedClient", ""));
    } else if !one_way.is_empty() {
        let mask_paths: Vec<String> = cx
            .policy
            .one_way
            .iter()
            .filter(|o| o.service == cx.own && o.method == m.name())
            .filter_map(|o| o.field.as_deref()?.split_once('.'))
            .map(|(_, p)| format!("{p:?}"))
            .collect();
        let guard = if update && !mask_paths.is_empty() {
            format!(
                "if names_any(request.update_mask.as_ref(), &[{}]) {{ return Err(::origincloud_core::Error::InvalidRequest(\"this change can't be undone: it needs --yes\".to_owned())); }}\n",
                mask_paths.join(", ")
            )
        } else {
            String::new()
        };
        code.push_str(&wrapper(&format!("call_{handler}"), "ReadClient", &guard));
        code.push_str(&wrapper(
            &format!("call_{handler}_confirmed"),
            "ConfirmedClient",
            "",
        ));
    } else {
        code.push_str(&wrapper(&format!("call_{handler}"), "ReadClient", ""));
    }

    let doc = {
        let mut text = help(cx.comments.leading(file, m.path()));
        if text.is_empty() {
            text = format!("Calls `{}`.", m.name());
        }
        if cx.host.is_some() {
            let _ = write!(
                text,
                "\n\nThe operation is one an `origin {}` command answered with, such as the one \
                 `--no-wait` prints.",
                cx.service
            );
        }
        if waits {
            text.push_str(
                " Without `--timeout`, the command waits until the operation is done; Ctrl-C \
                 stops the waiting, not the operation. It prints the operation, and exits with \
                 status 1 when the operation failed, or isn't done when `--timeout` passes.",
            );
        }
        if let Some(entry) = whole_one_way {
            let _ = write!(
                text,
                "\n\n{} It can't be undone, so it needs `--yes`.",
                entry.consequence
            );
        }
        text
    };
    Ok(Command {
        name: m.name().to_kebab_case(),
        args: format!("{variant}Args"),
        variant,
        handler,
        doc,
        code,
        lists_zones: zonal_parent.is_some(),
    })
}

/// What a delete's refusal without `--yes` says can't be undone: that the
/// resource can't be restored, unless the service restores it
/// (`Undelete{Resource}`, a soft delete), which it names.
fn delete_consequence(m: &MethodDescriptor) -> String {
    let resource = m.name().strip_prefix("Delete").unwrap_or_default();
    let undelete = format!("Undelete{resource}");
    match m.parent_service().methods().find(|u| u.name() == undelete) {
        Some(u) => format!(
            "`{}` restores it until it is purged.",
            u.name().to_kebab_case()
        ),
        None => "It can't be restored.".to_owned(),
    }
}

/// Records a one-way field the command sets, and says so in its flag's help.
fn one_way_use(
    b: &mut Build,
    field: &FieldDescriptor,
    k: &Kind2,
    optional: bool,
    entry: &crate::policy::OneWay,
) -> Result<OneWayUse, String> {
    if matches!(
        k,
        Kind2::Map | Kind2::List(_) | Kind2::Message(_) | Kind2::Messages(_)
    ) || k.is_bytes()
    {
        return Err(format!(
            "the one-way field {} is a map, a list or bytes, which isn't supported",
            field.name()
        ));
    }
    let id = ident(field.name());
    let flag = b
        .flags
        .iter_mut()
        .find(|f| f.ident == id)
        .ok_or_else(|| format!("the one-way field {} has no flag", field.name()))?;
    flag.doc.push_str(&format!(
        "\n\n{} Setting it needs `--yes`.",
        entry.consequence
    ));
    Ok(OneWayUse {
        ident: id,
        long: flag.long.clone(),
        optional,
        verb: entry.verb.clone(),
        consequence: entry.consequence.clone(),
    })
}

/// The Rust type of a method's output or an operation's result.
fn type_of(cx: &Cx<'_>, message: &MessageDescriptor) -> String {
    if message.full_name() == EMPTY {
        "::origincloud_core::protobuf::Empty".to_owned()
    } else if message.full_name() == OPERATION {
        "::origincloud_core::longrunning::Operation".to_owned()
    } else {
        format!(
            "{}::{}",
            cx.sdk,
            rust_type_path(cx.package, message.full_name())
        )
    }
}

/// A field initializer, shortened when the value is a variable of the
/// field's name.
fn init(field: &str, expr: &str) -> String {
    if field == expr {
        field.to_owned()
    } else {
        format!("{field}: {expr}")
    }
}

/// The flag of a field read from a file, `--{field}-file`, which takes a
/// path or `-` for standard input, and the expression of its value: a
/// string's (`commands.toml`'s `from_file`) is the file's text without its
/// final newline, a `bytes` field's the file's content, byte for byte.
fn file_flag(
    b: &mut Build,
    field: &FieldDescriptor,
    k: &Kind2,
    required: bool,
    doc: &str,
) -> Result<String, String> {
    let fid = file_ident(field);
    let read = if k.is_bytes() {
        "read_bytes_file"
    } else {
        "read_value_file"
    };
    let presence = matches!(k, Kind2::Optional(_));
    b.add_flag(Flag {
        ident: fid.clone(),
        long: file_long(field),
        doc: format!(
            "{doc}\n\n{}{}",
            read_from(k.is_bytes()),
            if presence {
                " Unset when not given."
            } else {
                ""
            }
        ),
        ty: if required { "String" } else { "Option<String>" }.to_owned(),
        attrs: vec!["value_name = \"PATH\"".to_owned()],
    })?;
    Ok(match (required, presence) {
        (true, false) => format!("{read}(&args.{fid})?"),
        (true, true) => format!("Some({read}(&args.{fid})?)"),
        (false, true) => format!("args.{fid}.as_deref().map({read}).transpose()?"),
        (false, false) => {
            format!("args.{fid}.as_deref().map({read}).transpose()?.unwrap_or_default()")
        }
    })
}

/// The only `bytes` field of the message `field` holds, `None` when the
/// message has other fields, or its one isn't a `bytes` field with
/// implicit presence.
fn only_bytes(field: &FieldDescriptor) -> Option<FieldDescriptor> {
    let Kind::Message(message) = field.kind() else {
        return None;
    };
    if field.is_list() || field.is_map() {
        return None;
    }
    let mut fields = message.fields();
    let (Some(inner), None) = (fields.next(), fields.next()) else {
        return None;
    };
    (inner.kind() == Kind::Bytes
        && !inner.is_list()
        && !inner.is_map()
        && !inner.supports_presence())
    .then_some(inner)
}

/// The flag of a message field holding one `bytes` field (`commands.toml`'s
/// `bytes_in`), which takes a path or `-` for standard input, and the
/// expression of the message: the file's content, byte for byte, in the
/// message's one field. The message's own flags aren't made.
fn bytes_in_flag(
    b: &mut Build,
    field: &FieldDescriptor,
    k: &Kind2,
    required: bool,
    entry: &BytesIn,
    doc: &str,
) -> Result<String, String> {
    let (Kind2::Message(nested), Some(inner)) = (k, only_bytes(field)) else {
        return Err(format!(
            "commands.toml's bytes_in names {}, which isn't a message with one bytes field",
            field.full_name()
        ));
    };
    if !required {
        return Err(format!(
            "commands.toml's bytes_in names {}, which isn't required",
            field.full_name()
        ));
    }
    let fid = ident(&entry.flag.to_snake_case());
    b.add_flag(Flag {
        ident: fid.clone(),
        long: entry.flag.clone(),
        doc: format!("{doc}\n\n{}", read_from(true)),
        ty: "String".to_owned(),
        attrs: vec![
            "value_name = \"PATH\"".to_owned(),
            "required = true".to_owned(),
        ],
    })?;
    Ok(format!(
        "Some({} {{ {}: read_bytes_file(&args.{fid})? }})",
        nested.rust,
        ident(inner.name())
    ))
}

/// The flags of a top-level `bytes` field (`commands.toml`'s `bytes_arg`):
/// `--{flag}` taking a path or `-`, `--{flag}-base64` taking the bytes as
/// base64, and `--{remove}`, which empties the field. Exactly one is given,
/// and the bytes may not be more than the entry's `max_bytes`. The
/// expression is the bytes.
fn bytes_arg_flags(
    b: &mut Build,
    field: &FieldDescriptor,
    k: &Kind2,
    entry: &BytesArg,
    doc: &str,
) -> Result<String, String> {
    if !k.is_bytes() || matches!(k, Kind2::Optional(_)) {
        return Err(format!(
            "commands.toml's bytes_arg names {}, which isn't a bytes field",
            field.full_name()
        ));
    }
    let file = ident(&entry.flag.to_snake_case());
    let base64 = format!("{file}_base64");
    let remove = ident(&entry.remove.to_snake_case());
    let others = |own: &str| {
        let ids: Vec<String> = [&file, &base64, &remove]
            .into_iter()
            .filter(|i| i.as_str() != own)
            .map(|i| format!("{:?}", arg_id(i)))
            .collect();
        ids.join(", ")
    };
    b.add_flag(Flag {
        ident: file.clone(),
        long: entry.flag.clone(),
        doc: format!(
            "{doc}\n\nRead from the file at the path, or from standard input with `-`, byte for \
             byte. Give exactly one of `--{}`, `--{}-base64` and `--{}`.",
            entry.flag, entry.flag, entry.remove
        ),
        ty: "Option<String>".to_owned(),
        attrs: vec![
            "value_name = \"PATH\"".to_owned(),
            format!("conflicts_with_all = [{}]", others(&file)),
            format!(
                "required_unless_present_any = [{}]",
                format!("{:?}, {:?}", arg_id(&base64), arg_id(&remove))
            ),
        ],
    })?;
    b.add_flag(Flag {
        ident: base64.clone(),
        long: format!("{}-base64", entry.flag),
        doc: format!(
            "The new bytes of `--{}`, as base64, at most {} bytes once decoded.",
            entry.flag, entry.max_bytes
        ),
        ty: "Option<String>".to_owned(),
        attrs: vec![
            "value_name = \"BASE64\"".to_owned(),
            format!("conflicts_with_all = [{}]", others(&base64)),
        ],
    })?;
    b.add_flag(Flag {
        ident: remove.clone(),
        long: entry.remove.clone(),
        doc: entry.remove_help.clone(),
        ty: "bool".to_owned(),
        attrs: vec![format!("conflicts_with_all = [{}]", others(&remove))],
    })?;
    Ok(format!(
        "bytes_arg_value(args.{file}.as_deref(), args.{base64}.as_deref(), args.{remove}, {}, {:?})?",
        entry.max_bytes,
        format!("--{}", entry.flag)
    ))
}

/// What the help of a `--{field}-file` flag says of its value: a `bytes`
/// field's or a string's.
fn read_from(bytes: bool) -> &'static str {
    if bytes {
        "Read from the file at the path, or from standard input with `-`, byte for byte."
    } else {
        "Read from the file at the path, or from standard input with `-`, without its final \
         newline."
    }
}

/// The Rust name of a field's `--{field}-file` flag.
fn file_ident(field: &FieldDescriptor) -> String {
    format!("{}_file", ident(field.name()))
}

/// A field's `--{field}-file` flag, without its dashes.
fn file_long(field: &FieldDescriptor) -> String {
    format!("{}-file", field.name().to_kebab_case())
}

/// How a flag's value of Rust type `ty` is taken from the arguments: cloned
/// unless it is `Copy`.
fn clone_of(ty: &str) -> &'static str {
    if ty == "String" {
        ".clone()"
    } else {
        ""
    }
}

/// The resource message a request carries, flattened into the command's
/// flags: a field whose type declares a resource.
fn body_message(cx: &Cx<'_>, field: &FieldDescriptor) -> Option<MessageDescriptor> {
    match field.kind() {
        Kind::Message(m)
            if !field.is_list() && !field.is_map() && resource_of(cx, &m).is_some() =>
        {
            Some(m)
        }
        _ => None,
    }
}

fn resource_of(cx: &Cx<'_>, message: &MessageDescriptor) -> Option<Resource> {
    let r = message_extension(cx.pool, &message.options(), "google.api.resource")?;
    let t = r.get_field_by_name("type")?.as_str()?.to_owned();
    cx.resources.get(&t).cloned()
}

/// The flag a field is set by.
fn flag_name(cx: &Cx<'_>, field: &FieldDescriptor) -> String {
    if let Some(flat) = flat_of(cx, field) {
        singular(&flat.name).to_kebab_case()
    } else if json_flag_alone(cx, field) {
        format!("{}-json", field.name().to_kebab_case())
    } else if field.kind() == Kind::Bytes && !field.is_list() {
        file_long(field)
    } else if field.is_map() || field.is_list() {
        singular(field.name()).to_kebab_case()
    } else {
        field.name().to_kebab_case()
    }
}

/// Whether a message field, or a list of messages, is set by its JSON flag
/// alone (`--basic-json`), its message having no `KEY=VALUE,...` form, so
/// that help naming the field names that flag.
fn json_flag_alone(cx: &Cx<'_>, field: &FieldDescriptor) -> bool {
    match field.kind() {
        Kind::Message(m) => {
            !field.is_map()
                && m.full_name() != DURATION
                && m.full_name() != TIMESTAMP
                && referenced(cx, field).is_none()
                && !fields_as_keys(cx, &m).has_pairs_form()
        }
        _ => false,
    }
}

/// The repeated message field a list response pages through.
fn list_field(response: &MessageDescriptor) -> Option<String> {
    response.get_field_by_name("next_page_token")?;
    items_field(response)
}

/// The repeated message field of a response that lists something.
fn items_field(response: &MessageDescriptor) -> Option<String> {
    response
        .fields()
        .find(|f| f.is_list() && matches!(f.kind(), Kind::Message(_)))
        .map(|f| ident(f.name()))
}

/// Adds the flag of a resource's own name and returns the expression
/// composing it.
fn leaf_name(
    b: &mut Build,
    resource: &Resource,
    leaf: &str,
    comment: &str,
) -> Result<String, String> {
    let fid = ident(leaf);
    let long = leaf.to_kebab_case();
    let patterns = resource.patterns();
    let roots = alternative_roots(&patterns).or_else(|| {
        resource.either_location.then(|| {
            patterns
                .iter()
                .filter_map(|p| location_of(p).map(str::to_owned))
                .collect()
        })
    });
    let compose = match &roots {
        Some(roots) => {
            for pattern in &patterns {
                b.add_target(pattern, &resource.services[0], leaf, &long);
            }
            b.add_alternative_roots(&patterns, roots, Some(leaf));
            "target_any"
        }
        None => {
            b.add_target(&resource.pattern, &resource.services[0], leaf, &long);
            "target"
        }
    };
    b.target = Some(leaf.to_owned());
    b.add_flag(Flag {
        ident: fid.clone(),
        long: long.clone(),
        doc: target_doc(comment, resource, leaf, roots.as_deref()),
        ty: "String".to_owned(),
        attrs: vec![format!("value_name = {:?}", leaf.to_uppercase())],
    })?;
    b.learn.push(format!(
        "names.learn({}, {}, {:?}, Some(args.{fid}.as_str()))?;",
        resource.patterns_arg(),
        resource.services_arg(),
        long
    ));
    Ok(format!(
        "names.{compose}({}, {}, {long:?}, args.{fid}.as_str())?",
        resource.patterns_arg(),
        resource.services_arg()
    ))
}

/// Adds the flag of a field of a create, or of the request itself, and
/// returns the expression of its value.
fn value(
    b: &mut Build,
    field: &FieldDescriptor,
    k: &Kind2,
    required: bool,
    unordered: bool,
    doc: &str,
) -> Result<String, String> {
    let name = b
        .renamed
        .get(field.name())
        .cloned()
        .unwrap_or_else(|| field.name().to_owned());
    let fid = ident(&name);
    let required_attr = |attrs: &mut Vec<String>| {
        if required {
            attrs.push("required = true".to_owned());
        }
    };
    let long = name.to_kebab_case();
    Ok(match k {
        Kind2::Bytes => file_flag(b, field, k, required, doc)?,
        Kind2::Optional(inner) if inner.is_bytes() => file_flag(b, field, k, required, doc)?,
        Kind2::Scalar(ty) => {
            b.add_flag(Flag {
                ident: fid.clone(),
                long,
                doc: doc.to_owned(),
                ty: if required {
                    (*ty).to_owned()
                } else {
                    format!("Option<{ty}>")
                },
                attrs: Vec::new(),
            })?;
            if required {
                format!("args.{fid}{}", clone_of(ty))
            } else {
                format!("args.{fid}{}.unwrap_or_default()", clone_of(ty))
            }
        }
        Kind2::Bool => {
            b.add_flag(Flag {
                ident: fid.clone(),
                long,
                doc: doc.to_owned(),
                ty: if required { "bool" } else { "Option<bool>" }.to_owned(),
                // One the API doesn't require is optional, in a create too:
                // left out, it is `false`, as the API reads a missing one.
                attrs: [
                    "value_name = \"true|false\"",
                    "action = clap::ArgAction::Set",
                    "required = true",
                ]
                .into_iter()
                .take(if required { 3 } else { 2 })
                .map(str::to_owned)
                .collect(),
            })?;
            if required {
                format!("args.{fid}")
            } else {
                format!("args.{fid}.unwrap_or_default()")
            }
        }
        Kind2::Enum(path, values) => {
            let quoted: Vec<String> = values.iter().map(|v| format!("{v:?}")).collect();
            b.add_flag(Flag {
                ident: fid.clone(),
                long,
                doc: doc.to_owned(),
                ty: if required { "String" } else { "Option<String>" }.to_owned(),
                attrs: vec![format!("value_parser = [{}]", quoted.join(", "))],
            })?;
            if required {
                format!("{path}::from_str_name(&args.{fid}).map_or(0, |v| v as i32)")
            } else {
                format!(
                    "args.{fid}.as_deref().and_then({path}::from_str_name).map_or(0, |v| v as i32)"
                )
            }
        }
        Kind2::Map => {
            let one = ident(&singular(field.name()));
            let mut attrs = vec!["value_name = \"KEY=VALUE\"".to_owned()];
            required_attr(&mut attrs);
            b.add_flag(Flag {
                ident: one.clone(),
                long: singular(field.name()).to_kebab_case(),
                doc: format!("{doc}\n\nAs KEY=VALUE; repeat for more."),
                ty: "Vec<TagArg>".to_owned(),
                attrs,
            })?;
            format!("tags(&args.{one})")
        }
        Kind2::List(elem) => {
            let one = ident(&singular(field.name()));
            let long = singular(field.name()).to_kebab_case();
            let mut attrs = Vec::new();
            required_attr(&mut attrs);
            let (ty, doc, expr) = list_elements(elem, &one, &long, doc);
            attrs.extend(list_attrs(elem));
            b.add_flag(Flag {
                ident: one.clone(),
                long,
                doc: format!("{doc}\n\nRepeat for more."),
                ty,
                attrs,
            })?;
            if unordered {
                b.prelude.push(format!(
                    "unique(&args.{one}, \"--{}\")?;",
                    singular(field.name()).to_kebab_case()
                ));
            }
            if matches!(elem, Elem::Reference(_)) {
                b.prelude.push(format!("let {fid} = {expr};"));
                fid
            } else {
                expr
            }
        }
        // An optional resource name: its id or whole name, checked as a
        // required one is, and unset when not given.
        Kind2::Optional(inner) if matches!(**inner, Kind2::Reference(_)) => {
            let Kind2::Reference(resource) = inner.as_ref() else {
                unreachable!("matched a reference");
            };
            let resource = &b.scoped(resource);
            let mut attrs = vec![format!("value_name = {:?}", "NAME")];
            required_attr(&mut attrs);
            b.add_flag(Flag {
                ident: fid.clone(),
                long: long.clone(),
                doc: format!("{}\n\nUnset when not given.", reference_doc(doc, resource)),
                ty: "Option<String>".to_owned(),
                attrs,
            })?;
            let call = reference_call(resource, &format!("--{long}"), "v");
            format!("args.{fid}.as_deref().map(|v| {call}).transpose()?")
        }
        Kind2::Optional(inner) => {
            let (ty, attrs, expr) = optional_flag(inner, &fid);
            let mut attrs = attrs;
            required_attr(&mut attrs);
            b.add_flag(Flag {
                ident: fid.clone(),
                long,
                doc: format!("{doc}\n\nUnset when not given."),
                ty,
                attrs,
            })?;
            expr
        }
        Kind2::Message(n) | Kind2::Messages(n) => {
            let repeated = matches!(k, Kind2::Messages(_));
            let statements = message_flags(
                b, n, field, repeated, required, false, false, unordered, doc,
            )?;
            b.prelude.extend(statements);
            fid
        }
        Kind2::Timestamp => {
            let mut attrs = vec![
                "value_name = \"TIME\"".to_owned(),
                "value_parser = timestamp".to_owned(),
            ];
            required_attr(&mut attrs);
            b.add_flag(Flag {
                ident: fid.clone(),
                long,
                doc: format!("{doc}{TIMESTAMP_FORMAT}"),
                ty: if required {
                    TIMESTAMP_TYPE.to_owned()
                } else {
                    format!("Option<{TIMESTAMP_TYPE}>")
                },
                attrs,
            })?;
            if required {
                format!("Some(args.{fid})")
            } else {
                format!("args.{fid}")
            }
        }
        Kind2::Duration => {
            let mut attrs = vec![
                "value_name = \"DURATION\"".to_owned(),
                "value_parser = duration".to_owned(),
            ];
            required_attr(&mut attrs);
            b.add_flag(Flag {
                ident: fid.clone(),
                long,
                doc: format!("{doc}{DURATION_FORMAT}"),
                ty: if required {
                    DURATION_TYPE.to_owned()
                } else {
                    format!("Option<{DURATION_TYPE}>")
                },
                attrs,
            })?;
            if required {
                format!("Some(args.{fid})")
            } else {
                format!("args.{fid}")
            }
        }
        Kind2::Reference(resource) => {
            let resource = &b.scoped(resource);
            b.add_flag(Flag {
                ident: fid.clone(),
                long: long.clone(),
                doc: reference_doc(doc, resource),
                ty: if required { "String" } else { "Option<String>" }.to_owned(),
                attrs: vec![format!("value_name = {:?}", "NAME")],
            })?;
            let source = format!("--{long}");
            if required {
                let call = reference_call(resource, &source, &format!("args.{fid}.as_str()"));
                b.prelude.push(format!("let {fid} = {call}?;"));
            } else {
                let call = reference_call(resource, &source, "v");
                b.prelude.push(format!(
                    "let {fid} = match args.{fid}.as_deref() {{ Some(v) => {call}?, None => String::new() }};"
                ));
            }
            fid
        }
    })
}

/// The flags `[[shortcut]]` gives a message field `field` of `method`'s
/// request, each setting one field of the message however deep it is, and
/// the statement that puts what they were given into the message, which the
/// field's own flags built as `var`.
fn shortcut_flags(
    cx: &Cx<'_>,
    b: &mut Build,
    method: &str,
    key: &str,
    field: &FieldDescriptor,
    var: &str,
    comment: &dyn Fn(&FieldDescriptor) -> String,
) -> Result<(), String> {
    let entries = cx.policy.shortcuts(cx.own, method, key);
    if entries.is_empty() {
        return Ok(());
    }
    let Kind::Message(message) = field.kind() else {
        return Err(format!(
            "{} has [[shortcut]], but isn't a message",
            field.full_name()
        ));
    };
    let source = format!("--{}", field.name().to_kebab_case());
    let mut uses = Vec::new();
    for entry in entries {
        // Walk the path: every step but the last a message, or a list of
        // messages, whose first element is the one meant.
        let mut json_path = Vec::new();
        let mut at = message.clone();
        let mut leaf = None;
        let steps: Vec<&str> = entry.path.split('.').collect();
        for (i, step) in steps.iter().enumerate() {
            let f = at.get_field_by_name(step).ok_or_else(|| {
                format!(
                    "[[shortcut]] {}: {} has no field {step}",
                    entry.flag,
                    at.full_name()
                )
            })?;
            json_path.push(f.json_name().to_owned());
            if i + 1 == steps.len() {
                leaf = Some(f);
                break;
            }
            let Kind::Message(next) = f.kind() else {
                return Err(format!(
                    "[[shortcut]] {}: {step} isn't a message",
                    entry.flag
                ));
            };
            if f.is_list() {
                json_path.push("0".to_owned());
            }
            at = next;
        }
        let leaf = leaf.ok_or_else(|| format!("[[shortcut]] {} has an empty path", entry.flag))?;
        if let Some(max) = entry.bytes_max {
            if leaf.kind() != Kind::Bytes || leaf.is_list() {
                return Err(format!(
                    "[[shortcut]] {}: {} isn't a bytes field",
                    entry.flag, entry.path
                ));
            }
            let file = ident(&entry.flag.replace('-', "_"));
            let base64 = format!("{file}_base64");
            let doc = docs::help(
                &comment(&leaf),
                &Vocabulary {
                    flags: &b.vocabulary.clone(),
                    fields: &cx.fields,
                },
            );
            b.add_flag(Flag {
                ident: file.clone(),
                long: entry.flag.clone(),
                doc: format!(
                    "{doc}\n\nRead from the file at the path, or from standard input with `-`, \
                     byte for byte; more than {max} bytes are refused before anything is sent. \
                     Sets `{}` of `{source}`; giving `{}` there as well is refused.",
                    entry.path, steps[0]
                ),
                ty: "Option<String>".to_owned(),
                attrs: vec![
                    "value_name = \"PATH\"".to_owned(),
                    format!("conflicts_with = {:?}", arg_id(&base64)),
                ],
            })?;
            b.add_flag(Flag {
                ident: base64.clone(),
                long: format!("{}-base64", entry.flag),
                doc: format!(
                    "`--{}` as base64 instead of a file, at most {max} bytes once decoded.",
                    entry.flag
                ),
                ty: "Option<String>".to_owned(),
                attrs: vec![
                    "value_name = \"BASE64\"".to_owned(),
                    format!("conflicts_with = {:?}", arg_id(&file)),
                ],
            })?;
            uses.push(format!(
                "Shortcut {{ flag: \"--{}\", path: {:?}, list: false, values: bytes_shortcut_values(args.{file}.as_deref(), args.{base64}.as_deref(), {max}, \"--{}\")? }}",
                entry.flag,
                json_path.join("."),
                entry.flag
            ));
            continue;
        }
        if leaf.kind() != Kind::String {
            return Err(format!(
                "[[shortcut]] {}: {} isn't a string or a list of them",
                entry.flag, entry.path
            ));
        }
        let list = leaf.is_list();
        let ident = ident(&entry.flag.replace('-', "_"));
        let mut doc = docs::help(
            &comment(&leaf),
            &Vocabulary {
                flags: &b.vocabulary,
                fields: &cx.fields,
            },
        );
        // A reference takes what the field's key of the message's
        // `KEY=VALUE,...` form takes, and says so as that key does.
        let resource = referenced(cx, &leaf);
        if let Some(resource) = &resource {
            doc = reference_doc(&doc, resource);
        }
        let doc = format!(
            "{doc}\n\nSets `{}` of `{source}`; giving `{}` there as well is refused.",
            entry.path, steps[0]
        );
        let mut attrs = vec![format!("value_name = {:?}", "NAME")];
        for other in &entry.conflicts_with {
            attrs.push(format!("conflicts_with = {:?}", other.replace('-', "_")));
        }
        b.add_flag(Flag {
            ident: ident.clone(),
            long: entry.flag.clone(),
            doc,
            ty: if list {
                "Vec<String>"
            } else {
                "Option<String>"
            }
            .to_owned(),
            attrs,
        })?;
        let values = match &resource {
            Some(resource) => {
                // `shortcut_reference`: the runtime's `reference`, for a
                // value that isn't a full name.
                let call = reference_call(resource, &format!("--{}", entry.flag), "v");
                format!(
                    "args.{ident}.iter().map(|v| shortcut_{call}).collect::<::anyhow::Result<Vec<_>>>()?"
                )
            }
            None if list => format!("args.{ident}.clone()"),
            None => format!("args.{ident}.iter().cloned().collect()"),
        };
        uses.push(format!(
            "Shortcut {{ flag: \"--{}\", path: {:?}, list: {list}, values: {values} }}",
            entry.flag,
            json_path.join(".")
        ));
    }
    b.prelude.push(format!(
        "let {var} = with_shortcuts({var}, {:?}, {source:?}, &[{}]).map_err(::anyhow::Error::msg)?;",
        message.full_name(),
        uses.join(", ")
    ));
    Ok(())
}

/// Adds the flags `[[config_block]]` gives the field `field` of `method`'s
/// request, `--{block}-file` and `--{block}`, and the statement that puts
/// the block they give into `var`, which the field's own flags built.
fn config_block_flags(
    cx: &Cx<'_>,
    b: &mut Build,
    method: &str,
    key: &str,
    field: &FieldDescriptor,
    var: &str,
) -> Result<(), String> {
    let Some(entry) = cx.policy.config_block(cx.own, method, key) else {
        return Ok(());
    };
    let Kind::Message(message) = field.kind() else {
        return Err(format!(
            "{} has [[config_block]], but isn't a message",
            field.full_name()
        ));
    };
    let block = match &entry.within {
        Some(within) => message
            .get_field_by_name(within)
            .ok_or_else(|| format!("[[config_block]]: {} has no field {within}", message.name()))?,
        None => field.clone(),
    };
    if !matches!(block.kind(), Kind::Message(m) if m.full_name() == "google.protobuf.Struct")
        || block.is_list()
    {
        return Err(format!(
            "[[config_block]]: {} isn't a google.protobuf.Struct",
            block.full_name()
        ));
    }
    let name = block.name();
    let flag = name.to_kebab_case();
    let file = ident(&format!("{name}_file"));
    let settings = ident(name);
    let source = format!("--{}", field.name().to_kebab_case());
    // The field's own JSON flag, or the message's, is the other way to give
    // the block: clap refuses the first, the runtime the second.
    let (instead, attrs) = match entry.within {
        Some(_) => (format!("`{name}` of `{source}`"), Vec::new()),
        None => (
            format!("`{source}-json`"),
            vec![format!(
                "conflicts_with = {:?}",
                format!("{}_json", field.name())
            )],
        ),
    };
    b.add_flag(Flag {
        ident: file.clone(),
        long: format!("{flag}-file"),
        doc: format!(
            "`{name}` from a YAML or JSON file, an object at the top; `-` reads standard \
             input. `--{flag}` settings are applied over it. Can't be given with {instead}."
        ),
        ty: "Option<String>".to_owned(),
        attrs: [vec!["value_name = \"PATH\"".to_owned()], attrs.clone()].concat(),
    })?;
    b.add_flag(Flag {
        ident: settings.clone(),
        long: flag.clone(),
        doc: format!(
            "Sets one value of `{name}`, repeatable and applied in order over `--{flag}-file`: \
             `KEY.PATH=VALUE`, such as `env.LOG_LEVEL=debug`, the objects on the way created. \
             The value is read as JSON when it parses as JSON (`8080`, `true`, `[\"a\"]`), else \
             as a string; quote it as JSON to send a string that looks like something else \
             (`'\"8080\"'`). Can't be given with {instead}."
        ),
        ty: "Vec<String>".to_owned(),
        attrs: [vec!["value_name = \"KEY.PATH=VALUE\"".to_owned()], attrs].concat(),
    })?;
    let read = format!("config_block({flag:?}, args.{file}.as_deref(), &args.{settings})?");
    b.prelude.push(match &entry.within {
        Some(within) => format!(
            "let {var} = with_config_block({var}, {read}, |m| &mut m.{}, {flag:?}, {within:?}, {source:?})?;",
            ident(within)
        ),
        None => format!("let {var} = {read}.or({var});"),
    });
    Ok(())
}

/// Adds the flag of a field an update may change, and returns the statement
/// that sets it on the resource `body` and adds it to the mask when given.
#[allow(clippy::too_many_arguments)]
fn update_field(
    b: &mut Build,
    field: &FieldDescriptor,
    k: &Kind2,
    body: &str,
    required: bool,
    unordered: bool,
    comment: &str,
) -> Result<String, String> {
    let name = field.name();
    let fid = ident(name);
    let long = name.to_kebab_case();
    let set = |expr: &str| format!("{body}.{fid} = {expr}; paths.push({name:?}.to_owned());");
    let kept = "\n\nLeft as it is when not given.";
    Ok(match k {
        Kind2::Bytes => update_bytes(b, field, k, body, required, comment)?,
        Kind2::Optional(inner) if inner.is_bytes() => {
            update_bytes(b, field, k, body, required, comment)?
        }
        Kind2::Scalar(ty) => {
            b.add_flag(Flag {
                ident: fid.clone(),
                long,
                doc: format!("{comment}{kept}"),
                ty: format!("Option<{ty}>"),
                attrs: Vec::new(),
            })?;
            b.update_ids.push(arg_id(&fid).to_owned());
            format!(
                "if let Some(value) = args.{fid}{} {{ {} }}",
                clone_of(ty),
                set("value")
            )
        }
        Kind2::Bool => {
            b.add_flag(Flag {
                ident: fid.clone(),
                long,
                doc: format!("{comment}{kept}"),
                ty: "Option<bool>".to_owned(),
                attrs: vec![
                    "value_name = \"true|false\"".to_owned(),
                    "action = clap::ArgAction::Set".to_owned(),
                ],
            })?;
            b.update_ids.push(arg_id(&fid).to_owned());
            format!("if let Some(value) = args.{fid} {{ {} }}", set("value"))
        }
        Kind2::Enum(path, values) => {
            let quoted: Vec<String> = values.iter().map(|v| format!("{v:?}")).collect();
            b.add_flag(Flag {
                ident: fid.clone(),
                long,
                doc: format!("{comment}{kept}"),
                ty: "Option<String>".to_owned(),
                attrs: vec![format!("value_parser = [{}]", quoted.join(", "))],
            })?;
            b.update_ids.push(arg_id(&fid).to_owned());
            format!(
                "if let Some(value) = args.{fid}.as_deref() {{ {} }}",
                set(&format!(
                    "{path}::from_str_name(value).map_or(0, |v| v as i32)"
                ))
            )
        }
        Kind2::Map | Kind2::List(_) => {
            let one = ident(&singular(name));
            let one_long = singular(name).to_kebab_case();
            let none = format!("no_{}", name.to_snake_case());
            let (ty, comment, expr, attrs, form) = match k {
                Kind2::List(elem) => {
                    let (ty, comment, expr) = list_elements(elem, &one, &one_long, comment);
                    (ty, comment, expr, list_attrs(elem), "Repeat")
                }
                _ => (
                    "Vec<TagArg>".to_owned(),
                    comment.to_owned(),
                    format!("tags(&args.{one})"),
                    vec!["value_name = \"KEY=VALUE\"".to_owned()],
                    "As KEY=VALUE; repeat",
                ),
            };
            // A required list can't be emptied: it has no `--no-` flag.
            let rest = if required {
                "Replaces all of them, so give every one to keep; left as they are when not given."
                    .to_owned()
            } else {
                format!(
                    "Replaces all of them, so give every one to keep; `--no-{long}` removes them all. Left as they are when neither is given."
                )
            };
            b.add_flag(Flag {
                ident: one.clone(),
                long: one_long.clone(),
                doc: format!("{comment}\n\n{form} for more. {rest}"),
                ty,
                attrs,
            })?;
            b.update_ids.push(arg_id(&one).to_owned());
            let check = if unordered {
                format!("unique(&args.{one}, \"--{one_long}\")?; ")
            } else {
                String::new()
            };
            if required {
                format!("if !args.{one}.is_empty() {{ {check}{} }}", set(&expr))
            } else {
                b.add_flag(Flag {
                    ident: none.clone(),
                    long: format!("no-{long}"),
                    doc: format!("Remove all of its {}.", name.replace('_', " ")),
                    ty: "bool".to_owned(),
                    attrs: vec![format!("conflicts_with = {:?}", arg_id(&one))],
                })?;
                b.update_ids.push(none.clone());
                format!(
                    "if args.{none} || !args.{one}.is_empty() {{ {check}{} }}",
                    set(&expr)
                )
            }
        }
        Kind2::Optional(inner) => {
            let (ty, attrs, expr) = match inner.as_ref() {
                Kind2::Reference(resource) => {
                    let call = reference_call(resource, &format!("--{long}"), "v");
                    (
                        "Option<String>".to_owned(),
                        vec![format!("value_name = {:?}", "NAME")],
                        format!("args.{fid}.as_deref().map(|v| {call}).transpose()?"),
                    )
                }
                inner => optional_flag(inner, &fid),
            };
            let none = format!("no_{}", name.to_snake_case());
            let unset = if required {
                String::new()
            } else {
                format!(" `--no-{long}` unsets it.")
            };
            b.add_flag(Flag {
                ident: fid.clone(),
                long: long.clone(),
                doc: format!("{comment}\n\nLeft as it is when not given.{unset}"),
                ty,
                attrs,
            })?;
            b.update_ids.push(arg_id(&fid).to_owned());
            if required {
                format!("if args.{fid}.is_some() {{ {} }}", set(&expr))
            } else {
                b.add_flag(Flag {
                    ident: none.clone(),
                    long: format!("no-{long}"),
                    doc: format!("Unsets `--{long}`; the API's default applies."),
                    ty: "bool".to_owned(),
                    attrs: vec![format!("conflicts_with = {:?}", arg_id(&fid))],
                })?;
                b.update_ids.push(none.clone());
                format!(
                    "if args.{none} || args.{fid}.is_some() {{ {} }}",
                    set(&expr)
                )
            }
        }
        Kind2::Message(n) | Kind2::Messages(n) => {
            let repeated = matches!(k, Kind2::Messages(_));
            let statements = message_flags(
                b, n, field, repeated, required, true, false, unordered, comment,
            )?;
            statements
                .join(" ")
                .replace("body_field_set!();", &set("value"))
        }
        Kind2::Timestamp => {
            b.add_flag(Flag {
                ident: fid.clone(),
                long,
                doc: format!("{comment}{TIMESTAMP_FORMAT}{kept}"),
                ty: format!("Option<{TIMESTAMP_TYPE}>"),
                attrs: vec![
                    "value_name = \"TIME\"".to_owned(),
                    "value_parser = timestamp".to_owned(),
                ],
            })?;
            b.update_ids.push(arg_id(&fid).to_owned());
            format!(
                "if let Some(value) = args.{fid} {{ {} }}",
                set("Some(value)")
            )
        }
        Kind2::Duration => {
            b.add_flag(Flag {
                ident: fid.clone(),
                long,
                doc: format!("{comment}{DURATION_FORMAT}{kept}"),
                ty: format!("Option<{DURATION_TYPE}>"),
                attrs: vec![
                    "value_name = \"DURATION\"".to_owned(),
                    "value_parser = duration".to_owned(),
                ],
            })?;
            b.update_ids.push(arg_id(&fid).to_owned());
            format!(
                "if let Some(value) = args.{fid} {{ {} }}",
                set("Some(value)")
            )
        }
        Kind2::Reference(resource) => {
            b.add_flag(Flag {
                ident: fid.clone(),
                long: long.clone(),
                doc: format!("{}{kept}", reference_doc(comment, resource)),
                ty: "Option<String>".to_owned(),
                attrs: vec![format!("value_name = {:?}", "NAME")],
            })?;
            b.update_ids.push(arg_id(&fid).to_owned());
            let call = reference_call(resource, &format!("--{long}"), "value");
            format!(
                "if let Some(value) = args.{fid}.as_deref() {{ {} }}",
                set(&format!("{call}?"))
            )
        }
    })
}

/// Adds the `--{field}-file` flag of a `bytes` field an update may change,
/// and `--no-{field}` for one with explicit presence the API doesn't
/// require, and returns the statement that sets it on the resource `body`
/// and adds it to the mask when given.
fn update_bytes(
    b: &mut Build,
    field: &FieldDescriptor,
    k: &Kind2,
    body: &str,
    required: bool,
    comment: &str,
) -> Result<String, String> {
    let name = field.name();
    let long = name.to_kebab_case();
    let set = |expr: &str| {
        format!(
            "{body}.{} = {expr}; paths.push({name:?}.to_owned());",
            ident(name)
        )
    };
    let file = file_ident(field);
    let presence = matches!(k, Kind2::Optional(_));
    let unset = presence && !required;
    b.add_flag(Flag {
        ident: file.clone(),
        long: file_long(field),
        doc: format!(
            "{comment}\n\n{} Left as it is when not given.{}",
            read_from(true),
            if unset {
                format!(" `--no-{long}` unsets it.")
            } else {
                String::new()
            }
        ),
        ty: "Option<String>".to_owned(),
        attrs: vec!["value_name = \"PATH\"".to_owned()],
    })?;
    b.update_ids.push(arg_id(&file).to_owned());
    let read = format!("args.{file}.as_deref().map(read_bytes_file).transpose()?");
    if !unset {
        let value = if presence { "Some(value)" } else { "value" };
        return Ok(format!("if let Some(value) = {read} {{ {} }}", set(value)));
    }
    let none = format!("no_{}", name.to_snake_case());
    b.add_flag(Flag {
        ident: none.clone(),
        long: format!("no-{long}"),
        doc: format!(
            "Unsets `--{}`; the API's default applies.",
            file_long(field)
        ),
        ty: "bool".to_owned(),
        attrs: vec![format!("conflicts_with = {:?}", arg_id(&file))],
    })?;
    b.update_ids.push(none.clone());
    Ok(format!(
        "if args.{none} || args.{file}.is_some() {{ {} }}",
        set(&read)
    ))
}

/// The fields of a message's Rust struct: its fields outside a oneof, and
/// one per oneof, which holds whichever of its members is set.
fn struct_fields(message: &MessageDescriptor) -> usize {
    let plain = message
        .fields()
        .filter(|f| f.containing_oneof().is_none_or(|o| o.is_synthetic()))
        .count();
    let oneofs = message.oneofs().filter(|o| !o.is_synthetic()).count();
    plain + oneofs
}

/// A field with explicit presence (proto3 `optional`): its flag's type and
/// attributes, and the expression of its value, `Some` when given.
fn optional_flag(inner: &Kind2, fid: &str) -> (String, Vec<String>, String) {
    match inner {
        Kind2::Scalar(ty) => (
            format!("Option<{ty}>"),
            Vec::new(),
            format!("args.{fid}{}", clone_of(ty)),
        ),
        Kind2::Bool => (
            "Option<bool>".to_owned(),
            vec![
                "value_name = \"true|false\"".to_owned(),
                "action = clap::ArgAction::Set".to_owned(),
            ],
            format!("args.{fid}"),
        ),
        Kind2::Enum(path, values) => {
            let quoted: Vec<String> = values.iter().map(|v| format!("{v:?}")).collect();
            (
                "Option<String>".to_owned(),
                vec![format!("value_parser = [{}]", quoted.join(", "))],
                format!("args.{fid}.as_deref().and_then({path}::from_str_name).map(|v| v as i32)"),
            )
        }
        _ => unreachable!("an optional field's flag is a number, a string, a boolean or an enum"),
    }
}

/// The flags of a oneof's members, one each, of which at most one is given
/// (a clap group), and the value: in a create, statements binding the
/// oneof's Rust field to the member given, whose name this returns; in an
/// update (`body`, the resource changed), one statement setting it.
///
/// A oneof whose members are all required is a choice of exactly one, which
/// a create must make; one whose members are all optional may be left
/// empty, and an update empties it with `--no-{oneof}`. A oneof mixing the
/// two breaks the API's rules and fails generation. An update names every
/// member in the mask, so that the member it sets replaces whichever was
/// set, whatever the server makes of a oneof.
fn oneof_flags(
    cx: &Cx<'_>,
    b: &mut Build,
    oneof: &prost_reflect::OneofDescriptor,
    members: &[FieldDescriptor],
    docs: &[String],
    body: Option<&str>,
) -> Result<String, String> {
    let message = oneof.parent_message();
    let module: Vec<String> = rust_type_path(message.package_name(), message.full_name())
        .split("::")
        .map(|s| s.to_snake_case())
        .collect();
    let enum_path = format!(
        "{}::{}::{}",
        sdk_module(message.package_name()),
        module.join("::"),
        oneof.name().to_upper_camel_case()
    );
    let required_members = oneof
        .fields()
        .filter(|m| behaviors(cx.pool, m).contains(&REQUIRED))
        .count();
    if required_members != 0 && required_members != oneof.fields().count() {
        return Err(format!(
            "the oneof {} has required members and optional ones, which the API's rules don't \
             allow: all of a oneof's members are required, a choice of exactly one, or none",
            oneof.name()
        ));
    }
    let required = required_members != 0;
    let update = body.is_some();
    let flags: Vec<String> = members
        .iter()
        .map(|m| format!("`--{}`", flag_name(cx, m)))
        .collect();
    let none = format!("no_{}", oneof.name().to_snake_case());
    let none_long = format!("no-{}", oneof.name().to_kebab_case());
    let note = format!(
        "\n\nOne of {}: give {}.{}",
        flags.join(", "),
        if required && !update {
            "exactly one"
        } else {
            "at most one"
        },
        match (update, required) {
            (false, _) => String::new(),
            (true, true) => " Setting it replaces whichever of them is set.".to_owned(),
            (true, false) =>
                format!(" Setting it replaces whichever of them is set; `--{none_long}` sets none."),
        }
    );
    let mut ids = Vec::new();
    let mut statements = Vec::new();
    let mut arms = Vec::new();
    for (m, doc) in members.iter().zip(docs) {
        let fid = ident(m.name());
        let long = m.name().to_kebab_case();
        let doc = format!("{doc}{note}");
        let simple = |b: &mut Build, ty: String, attrs: Vec<String>| {
            b.add_flag(Flag {
                ident: fid.clone(),
                long: long.clone(),
                doc: doc.clone(),
                ty,
                attrs,
            })
        };
        let expr = match kind_of(cx, m)? {
            k @ (Kind2::Scalar(_) | Kind2::Bool | Kind2::Enum(..)) => {
                let (ty, attrs, expr) = optional_flag(&k, &fid);
                simple(b, ty, attrs)?;
                ids.push(arg_id(&fid).to_owned());
                expr
            }
            Kind2::Bytes => {
                let file = file_ident(m);
                b.add_flag(Flag {
                    ident: file.clone(),
                    long: file_long(m),
                    doc: format!("{}\n\n{}{note}", docs_of(&doc), read_from(true)),
                    ty: "Option<String>".to_owned(),
                    attrs: vec!["value_name = \"PATH\"".to_owned()],
                })?;
                ids.push(arg_id(&file).to_owned());
                format!("args.{file}.as_deref().map(read_bytes_file).transpose()?")
            }
            Kind2::Duration => {
                simple(
                    b,
                    format!("Option<{DURATION_TYPE}>"),
                    vec![
                        "value_name = \"DURATION\"".to_owned(),
                        "value_parser = duration".to_owned(),
                    ],
                )?;
                ids.push(arg_id(&fid).to_owned());
                format!("args.{fid}")
            }
            Kind2::Timestamp => {
                simple(
                    b,
                    format!("Option<{TIMESTAMP_TYPE}>"),
                    vec![
                        "value_name = \"TIME\"".to_owned(),
                        "value_parser = timestamp".to_owned(),
                    ],
                )?;
                ids.push(arg_id(&fid).to_owned());
                format!("args.{fid}")
            }
            Kind2::Reference(resource) => {
                b.add_flag(Flag {
                    ident: fid.clone(),
                    long: long.clone(),
                    doc: reference_doc(&doc, &resource),
                    ty: "Option<String>".to_owned(),
                    attrs: vec![format!("value_name = {:?}", "NAME")],
                })?;
                ids.push(arg_id(&fid).to_owned());
                let call = reference_call(&resource, &format!("--{long}"), "v");
                format!("args.{fid}.as_deref().map(|v| {call}).transpose()?")
            }
            Kind2::Message(n) => {
                let before = b.flags.len();
                let ids_before = b.update_ids.len();
                statements.extend(message_flags(
                    b,
                    &n,
                    m,
                    false,
                    false,
                    update,
                    true,
                    false,
                    docs_of(&doc),
                )?);
                // The oneof's group holds them, and the update's.
                b.update_ids.truncate(ids_before);
                for flag in &mut b.flags[before..] {
                    if !flag.doc.contains(&note) {
                        flag.doc.push_str(&note);
                    }
                    ids.push(arg_id(&flag.ident).to_owned());
                }
                fid.clone()
            }
            _ => {
                return Err(format!(
                    "the oneof {} has the member {}, a list or a map",
                    oneof.name(),
                    m.name()
                ))
            }
        };
        arms.push((expr, m.name().to_upper_camel_case()));
    }
    let emptied = update && !required;
    if emptied {
        b.add_flag(Flag {
            ident: none.clone(),
            long: none_long.clone(),
            doc: format!(
                "Set none of {}: the update empties the choice.",
                flags.join(", ")
            ),
            ty: "bool".to_owned(),
            attrs: Vec::new(),
        })?;
        ids.push(none.clone());
    }
    b.oneofs
        .push((oneof.name().to_owned(), ids.clone(), required && !update));
    match body {
        None => {
            let var = ident(oneof.name());
            let mut chain: Vec<String> = arms
                .iter()
                .map(|(expr, variant)| {
                    format!("if let Some(value) = {expr} {{ Some({enum_path}::{variant}(value)) }}")
                })
                .collect();
            chain.push("{ None }".to_owned());
            // An if-let chain, since a member's value may need `?`.
            statements.push(format!(
                "#[allow(clippy::manual_map)] let {var} = {};",
                chain.join(" else ")
            ));
            b.prelude.extend(statements);
            Ok(var)
        }
        Some(body) => {
            b.update_ids.extend(ids);
            let field = ident(oneof.name());
            // Every member, whichever is set: the one given replaces the
            // others.
            let every: Vec<String> = oneof
                .fields()
                .map(|m| format!("paths.push({:?}.to_owned());", m.name()))
                .collect();
            let every = every.join(" ");
            let mut chain: Vec<String> = arms
                .iter()
                .map(|(expr, variant)| {
                    format!(
                        "if let Some(value) = {expr} {{ {body}.{field} = Some({enum_path}::{variant}(value)); {every} }}"
                    )
                })
                .collect();
            if emptied {
                chain.push(format!(
                    "if args.{none} {{ {body}.{field} = None; {every} }}"
                ));
            }
            Ok(format!("{} {}", statements.join(" "), chain.join(" else ")))
        }
    }
}

/// A member's help, without the note `oneof_flags` adds to every flag of a
/// message member itself.
fn docs_of(doc: &str) -> &str {
    doc.split("\n\nOne of ").next().unwrap_or(doc)
}

/// A repeated scalar field's flag: its type, its help, and the expression
/// of its value, given the flag's field `one` and name `long`.
fn list_elements(elem: &Elem, one: &str, long: &str, doc: &str) -> (String, String, String) {
    match elem {
        Elem::Scalar(ty) => (
            format!("Vec<{ty}>"),
            doc.to_owned(),
            format!("args.{one}.clone()"),
        ),
        Elem::Enum(path, _) => (
            "Vec<String>".to_owned(),
            doc.to_owned(),
            format!(
                "args.{one}.iter().filter_map(|v| {path}::from_str_name(v)).map(|v| v as i32).collect()"
            ),
        ),
        Elem::Reference(resource) => {
            let call = reference_call(resource, &format!("--{long}"), "v.as_str()");
            (
                "Vec<String>".to_owned(),
                reference_doc(doc, resource).replace("Its full name", "Each by its full name"),
                format!(
                    "args.{one}.iter().map(|v| {call}).collect::<anyhow::Result<Vec<String>>>()?"
                ),
            )
        }
    }
}

/// The attributes of a repeated scalar field's flag.
fn list_attrs(elem: &Elem) -> Vec<String> {
    match elem {
        Elem::Enum(_, values) => {
            let quoted: Vec<String> = values.iter().map(|v| format!("{v:?}")).collect();
            vec![format!("value_parser = [{}]", quoted.join(", "))]
        }
        Elem::Reference(_) => vec![format!("value_name = {:?}", "NAME")],
        Elem::Scalar(_) => Vec::new(),
    }
}

/// The statements checking the resource names a nested message's keys
/// gave, on the message `var`, given with the flag `--{flag}`: each a full
/// name on the referenced type's host, never a relative name or an id.
fn completions(n: &Nested, var: &str, flag: &str) -> Vec<String> {
    let mut out = Vec::new();
    for key in &n.keys {
        if let Kind2::Reference(resource) = &key.kind {
            let id = &key.ident;
            let call = reference_call(
                resource,
                &format!("--{flag} {}", key.name),
                &format!("{var}.{id}.as_str()"),
            );
            out.push(format!(
                "if !{var}.{id}.is_empty() {{ {var}.{id} = {call}?; }}"
            ));
        }
    }
    out
}

/// What a key's help adds about its value.
fn key_hint(kind: &Kind2) -> String {
    match kind {
        Kind2::Optional(inner) => format!("{} Unset when not given.", key_hint(inner)),
        Kind2::Enum(_, values) => {
            let quoted: Vec<String> = values.iter().map(|v| format!("`{v}`")).collect();
            format!(" One of {}.", quoted.join(", "))
        }
        Kind2::Bool => " `true` or `false`.".to_owned(),
        Kind2::Duration => " Such as `30s`, `1m`, `12h` or `7d`.".to_owned(),
        Kind2::Timestamp => " As RFC 3339, such as `2026-11-01T12:00:00Z`.".to_owned(),
        Kind2::Reference(resource) => format!(" {}", reference_doc("", resource)),
        _ => String::new(),
    }
}

/// The flags of a message field, `--{field}` (or `--{singular}`, repeated)
/// with its `KEY=VALUE,...` form when it has one, `--{field}-json`, and in
/// an update `--no-{field}` unless the field is required; and the
/// statements making its value. In a create, they bind it to the field's
/// name; in an update, they are one statement that, when one of its flags
/// is given, makes the value and ends in `body_field_set!();`, which the
/// caller replaces with setting it on the resource and naming it in the
/// mask.
///
/// A oneof's member (`member`) has no `--no-` flag of its own, the oneof
/// having one, and in an update too its statements bind its value to its
/// name, for the oneof to set.
#[allow(clippy::too_many_arguments)]
fn message_flags(
    b: &mut Build,
    n: &Nested,
    field: &FieldDescriptor,
    repeated: bool,
    required: bool,
    update: bool,
    member: bool,
    unordered: bool,
    comment: &str,
) -> Result<Vec<String>, String> {
    let name = field.name();
    let fid = ident(name);
    let long = name.to_kebab_case();
    let (one, one_long) = if repeated {
        (ident(&singular(name)), singular(name).to_kebab_case())
    } else {
        (fid.clone(), long.clone())
    };
    let json = format!("{fid}_json");
    let json_long = format!("{long}-json");
    let none = format!("no_{}", name.to_snake_case());
    let emptied = update && !required && !member;
    let summary = {
        let s = docs::summary(comment);
        if s.is_empty() {
            name.replace('_', " ")
        } else {
            s
        }
    };
    let whole = if update {
        "replaced whole"
    } else {
        "sent whole"
    };
    // What an update says of the field, in every one of its flags' help.
    let removes = |what: &str| {
        if emptied {
            format!(" `--no-{long}` removes {what}.")
        } else {
            String::new()
        }
    };
    let replaced = match (update, repeated, n.well_known) {
        (false, _, _) => String::new(),
        (true, true, _) => format!(
            "\n\nThe list is replaced whole: give every element to keep.{} Left as it is when none \
             of these is given.",
            removes("them all")
        ),
        (true, false, false) => format!(
            "\n\nIt is replaced whole: a key not given is reset.{} Left as it is when none of \
             these is given.",
            removes("it")
        ),
        (true, false, true) => format!("\n\nLeft as it is when not given.{}", removes("it")),
    };

    let mut conflicts = vec![format!("{json:?}")];
    if let Some(parser) = &n.parser {
        let short = if repeated {
            format!("{summary}: one element per flag, as KEY=VALUE pairs; the list is {whole}")
        } else {
            format!("{summary}, as KEY=VALUE pairs; {whole}")
        };
        let mut attrs = vec![
            format!("help = {short:?}"),
            "value_name = \"KEY=VALUE,...\"".to_owned(),
            format!("value_parser = |text: &str| {parser}(text, \"--{json_long}\")"),
            format!("conflicts_with = {json:?}"),
        ];
        if required && !update {
            attrs.push(format!("required_unless_present = {json:?}"));
        }
        b.add_flag(Flag {
            ident: one.clone(),
            long: one_long.clone(),
            doc: format!("{}{replaced}", keyed_doc(comment, n, &json_long, repeated)),
            ty: if repeated {
                format!("Vec<Keyed<{}>>", n.rust)
            } else {
                format!("Option<Keyed<{}>>", n.rust)
            },
            attrs,
        })?;
        conflicts.push(format!("{:?}", arg_id(&one)));
        if update {
            b.update_ids.push(arg_id(&one).to_owned());
        }
    }
    // A single-list message: the list's own repeatable flag.
    let flat = match (&n.flat, repeated) {
        (Some(flat), false) => Some(flat),
        _ => None,
    };
    let flat_id = flat.map(|f| ident(&singular(&f.name)));
    if let Some(flat) = flat {
        let (one_flat, flat_long) = (
            ident(&singular(&flat.name)),
            singular(&flat.name).to_kebab_case(),
        );
        let comment = docs::help(
            &flat.comment,
            &Vocabulary {
                flags: &b.vocabulary,
                fields: &BTreeSet::new(),
            },
        );
        let (ty, doc, _) = list_elements(&flat.elem, &one_flat, &flat_long, &comment);
        let replaced = if update {
            format!(
                "\n\nThe list is replaced whole: give every value to keep.{} Left as it is when none of these is given.",
                if emptied { format!(" `--no-{long}` removes it.") } else { String::new() }
            )
        } else {
            String::new()
        };
        let mut attrs = list_attrs(&flat.elem);
        attrs.push(format!("conflicts_with = {json:?}"));
        if required && !update {
            attrs.push(format!("required_unless_present = {json:?}"));
        }
        b.add_flag(Flag {
            ident: one_flat.clone(),
            long: flat_long,
            doc: format!("{doc}\n\nRepeat for more.{replaced}"),
            ty,
            attrs,
        })?;
        conflicts.push(format!("{one_flat:?}"));
        if update {
            b.update_ids.push(arg_id(&one_flat).to_owned());
        }
    }
    let json_ty = if repeated {
        format!("Vec<{}>", n.rust)
    } else {
        n.rust.clone()
    };
    // The JSON flag's one line is short: the long help has the rest.
    let label = {
        let spaced = name.replace('_', " ");
        let mut chars = spaced.chars();
        chars
            .next()
            .map(|c| c.to_uppercase().chain(chars).collect::<String>())
            .unwrap_or_default()
    };
    let json_short = if n.well_known {
        format!("{label} as its JSON value")
    } else {
        format!("{label} as JSON; {whole}")
    };
    let mut attrs = vec![format!("help = {json_short:?}")];
    attrs.extend(json_attrs(
        &json_ty,
        &n.full_name,
        required && !update && n.parser.is_none() && flat.is_none(),
    ));
    if let Some(id) = &flat_id {
        attrs.push(format!("conflicts_with = {:?}", arg_id(id)));
        if required && !update {
            attrs.push(format!("required_unless_present = {:?}", arg_id(id)));
        }
    }
    b.add_flag(Flag {
        ident: json.clone(),
        long: json_long.clone(),
        doc: format!("{}{replaced}", json_doc(comment, n, &one_long, repeated)),
        ty: format!("Option<JsonArg<{json_ty}>>"),
        attrs,
    })?;
    if update {
        b.update_ids.push(json.clone());
    }
    if emptied {
        b.add_flag(Flag {
            ident: none.clone(),
            long: format!("no-{long}"),
            doc: if repeated {
                format!("Remove all of its {}.", name.replace('_', " "))
            } else {
                format!("Remove its {}.", name.replace('_', " "))
            },
            ty: "bool".to_owned(),
            attrs: vec![format!("conflicts_with_all = [{}]", conflicts.join(", "))],
        })?;
        b.update_ids.push(none.clone());
    }

    // The value: from the JSON flag or the pairs, its names completed, each
    // element once in a list the API keeps unordered. An update says what
    // it replaces.
    let var = if update && !member {
        "value".to_owned()
    } else {
        fid.clone()
    };
    let all_keys: Vec<String> = n
        .keys
        .iter()
        .map(|k| format!("{:?}", k.name))
        .chain(n.json_only.iter().map(|k| format!("{k:?}")))
        .collect();
    let all_keys = all_keys.join(", ");
    let notice_json = match (update, repeated, n.well_known) {
        (false, _, _) | (true, false, true) => String::new(),
        (true, true, _) => format!("notice_replaced(\"--{json_long}\", {name:?}, json.0.len()); "),
        (true, false, false) => {
            format!("notice_reset(\"--{json_long}\", {name:?}, &[{all_keys}], &json.1); ")
        }
    };
    let notice_keyed = match (update, repeated) {
        (false, _) => String::new(),
        (true, true) => format!("notice_replaced(\"--{one_long}\", {name:?}, items.len()); "),
        (true, false) => {
            format!("notice_reset(\"--{one_long}\", {name:?}, &[{all_keys}], &keyed.given); ")
        }
    };
    let completions = completions(n, "item", &one_long);
    let binding = if completions.is_empty() {
        "let"
    } else {
        "let mut"
    };
    let mut statements = vec![match (n.parser.is_some(), repeated) {
        (true, true) => format!(
            "{binding} {var} = match args.{json} {{ Some(json) => {{ {notice_json}json.0 }} None => {{ let items: Vec<_> = args.{one}.into_iter().map(|keyed| keyed.value).collect(); {notice_keyed}items }} }};"
        ),
        (true, false) => format!(
            "{binding} {var} = match args.{json} {{ Some(json) => {{ {notice_json}Some(json.0) }} None => args.{one}.map(|keyed| {{ {notice_keyed}keyed.value }}) }};"
        ),
        (false, true) => format!(
            "{binding} {var} = match args.{json} {{ Some(json) => {{ {notice_json}json.0 }} None => Vec::new() }};"
        ),
        (false, false) => match flat {
            Some(flat) => {
                let one_flat = ident(&singular(&flat.name));
                let flat_long = singular(&flat.name).to_kebab_case();
                let (_, _, expr) = list_elements(&flat.elem, &one_flat, &flat_long, "");
                let field_id = &flat.ident;
                let notice = if update {
                    format!(
                        "notice_replaced(\"--{flat_long}\", {name:?}, args.{one_flat}.len()); "
                    )
                } else {
                    String::new()
                };
                let rest = if flat.others { ", ..Default::default()" } else { "" };
                let check = if flat.unordered {
                    format!("unique(&args.{one_flat}, \"--{flat_long}\")?; ")
                } else {
                    String::new()
                };
                format!(
                    "{binding} {var} = match args.{json} {{ Some(json) => {{ {notice_json}Some(json.0) }} None if args.{one_flat}.is_empty() => None, None => {{ {notice}{check}Some({} {{ {field_id}: {expr}{rest} }}) }} }};",
                    n.rust
                )
            }
            None => format!(
                "{binding} {var} = match args.{json} {{ Some(json) => {{ {notice_json}Some(json.0) }} None => None }};"
            ),
        },
    }];
    if !completions.is_empty() {
        let body = completions.join(" ");
        statements.push(if repeated {
            format!("for item in &mut {var} {{ {body} }}")
        } else {
            format!("if let Some(item) = &mut {var} {{ {body} }}")
        });
    }
    if unordered && repeated {
        statements.push(format!("unique(&{var}, \"--{one_long}\")?;"));
    }
    if !update || member {
        return Ok(statements);
    }
    let mut given = Vec::new();
    if emptied {
        given.push(format!("args.{none}"));
    }
    if n.parser.is_some() {
        given.push(if repeated {
            format!("!args.{one}.is_empty()")
        } else {
            format!("args.{one}.is_some()")
        });
    }
    if let Some(id) = &flat_id {
        given.push(format!("!args.{id}.is_empty()"));
    }
    given.push(format!("args.{json}.is_some()"));
    Ok(vec![format!(
        "if {} {{ {} body_field_set!(); }}",
        given.join(" || "),
        statements.join(" ")
    )])
}

/// The help of a nested message's `KEY=VALUE,...` flag: the field's, then
/// the form and every key.
fn keyed_doc(comment: &str, n: &Nested, json_long: &str, repeated: bool) -> String {
    let mut doc = comment.trim_end().to_owned();
    if !doc.is_empty() {
        doc.push_str("\n\n");
    }
    doc.push_str(if repeated {
        "One element as comma-separated KEY=VALUE pairs; repeat the flag for more. A key is a \
         field's name, with `_` or `-`. The keys:"
    } else {
        "As comma-separated KEY=VALUE pairs. A key is a field's name, with `_` or `-`. The keys:"
    });
    for key in &n.keys {
        let mut line = format!("\n\n`{}`", key.name);
        if key.required {
            line.push_str(", required");
        }
        line.push(':');
        if !key.comment.is_empty() {
            line.push(' ');
            line.push_str(&key.comment);
        }
        line.push_str(&key_hint(&key.kind));
        doc.push_str(&line);
    }
    let mut rest = Vec::new();
    if !n.json_only.is_empty() {
        let names: Vec<String> = n.json_only.iter().map(|f| format!("`{f}`")).collect();
        rest.push(format!(
            "{} {} set only through `--{json_long}`.",
            names.join(", "),
            if names.len() == 1 { "is" } else { "are" }
        ));
    }
    rest.push(format!(
        "A value with a comma in it goes through `--{json_long}` too."
    ));
    doc.push_str("\n\n");
    doc.push_str(&rest.join(" "));
    doc
}

/// The help of a message field's JSON flag.
fn json_doc(comment: &str, n: &Nested, keyed_long: &str, repeated: bool) -> String {
    let mut doc = String::new();
    if n.parser.is_none() && !comment.trim().is_empty() {
        doc.push_str(comment.trim_end());
        doc.push_str("\n\n");
    }
    if n.well_known {
        let what = if repeated {
            "A list of its values"
        } else {
            "Its value"
        };
        doc.push_str(&format!(
            "{what} as the API's JSON, as the command prints it; `@FILE` reads it from a file."
        ));
        return doc;
    }
    let what = if repeated {
        "The whole list as the API's JSON, an array of objects"
    } else {
        "As the API's JSON, an object"
    };
    doc.push_str(&format!(
        "{what} whose fields are named in camel case, as the command prints them, or as the API \
         definitions name them; `@FILE` reads it from a file. Each field and value is checked \
         before anything is sent, at any depth."
    ));
    // A resource name in it is never completed from parts.
    let names = n.keys.iter().any(|k| {
        matches!(&k.kind, Kind2::Reference(_))
            || matches!(&k.kind, Kind2::Optional(kind) if matches!(**kind, Kind2::Reference(_)))
    });
    if names {
        doc.push_str(
            " A resource name in it is a full name, `//{service}.origincloudapis.eu/{name}`, never a \
             relative name or an id, as in its KEY=VALUE form.",
        );
    }
    if n.parser.is_some() {
        doc.push_str(&format!(" Instead of `--{keyed_long}`."));
    }
    doc
}

/// The attributes of a message field's JSON flag, whose value is a `ty`.
fn json_attrs(ty: &str, message: &str, required: bool) -> Vec<String> {
    let mut attrs = vec![
        "value_name = \"JSON\"".to_owned(),
        format!("value_parser = |text: &str| json_arg::<{ty}>(text, {message:?})"),
    ];
    if required {
        attrs.push("required = true".to_owned());
    }
    attrs
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn name_patterns() {
        assert_eq!(
            variables("projects/{project}/zones/{zone}/volumes/{volume}"),
            ["project", "zone", "volume"]
        );
        assert_eq!(
            parent_pattern("projects/{project}/zones/{zone}/volumes/{volume}"),
            "projects/{project}/zones/{zone}"
        );
        assert_eq!(parent_pattern("storageClasses/{storage_class}"), "");
        assert_eq!(singular("tags"), "tag");
        assert_eq!(singular("addresses"), "address");
        assert_eq!(singular("policies"), "policy");
        assert_eq!(singular("boxes"), "box");
        assert_eq!(singular("names"), "name");
        assert_eq!(singular("status"), "status");
        assert_eq!(singular("data"), "data");
        assert_eq!(ident("type"), "r#type");
        assert_eq!(arg_id("r#type"), "type");
    }

    #[test]
    fn a_binding_template_is_a_name_pattern() {
        assert_eq!(
            pattern_of_template("projects/*/zones/*/operations/*").as_deref(),
            Some("projects/{project}/zones/{zone}/operations/{operation}")
        );
        assert_eq!(
            pattern_of_template("storageClasses/*").as_deref(),
            Some("storageClasses/{storage_class}")
        );
        for bad in [
            "projects/*/zones",
            "*",
            "projects/**",
            "projects/*/zones/{zone}",
            "",
        ] {
            assert_eq!(pattern_of_template(bad), None, "{bad}");
        }
    }
}
