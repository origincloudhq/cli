//! What the generated commands share: the SDK clients, resource names from
//! their parts, durations, and the output.

use std::collections::BTreeMap;
use std::net::IpAddr;
use std::sync::Arc;

use anyhow::{anyhow, bail, Context as _};
use origincloud_core::credentials::{Credentials, TokenFuture};
use origincloud_core::names::{FullName, DOMAIN, RESOURCE_SERVICES};
use origincloud_core::{Client, Operation};
use serde::de::DeserializeOwned;
use serde::Serialize;

use super::consistency;
use crate::config::{ClientProfile, OutputFormat};
use crate::confirm::Confirmed;
use crate::handler::tag_args::TagArg;
use crate::identity::{is_resource_id, RESOURCE_ID_RULE};
pub use crate::output::Listing;
use crate::output::{
    CommandResult, Refusal, Refused, SerializableOutput, SerializationError, Shape,
};
use crate::progress::{self, Spinner};

/// What the runtime knows of a generated group, which the generator writes
/// in `generated/services.rs`.
pub struct Group {
    /// `pvs`, as in `origin pvs`.
    pub name: &'static str,
    /// The environment variable of its `--endpoint`, its own:
    /// `ORIGINCLOUD_PVS_ENDPOINT`.
    pub endpoint_variable: &'static str,
    /// Whether, with a region, its calls go to the region's host, as the
    /// SDK's clients say, and as its `--endpoint` help says.
    #[allow(dead_code)]
    pub regional: bool,
    /// The endpoint its calls go to through `client`.
    #[allow(dead_code)]
    pub service: fn(&Client) -> origincloud_core::Service,
}

/// The group whose `--endpoint` redirects the zone lookup of a list given no
/// `--zone`.
const LOCATION: &str = "location";

/// What a command runs with: the profile, its group, and the group's
/// endpoint override.
pub struct Context<'a> {
    profile: &'a ClientProfile,
    group: &'static Group,
    /// The base URL every call of the group goes to instead of the
    /// service's own host.
    endpoint: Option<String>,
}

impl<'a> Context<'a> {
    /// The context of a command of `group`, with the endpoint its
    /// `--endpoint`, or its own variable, names, which must be `https://`,
    /// or `http://` to this machine. Using one is said on standard error, so
    /// that it is never forgotten in a shell's environment.
    pub fn new(
        profile: &'a ClientProfile,
        group: &'static Group,
        endpoint: Option<&str>,
    ) -> anyhow::Result<Self> {
        let endpoint = endpoint.map(check_endpoint).transpose()?;
        if let Some(endpoint) = &endpoint {
            eprintln!(
                "Sending the `origin {}` calls to {endpoint}, from --endpoint or {}, instead of \
                 the service's own host.",
                group.name, group.endpoint_variable
            );
        }
        Ok(Self {
            profile,
            group,
            endpoint,
        })
    }

    /// The format in effect for this invocation.
    pub fn output_format(&self) -> OutputFormat {
        crate::output::format_for_stdout(self.profile.output_format)
    }

    /// [`ClientProfile::identity_flags`] of this invocation, as text a
    /// file can hold.
    pub fn invocation_flags(&self) -> anyhow::Result<Vec<String>> {
        self.profile
            .identity_flags()?
            .into_iter()
            .map(|flag| {
                flag.into_string()
                    .map_err(|_| anyhow!("the path of --config isn't UTF-8"))
            })
            .collect()
    }

    /// The client of a command that changes nothing irreversibly.
    pub fn client(&self) -> anyhow::Result<ReadClient> {
        Ok(ReadClient(self.build(self.endpoint.as_deref())?))
    }

    /// The client of a delete, or of an irreversible change: only to be had
    /// with the proof that `--yes` was given.
    pub fn confirmed_client(&self, _confirmed: Confirmed) -> anyhow::Result<ConfirmedClient> {
        Ok(ConfirmedClient(self.build(self.endpoint.as_deref())?))
    }

    /// The client of the location service, for the zone lookup of a list
    /// given no `--zone`: not the group's endpoint override, which is for
    /// the group's own service, but the location group's, from its
    /// variable, when one is set.
    fn location_client(&self) -> anyhow::Result<ReadClient> {
        if self.group.name == LOCATION {
            return self.client();
        }
        let variable = super::generated::GROUPS
            .iter()
            .find(|g| g.name == LOCATION)
            .map(|g| g.endpoint_variable);
        let endpoint = variable.and_then(|v| {
            std::env::var(v)
                .ok()
                .filter(|e| !e.is_empty())
                .map(|e| (v, e))
        });
        match endpoint {
            Some((variable, endpoint)) => {
                let endpoint = check_endpoint_as(variable, &endpoint)?;
                eprintln!(
                    "Looking up the zones at {endpoint}, from {variable}, instead of the location \
                     service's own host."
                );
                Ok(ReadClient(self.build(Some(&endpoint))?))
            }
            None => {
                if self.endpoint.is_some() {
                    eprintln!(
                        "Looking up the zones at the location service's own host{}.",
                        variable
                            .map(|v| format!(", which {v} would redirect"))
                            .unwrap_or_default()
                    );
                }
                Ok(ReadClient(self.build(None)?))
            }
        }
    }

    fn build(&self, endpoint: Option<&str>) -> anyhow::Result<Client> {
        let credentials = super::credentials::credentials().map_err(api_error)?;
        self.build_with(
            endpoint,
            Shared(credentials),
            super::credentials::principal(),
        )
    }

    /// [`Context::build`] with `credentials` instead of the CLI's, acting
    /// as `principal` where that is known without asking them.
    fn build_with(
        &self,
        endpoint: Option<&str>,
        credentials: impl Credentials + 'static,
        principal: Option<String>,
    ) -> anyhow::Result<Client> {
        let mut builder = Client::builder()
            .user_agent(format!("origin-cli/{}", env!("CARGO_PKG_VERSION")))
            .region(
                self.profile
                    .region_in_effect()
                    .map(|(region, _)| region)
                    .unwrap_or_default(),
            );
        // The CLI has already resolved the account to impersonate, the
        // flag before the variable before the profile, and wrapped the
        // credentials in it: the empty name keeps the SDK from wrapping
        // them again from the variable.
        let (credentials, tokens) = consistency::keep_in_file(credentials, principal);
        builder = builder
            .credentials(credentials)
            .consistency_token_store(tokens)
            .impersonate_service_account("");
        if let Some(endpoint) = endpoint {
            builder = builder.endpoint(endpoint);
        }
        builder.build().map_err(api_error)
    }

    /// The resource names of a command, from its name-part flags (such as
    /// `--project`), each `None` when not given.
    pub fn names(&self, parts: &[(&'static str, Option<&str>)]) -> Names {
        let profile = |var: &str, value: &Option<String>| {
            value.clone().map(|v| {
                let from = format!(
                    "ORIGINCLOUD_{}, or the profile's default-{var}",
                    var.to_uppercase()
                );
                (var.to_owned(), (v, from))
            })
        };
        let region = self
            .profile
            .region_in_effect()
            .map(|(v, from)| ("region".to_owned(), (v, from.describe().to_owned())));
        Names {
            given: parts
                .iter()
                .filter_map(|(var, value)| value.map(|v| ((*var).to_owned(), v.to_owned())))
                .collect(),
            learned: BTreeMap::new(),
            target: None,
            defaults: [
                profile("project", &self.profile.default_project),
                profile("zone", &self.profile.default_zone),
                region,
            ]
            .into_iter()
            .flatten()
            .collect(),
        }
    }
}

/// The client of `origin mcp serve`'s calls to `service`, made as the
/// group's commands make theirs: the region in effect, the SDK's
/// credentials from the environment or the login session, and the group's
/// endpoint variable, such as `ORIGINCLOUD_PVS_ENDPOINT`. It goes around
/// [`Context::confirmed_client`]: the MCP client's approval of a tool
/// marked destructive stands in for `--yes`, which an agent can't give.
pub(crate) fn mcp_client(profile: &ClientProfile, service: &str) -> anyhow::Result<Client> {
    let ctx = service_context(profile, service)?;
    ctx.build(ctx.endpoint.as_deref())
}

/// The client of `origin id login`'s call to `service` as the person who
/// has just signed in, with their session's access token `token`: never
/// the credentials a command would find, where a credentials file or a CI
/// job's token comes before the session, nor the service account the
/// commands may impersonate. The group's endpoint variable redirects it,
/// as it does the group's commands.
pub(crate) fn session_client(
    profile: &ClientProfile,
    service: &str,
    token: &str,
) -> anyhow::Result<Client> {
    let ctx = service_context(profile, service)?;
    ctx.build_with(
        ctx.endpoint.as_deref(),
        origincloud_core::credentials::AccessToken::new(token),
        None,
    )
}

/// The context of `service`'s group outside its commands, with the
/// endpoint its variable names, such as `ORIGINCLOUD_PVS_ENDPOINT`.
fn service_context<'a>(profile: &'a ClientProfile, service: &str) -> anyhow::Result<Context<'a>> {
    let group = super::generated::GROUPS
        .iter()
        .copied()
        .find(|g| g.name == service)
        .ok_or_else(|| anyhow!("the CLI has no group for the service {service}"))?;
    let endpoint = std::env::var(group.endpoint_variable)
        .ok()
        .filter(|e| !e.is_empty());
    Context::new(profile, group, endpoint.as_deref())
        .with_context(|| group.endpoint_variable.to_owned())
}

/// `endpoint`, if it is an `https://` URL, or an `http://` one to this
/// machine.
pub(crate) fn check_endpoint(endpoint: &str) -> anyhow::Result<String> {
    check_endpoint_as("--endpoint", endpoint)
}

/// [`check_endpoint`], naming `what` (a flag or an environment variable) in
/// its errors.
pub(crate) fn check_endpoint_as(what: &str, endpoint: &str) -> anyhow::Result<String> {
    let url = url::Url::parse(endpoint)
        .ok()
        .filter(|u| u.has_host())
        .ok_or_else(|| anyhow!("{what} {endpoint:?} isn't an absolute URL"))?;
    let loopback = match url.host() {
        Some(url::Host::Domain(host)) => host.eq_ignore_ascii_case("localhost"),
        Some(url::Host::Ipv4(ip)) => IpAddr::V4(ip).is_loopback(),
        Some(url::Host::Ipv6(ip)) => IpAddr::V6(ip).is_loopback(),
        None => false,
    };
    match url.scheme() {
        "https" => Ok(endpoint.to_owned()),
        "http" if loopback => Ok(endpoint.to_owned()),
        "http" => bail!(
            "{what} {endpoint}: http:// is only for this machine (localhost, 127.0.0.1, [::1]); use https://"
        ),
        other => bail!("{what} {endpoint}: {other}:// isn't supported; use https://"),
    }
}

/// Credentials the SDK found in the environment.
#[derive(Debug)]
struct Shared(Arc<dyn Credentials>);

impl Credentials for Shared {
    fn token(&self) -> TokenFuture<'_> {
        self.0.token()
    }
}

/// The client every call that changes nothing irreversibly goes through.
pub struct ReadClient(Client);

