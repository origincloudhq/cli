use crate::config::{ClientProfile, OutputFormat};
use crate::identity::{is_region, is_resource_id, RESOURCE_ID_RULE};
use crate::output::{CommandResult, SerializableOutput};
use anyhow::{anyhow, bail};
use std::str::FromStr;

const VALID_KEYS: [&str; 7] = [
    "default-username",
    "output-format",
    "default-project",
    "default-zone",
    "region",
    "credentials-file",
    "impersonate-service-account",
];

/// Sets `key` to `value` in `profile`, which is the profile as its file holds
/// it (no environment overrides), and saves it.
pub(super) fn perform_profile_set(
    mut profile: ClientProfile,
    key: &str,
    value: String,
) -> anyhow::Result<Box<dyn SerializableOutput>> {
    let id = |what: &str| {
        if is_resource_id(&value) {
            Ok(Some(value.clone()))
        } else {
            Err(anyhow!("{value:?} isn't a {what}: {RESOURCE_ID_RULE}"))
        }
    };
    match key {
        "default-username" => profile.default_username = Some(value),
        "output-format" => {
            let output_format = OutputFormat::from_str(value.as_str()).map_err(|e| anyhow!(e))?;
            profile.output_format = Some(output_format)
        }
        "default-project" => profile.default_project = id("project id")?,
        "default-zone" => profile.default_zone = id("zone, such as eu-central1-az1")?,
        "region" => {
            if !is_region(&value) {
                bail!("{value:?} isn't a region, such as eu-central1: expected lowercase letters, digits and `-`");
            }
            profile.region = Some(value)
        }
        "credentials-file" => profile.credentials_file = Some(credentials_file(&value)?),
        // An empty name removes it.
        "impersonate-service-account" if value.trim().is_empty() => {
            profile.impersonate_service_account = None
        }
        "impersonate-service-account" => {
            profile.impersonate_service_account = Some(service_account(&value)?)
        }
        other => {
            return Ok(Box::new(CommandResult::Failure(format!(
                "invalid profile key '{other}'. valid values: {}",
                VALID_KEYS.join(", ")
            ))))
        }
    }

    profile
        .safe_to_file()
        .map_err(|e| anyhow!("failed to save profile: {e}"))?;

    Ok(Box::new(CommandResult::Success))
}

/// The credentials file at `value`, made absolute, so that the profile
/// names it from any directory: refused unless it is a service account
/// key's credentials file, before anything is saved.
fn credentials_file(value: &str) -> anyhow::Result<std::path::PathBuf> {
    let path = std::path::absolute(value).map_err(|e| anyhow!("{value:?}: {e}"))?;
    origincloud_core::ServiceAccount::from_file(&path).map_err(|e| {
        anyhow!(
            "{} isn't a service account key's credentials file, as `origin iam \
             create-service-account-key --credentials-file FILE` writes one: {e}",
            path.display()
        )
    })?;
    Ok(path)
}

/// `value`, if it is a service account's full name, the only name the
/// STS impersonates, before anything is saved.
fn service_account(value: &str) -> anyhow::Result<String> {
    let is_account = origincloud_core::FullName::parse(value)
        .ok()
        .is_some_and(|name| {
            matches!(
                name.principal(),
                Some(origincloud_core::names::Principal::ServiceAccount { .. })
            )
        });
    if !is_account {
        bail!(
            "{value:?} isn't a service account's full name, \
             //iam.origincloudapis.eu/organizations/ORGANIZATION/serviceAccounts/SERVICE_ACCOUNT \
             or //iam.origincloudapis.eu/projects/PROJECT/serviceAccounts/SERVICE_ACCOUNT"
        );
    }
    Ok(value.to_owned())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::config::ENV_LOCK;

    /// A variable set in the shell overrides the profile while the CLI runs,
    /// but `profile-set` changes the file alone: the variable isn't saved.
    #[test]
    fn the_environment_isnt_saved_into_the_file() {
        let _guard = ENV_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("profile.json");
        std::env::set_var("ORIGINCLOUD_ZONE", "eu-central1-az9");
        std::env::set_var("ORIGINCLOUD_REGION", "eu-central9");

        perform_profile_set(
            ClientProfile::load_file(Some(&file)),
            "default-project",
            "my-project-123".to_owned(),
        )
        .unwrap();

        std::env::remove_var("ORIGINCLOUD_ZONE");
        std::env::remove_var("ORIGINCLOUD_REGION");
        let saved = std::fs::read_to_string(&file).unwrap();
        assert!(saved.contains("my-project-123"), "{saved}");
        assert!(
            !saved.contains("az9") && !saved.contains("central9"),
            "{saved}"
        );
    }

    #[test]
    fn values_are_checked_before_anything_is_saved() {
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("profile.json");
        for (key, value) in [
            ("region", "EU/central1"),
            ("region", "eu.central1"),
            ("default-project", "a/b"),
            ("default-project", ".."),
            ("default-zone", ""),
            ("credentials-file", "no-such-file.json"),
            ("impersonate-service-account", "deployer"),
            (
                "impersonate-service-account",
                "organizations/o/serviceAccounts/deployer",
            ),
            (
                "impersonate-service-account",
                "//iam.origincloudapis.eu/users/u",
            ),
        ] {
            assert!(
                perform_profile_set(ClientProfile::load_file(Some(&file)), key, value.to_owned())
                    .is_err(),
                "{key} {value:?}"
            );
        }
        assert!(!file.exists());
        perform_profile_set(
            ClientProfile::load_file(Some(&file)),
            "region",
            "eu-central1".to_owned(),
        )
        .unwrap();
        assert!(file.exists());
    }

    /// A service account's full name is saved as it is, and an empty one
    /// removes it.
    #[test]
    fn the_service_account_to_impersonate_is_saved_and_removed() {
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("profile.json");
        let accounts = [
            "//iam.origincloudapis.eu/organizations/o/serviceAccounts/viewer",
            "//iam.origincloudapis.eu/projects/p/serviceAccounts/viewer",
        ];
        let set = |value: &str| {
            perform_profile_set(
                ClientProfile::load_file(Some(&file)),
                "impersonate-service-account",
                value.to_owned(),
            )
            .unwrap();
            ClientProfile::load_file(Some(&file)).impersonate_service_account
        };
        for account in accounts {
            assert_eq!(set(account).as_deref(), Some(account));
        }
        assert_eq!(set(""), None);
    }
}
