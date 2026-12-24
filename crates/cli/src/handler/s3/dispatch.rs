use std::ffi::OsStr;
use std::path::{Path, PathBuf};

use anyhow::{bail, Context};
use serde_json::{json, Value};

use super::api;
use super::client::Client;
use super::commands::{S3Cli, S3Commands};
use super::credentials as temporary_credentials;
use super::location::{file_name, Location, S3Url};
use super::transfer::{self, Source};
use crate::config::ClientProfile;
use crate::confirm::{self, Confirmation, Destructive};
use crate::identity::is_region;
use crate::output::{Listing, SerializableOutput, SerializationError, Shape};
use crate::sdk::{check_endpoint, credentials};

type Output = anyhow::Result<Box<dyn SerializableOutput>>;

pub(crate) async fn run_s3_command(profile: &ClientProfile, cli: S3Cli) -> Output {
    let endpoint = Endpoint {
        profile,
        endpoint: cli.endpoint.filter(|e| !e.is_empty()),
        region: cli.region,
    };
    match cli.command {
        S3Commands::Ls { url, recursive } => match url.as_deref() {
            None | Some("s3://") => list_buckets(&endpoint.client()?).await,
            Some(url) => {
                let url = S3Url::parse(url)?;
                list_objects(&endpoint.client()?, &url, recursive).await
            }
        },
        S3Commands::Cp {
            source,
            destination,
        } => copy(&endpoint, &source, &destination).await,
        S3Commands::Rm {
            url,
            recursive,
            confirmation,
        } => remove(&endpoint, &url, recursive, confirmation).await,
        S3Commands::Credentials => temporary_credentials::run().await,
    }
}

/// Where the requests go, built only once the arguments are in order, so
/// that a refused command sends nothing.
struct Endpoint<'a> {
    profile: &'a ClientProfile,
    endpoint: Option<String>,
    region: Option<String>,
}

impl Endpoint<'_> {
    fn client(&self) -> anyhow::Result<Client> {
        let url = match &self.endpoint {
            Some(endpoint) => {
                let endpoint = check_endpoint(endpoint)?;
                eprintln!(
                    "Sending the `origin s3` requests to {endpoint}, from --endpoint or \
                     ORIGINCLOUD_S3_ENDPOINT, instead of the region's endpoint."
                );
                endpoint
            }
            None => region_endpoint(self.profile, self.region.as_deref())?,
        };
        let credentials =
            credentials::credentials().map_err(|e| anyhow::anyhow!(credentials::describe(&e)))?;
        Client::new(&url, credentials)
    }
}

/// The S3 endpoint of `--region`, else of the region in effect.
fn region_endpoint(profile: &ClientProfile, region: Option<&str>) -> anyhow::Result<String> {
    let region = region
        .map(str::to_owned)
        .or_else(|| profile.region_in_effect().map(|(region, _)| region))
        .context(
            "Object Storage has an endpoint per region: give --region, set ORIGINCLOUD_REGION, \
             or run `origin config profile-set region REGION`",
        )?;
    if !is_region(&region) {
        bail!("{region:?} isn't a region, such as eu-central1");
    }
    Ok(format!("https://objectstorage.{region}.origincloud.zone"))
}

/// What an `s3` command prints.
struct Printed {
    json: Value,
    shape: Shape,
    exit_code: i32,
    /// Nothing is printed: standard output holds an object's content.
    silent: bool,
}

impl Printed {
    fn list(json: Value, field: &'static str, columns: &'static [&'static str]) -> Output {
        Ok(Box::new(Self {
            json,
            shape: Shape::List(Listing {
                field,
                columns,
                ..Listing::default()
            }),
            exit_code: 0,
            silent: false,
        }))
    }

    fn done(json: Value, what: String) -> Output {
        Ok(Box::new(Self {
            json,
            shape: Shape::Done(what),
            exit_code: 0,
            silent: false,
        }))
    }

    fn silent(exit_code: i32) -> Output {
        Ok(Box::new(Self {
            json: Value::Null,
            shape: Shape::Inferred,
            exit_code,
            silent: true,
        }))
    }
}

impl SerializableOutput for Printed {
    fn to_json(&self) -> Result<Value, SerializationError> {
        Ok(self.json.clone())
    }

    fn shape(&self) -> Shape {
        self.shape.clone()
    }

    fn exit_code(&self) -> i32 {
        self.exit_code
    }