impl ReadClient {
    pub(super) fn sdk(&self) -> &Client {
        &self.0
    }
}

/// The client deletes and irreversible changes go through, which only
/// [`Context::confirmed_client`] makes, from a [`Confirmed`].
pub struct ConfirmedClient(Client);

impl ConfirmedClient {
    pub(super) fn sdk(&self) -> &Client {
        &self.0
    }
}

/// The zones that offer `service`, by id, in catalog order, from the
/// location service.
pub async fn zones(ctx: &Context<'_>, service: &str) -> anyhow::Result<Vec<String>> {
    use origincloud_location::v1beta1::{ListZonesRequest, LocationClient};
    let client = ctx.location_client()?;
    let listed = LocationClient::new(client.sdk())
        .list_zones(ListZonesRequest::default())
        .await
        .map_err(api_error)
        .context("listing the zones")?;
    Ok(listed
        .zones
        .into_iter()
        .filter(|z| z.services.iter().any(|s| s == service))
        .filter_map(|z| z.name.rsplit('/').next().map(str::to_owned))
        .collect())
}

/// Resource names from their parts, for the command's own target: a part
/// comes from its flag (`--project`), else from a whole name given to the
/// target's flag or to a parent's (`--security-group`), else from the
/// environment or the profile. A reference to another resource completes an
/// id from them too: see [`reference`].
#[derive(Clone)]
pub struct Names {
    given: BTreeMap<String, String>,
    /// Parts learned from whole names, with the flag and value each came
    /// from.
    learned: BTreeMap<String, (String, String)>,
    /// The defaults of `project`, `zone` and `region`, with where each came
    /// from.
    defaults: BTreeMap<String, (String, String)>,
    /// The part the command's own target is the id of, once known
    /// ([`Names::with_target`]): a reference to a child of the target
    /// completes its id from it.
    target: Option<String>,
}

/// The flag of a name part: `--project`.
fn flag(var: &str) -> String {
    format!("--{}", var.replace('_', "-"))
}

/// The variable of a pattern segment, `{project}`, or `None` for a literal.
fn variable(segment: &str) -> Option<&str> {
    segment.strip_prefix('{').and_then(|s| s.strip_suffix('}'))
}

/// `value`, given to `source`, if it can be one segment of a name.
fn checked(source: &str, value: &str) -> anyhow::Result<String> {
    if is_resource_id(value) {
        Ok(value.to_owned())
    } else {
        bail!("{source}: {value:?} isn't an id: {RESOURCE_ID_RULE}")
    }
}

/// The hosts of `services`, for a message: `pvs.origincloudapis.eu`, or
/// several joined with "or".
fn hosts(services: &[&str]) -> String {
    let hosts: Vec<String> = services.iter().map(|s| format!("{s}.{DOMAIN}")).collect();
    match hosts.as_slice() {
        [first @ .., last] if !first.is_empty() => format!("{} or {last}", first.join(", ")),
        _ => hosts.join(""),
    }
}

/// The relative name `value`, given to `source`, names: a full name,
/// `//{service}.origincloudapis.eu/{relative}`, of one of `services` (the
/// services of the type the flag refers to), checked with the SDK's
/// [`FullName`], or a relative name as it is. `None` for an id, which has
/// no `/`.
fn relative_name<'v>(
    services: &[&str],
    source: &str,
    value: &'v str,
) -> anyhow::Result<Option<&'v str>> {
    if !value.starts_with("//") {
        return Ok(value.contains('/').then_some(value));
    }
    if cfg!(feature = "test-services") {
        // A test service's full name, which the SDK lists no host for, in
        // the form `full_name` gives it.
        if let Some(relative) = services
            .iter()
            .filter(|s| !RESOURCE_SERVICES.contains(s))
            .find_map(|s| value.strip_prefix(&format!("//{s}.{DOMAIN}/")))
        {
            return Ok(Some(relative));
        }
    }
    let name = FullName::parse(value).map_err(|e| anyhow!("{source}: {e}"))?;
    if !services.contains(&name.service()) {
        bail!(
            "{source}: {value:?} is a name on {}, but {source} takes a name on {}",
            name.host(),
            hosts(services)
        );
    }
    Ok(Some(&value[value.len() - name.relative().len()..]))
}

/// The name a reference flag or key, `source`, sends for `value`: a full
/// name of the resource, on the host of a service of `services` (those of
/// the type it refers to), with a relative name of one of `patterns`, sent
/// as given. A relative name or an id is refused: see [`reference`] for the
/// forms a command's flags take.
pub fn full_reference(
    patterns: &[&str],
    services: &[&str],
    source: &str,
    value: &str,
) -> anyhow::Result<String> {
    if !value.starts_with("//") {
        bail!("{}", not_a_full_name(patterns, services, source, value));
    }
    let bare = without_version(patterns, source, value)?;
    let relative = relative_name(services, source, bare)?.expect("a full name has a relative name");
    parse_any(patterns, relative).map_err(|e| anyhow!("{source}: {e}"))?;
    Ok(value.to_owned())
}

/// The name a reference flag or key, `source`, sends for `value`, a
/// reference to a resource of `patterns` on `services`' host: always a full
/// name, sent as the API requires. `value` is
///
/// - a full name, accepted as it is, whatever scope it is in;
/// - for a catalog entry, a pattern with no parent (`roles/{role}`), its id
///   or its relative name;
/// - for a resource with parents, its id, completed with the parts of the
///   command's scope, `names` (`--project`, `--zone`, `--region`, or their
///   defaults) and its target (`Names::with_target`), when the type has
///   one pattern on one service. A part that
///   can't be known is refused, naming its flag.
///
/// Any other form is refused with the full name's form.
pub fn reference(
    names: &Names,
    patterns: &[&str],
    services: &[&str],
    source: &str,
    value: &str,
) -> anyhow::Result<String> {
    if value.starts_with("//") {
        return full_reference(patterns, services, source, value);
    }
    let (&[pattern], &[service]) = (patterns, services) else {
        bail!("{}", not_a_full_name(patterns, services, source, value));
    };
    let parts = variables(pattern);
    // Only the parts of the command's scope, and its target, can be
    // completed.
    if !parts[..parts.len().saturating_sub(1)].iter().all(|var| {
        matches!(*var, "project" | "zone" | "region") || names.target.as_deref() == Some(*var)
    }) {
        bail!("{}", not_a_full_name(patterns, services, source, value));
    }
    if value.contains('/') {
        // The relative name of a catalog entry, as `roles/compute.admin`.
        if parts.len() != 1 {
            bail!("{}", not_a_full_name(patterns, services, source, value));
        }
        let bare = without_version(patterns, source, value)?;
        let (_, parts) = parse_any(patterns, bare).map_err(|e| anyhow!("{source}: {e}"))?;
        let (_, id) = parts.last().expect("a pattern with a variable");
        return Ok(format!(
            "//{service}.{DOMAIN}/{}",
            compose_reference(names, pattern, source, id, &value[bare.len()..])?
        ));
    }
    let bare = without_version(patterns, source, value)?;
    let relative = compose_reference(names, pattern, source, bare, &value[bare.len()..])?;
    Ok(format!("//{service}.{DOMAIN}/{relative}"))
}

/// The value a shortcut flag, `source`, puts into its message's field, a
/// reference: [`reference`]'s name for an id or a relative name. A full name
/// goes in as given, to be checked with the message as its JSON is, since a
/// field may name a resource of a type its reference doesn't declare, as an
/// image does a public one.
pub fn shortcut_reference(
    names: &Names,
    patterns: &[&str],
    services: &[&str],
    source: &str,
    value: &str,
) -> anyhow::Result<String> {
    if value.starts_with("//") {
        return Ok(value.to_owned());
    }
    reference(names, patterns, services, source, value)
}

/// The relative name of `pattern` whose last part is the id `id`, the others
/// from `names`, with `version` after it.
fn compose_reference(
    names: &Names,
    pattern: &str,
    source: &str,
    id: &str,
    version: &str,
) -> anyhow::Result<String> {
    let name = names
        .compose(pattern, Some((source.trim_start_matches("--"), id)))
        .map_err(|e| {
            if is_resource_id(id) {
                anyhow!("{source}: {id:?} is an id, completed with the command's scope: {e}")
            } else {
                e
            }
        })?;
    Ok(format!("{name}{version}"))
}

/// The names whose last segment may be followed by a version, `@{version}`,
/// `@default` or `@latest`: the API resolves it when the name is used.
const VERSIONED: &[&str] = &["projects/{project}/launchTemplates/{launch_template}"];

/// `value` without the version a name of `patterns` may end in, when one of
/// them takes it, which the SDK's names don't hold; `value` as it is
/// otherwise. A version that is none of those is refused.
fn without_version<'v>(patterns: &[&str], source: &str, value: &'v str) -> anyhow::Result<&'v str> {
    if !patterns.iter().any(|p| VERSIONED.contains(p)) {
        return Ok(value);
    }
    let Some((bare, version)) = value.rsplit_once('@') else {
        return Ok(value);
    };
    // Only the last segment is versioned.
    if version.contains('/') {
        return Ok(value);
    }
    if !matches!(version, "default" | "latest") && !version.parse::<u32>().is_ok_and(|n| n > 0) {
        bail!(
            "{source}: the version {version:?} of {bare:?} is neither a number, `default` nor \
             `latest`"
        );
    }
    Ok(bare)
}

/// The refusal of `value`, a relative name or an id given to `source`, a
/// reference: it takes the full name, shown in its form.
fn not_a_full_name(patterns: &[&str], services: &[&str], source: &str, value: &str) -> String {
    let what = if value.contains('/') {
        "a relative name"
    } else {
        "an id"
    };
    let form = match (services.first(), patterns.first()) {
        (Some(service), Some(pattern)) => format!("such as //{service}.{DOMAIN}/{pattern}"),
        _ => format!("//{{service}}.{DOMAIN}/{{name}}"),
    };
    format!("{source}: {value:?} is {what}; give the resource's full name, {form}")
}

/// The name a reference at `source` in a JSON value sends for `value`, the
/// field referring to a type of `service`: its full name, as given.
pub(crate) fn json_reference(service: &str, source: &str, value: &str) -> Result<String, String> {
    let services = [service];
    if !value.starts_with("//") {
        return Err(not_a_full_name(&[], &services, source, value));
    }
    relative_name(&services, source, value).map_err(|e| e.to_string())?;
    Ok(value.to_owned())
}

impl Names {
    /// The names with the part `var` set to `value`, as if given by its flag.
    pub fn with_part(&self, var: &str, value: &str) -> Names {
        let mut names = self.clone();
        names.given.insert(var.to_owned(), value.to_owned());
        names
    }

    /// The names with the command's own target, the part `var`, known to
    /// be the id `id`: a reference to a child of the target (a key's
    /// version, `--key-version` beside `--key`) completes its id with it.
    pub fn with_target(&self, var: &str, id: &str) -> Names {
        let mut names = self.with_part(var, id);
        names.target = Some(var.to_owned());
        names
    }

