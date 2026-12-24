//! Merging a cluster's entries into a kubeconfig. Everything else in the
//! file is kept, though not its comments or layout, as `kubectl config`
//! keeps neither.

use std::ffi::OsString;
use std::io::Write as _;
use std::path::{Path, PathBuf};

use anyhow::{anyhow, bail, Context as _};
use yaml_serde::{Mapping, Value};

/// Where the CLI's install instructions are, which `kubectl` shows when it
/// can't find `origin`.
const INSTALL_HINT: &str = "kubectl signs in to this cluster through the Origin Cloud CLI, \
    `origin`, which isn't on your PATH. Install it as https://github.com/origincloudhq/cli#install \
    says.";

/// What a cluster adds to a kubeconfig: a cluster, a user and a context,
/// all named `name`.
pub struct Entry {
    pub name: String,
    pub server: String,
    pub certificate_authority_data: String,
    /// The arguments `origin` is run with to get a token.
    pub args: Vec<String>,
}

/// The kubeconfig to write: `flag`, else the first file of `KUBECONFIG`,
/// else `~/.kube/config`, with the environment read through `env`.
pub fn path(
    flag: Option<&Path>,
    env: &dyn Fn(&str) -> Option<OsString>,
) -> anyhow::Result<PathBuf> {
    if let Some(flag) = flag {
        return Ok(flag.to_path_buf());
    }
    if let Some(list) = env("KUBECONFIG") {
        if let Some(first) = std::env::split_paths(&list).find(|p| !p.as_os_str().is_empty()) {
            return Ok(first);
        }
    }
    let home = env("HOME")
        .filter(|h| !h.is_empty())
        .ok_or_else(|| anyhow!("HOME isn't set: name the kubeconfig with --kubeconfig"))?;
    Ok(PathBuf::from(home).join(".kube").join("config"))
}

/// Merges `entry` into the kubeconfig at `path`, making its context the
/// current one with `set_current`. A new file is readable by its owner
/// alone; an existing one keeps its mode. The file is replaced whole, so
/// that it is never left half written.
pub fn write(path: &Path, entry: &Entry, set_current: bool) -> anyhow::Result<()> {
    // Through a link, to the file it names: the link stays one.
    let path = std::fs::canonicalize(path).unwrap_or_else(|_| path.to_path_buf());
    let (existing, permissions) = match std::fs::read_to_string(&path) {
        Ok(text) => {
            let permissions = std::fs::metadata(&path)
                .with_context(|| format!("reading {}", path.display()))?
                .permissions();
            (text, Some(permissions))
        }
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => (String::new(), None),
        Err(e) => return Err(anyhow!("reading {}: {e}", path.display())),
    };
    let merged = merge(&existing, entry, set_current)
        .with_context(|| format!("{} is left as it is", path.display()))?;
    replace(&path, &merged, permissions).with_context(|| format!("writing {}", path.display()))
}

/// Writes `content` beside `path`, then renames it over it.
fn replace(
    path: &Path,
    content: &str,
    permissions: Option<std::fs::Permissions>,
) -> std::io::Result<()> {
    if let Some(parent) = path.parent().filter(|p| !p.as_os_str().is_empty()) {
        let mut directory = std::fs::DirBuilder::new();
        directory.recursive(true);
        #[cfg(unix)]
        std::os::unix::fs::DirBuilderExt::mode(&mut directory, 0o700);
        directory.create(parent)?;
    }
    let mut name = OsString::from(".");
    name.push(path.file_name().unwrap_or_default());
    name.push(format!(".{}.tmp", uuid::Uuid::new_v4().simple()));
    let beside = path.with_file_name(name);

    let mut options = std::fs::OpenOptions::new();
    options.write(true).create_new(true);
    #[cfg(unix)]
    std::os::unix::fs::OpenOptionsExt::mode(&mut options, 0o600);
    let written = options.open(&beside).and_then(|mut file| {
        file.write_all(content.as_bytes())?;
        if let Some(permissions) = permissions {
            file.set_permissions(permissions)?;
        }
        file.sync_all()?;
        std::fs::rename(&beside, path)
    });
    if written.is_err() {
        // Best effort: the error being returned says why nothing was written.
        let _ = std::fs::remove_file(&beside);
    }
    written
}