    fn silent(&self) -> bool {
        self.silent
    }
}

async fn list_buckets(client: &Client) -> Output {
    let buckets = api::list_buckets(client)
        .await
        .map_err(|e| e.failed("listing the buckets"))?;
    let buckets: Vec<Value> = buckets
        .into_iter()
        .map(|b| json!({"name": b.name, "creationDate": b.created}))
        .collect();
    Printed::list(
        json!({ "buckets": buckets }),
        "buckets",
        &["name", "creationDate"],
    )
}

/// Every page of the listing: the common prefixes, then the objects.
async fn list_objects(client: &Client, url: &S3Url, recursive: bool) -> Output {
    let delimiter = (!recursive).then_some("/");
    let (mut prefixes, mut objects) = (Vec::new(), Vec::new());
    let mut token = None;
    loop {
        let page = api::list_objects(client, url, delimiter, token)
            .await
            .map_err(|e| e.failed(&format!("listing {url}")))?;
        prefixes.extend(page.prefixes.into_iter().map(|prefix| {
            json!({"name": url.with_key(&prefix).to_string(), "key": prefix, "prefix": true})
        }));
        objects.extend(page.objects.into_iter().map(|o| {
            json!({
                "name": url.with_key(&o.key).to_string(),
                "key": o.key,
                "size": o.size,
                "lastModified": o.modified,
                "etag": o.etag,
            })
        }));
        token = page.next;
        if token.is_none() {
            break;
        }
    }
    prefixes.append(&mut objects);
    Printed::list(
        json!({ "objects": prefixes }),
        "objects",
        &["key", "size", "lastModified"],
    )
}

async fn copy(endpoint: &Endpoint<'_>, source: &OsStr, destination: &OsStr) -> Output {
    let from = Location::parse(source)?;
    let to = Location::parse(destination)?;
    if let Location::S3(url) = &from {
        if url.key.is_empty() || url.key.ends_with('/') {
            bail!("{url} names no object: give the source as s3://BUCKET/KEY");
        }
    }
    let shown = |side: &OsStr| side.to_string_lossy().into_owned();
    let done = |verb: &str, from: String, to: String| {
        let what = format!("{verb} {from} to {to}.");
        Printed::done(
            json!({"code": "success", "source": from, "destination": to}),
            what,
        )
    };
    match (from, to) {
        (Location::S3(from), Location::S3(to)) => {
            let to = object_for(to, || file_name(&from.key).map(str::to_owned))?;
            transfer::copy(&endpoint.client()?, &from, &to)
                .await
                .map_err(|e| e.failed(&format!("copying {from} to {to}")))?;
            done("Copied", from.to_string(), to.to_string())
        }
        (Location::Local(path), Location::S3(to)) => {
            let to = object_for(to, || local_name(&path))?;
            transfer::upload(&endpoint.client()?, Source::File(&path), &to)
                .await
                .map_err(|e| e.failed(&format!("uploading {} to {to}", path.display())))?;
            done("Uploaded", shown(source), to.to_string())
        }
        (Location::Stdio, Location::S3(to)) => {
            let to = object_for(to, || {
                bail!("standard input has no file name: give the destination as s3://BUCKET/KEY")
            })?;
            transfer::upload(&endpoint.client()?, Source::Stdin, &to)
                .await
                .map_err(|e| e.failed(&format!("uploading standard input to {to}")))?;
            done("Uploaded", "standard input".to_owned(), to.to_string())
        }
        (Location::S3(from), Location::Local(path)) => {
            let path = file_for(path, &from)?;
            transfer::download_to_file(&endpoint.client()?, &from, &path)
                .await
                .map_err(|e| e.failed(&format!("downloading {from}")))?;
            done("Downloaded", from.to_string(), path.display().to_string())
        }
        (Location::S3(from), Location::Stdio) => {
            let mut written = 0;
            let downloaded =
                transfer::download_to_stdout(&endpoint.client()?, &from, &mut written).await;
            match downloaded {
                Ok(()) => Printed::silent(0),
                // After a part of the object, an error on standard output
                // would read as more of it, in `json` too.
                Err(e) if written > 0 => {
                    eprintln!("error: downloading {from}: {e}");
                    Printed::silent(1)
                }
                Err(e) => Err(e.failed(&format!("downloading {from}"))),
            }
        }
        _ => bail!("one side of `origin s3 cp` must be an s3://BUCKET/KEY URL"),
    }
}

/// The object a copy to `url` writes: `url`, or, when it names a bucket or
/// ends in `/`, the source's `name` below it.
fn object_for(url: S3Url, name: impl FnOnce() -> anyhow::Result<String>) -> anyhow::Result<S3Url> {
    if url.key.is_empty() || url.key.ends_with('/') {
        let key = format!("{}{}", url.key, name()?);
        return Ok(url.with_key(key));
    }
    Ok(url)
}

fn local_name(path: &Path) -> anyhow::Result<String> {
    path.file_name()
        .and_then(|n| n.to_str())
        .map(str::to_owned)
        .with_context(|| {
            format!(
                "{} has no name a key can take: give the destination as s3://BUCKET/KEY",
                path.display()
            )
        })
}

/// The file a download to `path` writes: `path`, or, when it is a directory
/// or ends in `/`, the object's name in it.
fn file_for(path: PathBuf, from: &S3Url) -> anyhow::Result<PathBuf> {
    let directory = path.as_os_str().to_string_lossy().ends_with('/') || path.is_dir();
    Ok(if directory {
        path.join(file_name(&from.key)?)
    } else {
        path
    })
}

async fn remove(
    endpoint: &Endpoint<'_>,
    url: &str,
    recursive: bool,
    confirmation: Confirmation,
) -> Output {
    let mut url = S3Url::parse(url)?;
    if recursive {
        // A directory, so that `logs` doesn't take `logs-old` with it.
        if !url.key.is_empty() && !url.key.ends_with('/') {
            url.key.push('/');
        }
    } else if url.key.is_empty() {
        bail!("{url} names no object: give s3://BUCKET/KEY, or --recursive");
    }
    let target = url.to_string();
    // The proof is only needed to get past here: nothing is sent without
    // it.
    let _confirmed = confirm::require(
        confirmation,
        Destructive {
            verb: "delete",
            what: if recursive {
                "every object under"
            } else {
                "object"
            },
            target: &target,
            consequence: "What is deleted can't be recovered, unless the bucket keeps versions.",
        },
    )?;
    let client = endpoint.client()?;

    if !recursive {
        api::delete_object(&client, &url)
            .await
            .map_err(|e| e.failed(&format!("deleting {url}")))?;
        return Printed::done(
            json!({"code": "success", "deleted": [target]}),
            format!("Deleted {url}."),
        );
    }

    let mut deleted = Vec::new();
    let mut token = None;
    loop {
        let page = api::list_objects(&client, &url, None, token)
            .await
            .map_err(|e| e.failed(&format!("listing {url}, {} deleted", deleted.len())))?;
        for object in page.objects {
            let object = url.with_key(object.key);
            api::delete_object(&client, &object)
                .await
                .map_err(|e| e.failed(&format!("deleting {object}, {} deleted", deleted.len())))?;
            deleted.push(object.to_string());
        }
        token = page.next;
        if token.is_none() {
            break;
        }
    }
    let count = deleted.len();
    let objects = if count == 1 { "object" } else { "objects" };
    Printed::done(
        json!({"code": "success", "deleted": deleted}),
        format!("Deleted {count} {objects} under {url}."),
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    fn profile(region: Option<&str>, zone: Option<&str>) -> ClientProfile {
        let mut profile = ClientProfile::default();
        profile.region = region.map(str::to_owned);
        profile.default_zone = zone.map(str::to_owned);
        profile
    }

    #[test]
    fn the_endpoint_is_the_region_s_flag_before_profile() {
        let at = |profile: &ClientProfile, flag| region_endpoint(profile, flag);
        let host = |region: &str| format!("https://objectstorage.{region}.origincloud.zone");
        let named = profile(Some("eu-central1"), None);
        assert_eq!(at(&named, None).unwrap(), host("eu-central1"));
        assert_eq!(at(&named, Some("eu-west1")).unwrap(), host("eu-west1"));
        let zoned = profile(None, Some("eu-central1-az1"));
        assert_eq!(at(&zoned, None).unwrap(), host("eu-central1"));
        let none = at(&profile(None, None), None).unwrap_err().to_string();
        assert!(none.contains("--region"), "{none}");
        assert!(at(&named, Some("evil.example/")).is_err());
    }

    #[test]
    fn a_destination_ending_in_a_slash_takes_the_source_s_name() {
        let to = |url: &str| {
            object_for(S3Url::parse(url).unwrap(), || Ok("f".to_owned()))
                .unwrap()
                .to_string()
        };
        assert_eq!(to("s3://b"), "s3://b/f");
        assert_eq!(to("s3://b/d/"), "s3://b/d/f");
        assert_eq!(to("s3://b/d"), "s3://b/d");
    }
}