    /// Checks the parts of `pattern` other than `var` are at hand, before
    /// `var` is known.
    pub fn check_without(&self, pattern: &str, var: &str) -> anyhow::Result<()> {
        self.with_part(var, "placeholder").name(pattern).map(drop)
    }

    /// Learns the parts of `value`, given to the flag `--{leaf_flag}` of the
    /// command's own target, when it is a whole name, full (on the host of
    /// one of `services`) or relative, of one of `patterns`. A part that
    /// disagrees with its flag, or with another whole name, is refused.
    pub fn learn(
        &mut self,
        patterns: &[&str],
        services: &[&str],
        leaf_flag: &str,
        value: Option<&str>,
    ) -> anyhow::Result<()> {
        let source = format!("--{leaf_flag}");
        let Some(value) = value else {
            return Ok(());
        };
        let Some(relative) = relative_name(services, &source, value)? else {
            return Ok(());
        };
        let (pattern, parts) =
            parse_any(patterns, relative).map_err(|e| anyhow!("{source}: {e}"))?;
        let parents = variables(pattern).len() - 1;
        self.learn_parts(parts.into_iter().take(parents), &source, value)
    }

    /// Learns the parts of the whole name given to the flag of the part
    /// `var`, a parent of the command's own target, such as
    /// `--security-group` of a rule: full (on the host of one of
    /// `services`) or relative, of `pattern`, which ends with `var`. The
    /// part itself is then the name's last segment, its id. An id given to
    /// the flag is left as it is.
    pub fn learn_part(
        &mut self,
        pattern: &str,
        services: &[&str],
        var: &str,
    ) -> anyhow::Result<()> {
        self.learn_part_any(&[pattern], services, var)
    }

    /// [`Names::learn_part`] of a parent with several patterns, which end
    /// with `var`.
    pub fn learn_part_any(
        &mut self,
        patterns: &[&str],
        services: &[&str],
        var: &str,
    ) -> anyhow::Result<()> {
        let source = flag(var);
        let Some(value) = self.given.get(var).cloned() else {
            return Ok(());
        };
        let Some(relative) = relative_name(services, &source, &value)? else {
            return Ok(());
        };
        let (_, mut parts) = parse_any(patterns, relative).map_err(|e| anyhow!("{source}: {e}"))?;
        let (_, id) = parts.pop().expect("a pattern ending with its part");
        self.given.insert(var.to_owned(), id);
        self.learn_parts(parts.into_iter(), &source, &value)
    }

    /// Records `parts`, from the whole name `value` given to `source`,
    /// refusing one that disagrees with its flag or with another whole name.
    fn learn_parts(
        &mut self,
        parts: impl Iterator<Item = (String, String)>,
        source: &str,
        value: &str,
    ) -> anyhow::Result<()> {
        for (var, part) in parts {
            if let Some(given) = self.given.get(var.as_str()) {
                if *given != part {
                    bail!(
                        "{} {given} differs from the {var} of {source} {value}",
                        flag(&var)
                    );
                }
            }
            if let Some((other, from)) = self.learned.get(&var) {
                if *other != part {
                    bail!("the {var} of {source} {value} differs from the {var} of {from}");
                }
            }
            self.learned
                .insert(var, (part, format!("{source} {value}")));
        }
        Ok(())
    }

    /// Refuses more than one of `vars`, the roots of names that differ in
    /// them alone, given by a flag or a whole name.
    pub fn one_of(&self, vars: &[&str]) -> anyhow::Result<()> {
        let sources: Vec<String> = vars
            .iter()
            .filter_map(|var| match self.given.get(*var) {
                Some(value) => Some(format!("{} {value}", flag(var))),
                None => self.learned.get(*var).map(|(_, from)| from.clone()),
            })
            .collect();
        if let [first, second, ..] = sources.as_slice() {
            bail!("{first} and {second} name two different parents");
        }
        Ok(())
    }

    /// The pattern of `patterns`, which differ in one part alone (their
    /// root, or their location), whose such part is given by its flag or a
    /// whole name. No default names one.
    fn alternative<'p>(&self, patterns: &[&'p str]) -> anyhow::Result<&'p str> {
        let shared = |var: &&str| patterns.iter().all(|p| variables(p).contains(var));
        let differing: Vec<&str> = patterns
            .iter()
            .filter_map(|pattern| variables(pattern).into_iter().find(|v| !shared(v)))
            .collect();
        patterns
            .iter()
            .zip(&differing)
            .find(|(_, var)| self.given.contains_key(**var) || self.learned.contains_key(**var))
            .map(|(pattern, _)| *pattern)
            .ok_or_else(|| {
                let flags: Vec<String> = differing.iter().map(|var| flag(var)).collect();
                anyhow!(
                    "{} is required: give it, or a whole name which has it",
                    flags.join(" or ")
                )
            })
    }

    /// [`Names::name`] of a parent with several patterns, which differ in
    /// their roots alone.
    pub fn name_any(&self, patterns: &[&str]) -> anyhow::Result<String> {
        self.name(self.alternative(patterns)?)
    }

    /// [`Names::target`] of a resource whose patterns differ in their roots
    /// alone: an id is completed into the one whose root is given.
    pub fn target_any(
        &self,
        patterns: &[&str],
        services: &[&str],
        leaf_flag: &str,
        value: &str,
    ) -> anyhow::Result<String> {
        if relative_name(services, &format!("--{leaf_flag}"), value)?.is_some() {
            return self.target(patterns, services, leaf_flag, value);
        }
        self.target(&[self.alternative(patterns)?], services, leaf_flag, value)
    }

    /// The name of `pattern`, every part from its flag.
    pub fn name(&self, pattern: &str) -> anyhow::Result<String> {
        self.compose(pattern, None)
    }

    /// The relative name of the command's own target `value`, given to
    /// `--{leaf_flag}`, a resource with `patterns`: a whole name, full (on
    /// the host of one of `services`) or relative, of any of them, once
    /// checked, or its id, completed into the first with the other parts'
    /// flags. A request's path is always the relative name.
    pub fn target(
        &self,
        patterns: &[&str],
        services: &[&str],
        leaf_flag: &str,
        value: &str,
    ) -> anyhow::Result<String> {
        let source = format!("--{leaf_flag}");
        if let Some(relative) = relative_name(services, &source, value)? {
            parse_any(patterns, relative).map_err(|e| anyhow!("{source}: {e}"))?;
            return Ok(relative.to_owned());
        }
        let pattern = patterns
            .first()
            .ok_or_else(|| anyhow!("{source}: its resource has no name pattern"))?;
        self.compose(pattern, Some((leaf_flag, value)))
    }

    /// The name of `pattern`, its last part the id `leaf` (`(flag, value)`)
    /// when given, and the others from their flags.
    fn compose(&self, pattern: &str, leaf: Option<(&str, &str)>) -> anyhow::Result<String> {
        let segments: Vec<&str> = pattern.split('/').collect();
        let last = segments.iter().rposition(|s| variable(s).is_some());
        let mut out = Vec::with_capacity(segments.len());
        for (i, segment) in segments.iter().enumerate() {
            let Some(var) = variable(segment) else {
                out.push((*segment).to_owned());
                continue;
            };
            match leaf {
                Some((leaf_flag, value)) if Some(i) == last => {
                    out.push(checked(&format!("--{leaf_flag}"), value)?);
                }
                _ => out.push(self.part(var)?),
            }
        }
        Ok(out.join("/"))
    }

    fn part(&self, var: &str) -> anyhow::Result<String> {
        if let Some(value) = self.given.get(var) {
            return checked(&flag(var), value);
        }
        if let Some((value, _)) = self.learned.get(var) {
            return Ok(value.clone());
        }
        // The region of the zone this command is given.
        if var == "region" {
            let zone = self
                .given
                .get("zone")
                .or_else(|| self.learned.get("zone").map(|(zone, _)| zone));
            if let Some(region) = zone.and_then(|z| crate::identity::region_of_zone(z)) {
                return Ok(region.to_owned());
            }
        }
        if let Some((value, from)) = self.defaults.get(var) {
            return checked(from, value);
        }
        let key = match var {
            "project" | "zone" => format!("default-{var}"),
            "region" => "region".to_owned(),
            _ => bail!("{} is required", flag(var)),
        };
        bail!(
            "{} is required: give it, set ORIGINCLOUD_{}, or set a default with \
             `origin config profile-set {key} <{var}>`",
            flag(var),
            var.to_uppercase()
        )
    }
}

fn variables(pattern: &str) -> Vec<&str> {
    pattern.split('/').filter_map(variable).collect()
}

/// The parts of `name`, a whole name of `pattern`, by variable, or `None`
/// when it isn't one. The SDK's check of a name against its path template
/// decides: each literal segment as the pattern has it, and each part one
/// segment, not empty, `.` or `..`.
fn parse(pattern: &str, name: &str) -> Option<Vec<(String, String)>> {
    let template: Vec<&str> = pattern
        .split('/')
        .map(|s| if variable(s).is_some() { "*" } else { s })
        .collect();
    origincloud_core::path_value("name", name, &template.join("/")).ok()?;
    Some(
        pattern
            .split('/')
            .zip(name.split('/'))
            .filter_map(|(p, n)| variable(p).map(|var| (var.to_owned(), n.to_owned())))
            .collect(),
    )
}

/// The pattern of `patterns` that `name` is a whole name of, the first that
/// fits, and its parts by variable.
fn parse_any<'p>(
    patterns: &[&'p str],
    name: &str,
) -> anyhow::Result<(&'p str, Vec<(String, String)>)> {
    patterns
        .iter()
        .find_map(|pattern| parse(pattern, name).map(|parts| (*pattern, parts)))
        .ok_or_else(|| {
            let forms = match patterns {
                [] => String::new(),
                [only] => (*only).to_owned(),
                [first @ .., last] => format!("{} or {last}", first.join(", ")),
            };
            anyhow!("{name:?} isn't a name of the form {forms}")
        })
}

/// The shortest period a point can be computed over: a value is collected
/// every 30 seconds and a point needs two inside its period.
const SHORTEST_PERIOD_SECONDS: i64 = 60;

/// The points a window asks for, by default.
const WINDOW_POINTS: i64 = 60;

/// A time window from the flags of a command taking one: the end is `end`,
/// else now; the start is `start`, else `since` before the end; the period
/// is `period`, else the window's length divided by 60, rounded up to whole
/// seconds, at least a minute.
pub fn time_window(
    start: Option<origincloud_core::protobuf::Timestamp>,
    since: Option<origincloud_core::protobuf::Duration>,
    end: Option<origincloud_core::protobuf::Timestamp>,
    period: Option<origincloud_core::protobuf::Duration>,
) -> anyhow::Result<(
    origincloud_core::protobuf::Timestamp,
    origincloud_core::protobuf::Timestamp,
    origincloud_core::protobuf::Duration,
)> {
    window_at(chrono::Utc::now(), start, since, end, period)
}

