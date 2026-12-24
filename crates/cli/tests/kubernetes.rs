//! `origin kubernetes get-credentials` and `get-token`, `kubectl`'s exec
//! credential plugin: what is written into the kubeconfig, what goes to the
//! security token service and what comes out of it, against a local server
//! standing in for both.

mod common;

use std::process::Output;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::Arc;

use common::{recording, success, Recording};
use fake_server::{Received, Response};
use serde_json::{json, Value};

const CLUSTER: &str = "projects/p/regions/eu-central1/clusters/c";
const FULL_NAME: &str = "//kubernetes.origincloudapis.eu/projects/p/regions/eu-central1/clusters/c";
const ENTRY: &str = "origin_p_eu-central1_c";
const TOKEN: &str = "cluster-token";

fn stdout(output: &Output) -> String {
    String::from_utf8_lossy(&output.stdout).into_owned()
}

fn stderr(output: &Output) -> String {
    String::from_utf8_lossy(&output.stderr).into_owned()
}

async fn cluster(state: &'static str, endpoint: &'static str, ca: &'static str) -> Recording {
    recording(move |_| {
        Response::json(
            json!({
                "name": CLUSTER,
                "state": state,
                "endpoint": endpoint,
                "certificateAuthority": ca,
            })
            .to_string(),
        )
    })
    .await
}

async fn running() -> Recording {
    cluster("RUNNING", "https://k8s.example:6443", "PEM\n").await
}

fn kubeconfig(server: &Recording) -> Value {
    let text = std::fs::read_to_string(server.home.path().join(".kube/config")).unwrap();
    yaml_serde::from_str(&text).unwrap()
}

