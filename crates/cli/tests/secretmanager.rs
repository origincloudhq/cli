//! `origin secretmanager`: a secret's payload is binary and secret. It goes
//! in from a file or standard input, never from an argument, and comes out
//! byte for byte on standard output or in a file, and is printed nowhere
//! else.

mod common;

use base64::Engine as _;
use common::{failure, origin, recording, success, Recording};
use fake_server::{FakeServer, Received, Response};
use serde_json::{json, Value};

const SECRET: &str = "projects/p/regions/r/secrets/db-password";
const PARENT: &str = "//secretmanager.origincloudapis.eu/projects/p/regions/r/secrets/db-password";
const VERSION: &str = "projects/p/regions/r/secrets/db-password/versions/3";

/// Bytes no text encoding keeps: NUL, bytes above 0x7f that aren't UTF-8,
/// a CRLF, and a final newline, which nothing may trim.
const BINARY: &[u8] = b"s3cr3t\x00\xff\xfe\r\n\x80tail\n";

fn base64(bytes: &[u8]) -> String {
    base64::engine::general_purpose::STANDARD.encode(bytes)
}

fn payload_of(request: &Received) -> Vec<u8> {
    let body: Value = serde_json::from_slice(&request.body).unwrap();
    base64::engine::general_purpose::STANDARD
        .decode(body["payload"]["data"].as_str().expect("a payload"))
        .unwrap()
}

/// A server that adds the version it is sent and answers `AccessSecretVersion`
/// with `BINARY`.
async fn secrets() -> Recording {
    recording(|request: &Received| {
        let answer = if request.path.ends_with(":access") {
            json!({
                "secretVersion": format!("//secretmanager.origincloudapis.eu/{VERSION}"),
                "payload": { "data": base64(BINARY) },
            })
        } else {
            json!({ "name": VERSION, "state": "ENABLED" })
        };
        Response::json(answer.to_string())
    })
    .await
}

fn add<'a>(extra: &[&'a str]) -> Vec<&'a str> {
    // The API declares the parent as a plain reference: a full name.
    let mut args = vec!["add-secret-version", "--parent", PARENT];
    args.extend(extra);
    args
}

fn access<'a>(extra: &[&'a str]) -> Vec<&'a str> {
    let mut args = vec!["access-secret-version", "--project", "p", "--region", "r"];
    args.extend(["--secret", "db-password", "--version", "latest"]);
    args.extend(extra);
    args
}

#[tokio::test(flavor = "multi_thread")]
async fn add_reads_the_payload_from_a_file_byte_for_byte() {
    let server = secrets().await;
    let file = server.home.path().join("payload");
    std::fs::write(&file, BINARY).unwrap();

    let output = server
        .run(
            "secretmanager",
            &add(&["--data-file", file.to_str().unwrap()]),
        )
        .await;
    let printed = success(&output);

    assert_eq!(printed["name"], VERSION);
    let requests = server.requests();
    assert_eq!(requests.len(), 1);
    assert_eq!(requests[0].method, "POST");
    assert!(requests[0].path.contains(SECRET), "{}", requests[0].path);
    assert_eq!(payload_of(&requests[0]), BINARY);
    // The payload is not echoed back.
    assert!(!String::from_utf8_lossy(&output.stdout).contains(&base64(BINARY)));
    assert!(!String::from_utf8_lossy(&output.stderr).contains(&base64(BINARY)));
}

#[tokio::test(flavor = "multi_thread")]
async fn add_reads_the_payload_from_standard_input() {
    let server = secrets().await;

    let output = server
        .run_with_stdin("secretmanager", &add(&["--data-file", "-"]), BINARY)
        .await;
    success(&output);

    let requests = server.requests();
    assert_eq!(requests.len(), 1);
    assert_eq!(payload_of(&requests[0]), BINARY);
}