fn window_at(
    now: chrono::DateTime<chrono::Utc>,
    start: Option<origincloud_core::protobuf::Timestamp>,
    since: Option<origincloud_core::protobuf::Duration>,
    end: Option<origincloud_core::protobuf::Timestamp>,
    period: Option<origincloud_core::protobuf::Duration>,
) -> anyhow::Result<(
    origincloud_core::protobuf::Timestamp,
    origincloud_core::protobuf::Timestamp,
    origincloud_core::protobuf::Duration,
)> {
    use origincloud_core::protobuf::{Duration, Timestamp};
    // Now, to the second: the window then ends where the periods can.
    let end = end.unwrap_or(Timestamp {
        seconds: now.timestamp(),
        nanos: 0,
    });
    let start = match (start, since) {
        (Some(start), _) => start,
        (None, Some(since)) => {
            let seconds = end
                .seconds
                .checked_sub(since.seconds)
                .filter(|_| since.seconds >= 0 && since.nanos >= 0)
                .ok_or_else(|| anyhow!("--since: {}s is too long before the end", since.seconds))?;
            let (seconds, nanos) = if since.nanos > end.nanos {
                (seconds - 1, 1_000_000_000 - (since.nanos - end.nanos))
            } else {
                (seconds, end.nanos - since.nanos)
            };
            Timestamp { seconds, nanos }
        }
        (None, None) => bail!("give --start-time or --since"),
    };
    if end < start {
        bail!("the window ends before it starts: give an end not before the start");
    }
    let period = period.unwrap_or_else(|| {
        let length = end.seconds - start.seconds + i64::from(end.nanos > start.nanos);
        Duration {
            seconds: ((length + WINDOW_POINTS - 1) / WINDOW_POINTS).max(SHORTEST_PERIOD_SECONDS),
            nanos: 0,
        }
    });
    Ok((start, end, period))
}

/// A duration flag's value: whole numbers of days, hours, minutes, seconds
/// and milliseconds, largest first, such as `30s`, `2m`, `1m30s`, `500ms` or
/// `7d`. A day is 24 hours.
pub fn duration(value: &str) -> Result<origincloud_core::protobuf::Duration, String> {
    let invalid =
        || format!("{value:?} isn't a duration: expected one such as 30s, 2m, 1m30s or 7d");
    let mut total = std::time::Duration::ZERO;
    let mut rest = value;
    // The units in the order they may appear, each at most once.
    let mut units: &[(&str, u64)] = &[
        ("d", 86_400_000),
        ("h", 3_600_000),
        ("m", 60_000),
        ("s", 1_000),
        ("ms", 1),
    ];
    while !rest.is_empty() {
        let digits = rest.bytes().take_while(u8::is_ascii_digit).count();
        if digits == 0 {
            return Err(invalid());
        }
        let number: u64 = rest[..digits].parse().map_err(|_| invalid())?;
        let after = &rest[digits..];
        let letters = after.bytes().take_while(u8::is_ascii_alphabetic).count();
        let unit = &after[..letters];
        let at = units
            .iter()
            .position(|(u, _)| *u == unit)
            .ok_or_else(invalid)?;
        let millis = number.checked_mul(units[at].1).ok_or_else(invalid)?;
        total = total
            .checked_add(std::time::Duration::from_millis(millis))
            .ok_or_else(invalid)?;
        units = &units[at + 1..];
        rest = &after[letters..];
    }
    if value.is_empty() {
        return Err(invalid());
    }
    Ok(total.into())
}

// What the flags of a configuration block use.
use super::config_block::whole_numbers;
pub use super::config_block::{config_block, with_config_block};

// What the flags of nested messages, JSON values and timestamps use.
#[allow(unused_imports)]
pub use super::nested::{
    json_arg, key_bool, key_duration, key_enum, key_scalar, key_timestamp, key_values,
    notice_replaced, notice_reset, required_keys, timestamp, unique, unknown_key, with_shortcuts,
    JsonArg, Keyed, Shortcut,
};

/// `--tag KEY=VALUE` values as a map field.
pub fn tags(tags: &[TagArg]) -> BTreeMap<String, String> {
    tags.iter()
        .map(|t| (t.key.clone(), t.value.clone()))
        .collect()
}

/// Whether `mask` names one of `paths`, or everything.
pub fn names_any(mask: Option<&origincloud_core::protobuf::FieldMask>, paths: &[&str]) -> bool {
    mask.is_some_and(|m| {
        m.paths
            .iter()
            .any(|p| p == "*" || paths.contains(&p.as_str()))
    })
}

/// A response printed as its JSON mapping, and what it is for the human
/// formats.
struct Json(serde_json::Value, Shape);

impl SerializableOutput for Json {
    fn to_json(&self) -> Result<serde_json::Value, SerializationError> {
        Ok(self.0.clone())
    }

    fn shape(&self) -> Shape {
        self.1.clone()
    }
}

/// An operation a command waited for, printed as the API sends it, with
/// exit status 1 when it failed or isn't done.
struct Waited {
    json: serde_json::Value,
    succeeded: bool,
}

impl SerializableOutput for Waited {
    fn to_json(&self) -> Result<serde_json::Value, SerializationError> {
        Ok(self.json.clone())
    }

    fn shape(&self) -> Shape {
        Shape::Message(OPERATION)
    }

    fn exit_code(&self) -> i32 {
        if self.succeeded {
            0
        } else {
            1
        }
    }
}

/// `operation`, which a command waited for: printed whatever its outcome,
/// the command failing unless it is done without an error.
pub fn waited(operation: &origincloud_core::longrunning::Operation) -> Box<dyn SerializableOutput> {
    use origincloud_core::longrunning::OperationResult;
    let succeeded = operation.done && !matches!(operation.result, Some(OperationResult::Error(_)));
    Box::new(Waited {
        json: serde_json::to_value(operation).unwrap_or(serde_json::Value::Null),
        succeeded,
    })
}

/// The most one wait call asks the API to wait: a minute, the most it waits.
const MOST_PER_CALL: std::time::Duration = std::time::Duration::from_secs(60);

/// The least time between two wait calls, should the API answer one early
/// with the operation not done.
const LEAST_BETWEEN_CALLS: std::time::Duration = std::time::Duration::from_secs(1);

/// When `--timeout`, a deadline of the command's, passes.
pub fn deadline_after(
    timeout: origincloud_core::protobuf::Duration,
) -> anyhow::Result<std::time::Instant> {
    let timeout = std::time::Duration::try_from(timeout)
        .ok()
        .filter(|t| !t.is_zero())
        .ok_or_else(|| anyhow!("--timeout must be longer than zero"))?;
    std::time::Instant::now()
        .checked_add(timeout)
        .ok_or_else(|| anyhow!("--timeout is too long"))
}

/// Whether `deadline` has passed.
pub fn passed(deadline: std::time::Instant) -> bool {
    std::time::Instant::now() >= deadline
}

/// How long the next wait call asks the API to wait: until `deadline`, in
/// whole seconds rounded up, at least one and at most a minute.
pub fn wait_for(deadline: std::time::Instant) -> origincloud_core::protobuf::Duration {
    let left = deadline.saturating_duration_since(std::time::Instant::now());
    let seconds = left.as_secs() + u64::from(left.subsec_nanos() > 0);
    std::time::Duration::from_secs(seconds.clamp(1, MOST_PER_CALL.as_secs())).into()
}

/// Sleeps, before the next wait call, until a second after `started`, the
/// last call's start, without going past `deadline`: an API answering early
/// isn't called in a tight loop.
pub async fn pace(started: std::time::Instant, deadline: Option<std::time::Instant>) {
    let mut until = started + LEAST_BETWEEN_CALLS;
    if let Some(deadline) = deadline {
        until = until.min(deadline);
    }
    tokio::time::sleep_until(until.into()).await;
}

/// The message an operation is, whose JSON holds the message of its result
/// or its metadata by `@type`.
pub const OPERATION: &str = "google.longrunning.Operation";

/// `value`, the API's message `message` (in full:
/// `origincloud.pvs.v1beta1.Volume`), in its proto3 JSON mapping, as the
/// API sends it; the human formats print its fields by their kinds.
pub fn json(
    value: &impl Serialize,
    message: &'static str,
) -> anyhow::Result<Box<dyn SerializableOutput>> {
    let mut value = serde_json::to_value(value)?;
    if let Some(descriptor) = crate::descriptors::message(message) {
        whole_numbers(&mut value, &descriptor);
    }
    Ok(Box::new(Json(value, Shape::Message(message))))
}

/// A list response in its JSON mapping, with its list, `listing`'s
/// `field`, as `[]` when it is empty, rather than left out as the mapping
/// leaves out every empty field: `{"volumes": []}`. The human formats
/// print its items as `listing` says, whatever else the response holds.
pub fn list_json(
    value: &impl Serialize,
    listing: Listing,
) -> anyhow::Result<Box<dyn SerializableOutput>> {
    let mut value = serde_json::to_value(value)?;
    let item = listing.item.and_then(crate::descriptors::message);
    let items = value.get_mut(listing.field).and_then(|v| v.as_array_mut());
    if let (Some(item), Some(items)) = (item, items) {
        items.iter_mut().for_each(|i| whole_numbers(i, &item));
    }
    if let Some(object) = value.as_object_mut() {
        object
            .entry(listing.field)
            .or_insert_with(|| serde_json::Value::Array(Vec::new()));
    }
    Ok(Box::new(Json(value, Shape::List(listing))))
}

/// The result of a command whose method has none and isn't a delete, of
/// which the API has none today: the generator writes it for one it gains.
#[allow(dead_code)]
pub fn success() -> Box<dyn SerializableOutput> {
    Box::new(CommandResult::Success)
}

/// The result of a delete of the `what` (`volume`) named `name`: in
/// `json`, the success envelope every command without a result prints; in
/// the human formats, `Deleted volume v1.`
pub fn deleted(what: &str, name: &str) -> Box<dyn SerializableOutput> {
    let id = name.rsplit('/').next().unwrap_or(name);
    Box::new(Done(format!("Deleted {what} {id}.")))
}

/// A command without a result, done, and what it did.
struct Done(String);

impl SerializableOutput for Done {
    fn to_json(&self) -> Result<serde_json::Value, SerializationError> {
        CommandResult::Success.to_json()
    }

    fn shape(&self) -> Shape {
        Shape::Done(self.0.clone())
    }
}

/// Waits for `operation` to finish, and returns its result.
pub async fn wait<T: DeserializeOwned>(
    ctx: &Context<'_>,
    operation: &mut Operation<T>,
) -> anyhow::Result<T> {
    let _spinner = (!operation.done()).then(|| waiting(ctx, operation.raw()));
    operation.wait().await.map_err(api_error)
}

/// A spinner on standard error, when someone is watching it, saying what
/// the command waits for (`Creating volume v1`, from the operation's
/// metadata) until it is dropped. Ctrl-C while it spins stops waiting, not
/// the operation, and says how to wait for it again.
pub fn waiting(ctx: &Context<'_>, operation: &origincloud_core::longrunning::Operation) -> Spinner {
    let json = serde_json::to_value(operation).unwrap_or_default();
    let resume = format!(
        "Stopped waiting; the operation goes on. Wait for it again with `origin {} \
         wait-operation --operation {}`.",
        ctx.group.name, operation.name
    );
    Spinner::start(progress::label(&json), resume)
}

