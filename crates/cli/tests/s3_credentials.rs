//! `origin s3 credentials`, the `credential_process` of an AWS profile: what
//! goes to the security token service and what comes out of it, against a
//! local server standing in for it.

mod common;

use std::process::Output;

use common::{recording, Recording};
use fake_server::{Received, Response};
use serde_json::{json, Value};

const ACCOUNT: &str = "//iam.origincloudapis.eu/organizations/o/serviceAccounts/a";
const SECRET: &str = "temporary-secret";
const SESSION_TOKEN: &str = "temporary-session-token";
const IMPERSONATED: &str = "impersonated-access";

fn stdout(output: &Output) -> String {
    String::from_utf8_lossy(&output.stdout).into_owned()
}

fn stderr(output: &Output) -> String {
    String::from_utf8_lossy(&output.stderr).into_owned()
}

fn form(request: &Received) -> Vec<(String, String)> {
    let mut form: Vec<(String, String)> = url::form_urlencoded::parse(&request.body)
        .into_owned()
        .collect();
    form.sort();
    form
}

fn asks_for_s3_credentials(request: &Received) -> bool {
    form(request)
        .iter()
        .any(|(name, _)| name == "requested_token_type")
}

fn credentials() -> Value {
    json!({
        "access_token": SESSION_TOKEN,
        "issued_token_type": "urn:origincloud:params:oauth:token-type:s3-credentials",
        "token_type": "N_A",
        "expires_in": 3600,
        "access_key_id": "OTEXAMPLE",
        "secret_access_key": SECRET,
        "session_token": SESSION_TOKEN,
        "expiration": "2026-12-24T13:00:00.123456Z",
    })
}

/// The STS, answering an impersonation with the account's token and the
/// exchange for S3 credentials with `answer`.
async fn sts(answer: impl Fn() -> Response + Send + Sync + 'static) -> Recording {
    recording(move |request| {
        if asks_for_s3_credentials(request) {
            answer()
        } else {
            Response::json(
                json!({
                    "access_token": IMPERSONATED,
                    "issued_token_type": "urn:ietf:params:oauth:token-type:access_token",
                    "token_type": "Bearer",
                    "expires_in": 300,
                })
                .to_string(),
            )
        }
    })
    .await
}

fn refused(status: u16, body: Value) -> Response {
    let mut response = Response::json(body.to_string());
    response.status = status;
    response
}

/// `origin s3 credentials` with `args`, in the `table` format a person's
/// profile has by default.
async fn run(server: &Recording, args: &[&str]) -> Output {
    run_as(server, args, "table").await
}

async fn run_as(server: &Recording, args: &[&str], format: &str) -> Output {
    let url = server.server.url();
    let args: Vec<&str> = ["credentials"].iter().chain(args).copied().collect();
    server
        .run_with(
            "s3",
            &args,
            &[
                ("ORIGINCLOUD_STS_ENDPOINT", url.as_str()),
                ("ORIGINCLOUD_OUTPUT_FORMAT", format),
            ],
        )
        .await
}

fn files_holding(directory: &std::path::Path, secrets: &[&str]) -> Vec<String> {
    let mut found = Vec::new();
    for entry in std::fs::read_dir(directory).unwrap() {
        let path = entry.unwrap().path();
        if path.is_dir() {
            found.extend(files_holding(&path, secrets));
        } else {
            let content = String::from_utf8_lossy(&std::fs::read(&path).unwrap()).into_owned();
            if secrets.iter().any(|secret| content.contains(secret)) {
                found.push(path.display().to_string());
            }
        }
    }
    found
}