#[tokio::test(flavor = "multi_thread")]
async fn add_takes_the_payload_from_no_argument() {
    let server = secrets().await;

    // The generated JSON flag would have it in the shell's history.
    for flag in ["--payload-json", "--payload"] {
        let output = server
            .run("secretmanager", &add(&[flag, r#"{"data":"c2VjcmV0"}"#]))
            .await;
        assert_ne!(output.status.code(), Some(0), "{flag} is accepted");
    }
    // Without a file there is no payload.
    let output = server.run("secretmanager", &add(&[])).await;
    assert_ne!(output.status.code(), Some(0));
    assert!(server.requests().is_empty(), "nothing was sent");
}

#[tokio::test(flavor = "multi_thread")]
async fn add_with_a_missing_file_sends_nothing() {
    let server = secrets().await;
    let missing = server.home.path().join("no-such-file");

    let output = server
        .run(
            "secretmanager",
            &add(&["--data-file", missing.to_str().unwrap()]),
        )
        .await;

    failure(&output);
    assert!(server.requests().is_empty());
}

#[tokio::test(flavor = "multi_thread")]
async fn access_writes_the_payload_to_standard_output_byte_for_byte() {
    let server = secrets().await;

    let output = server.run("secretmanager", &access(&[])).await;

    assert_eq!(output.status.code(), Some(0));
    // Nothing else, not even the JSON envelope or a final newline.
    assert_eq!(output.stdout, BINARY);
    assert!(!String::from_utf8_lossy(&output.stderr).contains("s3cr3t"));
    let requests = server.requests();
    assert_eq!(requests.len(), 1);
    assert_eq!(requests[0].method, "GET");
    assert!(
        requests[0]
            .path
            .ends_with("/secrets/db-password/versions/latest:access"),
        "{}",
        requests[0].path
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn access_writes_the_payload_to_a_file_and_prints_none_of_it() {
    let server = secrets().await;
    let file = server.home.path().join("out");

    for format in ["json", "table", "wide"] {
        let _ = std::fs::remove_file(&file);
        let output = server
            .run(
                "secretmanager",
                &access(&["--out-file", file.to_str().unwrap(), "--output", format]),
            )
            .await;

        assert_eq!(
            output.status.code(),
            Some(0),
            "{format}: {}",
            String::from_utf8_lossy(&output.stderr)
        );
        assert_eq!(std::fs::read(&file).unwrap(), BINARY, "{format}");
        for (name, shown) in [("stdout", &output.stdout), ("stderr", &output.stderr)] {
            let shown = String::from_utf8_lossy(shown);
            assert!(!shown.contains(&base64(BINARY)), "{format} {name}: {shown}");
            assert!(!shown.contains("s3cr3t"), "{format} {name}: {shown}");
        }
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt as _;
            let mode = std::fs::metadata(&file).unwrap().permissions().mode();
            assert_eq!(mode & 0o077, 0, "{format}: {mode:o}");
        }
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn access_refuses_an_existing_file_before_any_request_unless_overwritten() {
    let server = secrets().await;
    let file = server.home.path().join("out");
    std::fs::write(&file, b"old").unwrap();
    let path = file.to_str().unwrap();

    let refused = failure(
        &server
            .run("secretmanager", &access(&["--out-file", path]))
            .await,
    );
    assert!(refused.contains("--overwrite"), "{refused}");
    assert!(server.requests().is_empty(), "no request was sent");
    assert_eq!(std::fs::read(&file).unwrap(), b"old");

    success(
        &server
            .run(
                "secretmanager",
                &access(&["--out-file", path, "--overwrite"]),
            )
            .await,
    );
    assert_eq!(std::fs::read(&file).unwrap(), BINARY);
}

#[tokio::test(flavor = "multi_thread")]
async fn a_failed_access_prints_no_payload_and_leaves_no_file() {
    const REFUSED: &str = r#"{"error":{"code":409,"status":"FAILED_PRECONDITION","message":"the key is disabled","details":[{"@type":"type.googleapis.com/google.rpc.ErrorInfo","reason":"CONFLICT","domain":"origincloudapis.eu"}]}}"#;
    let server = recording(|_: &Received| Response::json(REFUSED).with_status(409)).await;
    let file = server.home.path().join("out");

    let output = server
        .run(
            "secretmanager",
            &access(&["--out-file", file.to_str().unwrap()]),
        )
        .await;

    let said = failure(&output);
    assert!(said.contains("CONFLICT"), "{said}");
    assert!(!file.exists(), "a failed access leaves no file");
}

/// The instance's metadata service, and Secret Manager, at one address.
async fn instance() -> (FakeServer, std::sync::Arc<std::sync::Mutex<Vec<Received>>>) {
    let received = std::sync::Arc::new(std::sync::Mutex::new(Vec::new()));
    let seen = std::sync::Arc::clone(&received);
    let server = FakeServer::start(move |r: Received| {
        let response = match (r.method.as_str(), r.path.as_str()) {
            ("PUT", "/latest/api/token") => Response {
                status: 200,
                headers: Vec::new(),
                body: b"session-1".to_vec(),
            },
            ("GET", "/latest/meta-data/service-account/token") => Response::json(
                r#"{"access_token":"instance-token","token_type":"Bearer","expires_at":"2099-01-01T00:00:00Z"}"#,
            ),
            (_, path) if path.ends_with(":access") => Response::json(
                json!({"secretVersion": VERSION, "payload": {"data": base64(BINARY)}}).to_string(),
            ),
            _ => Response::json("").with_status(404),
        };
        seen.lock().unwrap().push(r);
        async move { response }
    })
    .await;
    (server, received)
}

#[tokio::test(flavor = "multi_thread")]
async fn on_an_instance_running_as_a_service_account_access_needs_no_login() {
    let (server, received) = instance().await;
    // No login session, no profile: the project and region are all that is
    // said, and the credential is the instance's.
    let home = tempfile::tempdir().unwrap();
    let url = server.url();
    let env = [
        ("ORIGINCLOUD_METADATA_ENDPOINT", url.as_str()),
        ("ORIGINCLOUD_PROJECT", "p"),
        ("ORIGINCLOUD_REGION", "r"),
    ];

    let output = origin(
        home.path(),
        &[
            "secretmanager",
            "--endpoint",
            &url,
            "access-secret-version",
            "--version",
            "latest",
            "--secret",
            "x",
        ],
        &env,
    )
    .await;

    assert_eq!(
        output.status.code(),
        Some(0),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    assert_eq!(output.stdout, BINARY);
    let call = received
        .lock()
        .unwrap()
        .iter()
        .find(|r| r.path.ends_with(":access"))
        .cloned()
        .expect("the API was called");
    assert_eq!(call.header("authorization"), Some("Bearer instance-token"));
    assert!(call
        .path
        .ends_with("/projects/p/regions/r/secrets/x/versions/latest:access"));
}