/// The value of a field read from a file (`commands.toml`'s `from_file`):
/// the content of the file at `path`, or of standard input for `-`, without
/// its final newline.
pub fn read_value_file(path: &str) -> anyhow::Result<String> {
    let mut text = String::from_utf8(read_bytes_file(path)?)
        .map_err(|_| anyhow!("reading {}: it isn't UTF-8 text", source_name(path)))?;
    if text.ends_with('\n') {
        text.pop();
        if text.ends_with('\r') {
            text.pop();
        }
    }
    Ok(text)
}

/// The value of a `bytes` field (`--{field}-file`): the content of the file
/// at `path`, or of standard input for `-`, byte for byte.
pub fn read_bytes_file(path: &str) -> anyhow::Result<Vec<u8>> {
    if path == "-" {
        let mut bytes = Vec::new();
        std::io::Read::read_to_end(&mut std::io::stdin(), &mut bytes)
            .context("reading standard input")?;
        Ok(bytes)
    } else {
        std::fs::read(path).with_context(|| format!("reading {path}"))
    }
}

/// The bytes a flag taking a file, or standard input with `-`, names, read
/// at most one byte past `max`, so that a huge file is never read whole just
/// to be refused.
fn read_bytes_limited(path: &str, max: usize, flag: &str) -> anyhow::Result<Vec<u8>> {
    use std::io::Read;
    let mut bytes = Vec::new();
    let limit = max as u64 + 1;
    if path == "-" {
        std::io::stdin()
            .take(limit)
            .read_to_end(&mut bytes)
            .context("reading standard input")?;
    } else {
        std::fs::File::open(path)
            .and_then(|file| file.take(limit).read_to_end(&mut bytes))
            .with_context(|| format!("reading {path}"))?;
    }
    check_size(bytes.len(), max, flag)?;
    Ok(bytes)
}

fn check_size(len: usize, max: usize, flag: &str) -> anyhow::Result<()> {
    if len > max {
        bail!("{flag} holds more than {max} bytes, which is the most it takes");
    }
    Ok(())
}

/// The bytes of `--{flag}` (`file`) or `--{flag}-base64` (`base64`), at most
/// `max` of them once decoded, as base64 for the JSON of a message; none when
/// neither is given or the bytes are empty. Nothing of them is ever printed,
/// not even in an error.
pub fn bytes_shortcut_values(
    file: Option<&str>,
    base64: Option<&str>,
    max: usize,
    flag: &str,
) -> anyhow::Result<Vec<String>> {
    let bytes = match (file, base64) {
        (Some(_), Some(_)) => bail!("give {flag} or {flag}-base64, not both"),
        (Some(path), None) => read_bytes_limited(path, max, flag)?,
        (None, Some(text)) => decode_bytes(text, max, &format!("{flag}-base64"))?,
        (None, None) => return Ok(Vec::new()),
    };
    if bytes.is_empty() {
        return Ok(Vec::new());
    }
    Ok(vec![base64::Engine::encode(
        &base64::engine::general_purpose::STANDARD,
        bytes,
    )])
}

/// The bytes a request carries for a `bytes_arg` field: those of
/// `--{flag}` or `--{flag}-base64`, or none for `--{remove}`.
pub fn bytes_arg_value(
    file: Option<&str>,
    base64: Option<&str>,
    remove: bool,
    max: usize,
    flag: &str,
) -> anyhow::Result<Vec<u8>> {
    match (file, base64, remove) {
        (Some(path), None, false) => read_bytes_limited(path, max, flag),
        (None, Some(text), false) => decode_bytes(text, max, &format!("{flag}-base64")),
        (None, None, true) => Ok(Vec::new()),
        _ => bail!("give exactly one of {flag}, {flag}-base64 and the flag that removes it"),
    }
}

fn decode_bytes(text: &str, max: usize, flag: &str) -> anyhow::Result<Vec<u8>> {
    // Before decoding: base64 is 4 characters for 3 bytes.
    check_size(text.trim().len() / 4 * 3, max + 3, flag)?;
    let bytes = base64::Engine::decode(&base64::engine::general_purpose::STANDARD, text.trim())
        .map_err(|_| anyhow!("{flag} isn't valid base64"))?;
    check_size(bytes.len(), max, flag)?;
    Ok(bytes)
}

/// [`api_error`], and `hint` after the message when the API refused the
/// request with `reason`.
pub fn api_error_hinted(err: origincloud_core::Error, reason: &str, hint: &str) -> anyhow::Error {
    let refused = err.api().is_some_and(|api| api.reason == reason);
    let error = api_error(err);
    if !refused {
        return error;
    }
    match error.downcast::<Refused>() {
        Ok(mut refused) => {
            refused.description.push_str(&format!("\n{hint}"));
            anyhow::Error::new(refused)
        }
        Err(error) => error,
    }
}

/// What a file path names in a message: the file, or standard input for `-`.
fn source_name(path: &str) -> &str {
    if path == "-" {
        "standard input"
    } else {
        path
    }
}

/// Says `notice` on standard error when `value`, a field of the response
/// holding a secret the API returns this once (`commands.toml`'s
/// `shown_once`), isn't empty: the output is its only copy.
pub fn shown_once(value: &str, notice: &str) {
    if !value.is_empty() {
        eprintln!("{notice}");
    }
}

/// [`shown_once`] for the result of a finished operation, which says
/// `when_empty`, when there is one, if the secret isn't there: the API
/// answers a repeat of the request, or a later read of the operation,
/// without it, and the output holds no copy to save.
pub fn shown_once_or(value: &str, notice: &str, when_empty: &str) {
    if !value.is_empty() {
        eprintln!("{notice}");
    } else if !when_empty.is_empty() {
        eprintln!("{when_empty}");
    }
}

/// The file a command writes a secret of its response to
/// (`commands.toml`'s `to_file`), such as a service account key's
/// credentials file, which the API returns this once: never standard
/// output, where it would end up in a terminal's scrollback, a CI log or a
/// pipe's other end.
///
/// The file is claimed before the request is sent, so that one that can't
/// be written is refused while nothing has been created: a new file is
/// created empty, readable by its owner alone (`0600` on Unix), and an
/// existing one is refused unless `overwrite`, which writes beside it and
/// replaces it only once the secret is in. A claim the command doesn't
/// get to write, because the request failed, is given up again: the new
/// file is removed, an existing one is left as it was.
pub struct SecretFile {
    path: std::path::PathBuf,
    /// The file the secret is written to: `path` itself, or, to replace an
    /// existing one, a file beside it, renamed over it once written.
    writing: std::path::PathBuf,
    file: Option<std::fs::File>,
}

impl SecretFile {
    /// Claims `path`, which the flag `--{flag}` names.
    pub fn claim(path: &std::path::Path, overwrite: bool, flag: &str) -> anyhow::Result<Self> {
        if path.as_os_str() == "-" {
            bail!(
                "--{flag} names the file to write to: the secret is never written to standard \
                 output"
            );
        }
        let exists = std::fs::symlink_metadata(path).is_ok();
        if exists && !overwrite {
            bail!(
                "{} exists: name another file with --{flag}, or give --overwrite to replace it",
                path.display()
            );
        }
        if path.is_dir() {
            bail!("{} is a directory: --{flag} names a file", path.display());
        }
        let writing = if exists {
            let name = path
                .file_name()
                .ok_or_else(|| anyhow!("--{flag} names no file: {}", path.display()))?;
            let mut beside = std::ffi::OsString::from(".");
            beside.push(name);
            beside.push(format!(".{}.tmp", uuid::Uuid::new_v4().simple()));
            path.with_file_name(beside)
        } else {
            path.to_path_buf()
        };
        let mut options = std::fs::OpenOptions::new();
        options.write(true).create_new(true);
        #[cfg(unix)]
        std::os::unix::fs::OpenOptionsExt::mode(&mut options, 0o600);
        let file = options.open(&writing).map_err(|e| match e.kind() {
            std::io::ErrorKind::AlreadyExists => anyhow!(
                "{} exists: name another file with --{flag}, or give --overwrite to replace it",
                path.display()
            ),
            _ => anyhow!("creating {}: {e}", writing.display()),
        })?;
        Ok(Self {
            path: path.to_path_buf(),
            writing,
            file: Some(file),
        })
    }

    /// Writes `secret`, `what` the response for `resource` holds, to the
    /// file, and says on standard error which file holds it.
    pub fn write(mut self, secret: String, what: &str, resource: &str) -> anyhow::Result<()> {
        let path = self.path.clone();
        let kept = |e: &dyn std::fmt::Display| {
            anyhow!(
                "{resource} was created, but {what} couldn't be written to {}: {e}. The API \
                 returns it only once: delete {resource} and create another",
                path.display()
            )
        };
        if secret.is_empty() {
            return Err(kept(&"the response holds none"));
        }
        self.persist(secret.as_bytes()).map_err(|e| kept(&e))?;
        eprintln!(
            "Wrote {what} of {resource} to {}, readable by you alone. The API returns it this \
             once: keep the file, it can't be fetched again.",
            self.path.display()
        );
        Ok(())
    }

    /// Writes `bytes`, `what` the response for `resource` holds, to the
    /// file, and says on standard error which file holds it. Unlike
    /// [`SecretFile::write`], the content may be empty, and the request
    /// isn't one the API answers only once: the command can be run again.
    pub fn write_bytes(mut self, bytes: &[u8], what: &str, resource: &str) -> anyhow::Result<()> {
        let path = self.path.clone();
        self.persist(bytes)
            .map_err(|e| anyhow!("{what} couldn't be written to {}: {e}", path.display()))?;
        let of = if resource.is_empty() {
            String::new()
        } else {
            format!(" of {resource}")
        };
        eprintln!(
            "Wrote {what}{of} to {}, readable by you alone.",
            self.path.display()
        );
        Ok(())
    }

    /// Writes `bytes` into the claimed file and, for an existing one,
    /// renames it over that file; then the claim is kept.
    fn persist(&mut self, bytes: &[u8]) -> std::io::Result<()> {
        let mut file = self.file.take().expect("a claimed file is written once");
        std::io::Write::write_all(&mut file, bytes).and_then(|()| file.sync_all())?;
        drop(file);
        if self.writing != self.path {
            std::fs::rename(&self.writing, &self.path)?;
        }
        // Written: the claim is kept.
        self.writing = std::path::PathBuf::new();
        Ok(())
    }
}

/// Where a command writes a `bytes` field of its response
/// (`--{field}-out`): standard output for `-`, else a file claimed before
/// the request is sent, as a [`SecretFile`] is.
pub enum ByteSink {
    Stdout,
    File(SecretFile),
}

impl ByteSink {
    /// Claims what the flag `--{flag}` names.
    pub fn claim(path: &std::path::Path, overwrite: bool, flag: &str) -> anyhow::Result<Self> {
        if path.as_os_str() == "-" {
            Ok(Self::Stdout)
        } else {
            SecretFile::claim(path, overwrite, flag).map(Self::File)
        }
    }