#[tokio::test(flavor = "multi_thread")]
async fn prints_the_credential_process_document_and_keeps_nothing() {
    let server = sts(|| Response::json(credentials().to_string())).await;
    let output = run(&server, &["--impersonate-service-account", ACCOUNT]).await;
    assert!(output.status.success(), "{}", stderr(&output));
    let printed: Value = serde_json::from_slice(&output.stdout).unwrap();
    assert_eq!(
        printed,
        json!({
            "Version": 1,
            "AccessKeyId": "OTEXAMPLE",
            "SecretAccessKey": SECRET,
            "SessionToken": SESSION_TOKEN,
            "Expiration": "2026-12-24T13:00:00Z",
        })
    );
    assert_eq!(stderr(&output), "");

    let requests = server.requests();
    assert_eq!(requests.len(), 2);
    assert_eq!(requests[1].path, "/v1/token");
    assert_eq!(
        form(&requests[1]),
        [
            (
                "grant_type",
                "urn:ietf:params:oauth:grant-type:token-exchange"
            ),
            (
                "requested_token_type",
                "urn:origincloud:params:oauth:token-type:s3-credentials"
            ),
            ("subject_token", IMPERSONATED),
            (
                "subject_token_type",
                "urn:ietf:params:oauth:token-type:access_token"
            ),
        ]
        .map(|(k, v)| (k.to_owned(), v.to_owned()))
    );
    assert_eq!(
        files_holding(server.home.path(), &[SECRET, SESSION_TOKEN]),
        Vec::<String>::new()
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn a_persons_own_login_is_told_to_impersonate() {
    let server = sts(|| refused(400, json!({"error": "invalid_grant"}))).await;
    let output = run(&server, &[]).await;
    assert_eq!(output.status.code(), Some(1));
    assert_eq!(stdout(&output), "");
    assert!(
        stderr(&output).contains("--impersonate-service-account"),
        "{}",
        stderr(&output)
    );
    assert!(!stderr(&output).contains("stored-access"));
}

#[tokio::test(flavor = "multi_thread")]
async fn each_refusal_of_the_sts_goes_to_standard_error() {
    let cases = [
        (400, json!({"error": "invalid_grant"}), ACCOUNT),
        (
            400,
            json!({"error": "invalid_request", "error_description": "no S3 credentials here"}),
            "no S3 credentials here",
        ),
        (500, json!({}), "HTTP 500"),
    ];
    for (status, body, says) in cases {
        let server = sts(move || refused(status, body.clone())).await;
        let output = run(&server, &["--impersonate-service-account", ACCOUNT]).await;
        assert_eq!(output.status.code(), Some(1), "{status}");
        assert_eq!(stdout(&output), "", "{status}");
        assert!(stderr(&output).contains(says), "{}", stderr(&output));
        assert!(!stderr(&output).contains(IMPERSONATED));
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn an_answer_without_a_key_is_refused_without_quoting_it() {
    let mut without_key = credentials();
    without_key["access_key_id"] = "".into();
    let mut without_expiration = credentials();
    without_expiration["expiration"] = SECRET.into();
    for body in [without_key, without_expiration] {
        let server = sts(move || Response::json(body.to_string())).await;
        let output = run(&server, &["--impersonate-service-account", ACCOUNT]).await;
        assert_eq!(output.status.code(), Some(1));
        assert_eq!(stdout(&output), "");
        assert!(
            stderr(&output).contains("no S3 credentials"),
            "{}",
            stderr(&output)
        );
        assert!(!stderr(&output).contains(SECRET));
        assert!(!stderr(&output).contains(SESSION_TOKEN));
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn the_same_single_line_comes_out_in_every_format() {
    let server = sts(|| Response::json(credentials().to_string())).await;
    let mut printed = Vec::new();
    for format in ["table", "json", "name", "wide"] {
        let output = run_as(&server, &["--impersonate-service-account", ACCOUNT], format).await;
        assert!(output.status.success(), "{format}: {}", stderr(&output));
        assert_eq!(stderr(&output), "", "{format}");
        let text = stdout(&output);
        assert_eq!(text.trim_end().lines().count(), 1, "{format}: {text}");
        assert!(serde_json::from_str::<Value>(&text).is_ok(), "{format}");
        printed.push(text);
    }
    assert!(
        printed.windows(2).all(|pair| pair[0] == pair[1]),
        "{printed:?}"
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn no_session_fails_on_standard_error_and_never_prompts() {
    let server = sts(|| Response::json(credentials().to_string())).await;
    std::fs::remove_file(server.home.path().join("origincloud/session.json")).unwrap();
    let url = server.server.url();
    let output = server
        .run_with(
            "s3",
            &["credentials"],
            &[
                ("ORIGINCLOUD_STS_ENDPOINT", url.as_str()),
                ("ORIGINCLOUD_OUTPUT_FORMAT", "json"),
                ("ORIGINCLOUD_METADATA_DISABLED", "true"),
            ],
        )
        .await;
    assert_eq!(output.status.code(), Some(1));
    assert_eq!(stdout(&output), "");
    assert!(!stderr(&output).is_empty());
}

#[tokio::test(flavor = "multi_thread")]
async fn an_unavailable_sts_is_asked_three_times() {
    let server = recording(|_| refused(503, json!({"error": "temporarily_unavailable"}))).await;
    let output = run(&server, &[]).await;
    assert_eq!(output.status.code(), Some(1));
    assert_eq!(stdout(&output), "");
    assert!(
        stderr(&output).contains("temporarily unavailable"),
        "{}",
        stderr(&output)
    );
    assert_eq!(server.requests().len(), 3);
}