#[tokio::test(flavor = "multi_thread")]
async fn get_credentials_writes_an_entry_that_signs_in_through_the_cli() {
    let server = running().await;
    let printed = success(
        &server
            .run(
                "kubernetes",
                &[
                    "get-credentials",
                    "c",
                    "--project",
                    "p",
                    "--region",
                    "eu-central1",
                ],
            )
            .await,
    );
    assert_eq!(printed["context"], ENTRY);
    assert_eq!(printed["currentContext"], true);
    assert_eq!(server.requests()[0].path, format!("/v1beta1/{CLUSTER}"));

    let config = kubeconfig(&server);
    assert_eq!(config["current-context"], ENTRY);
    assert_eq!(
        config["clusters"][0]["cluster"],
        json!({"server": "https://k8s.example:6443", "certificate-authority-data": "UEVNCg=="})
    );
    let exec = &config["users"][0]["user"]["exec"];
    assert_eq!(exec["command"], "origin");
    assert_eq!(
        exec["args"],
        json!(["kubernetes", "get-token", "--cluster", FULL_NAME])
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn get_credentials_carries_the_flags_that_chose_the_identity() {
    let server = running().await;
    let config = server.home.path().join("work.json");
    std::fs::write(&config, "{}").unwrap();
    let output = std::process::Command::new(env!("CARGO_BIN_EXE_origin"))
        .args(["--config", "work.json", "kubernetes", "--endpoint"])
        .arg(server.server.url())
        .args(["get-credentials", FULL_NAME, "--kubeconfig", "kubeconfig"])
        .args(["--no-set-current", "--impersonate-service-account", ""])
        .current_dir(server.home.path())
        .env_clear()
        .env("HOME", server.home.path())
        .env("XDG_DATA_HOME", server.home.path())
        .output()
        .unwrap();
    assert!(output.status.success(), "{}", stderr(&output));
    let text = std::fs::read_to_string(server.home.path().join("kubeconfig")).unwrap();
    let written: Value = yaml_serde::from_str(&text).unwrap();
    assert!(written.get("current-context").is_none());
    assert_eq!(
        written["users"][0]["user"]["exec"]["args"],
        json!([
            "--config",
            config.canonicalize().unwrap(),
            "--impersonate-service-account",
            "",
            "kubernetes",
            "get-token",
            "--cluster",
            FULL_NAME,
        ])
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn get_credentials_refuses_a_cluster_without_an_endpoint_or_a_ca() {
    for (endpoint, ca) in [("", ""), ("https://k8s.example:6443", ""), ("", "PEM")] {
        let server = cluster("PROVISIONING", endpoint, ca).await;
        let output = server
            .run("kubernetes", &["get-credentials", FULL_NAME])
            .await;
        assert_eq!(output.status.code(), Some(1));
        assert!(
            stdout(&output).contains("PROVISIONING"),
            "{}",
            stdout(&output)
        );
        assert!(!server.home.path().join(".kube").exists());
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn get_credentials_refuses_an_endpoint_that_isnt_https() {
    let server = cluster("RUNNING", "http://k8s.example:6443", "PEM\n").await;
    let output = server
        .run("kubernetes", &["get-credentials", FULL_NAME])
        .await;
    assert_eq!(output.status.code(), Some(1));
    assert!(
        stdout(&output).contains("http://k8s.example:6443"),
        "{}",
        stdout(&output)
    );
    assert!(!server.home.path().join(".kube").exists());
}

/// `get-token` against an STS answering with `answer`, in the `table` format
/// a person's profile has by default.
async fn get_token(
    answer: impl Fn(&Received) -> Response + Send + Sync + 'static,
) -> (Recording, Output) {
    let server = recording(answer).await;
    let url = server.server.url();
    let output = server
        .run_with(
            "kubernetes",
            &["get-token", "--cluster", FULL_NAME],
            &[("ORIGINCLOUD_STS_ENDPOINT", url.as_str())],
        )
        .await;
    (server, output)
}

fn granted() -> Response {
    Response::json(
        json!({
            "access_token": TOKEN,
            "issued_token_type": "urn:ietf:params:oauth:token-type:jwt",
            "token_type": "Bearer",
            "expires_in": 600,
        })
        .to_string(),
    )
}

fn refused(status: u16, body: Value) -> Response {
    Response::json(body.to_string()).with_status(status)
}

#[tokio::test(flavor = "multi_thread")]
async fn get_token_prints_an_exec_credential_and_keeps_the_token_nowhere() {
    let before = chrono::Utc::now();
    let (server, output) = get_token(|_| granted()).await;
    let after = chrono::Utc::now();
    assert!(output.status.success(), "{}", stderr(&output));

    let printed: Value = serde_json::from_str(&stdout(&output)).unwrap();
    assert_eq!(printed["apiVersion"], "client.authentication.k8s.io/v1");
    assert_eq!(printed["kind"], "ExecCredential");
    assert_eq!(printed["status"]["token"], TOKEN);
    let expires = printed["status"]["expirationTimestamp"].as_str().unwrap();
    let expires = chrono::DateTime::parse_from_rfc3339(expires).unwrap();
    let lifetime = chrono::Duration::seconds(600);
    assert!(expires >= before + lifetime - chrono::Duration::seconds(1));
    assert!(expires <= after + lifetime);
    assert!(!stderr(&output).contains(TOKEN));

    let requests = server.requests();
    assert_eq!(requests.len(), 1);
    assert_eq!(requests[0].path, "/v1/token");
    let mut form: Vec<(String, String)> = url::form_urlencoded::parse(&requests[0].body)
        .into_owned()
        .collect();
    form.sort();
    assert_eq!(
        form,
        [
            ("audience", FULL_NAME),
            (
                "grant_type",
                "urn:ietf:params:oauth:grant-type:token-exchange"
            ),
            ("subject_token", "stored-access"),
            (
                "subject_token_type",
                "urn:ietf:params:oauth:token-type:access_token"
            ),
        ]
        .map(|(k, v)| (k.to_owned(), v.to_owned()))
    );

    let mut directories = vec![server.home.path().to_path_buf()];
    while let Some(directory) = directories.pop() {
        for entry in std::fs::read_dir(directory).unwrap() {
            let path = entry.unwrap().path();
            if path.is_dir() {
                directories.push(path);
            } else {
                let content = String::from_utf8_lossy(&std::fs::read(&path).unwrap()).into_owned();
                assert!(!content.contains(TOKEN), "{}", path.display());
            }
        }
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn each_refusal_of_the_sts_goes_to_standard_error() {
    let cases = [
        (
            403,
            json!({"error": "access_denied"}),
            vec![FULL_NAME, "roles/kubernetes.viewer", "roles/owner"],
        ),
        (
            400,
            json!({"error": "invalid_target"}),
            vec![FULL_NAME, "region"],
        ),
        (
            400,
            json!({"error": "invalid_grant"}),
            vec!["origin id login"],
        ),
        (
            400,
            json!({"error": "invalid_request", "error_description": "no such grant"}),
            vec!["no such grant"],
        ),
        (500, json!({}), vec!["HTTP 500"]),
    ];
    for (status, body, says) in cases {
        let (server, output) = get_token(move |_| refused(status, body.clone())).await;
        assert_eq!(output.status.code(), Some(1), "{status}");
        assert_eq!(stdout(&output), "", "{status}");
        for part in says {
            assert!(
                stderr(&output).contains(part),
                "{status}: {}",
                stderr(&output)
            );
        }
        assert!(!stderr(&output).contains("stored-access"));
        assert_eq!(server.requests().len(), 1, "{status}");
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn an_unavailable_sts_is_asked_three_times() {
    let unavailable = || refused(503, json!({"error": "temporarily_unavailable"}));

    let (server, output) = get_token(move |_| unavailable()).await;
    assert_eq!(output.status.code(), Some(1));
    assert_eq!(stdout(&output), "");
    assert!(stderr(&output).contains("temporarily unavailable"));
    assert_eq!(server.requests().len(), 3);

    let asked = Arc::new(AtomicUsize::new(0));
    let (server, output) = get_token(move |_| match asked.fetch_add(1, Ordering::SeqCst) {
        0 | 1 => unavailable(),
        _ => granted(),
    })
    .await;
    assert!(output.status.success(), "{}", stderr(&output));
    assert_eq!(server.requests().len(), 3);
}

#[tokio::test(flavor = "multi_thread")]
async fn get_token_errors_stay_off_standard_output_in_json_and_never_prompt() {
    let server = running().await;
    std::fs::remove_file(server.home.path().join("origincloud/session.json")).unwrap();
    for cluster in [FULL_NAME, "c"] {
        let output = server
            .run_with(
                "kubernetes",
                &["get-token", "--cluster", cluster],
                &[("ORIGINCLOUD_METADATA_DISABLED", "true")],
            )
            .await;
        assert_eq!(output.status.code(), Some(1));
        assert_eq!(stdout(&output), "");
        assert!(!stderr(&output).is_empty());
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn a_bad_sts_endpoint_names_the_variable_not_the_flag() {
    let server = running().await;
    let output = server
        .run_with(
            "kubernetes",
            &["get-token", "--cluster", FULL_NAME],
            &[("ORIGINCLOUD_STS_ENDPOINT", "http://sts.example")],
        )
        .await;
    assert_eq!(output.status.code(), Some(1));
    assert_eq!(stdout(&output), "");
    let error = stderr(&output)
        .lines()
        .find(|line| line.starts_with("origin:"))
        .unwrap_or_default()
        .to_owned();
    assert!(error.contains("ORIGINCLOUD_STS_ENDPOINT"), "{error}");
    assert!(!error.contains("--endpoint"), "{error}");
}

#[tokio::test(flavor = "multi_thread")]
async fn a_redirect_from_the_sts_is_not_followed() {
    let other = recording(|_| granted()).await;
    let target = format!("{}/v1/token", other.server.url());
    let (server, output) = get_token(move |_| {
        Response::json("{}".to_owned())
            .with_status(307)
            .with_header("location", &target)
    })
    .await;
    assert_eq!(output.status.code(), Some(1));
    assert_eq!(stdout(&output), "");
    assert_eq!(server.requests().len(), 1);
    assert!(other.requests().is_empty());
}