    /// Whether this is standard output.
    pub fn is_stdout(&self) -> bool {
        matches!(self, Self::Stdout)
    }

    /// Writes `bytes`, byte for byte, `what` the response for `resource`
    /// holds.
    pub fn write(self, bytes: &[u8], what: &str, resource: &str) -> anyhow::Result<()> {
        match self {
            Self::Stdout => {
                let mut out = std::io::stdout().lock();
                std::io::Write::write_all(&mut out, bytes)
                    .and_then(|()| std::io::Write::flush(&mut out))
                    .map_err(|e| anyhow!("{what} couldn't be written to standard output: {e}"))
            }
            Self::File(file) => file.write_bytes(bytes, what, resource),
        }
    }
}

/// The result of a command that wrote its output itself, to standard
/// output, byte for byte: nothing is printed beside it.
struct Streamed;

impl SerializableOutput for Streamed {
    fn to_json(&self) -> Result<serde_json::Value, SerializationError> {
        Ok(serde_json::Value::Null)
    }

    fn silent(&self) -> bool {
        true
    }
}

/// The result of a command whose response's bytes went to standard output
/// (`--{field}-out -`).
pub fn streamed() -> Box<dyn SerializableOutput> {
    Box::new(Streamed)
}

impl Drop for SecretFile {
    fn drop(&mut self) {
        if !self.writing.as_os_str().is_empty() {
            let _ = std::fs::remove_file(&self.writing);
        }
    }
}

/// An SDK error for the user: the API's own message and code, the request
/// id to quote to support, each refused field, and what the error's
/// metadata names that the message doesn't. A refusal of the API's also
/// carries its code, metadata and request id apart, for `json`.
pub fn api_error(err: origincloud_core::Error) -> anyhow::Error {
    let rendered = err.to_string();
    let mut message = rendered
        .strip_prefix("origincloud: ")
        .unwrap_or(&rendered)
        .to_owned();
    let Some(api) = err.api() else {
        return anyhow!(message);
    };
    for violation in &api.field_violations {
        if !message.contains(&violation.description) {
            message.push_str(&format!(
                "\n  {}: {}",
                violation.field, violation.description
            ));
        }
    }
    let metadata: BTreeMap<String, String> = api.metadata.clone().into_iter().collect();
    for (key, value) in &metadata {
        if !message.contains(value.as_str()) {
            message.push_str(&format!("\n  {key}: {value}"));
        }
    }
    anyhow::Error::new(Refused {
        description: message,
        refusal: Refusal {
            reason: api.reason.clone(),
            metadata,
            request_id: api.request_id.clone(),
        },
    })
}

#[cfg(test)]
mod tests {

    mod time_window {
        use super::super::window_at;
        use origincloud_core::protobuf::{Duration, Timestamp};

        fn now() -> chrono::DateTime<chrono::Utc> {
            "2026-11-27T12:00:00.250Z".parse().unwrap()
        }
        fn at(seconds: i64) -> Timestamp {
            Timestamp { seconds, nanos: 0 }
        }
        fn secs(seconds: i64) -> Duration {
            Duration { seconds, nanos: 0 }
        }

        #[test]
        fn the_window_ends_now_and_starts_since_before() {
            let (start, end, period) =
                window_at(now(), None, Some(secs(3600)), None, None).unwrap();
            assert_eq!(end, at(now().timestamp()));
            assert_eq!(start, at(now().timestamp() - 3600));
            assert_eq!(period, secs(60));
        }

        #[test]
        fn a_given_start_and_end_are_kept() {
            let (start, end, period) =
                window_at(now(), Some(at(1000)), None, Some(at(1000 + 6 * 3600)), None).unwrap();
            assert_eq!((start, end), (at(1000), at(1000 + 6 * 3600)));
            assert_eq!(period, secs(360));
        }

        #[test]
        fn a_period_is_rounded_up_and_at_least_a_minute() {
            let derived = |length| {
                window_at(now(), Some(at(0)), None, Some(at(length)), None)
                    .unwrap()
                    .2
            };
            assert_eq!(derived(600), secs(60));
            assert_eq!(derived(3601), secs(61));
            assert_eq!(derived(86_400), secs(1440));
        }

        #[test]
        fn a_given_period_is_kept() {
            let (_, _, period) =
                window_at(now(), None, Some(secs(3600)), None, Some(secs(30))).unwrap();
            assert_eq!(period, secs(30));
        }

        #[test]
        fn the_nanoseconds_of_a_given_end_are_kept_by_since() {
            let end = Timestamp {
                seconds: 100,
                nanos: 100,
            };
            let since = Duration {
                seconds: 10,
                nanos: 200,
            };
            let (start, _, _) = window_at(now(), None, Some(since), Some(end), None).unwrap();
            assert_eq!(
                start,
                Timestamp {
                    seconds: 89,
                    nanos: 999_999_900
                }
            );
        }

        #[test]
        fn a_window_without_a_start_or_ending_before_it_is_refused() {
            assert!(window_at(now(), None, None, None, None).is_err());
            let err = window_at(now(), Some(at(10)), None, Some(at(5)), None).unwrap_err();
            assert!(err.to_string().contains("ends before"), "{err}");
            assert!(window_at(now(), None, Some(secs(i64::MIN)), None, None).is_err());
        }
    }
    use super::*;

    fn names(given: &[(&'static str, Option<&'static str>)]) -> Names {
        let mut profile = ClientProfile::default();
        profile.default_project = Some("default-project".to_owned());
        names_with(profile, given)
    }

    fn names_with(profile: ClientProfile, given: &[(&'static str, Option<&'static str>)]) -> Names {
        let profile = Box::leak(Box::new(profile));
        Context::new(profile, &super::super::generated::PVS, None)
            .unwrap()
            .names(given)
    }

    const VOLUME: &str = "projects/{project}/zones/{zone}/volumes/{volume}";
    const ZONE: &str = "projects/{project}/zones/{zone}";

    /// A bytes field's file is read byte for byte; a string's is text, its
    /// final newline dropped, and a file that isn't UTF-8 is refused.
    #[test]
    fn a_file_is_read_as_bytes_or_as_text() {
        let dir = tempfile::tempdir().unwrap();
        let text = dir.path().join("text");
        std::fs::write(&text, "token\r\n").unwrap();
        let text = text.to_str().unwrap();
        assert_eq!(read_value_file(text).unwrap(), "token");
        assert_eq!(read_bytes_file(text).unwrap(), b"token\r\n");

        let binary = dir.path().join("binary");
        std::fs::write(&binary, b"\xff\x00\n").unwrap();
        let binary = binary.to_str().unwrap();
        assert_eq!(read_bytes_file(binary).unwrap(), b"\xff\x00\n");
        let refused = read_value_file(binary).unwrap_err().to_string();
        assert!(refused.contains("isn't UTF-8 text"), "{refused}");

        let missing = dir.path().join("missing");
        let refused = read_bytes_file(missing.to_str().unwrap()).unwrap_err();
        assert!(refused.to_string().contains("missing"), "{refused}");
    }

    const PVS: &[&str] = &["pvs"];

    #[test]
    fn a_name_is_made_of_its_flags_and_the_profile() {
        let n = names(&[("project", None), ("zone", Some("z1"))]);
        assert_eq!(
            n.target(&[VOLUME], PVS, "volume", "v1").unwrap(),
            "projects/default-project/zones/z1/volumes/v1"
        );
        assert_eq!(n.name(ZONE).unwrap(), "projects/default-project/zones/z1");
        assert_eq!(
            n.with_part("zone", "z2").name(ZONE).unwrap(),
            "projects/default-project/zones/z2"
        );
    }

    #[test]
    fn a_missing_part_names_its_flag_and_the_profile_key() {
        let n = names(&[("project", Some("p")), ("zone", None)]);
        let err = n.name(ZONE).unwrap_err().to_string();
        assert!(err.contains("--zone is required"), "{err}");
        assert!(err.contains("ORIGINCLOUD_ZONE"), "{err}");
        assert!(
            err.contains("`origin config profile-set default-zone <zone>`"),
            "{err}"
        );
        assert!(n.check_without(ZONE, "zone").is_ok());
        let n = names(&[("project", Some("a/b")), ("zone", None)]);
        assert!(n.check_without(ZONE, "zone").is_err());
    }

    const REGIONAL: &str = "projects/{project}/regions/{region}";

    /// `--region` defaults to the region in effect: the profile's region,
    /// else the region of its default zone; without either, the refusal
    /// names the flag, the variable and the command setting a default.
    #[test]
    fn a_missing_region_is_the_profiles_or_its_zones() {
        let mut profile = ClientProfile::default();
        profile.default_project = Some("p".to_owned());
        let given = [("project", None), ("region", None)];
        let err = names_with(profile.clone(), &given)
            .name(REGIONAL)
            .unwrap_err()
            .to_string();
        for part in [
            "--region is required",
            "ORIGINCLOUD_REGION",
            "`origin config profile-set region <region>`",
        ] {
            assert!(err.contains(part), "{part}: {err}");
        }

        profile.default_zone = Some("eu-central1-az1".to_owned());
        let n = names_with(profile.clone(), &given);
        assert_eq!(n.name(REGIONAL).unwrap(), "projects/p/regions/eu-central1");
        profile.region = Some("eu-central2".to_owned());
        let n = names_with(profile.clone(), &given);
        assert_eq!(n.name(REGIONAL).unwrap(), "projects/p/regions/eu-central2");
        let n = names_with(
            profile.clone(),
            &[("project", None), ("region", Some("r9"))],
        );
        assert_eq!(n.name(REGIONAL).unwrap(), "projects/p/regions/r9");

        profile.region = Some("a/b".to_owned());
        let err = names_with(profile, &given)
            .name(REGIONAL)
            .unwrap_err()
            .to_string();
        assert!(
            err.starts_with("ORIGINCLOUD_REGION, or the profile's region:"),
            "{err}"
        );
    }

    /// The command's own target takes its full name, sending its relative
    /// name, or its relative name, and either fills in the other parts.
    #[test]
    fn a_whole_name_fills_in_the_other_parts() {
        for given in [
            "projects/p/zones/z/volumes/v",
            "//pvs.origincloudapis.eu/projects/p/zones/z/volumes/v",
        ] {
            let mut n = names(&[("project", None), ("zone", None)]);
            n.learn(&[VOLUME], PVS, "volume", Some(given)).unwrap();
            assert_eq!(n.name(ZONE).unwrap(), "projects/p/zones/z");
            assert_eq!(
                n.target(&[VOLUME], PVS, "volume", given).unwrap(),
                "projects/p/zones/z/volumes/v"
            );
        }
    }

    #[test]
    fn a_whole_name_disagreeing_with_a_flag_is_refused() {
        for given in [
            "projects/p/zones/z/volumes/v",
            "//pvs.origincloudapis.eu/projects/p/zones/z/volumes/v",
        ] {
            let mut n = names(&[("project", Some("other")), ("zone", None)]);
            let err = n
                .learn(&[VOLUME], PVS, "volume", Some(given))
                .unwrap_err()
                .to_string();
            assert!(err.contains("--project other differs"), "{err}");
        }
    }