/// `existing`, a kubeconfig or nothing, with `entry`'s cluster, user and
/// context in place of those of the same name, or added. A context's
/// `namespace`, which the person chose, is kept.
fn merge(existing: &str, entry: &Entry, set_current: bool) -> anyhow::Result<String> {
    // The parser's own message can quote the file, which holds credentials:
    // only the position is said.
    let parsed: Value = yaml_serde::from_str(existing).map_err(|e| match e.location() {
        Some(at) => anyhow!("it isn't YAML: line {}, column {}", at.line(), at.column()),
        None => anyhow!("it isn't a single YAML document"),
    })?;
    let mut config = match parsed {
        Value::Null => Mapping::new(),
        Value::Mapping(config) => config,
        _ => bail!("it isn't a kubeconfig: its top level isn't a mapping"),
    };
    config
        .entry("apiVersion".into())
        .or_insert_with(|| "v1".into());
    config
        .entry("kind".into())
        .or_insert_with(|| "Config".into());

    let namespace = find(&config, "contexts", &entry.name)
        .and_then(|context| context.get("context")?.get("namespace").cloned());

    put(
        &mut config,
        "clusters",
        &entry.name,
        "cluster",
        mapping([
            ("server", entry.server.as_str().into()),
            (
                "certificate-authority-data",
                entry.certificate_authority_data.as_str().into(),
            ),
        ]),
    )?;
    let exec = mapping([
        ("apiVersion", "client.authentication.k8s.io/v1".into()),
        ("command", "origin".into()),
        (
            "args",
            Value::Sequence(entry.args.iter().map(|a| a.as_str().into()).collect()),
        ),
        ("interactiveMode", "Never".into()),
        ("provideClusterInfo", false.into()),
        ("installHint", INSTALL_HINT.into()),
    ]);
    put(
        &mut config,
        "users",
        &entry.name,
        "user",
        mapping([("exec", exec)]),
    )?;
    let mut context = vec![
        ("cluster", Value::from(entry.name.as_str())),
        ("user", entry.name.as_str().into()),
    ];
    if let Some(namespace) = namespace {
        context.push(("namespace", namespace));
    }
    put(
        &mut config,
        "contexts",
        &entry.name,
        "context",
        mapping(context),
    )?;
    if set_current {
        config.insert("current-context".into(), entry.name.as_str().into());
    }
    Ok(yaml_serde::to_string(&Value::Mapping(config))?)
}

fn mapping(fields: impl IntoIterator<Item = (&'static str, Value)>) -> Value {
    Value::Mapping(fields.into_iter().map(|(k, v)| (k.into(), v)).collect())
}

fn named(item: &Value, name: &str) -> bool {
    item.get("name").and_then(Value::as_str) == Some(name)
}

/// The item of the list `list` named `name`.
fn find<'c>(config: &'c Mapping, list: &str, name: &str) -> Option<&'c Value> {
    config
        .get(list)?
        .as_sequence()?
        .iter()
        .find(|item| named(item, name))
}