    /// A full name of the target on another service's host, a front door's
    /// or no service's is refused, naming the host it takes.
    #[test]
    fn a_full_name_on_another_host_is_refused() {
        let mut n = names(&[("project", None), ("zone", None)]);
        let err = n
            .learn(
                &[VOLUME],
                PVS,
                "volume",
                Some("//compute.origincloudapis.eu/projects/p/zones/z/volumes/v"),
            )
            .unwrap_err()
            .to_string();
        assert!(
            err.contains("is a name on compute.origincloudapis.eu, but --volume takes a name on pvs.origincloudapis.eu"),
            "{err}"
        );
        for bad in [
            "//pvs.eu-central1.origincloudapis.eu/projects/p/zones/z/volumes/v",
            "//example.com/projects/p/zones/z/volumes/v",
            "//pvs.origincloudapis.eu/v1beta1/projects/p/zones/z/volumes/v",
        ] {
            let err = n.target(&[VOLUME], PVS, "volume", bad).unwrap_err();
            assert!(err.to_string().starts_with("--volume:"), "{bad}: {err}");
        }
    }

    #[test]
    fn a_name_of_the_wrong_form_is_refused() {
        let n = names(&[("zone", Some("z"))]);
        for bad in [
            "projects/p/volumes/v",
            "projects/p/zones/z/snapshots/s",
            "a/b",
            "projects/p/zones/z/volumes/..",
            "projects/../zones/z/volumes/v",
            "projects/p/zones/./volumes/v",
            "projects/p/zones/z/volumes/",
            "//pvs.origincloudapis.eu/projects/p/zones/z/snapshots/s",
        ] {
            assert!(n.target(&[VOLUME], PVS, "volume", bad).is_err(), "{bad}");
            assert!(
                full_reference(&[VOLUME], PVS, "--volume", bad).is_err(),
                "{bad}"
            );
        }
    }

    /// No part can climb out of its place in the path: `.`, `..`, an empty
    /// part or a `/` is refused, from a flag, a whole name or the profile.
    #[test]
    fn a_part_that_could_leave_its_place_is_refused() {
        let n = names(&[("zone", Some("z"))]);
        for bad in ["..", ".", ""] {
            let err = n
                .target(&[VOLUME], PVS, "volume", bad)
                .unwrap_err()
                .to_string();
            assert!(err.starts_with("--volume:"), "{bad:?}: {err}");
            assert!(err.contains("isn't an id"), "{bad:?}: {err}");
        }
        let err = names(&[("project", Some("a/b")), ("zone", Some("z"))])
            .name(ZONE)
            .unwrap_err()
            .to_string();
        assert!(err.starts_with("--project:"), "{err}");
        let err = names(&[("project", Some("..")), ("zone", Some("z"))])
            .name(ZONE)
            .unwrap_err()
            .to_string();
        assert!(err.contains("isn't an id"), "{err}");
        let mut profile = ClientProfile::default();
        profile.default_project = Some(".".to_owned());
        let err = names_with(profile, &[("project", None), ("zone", Some("z"))])
            .name(ZONE)
            .unwrap_err()
            .to_string();
        assert!(err.contains("isn't an id"), "{err}");
    }

    const INSTANCE_TYPE: &str = "instanceTypes/{instance_type}";

    /// An id is what the SDK sends as one segment, whatever else it holds:
    /// an instance type's dots, in a whole name, and a target's id.
    #[test]
    fn an_id_may_hold_dots() {
        let n = names(&[("project", None), ("zone", Some("z"))]);
        for value in [
            "//compute.origincloudapis.eu/instanceTypes/gp1.core.2",
            "//compute.origincloudapis.eu/instanceTypes/a..b",
        ] {
            assert_eq!(
                full_reference(&[INSTANCE_TYPE], &["compute"], "--instance-type", value).unwrap(),
                value
            );
        }
        for (value, name) in [
            ("v.1", "projects/default-project/zones/z/volumes/v.1"),
            (
                "projects/p.1/zones/z.1/volumes/v.1",
                "projects/p.1/zones/z.1/volumes/v.1",
            ),
        ] {
            assert_eq!(n.target(&[VOLUME], PVS, "volume", value).unwrap(), name);
        }
        assert_eq!(
            names(&[("project", Some("p.1")), ("zone", Some("z.1"))])
                .name(ZONE)
                .unwrap(),
            "projects/p.1/zones/z.1"
        );
        for bad in [
            "instanceTypes/..",
            "instanceTypes/.",
            "instanceTypes/",
            "instanceTypes/gp1.core.2/x",
            "instancetypes/gp1.core.2",
        ] {
            let bad = format!("//compute.origincloudapis.eu/{bad}");
            let err = full_reference(&[INSTANCE_TYPE], &["compute"], "--instance-type", &bad)
                .unwrap_err()
                .to_string();
            assert!(
                err.contains("isn't a name of the form")
                    || err.contains("segment")
                    || err.contains("ends with"),
                "{bad}: {err}"
            );
        }
    }

    /// A reference is a full name, on the referenced type's host, sent as
    /// given, of another project too. A relative name or an id is refused,
    /// whatever `--project` and `--zone` say, naming the full form.
    #[test]
    fn a_reference_is_a_full_name() {
        let full = "//pvs.origincloudapis.eu/projects/other/zones/z/volumes/v";
        assert_eq!(
            full_reference(&[VOLUME], PVS, "--volume", full).unwrap(),
            full
        );
        for (value, what) in [
            ("projects/other/zones/z/volumes/v", "a relative name"),
            ("v", "an id"),
        ] {
            let err = full_reference(&[VOLUME], PVS, "--volume", value)
                .unwrap_err()
                .to_string();
            assert_eq!(
                err,
                format!(
                    "--volume: \"{value}\" is {what}; give the resource's full name, such as \
                     //pvs.origincloudapis.eu/projects/{{project}}/zones/{{zone}}/volumes/{{volume}}"
                )
            );
        }
        let err = full_reference(
            &[VOLUME],
            PVS,
            "--volume",
            "//compute.origincloudapis.eu/projects/p/zones/z/volumes/v",
        )
        .unwrap_err()
        .to_string();
        assert!(
            err.contains("is a name on compute.origincloudapis.eu, but --volume takes a name on pvs.origincloudapis.eu"),
            "{err}"
        );
    }

    const VPC: &str = "projects/{project}/regions/{region}/vpcs/{vpc}";
    const ROLE: &str = "roles/{role}";
    const NETWORK: &[&str] = &["network"];
    const COMPUTE: &[&str] = &["compute"];

    /// A reference's id is completed with the command's scope: `--project`,
    /// and the region of `--zone`, or `--region`, or their defaults.
    #[test]
    fn a_reference_completes_an_id_from_the_scope() {
        let want = "//network.origincloudapis.eu/projects/p/regions/eu-central1/vpcs/vpc-1";
        for n in [
            names(&[("project", Some("p")), ("zone", Some("eu-central1-az1"))]),
            names(&[("project", Some("p")), ("region", Some("eu-central1"))]),
        ] {
            assert_eq!(
                reference(&n, &[VPC], NETWORK, "--vpc", "vpc-1").unwrap(),
                want
            );
        }
        // A full name stays as given, of another project too.
        let n = names(&[("zone", Some("eu-central1-az1"))]);
        let other = "//network.origincloudapis.eu/projects/other/regions/r/vpcs/v";
        assert_eq!(
            reference(&n, &[VPC], NETWORK, "--vpc", other).unwrap(),
            other
        );
        // The profile's project completes it.
        assert_eq!(
            reference(&n, &[VPC], NETWORK, "--vpc", "vpc-1").unwrap(),
            "//network.origincloudapis.eu/projects/default-project/regions/eu-central1/vpcs/vpc-1"
        );
    }

    /// A reference to a child of the command's own target (a key's version
    /// beside `--key`) completes its id with the target's id too.
    #[test]
    fn a_reference_completes_an_id_from_the_target() {
        const VERSION: &str = "projects/{project}/regions/{region}/keys/{key}/versions/{version}";
        const KMS: &[&str] = &["kms"];
        let n = names(&[("project", Some("p")), ("region", Some("eu-central1"))]);
        // Without the target, the key is a part that can't be known.
        let err = reference(&n, &[VERSION], KMS, "--key-version", "3")
            .unwrap_err()
            .to_string();
        assert!(
            err.contains("is an id; give the resource's full name"),
            "{err}"
        );
        let n = n.with_target("key", "k");
        assert_eq!(
            reference(&n, &[VERSION], KMS, "--key-version", "3").unwrap(),
            "//kms.origincloudapis.eu/projects/p/regions/eu-central1/keys/k/versions/3"
        );
        // A full name stays as given, of another key too.
        let other = "//kms.origincloudapis.eu/projects/p/regions/eu-central1/keys/o/versions/3";
        assert_eq!(
            reference(&n, &[VERSION], KMS, "--key-version", other).unwrap(),
            other
        );
    }

    /// A part that can't be known is refused, naming its flag; a relative
    /// name of a resource with parents is too.
    #[test]
    fn a_reference_id_needs_its_scope() {
        let n = names(&[("project", None)]);
        let err = reference(&n, &[VPC], NETWORK, "--vpc", "vpc-1")
            .unwrap_err()
            .to_string();
        assert!(err.starts_with("--vpc: \"vpc-1\" is an id"), "{err}");
        assert!(err.contains("--region is required"), "{err}");
        let err = reference(
            &n,
            &[VPC],
            NETWORK,
            "--vpc",
            "projects/p/regions/r/vpcs/vpc-1",
        )
        .unwrap_err()
        .to_string();
        assert!(err.contains("is a relative name"), "{err}");
        // A part outside the scope can't be completed.
        let err = reference(
            &n,
            &["projects/{project}/regions/{region}/vpcs/{vpc}/subnets/{subnet}"],
            NETWORK,
            "--subnet",
            "s",
        )
        .unwrap_err()
        .to_string();
        assert!(
            err.contains("is an id; give the resource's full name"),
            "{err}"
        );
        // Several patterns or services are ambiguous.
        let err = reference(&n, &IMAGE, COMPUTE, "--image", "img-1")
            .unwrap_err()
            .to_string();
        assert!(
            err.contains("is an id; give the resource's full name"),
            "{err}"
        );
    }

    /// A catalog entry takes its id or its relative name, dots and all.
    #[test]
    fn a_catalog_entry_takes_an_id_or_a_relative_name() {
        let n = names(&[]);
        for value in ["compute.admin", "roles/compute.admin"] {
            assert_eq!(
                reference(&n, &[ROLE], &["iam"], "--role", value).unwrap(),
                "//iam.origincloudapis.eu/roles/compute.admin"
            );
        }
        for bad in ["..", "roles/", "roles/a/b", "role/x"] {
            assert!(
                reference(&n, &[ROLE], &["iam"], "--role", bad).is_err(),
                "{bad}"
            );
        }
    }

    /// A launch template's version stays at the end of the completed name.
    #[test]
    fn a_reference_id_keeps_its_version() {
        let n = names(&[("project", Some("p"))]);
        let template = "projects/{project}/launchTemplates/{launch_template}";
        assert_eq!(
            reference(&n, &[template], COMPUTE, "--launch-template", "web@2").unwrap(),
            "//compute.origincloudapis.eu/projects/p/launchTemplates/web@2"
        );
        assert!(reference(&n, &[template], COMPUTE, "--launch-template", "web@next").is_err());
    }

    /// An image: the project's own, or a public one.
    const IMAGE: [&str; 2] = [
        "projects/{project}/zones/{zone}/images/{image}",
        "zones/{zone}/images/{image}",
    ];

    /// A reference whose resource has several name patterns takes a full
    /// name of each, and its refusal names them all.
    #[test]
    fn a_reference_takes_a_whole_name_of_each_pattern() {
        for value in [
            "//compute.origincloudapis.eu/zones/z/images/img-1",
            "//compute.origincloudapis.eu/projects/p/zones/z/images/img-1",
        ] {
            assert_eq!(
                full_reference(&IMAGE, &["compute"], "--image", value).unwrap(),
                value
            );
        }
        for bad in [
            "//compute.origincloudapis.eu/images/img-1",
            "//compute.origincloudapis.eu/zones/z/images/..",
            "//compute.origincloudapis.eu/zones/../images/img-1",
            "//compute.origincloudapis.eu/projects/p/zones/z/snapshots/s",
        ] {
            let err = full_reference(&IMAGE, &["compute"], "--image", bad)
                .unwrap_err()
                .to_string();
            assert!(
                err.contains(
                    "isn't a name of the form projects/{project}/zones/{zone}/images/{image} \
                     or zones/{zone}/images/{image}"
                ) || err.contains("segment"),
                "{bad}: {err}"
            );
        }
    }

    /// A reference to types of several services takes a full name of any
    /// of them, as given; a relative name is refused, naming the hosts and
    /// an example.
    #[test]
    fn a_relative_reference_to_several_services_is_refused() {
        const SERVICES: &[&str] = &["pvs", "compute"];
        let full = "//compute.origincloudapis.eu/projects/p/zones/z/volumes/v";
        assert_eq!(
            full_reference(&[VOLUME], SERVICES, "--disk", full).unwrap(),
            full
        );
        let err = full_reference(
            &[VOLUME],
            SERVICES,
            "--disk",
            "projects/p/zones/z/volumes/v",
        )
        .unwrap_err()
        .to_string();
        assert_eq!(
            err,
            "--disk: \"projects/p/zones/z/volumes/v\" is a relative name; give the resource's \
             full name, such as \
             //pvs.origincloudapis.eu/projects/{project}/zones/{zone}/volumes/{volume}"
        );
        assert!(
            json_reference("pvs", "[0].volume", "projects/p/zones/z/volumes/v")
                .unwrap_err()
                .starts_with("[0].volume: \"projects/p/zones/z/volumes/v\" is a relative name")
        );
    }

    const RULE_PARENT: &str = "projects/{project}/regions/{region}/securityGroups/{security_group}";

    /// A parent's flag takes its id, or its whole name, full or relative,
    /// which gives the parts before it; they are checked against their
    /// flags.
    #[test]
    fn a_parents_flag_takes_a_whole_name() {
        for given in [
            "projects/p/regions/r/securityGroups/sg-1",
            "//network.origincloudapis.eu/projects/p/regions/r/securityGroups/sg-1",
        ] {
            let mut n = names(&[
                ("project", None),
                ("region", None),
                ("security_group", Some(given)),
            ]);
            n.learn_part(RULE_PARENT, &["network"], "security_group")
                .unwrap();
            assert_eq!(
                n.name(RULE_PARENT).unwrap(),
                "projects/p/regions/r/securityGroups/sg-1"
            );
        }
        let mut n = names(&[
            ("project", Some("p")),
            ("region", Some("r")),
            ("security_group", Some("sg-1")),
        ]);
        n.learn_part(RULE_PARENT, &["network"], "security_group")
            .unwrap();
        assert_eq!(
            n.name(RULE_PARENT).unwrap(),
            "projects/p/regions/r/securityGroups/sg-1"
        );
        let mut n = names(&[
            ("project", Some("other")),
            ("region", None),
            (
                "security_group",
                Some("projects/p/regions/r/securityGroups/sg-1"),
            ),
        ]);
        let err = n
            .learn_part(RULE_PARENT, &["network"], "security_group")
            .unwrap_err()
            .to_string();
        assert!(err.contains("--project other differs"), "{err}");
        let mut n = names(&[(
            "security_group",
            Some("//pvs.origincloudapis.eu/projects/p/regions/r/securityGroups/sg-1"),
        )]);
        let err = n
            .learn_part(RULE_PARENT, &["network"], "security_group")
            .unwrap_err()
            .to_string();
        assert!(err.starts_with("--security-group:"), "{err}");
    }

    #[test]
    fn an_endpoint_is_https_or_this_machine() {
        for ok in [
            "https://pvs.example.com",
            "http://127.0.0.1:8080",
            "http://localhost:1",
            "http://[::1]:9",
        ] {
            assert!(check_endpoint(ok).is_ok(), "{ok}");
        }
        for bad in [
            "http://192.0.2.1:80",
            "http://pvs.example.com",
            "ftp://x",
            "nope",
        ] {
            assert!(check_endpoint(bad).is_err(), "{bad}");
        }
    }

    #[test]
    fn an_empty_list_prints_as_an_empty_array() {
        let empty = origincloud_pvs::v1beta1::ListVolumesResponse::default();
        let listing = Listing {
            field: "volumes",
            ..Listing::default()
        };
        let printed = list_json(&empty, listing).unwrap().to_json().unwrap();
        assert_eq!(printed, serde_json::json!({ "volumes": [] }));
    }

    #[test]
    fn a_duration_is_days_hours_minutes_seconds_and_milliseconds() {
        let seconds = |v: &str| {
            let d = duration(v).unwrap();
            (d.seconds, d.nanos)
        };
        assert_eq!(seconds("30s"), (30, 0));
        assert_eq!(seconds("2m"), (120, 0));
        assert_eq!(seconds("1m30s"), (90, 0));
        assert_eq!(seconds("1h"), (3600, 0));
        assert_eq!(seconds("7d"), (604_800, 0));
        assert_eq!(seconds("1d12h"), (129_600, 0));
        assert_eq!(seconds("90d"), (7_776_000, 0));
        assert_eq!(seconds("500ms"), (0, 500_000_000));
        assert_eq!(seconds("1s500ms"), (1, 500_000_000));
        assert_eq!(seconds("0s"), (0, 0));
        for bad in [
            "",
            "30",
            "s",
            "1.5s",
            "30s1m",
            "1m1m",
            "-1s",
            "1 s",
            "1h1d",
            "1w",
            "18446744073709551616s",
        ] {
            assert!(duration(bad).is_err(), "{bad:?}");
        }
    }

    #[test]
    fn a_wait_call_asks_for_what_is_left_of_the_deadline_up_to_a_minute() {
        use std::time::{Duration, Instant};
        let secs = |d: origincloud_core::protobuf::Duration| d.seconds;
        assert_eq!(secs(wait_for(Instant::now() + Duration::from_secs(90))), 60);
        assert_eq!(
            secs(wait_for(Instant::now() + Duration::from_millis(2500))),
            3
        );
        assert_eq!(secs(wait_for(Instant::now())), 1);
        assert!(passed(Instant::now()));
        assert!(!passed(
            deadline_after(Duration::from_secs(5).into()).unwrap()
        ));
        assert!(deadline_after(Duration::ZERO.into()).is_err());
    }

    #[test]
    fn a_waited_operation_fails_the_command_unless_done_without_an_error() {
        let read = |json: &str| -> origincloud_core::longrunning::Operation {
            serde_json::from_str(json).unwrap()
        };
        let done = read(
            r#"{"name":"o","done":true,"response":{"@type":"type.googleapis.com/google.protobuf.Empty"}}"#,
        );
        let failed = read(r#"{"name":"o","done":true,"error":{"code":9,"message":"no"}}"#);
        let running = read(r#"{"name":"o"}"#);
        assert_eq!(waited(&done).exit_code(), 0);
        assert_eq!(waited(&failed).exit_code(), 1);
        assert_eq!(waited(&failed).to_json().unwrap()["error"]["message"], "no");
        assert_eq!(waited(&running).exit_code(), 1);
    }

    /// The help of each group's `--endpoint` says what the SDK does: a
    /// regional group's calls go to the region's host.
    #[test]
    fn a_groups_regional_host_is_the_sdks() {
        let client = Client::builder()
            .region("r9")
            .credentials(origincloud_core::AccessToken::new("t"))
            .build()
            .unwrap();
        for group in super::super::generated::GROUPS {
            let url = (group.service)(&client);
            let host = url.base_url().unwrap().host_str().unwrap().to_owned();
            let regional = host == format!("{}.r9.origincloudapis.eu", group.name);
            assert_eq!(regional, group.regional, "{}: {host}", group.name);
            assert_eq!(
                group.endpoint_variable,
                format!("ORIGINCLOUD_{}_ENDPOINT", group.name.to_uppercase())
            );
        }
    }

    #[test]
    fn a_mask_naming_a_one_way_field() {
        use origincloud_core::protobuf::FieldMask;
        let mask = |p: &[&str]| FieldMask {
            paths: p.iter().map(|s| (*s).to_owned()).collect(),
        };
        assert!(names_any(Some(&mask(&["size_gib"])), &["size_gib"]));
        assert!(names_any(Some(&mask(&["*"])), &["size_gib"]));
        assert!(!names_any(Some(&mask(&["tags"])), &["size_gib"]));
        assert!(!names_any(None, &["size_gib"]));
    }

    #[test]
    fn a_launch_template_takes_a_version_and_no_other_name_does() {
        const TEMPLATE: &str = "projects/{project}/launchTemplates/{launch_template}";
        let full = "//compute.origincloudapis.eu/projects/p/launchTemplates/web";
        for version in ["@1", "@12", "@default", "@latest"] {
            let value = format!("{full}{version}");
            assert_eq!(
                full_reference(&[TEMPLATE], &["compute"], "--launch-template", &value).unwrap(),
                value
            );
        }
        for version in ["@0", "@-1", "@next", "@", "@1.5"] {
            let value = format!("{full}{version}");
            let err = full_reference(&[TEMPLATE], &["compute"], "--launch-template", &value)
                .unwrap_err()
                .to_string();
            assert!(err.contains("is neither a number"), "{value}: {err}");
        }
        // A name of another form, and a version in another segment, keep
        // the SDK's refusal.
        let key_pair = "//compute.origincloudapis.eu/projects/p/keyPairs/k@2";
        let err = full_reference(
            &["projects/{project}/keyPairs/{key_pair}"],
            &["compute"],
            "--key-pair",
            key_pair,
        )
        .unwrap_err()
        .to_string();
        assert!(err.contains("a segment is letters"), "{err}");
        assert!(full_reference(
            &[TEMPLATE],
            &["compute"],
            "--launch-template",
            &format!("{full}@2/x")
        )
        .is_err());
    }
}