/// Puts `{name, {key}: value}` into the list `list`: where the first item of
/// that name is, or at the end. Any other of that name goes.
fn put(
    config: &mut Mapping,
    list: &str,
    name: &str,
    key: &'static str,
    value: Value,
) -> anyhow::Result<()> {
    let items = config
        .entry(list.into())
        .or_insert_with(|| Value::Sequence(Vec::new()));
    // `kubectl` writes an empty list as `null`.
    if items.is_null() {
        *items = Value::Sequence(Vec::new());
    }
    let Value::Sequence(items) = items else {
        bail!("it isn't a kubeconfig: its `{list}` isn't a list");
    };
    let item = mapping([("name", name.into()), (key, value)]);
    let at = items.iter().position(|i| named(i, name));
    items.retain(|i| !named(i, name));
    items.insert(at.unwrap_or(items.len()), item);
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn entry(server: &str) -> Entry {
        Entry {
            name: "origin_p_r_c".to_owned(),
            server: server.to_owned(),
            certificate_authority_data: "Q0E=".to_owned(),
            args: vec!["kubernetes".to_owned(), "get-token".to_owned()],
        }
    }

    fn yaml(text: &str) -> Value {
        yaml_serde::from_str(text).unwrap()
    }

    fn names(config: &Value, list: &str) -> Vec<String> {
        config[list]
            .as_sequence()
            .unwrap()
            .iter()
            .map(|i| i["name"].as_str().unwrap().to_owned())
            .collect()
    }

    const OTHERS: &str = "\
apiVersion: v1
kind: Config
preferences: {colors: true}
clusters:
- name: other
  cluster: {server: 'https://other:6443', insecure-skip-tls-verify: true}
users:
- name: other
  user: {token: keep-me}
contexts:
- name: other
  context: {cluster: other, user: other}
current-context: other
extensions: [{name: x, extension: {a: 1}}]
";

    #[test]
    fn an_empty_file_becomes_a_kubeconfig() {
        let merged = yaml(&merge("", &entry("https://a:6443"), true).unwrap());
        assert_eq!(merged["apiVersion"], "v1");
        assert_eq!(merged["kind"], "Config");
        assert_eq!(merged["current-context"], "origin_p_r_c");
        assert_eq!(
            merged["clusters"][0]["cluster"],
            yaml("{server: 'https://a:6443', certificate-authority-data: Q0E=}")
        );
        let exec = &merged["users"][0]["user"]["exec"];
        assert_eq!(exec["apiVersion"], "client.authentication.k8s.io/v1");
        assert_eq!(exec["command"], "origin");
        assert_eq!(exec["args"], yaml("[kubernetes, get-token]"));
        assert_eq!(exec["interactiveMode"], "Never");
        assert_eq!(exec["provideClusterInfo"], false);
        assert!(exec["installHint"].as_str().unwrap().contains("#install"));
        assert_eq!(
            merged["contexts"][0]["context"],
            yaml("{cluster: origin_p_r_c, user: origin_p_r_c}")
        );
    }

    #[test]
    fn every_other_entry_is_kept() {
        let merged = yaml(&merge(OTHERS, &entry("https://a:6443"), true).unwrap());
        let before = yaml(OTHERS);
        for list in ["clusters", "users", "contexts"] {
            assert_eq!(names(&merged, list), ["other", "origin_p_r_c"], "{list}");
            assert_eq!(merged[list][0], before[list][0], "{list}");
        }
        assert_eq!(merged["preferences"], before["preferences"]);
        assert_eq!(merged["extensions"], before["extensions"]);
    }

    #[test]
    fn a_second_run_replaces_the_entries_in_place() {
        let first = merge("", &entry("https://a:6443"), true).unwrap();
        let mut with_more = yaml(&first);
        with_more["clusters"]
            .as_sequence_mut()
            .unwrap()
            .push(yaml("{name: later, cluster: {server: 'https://l'}}"));
        with_more["contexts"][0]["context"]["namespace"] = "team".into();
        with_more["current-context"] = "later".into();
        let again = yaml(
            &merge(
                &yaml_serde::to_string(&with_more).unwrap(),
                &entry("https://b:6443"),
                false,
            )
            .unwrap(),
        );
        assert_eq!(names(&again, "clusters"), ["origin_p_r_c", "later"]);
        assert_eq!(names(&again, "users"), ["origin_p_r_c"]);
        assert_eq!(names(&again, "contexts"), ["origin_p_r_c"]);
        assert_eq!(again["clusters"][0]["cluster"]["server"], "https://b:6443");
        assert_eq!(again["contexts"][0]["context"]["namespace"], "team");
        assert_eq!(again["current-context"], "later");
    }

    #[test]
    fn null_lists_are_empty_ones() {
        let merged = merge(
            "clusters: null\nusers: null\ncontexts: null\n",
            &entry("https://a"),
            false,
        )
        .unwrap();
        assert_eq!(names(&yaml(&merged), "users"), ["origin_p_r_c"]);
        assert!(yaml(&merged).get("current-context").is_none());
    }

    #[test]
    fn what_is_no_kubeconfig_is_refused_without_quoting_it() {
        for bad in ["just secret-text", "users: secret-text", "a: [secret-text"] {
            let err = format!("{:#}", merge(bad, &entry("https://a"), true).unwrap_err());
            assert!(!err.contains("secret-text"), "{err}");
        }
    }

    #[test]
    fn the_flag_then_kubeconfig_then_home() {
        let env = |kubeconfig: &'static str| {
            move |name: &str| match name {
                "KUBECONFIG" => Some(OsString::from(kubeconfig)),
                "HOME" => Some(OsString::from("/home/u")),
                _ => None,
            }
        };
        let at = |flag, kubeconfig| path(flag, &env(kubeconfig)).unwrap();
        assert_eq!(at(Some(Path::new("/f")), "/a:/b"), Path::new("/f"));
        assert_eq!(at(None, ":/a:/b"), Path::new("/a"));
        assert_eq!(at(None, ""), Path::new("/home/u/.kube/config"));
    }

    #[cfg(unix)]
    #[test]
    fn a_new_file_is_the_owners_alone_and_an_existing_one_keeps_its_mode() {
        use std::os::unix::fs::PermissionsExt as _;

        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join(".kube").join("config");
        let mode = |p: &Path| std::fs::metadata(p).unwrap().permissions().mode() & 0o777;

        write(&path, &entry("https://a"), true).unwrap();
        assert_eq!(mode(&path), 0o600);

        std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o640)).unwrap();
        let link = dir.path().join("link");
        std::os::unix::fs::symlink(&path, &link).unwrap();
        write(&link, &entry("https://b"), true).unwrap();
        assert_eq!(mode(&path), 0o640);
        assert!(std::fs::symlink_metadata(&link).unwrap().is_symlink());
        assert!(std::fs::read_to_string(&path)
            .unwrap()
            .contains("https://b"));
        // Nothing is left beside it.
        assert_eq!(
            std::fs::read_dir(path.parent().unwrap()).unwrap().count(),
            1
        );
    }
}
