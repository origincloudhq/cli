//! Instance user data: `--user-data` and `--user-data-base64` of a launch
//! and of a launch template's create and version create,
//! `get-instance-user-data` and `set-instance-user-data`, against a local
//! server that records every request.

mod common;

use base64::Engine as _;
use common::{failure, recording, success};
use fake_server::{Received, Response};
use serde_json::{json, Value};

const TYPE: &str = "//compute.origincloudapis.eu/instanceTypes/gp1.core.2";
const FAMILY: &str = "//compute.origincloudapis.eu/imageFamilies/debian-12";
const KEY_PAIR: &str = "//compute.origincloudapis.eu/projects/p/keyPairs/k";
const OPERATION: &str = r#"{"name":"projects/p/zones/z/operations/op-1"}"#;
const LIMIT: usize = 16384;

/// Not UTF-8, with a NUL and no final newline: what a script or a gzip
/// holds.
const BYTES: &[u8] = b"#cloud-config\n\x00\xff\xfe packages: [nginx]";

fn b64(bytes: &[u8]) -> String {
    base64::engine::general_purpose::STANDARD.encode(bytes)
}

fn sent(request: &Received) -> Value {
    serde_json::from_slice(&request.body).unwrap()
}

fn recipe() -> String {
    format!("instance_type={TYPE},image_family={FAMILY},key_pair={KEY_PAIR}")
}

/// A launch with `--user-data FILE` sends the file's bytes, byte for byte, as
/// `userData` of the recipe; `--user-data -` reads standard input.
#[tokio::test(flavor = "multi_thread")]
async fn a_launch_sends_the_file_s_bytes_as_user_data() {
    let server = recording(|_| Response::json(OPERATION)).await;
    let file = server.home.path().join("cloud-config.yaml");
    std::fs::write(&file, BYTES).unwrap();
    let recipe = recipe();
    let args = |user_data: &'static str, value: String| {
        vec![
            "launch-instance".to_owned(),
            "--project".to_owned(),
            "p".to_owned(),
            "--zone".to_owned(),
            "z".to_owned(),
            "--launch-template-data".to_owned(),
            recipe.clone(),
            user_data.to_owned(),
            value,
            "--no-wait".to_owned(),
        ]
    };

    for (flag, value) in [
        ("--user-data", file.to_str().unwrap().to_owned()),
        ("--user-data-base64", b64(BYTES)),
    ] {
        let args = args(flag, value);
        let refs: Vec<&str> = args.iter().map(String::as_str).collect();
        success(&server.run("compute", &refs).await);
    }
    let from_stdin = args("--user-data", "-".to_owned());
    let refs: Vec<&str> = from_stdin.iter().map(String::as_str).collect();
    success(&server.run_with_stdin("compute", &refs, BYTES).await);

    let requests = server.requests();
    assert_eq!(requests.len(), 3);
    for request in &requests {
        let body = sent(request);
        assert_eq!(body["launchTemplateData"]["userData"], b64(BYTES), "{body}");
        assert_eq!(body["launchTemplateData"]["instanceType"], TYPE, "{body}");
    }
}

/// Without `--launch-template-data` the shortcut alone makes the override of
/// a template's recipe.
#[tokio::test(flavor = "multi_thread")]
async fn a_launch_from_a_template_overrides_only_its_user_data() {
    let server = recording(|_| Response::json(OPERATION)).await;
    success(
        &server
            .run(
                "compute",
                &[
                    "launch-instance",
                    "--project",
                    "p",
                    "--zone",
                    "z",
                    "--launch-template",
                    "//compute.origincloudapis.eu/projects/p/launchTemplates/web",
                    "--user-data-base64",
                    &b64(BYTES),
                    "--no-wait",
                ],
            )
            .await,
    );
    let body = sent(&server.requests()[0]);
    assert_eq!(body["launchTemplateData"], json!({"userData": b64(BYTES)}));
}

/// A template, and a version of one, carry user data as a launch does.
#[tokio::test(flavor = "multi_thread")]
async fn a_template_and_a_version_carry_user_data() {
    let server =
        recording(|_| Response::json(r#"{"name":"projects/p/launchTemplates/web@1"}"#)).await;
    let recipe = recipe();
    let file = server.home.path().join("data");
    std::fs::write(&file, BYTES).unwrap();
    let file = file.to_str().unwrap();
    success(
        &server
            .run(
                "compute",
                &[
                    "create-launch-template",
                    "--project",
                    "p",
                    "--launch-template-data",
                    &recipe,
                    "--user-data",
                    file,
                ],
            )
            .await,
    );
    success(
        &server
            .run(
                "compute",
                &[
                    "create-launch-template-version",
                    "--project",
                    "p",
                    "--launch-template",
                    "web",
                    "--launch-template-data",
                    &recipe,
                    "--user-data-base64",
                    &b64(BYTES),
                ],
            )
            .await,
    );
    let requests = server.requests();
    assert_eq!(requests.len(), 2);
    assert_eq!(
        sent(&requests[0])["launchTemplateData"]["userData"],
        b64(BYTES)
    );
    assert_eq!(
        sent(&requests[1])["launchTemplateData"]["userData"],
        b64(BYTES)
    );
}

/// The two forms exclude each other, as does the recipe's own `user_data`
/// given through JSON; no request is made, and the bytes aren't echoed.
#[tokio::test(flavor = "multi_thread")]
async fn conflicting_user_data_is_refused_before_a_request() {
    let server = recording(|_| Response::json(OPERATION)).await;
    let recipe = recipe();
    let both = server
        .run(
            "compute",
            &[
                "launch-instance",
                "--project",
                "p",
                "--zone",
                "z",
                "--launch-template-data",
                &recipe,
                "--user-data",
                "f",
                "--user-data-base64",
                "AAAA",
            ],
        )
        .await;
    assert_ne!(both.status.code(), Some(0));

    let json_data = format!(r#"{{"userData":"{}"}}"#, b64(b"secret"));
    let twice = server
        .run(
            "compute",
            &[
                "launch-instance",
                "--project",
                "p",
                "--zone",
                "z",
                "--launch-template-data-json",
                &json_data,
                "--user-data-base64",
                &b64(b"other"),
            ],
        )
        .await;
    let said = failure(&twice);
    assert!(said.contains("--user-data"), "{said}");
    assert!(!said.contains(&b64(b"secret")) && !said.contains(&b64(b"other")));
    assert!(server.requests().is_empty());
}

/// More than 16384 decoded bytes are refused before anything is sent, by
/// either form; exactly 16384 go through.
#[tokio::test(flavor = "multi_thread")]
async fn user_data_over_the_limit_is_refused_before_a_request() {
    let server = recording(|_| Response::json(OPERATION)).await;
    let recipe = recipe();
    let run = |flag: &'static str, value: String| {
        let recipe = recipe.clone();
        let server = &server;
        async move {
            server
                .run(
                    "compute",
                    &[
                        "launch-instance",
                        "--project",
                        "p",
                        "--zone",
                        "z",
                        "--launch-template-data",
                        &recipe,
                        flag,
                        &value,
                        "--no-wait",
                    ],
                )
                .await
        }
    };
    let big = vec![b'a'; LIMIT + 1];
    let file = server.home.path().join("big");
    std::fs::write(&file, &big).unwrap();

    let said = failure(&run("--user-data", file.to_str().unwrap().to_owned()).await);
    assert!(said.contains("16384"), "{said}");
    let said = failure(&run("--user-data-base64", b64(&big)).await);
    assert!(said.contains("16384"), "{said}");
    let said = failure(&run("--user-data-base64", "not base64!".to_owned()).await);
    assert!(said.contains("isn't valid base64"), "{said}");
    assert!(server.requests().is_empty());

    success(&run("--user-data-base64", b64(&big[..LIMIT])).await);
    assert_eq!(server.requests().len(), 1);
}

/// `get-instance-user-data --user-data-out -` prints what the launch set,
/// byte for byte; `--user-data-out FILE` writes it to a file.
#[tokio::test(flavor = "multi_thread")]
async fn get_user_data_prints_the_bytes_as_they_were_set() {
    let body = json!({
        "name": "projects/p/zones/z/instances/i-1/userData",
        "userData": b64(BYTES),
    })
    .to_string();
    let server = recording(move |_| Response::json(body.clone())).await;
    let args = |out: &str| {
        vec![
            "get-instance-user-data".to_owned(),
            "--project".to_owned(),
            "p".to_owned(),
            "--zone".to_owned(),
            "z".to_owned(),
            "--instance".to_owned(),
            "i-1".to_owned(),
            "--user-data-out".to_owned(),
            out.to_owned(),
        ]
    };
    let stdout = args("-");
    let refs: Vec<&str> = stdout.iter().map(String::as_str).collect();
    let output = server.run("compute", &refs).await;
    assert_eq!(output.status.code(), Some(0));
    assert_eq!(output.stdout, BYTES);

    let file = server.home.path().join("out");
    let to_file = args(file.to_str().unwrap());
    let refs: Vec<&str> = to_file.iter().map(String::as_str).collect();
    assert_eq!(server.run("compute", &refs).await.status.code(), Some(0));
    assert_eq!(std::fs::read(&file).unwrap(), BYTES);
    let requests = server.requests();
    assert_eq!(requests[0].method, "GET");
    assert_eq!(
        requests[0].path,
        "/v1beta1/projects/p/zones/z/instances/i-1/userData"
    );
}

fn set(extra: &[&str]) -> Vec<String> {
    let mut args = vec![
        "set-instance-user-data",
        "--project",
        "p",
        "--zone",
        "z",
        "--instance",
        "i-1",
        "--no-wait",
    ];
    args.extend_from_slice(extra);
    args.into_iter().map(str::to_owned).collect()
}

/// `set-instance-user-data` replaces the user data from a file or from
/// base64, and `--remove` sends none; exactly one of the three is needed.
#[tokio::test(flavor = "multi_thread")]
async fn set_user_data_replaces_or_removes() {
    let server = recording(|_| Response::json(OPERATION)).await;
    let file = server.home.path().join("data");
    std::fs::write(&file, BYTES).unwrap();
    let file = file.to_str().unwrap();
    let run = |args: Vec<String>| {
        let server = &server;
        async move {
            let refs: Vec<&str> = args.iter().map(String::as_str).collect();
            server.run("compute", &refs).await
        }
    };

    success(&run(set(&["--user-data", file])).await);
    success(&run(set(&["--user-data-base64", &b64(BYTES)])).await);
    success(&run(set(&["--remove"])).await);
    let requests = server.requests();
    assert_eq!(requests.len(), 3);
    for request in &requests {
        assert_eq!(request.method, "POST");
        assert_eq!(
            request.path,
            "/v1beta1/projects/p/zones/z/instances/i-1/userData:set"
        );
    }
    assert_eq!(sent(&requests[0])["userData"], b64(BYTES));
    assert_eq!(sent(&requests[1])["userData"], b64(BYTES));
    let removed = sent(&requests[2]);
    assert!(
        removed.get("userData").is_none_or(|v| v == ""),
        "removal sends no bytes: {removed}"
    );

    for bad in [
        set(&[]),
        set(&["--remove", "--user-data", file]),
        set(&["--user-data", file, "--user-data-base64", "AAAA"]),
    ] {
        assert_ne!(run(bad).await.status.code(), Some(0));
    }
    let over = run(set(&["--user-data-base64", &b64(&vec![0; LIMIT + 1])])).await;
    assert!(failure(&over).contains("16384"));
    assert_eq!(server.requests().len(), 3, "nothing was sent for those");
}

/// A running instance's refusal says the instance must be stopped, and
/// nothing of the user data is in what the command says.
#[tokio::test(flavor = "multi_thread")]
async fn setting_user_data_of_a_running_instance_says_to_stop_it() {
    const REFUSED: &str = r#"{"error":{"code":400,"status":"FAILED_PRECONDITION","message":"the instance is RUNNING","details":[{"@type":"type.googleapis.com/google.rpc.ErrorInfo","reason":"FAILED_PRECONDITION","domain":"origincloudapis.eu"}]}}"#;
    let server = recording(|_: &Received| Response::json(REFUSED).with_status(400)).await;
    let secret = b64(b"password: hunter2");
    let args = set(&["--user-data-base64", &secret]);
    let refs: Vec<&str> = args.iter().map(String::as_str).collect();

    let output = server.run("compute", &refs).await;
    let said = failure(&output);
    assert!(said.contains("the instance is RUNNING"), "{said}");
    assert!(said.contains("stopped"), "{said}");
    assert!(said.contains("stop-instance"), "{said}");
    let everything = format!(
        "{}{}",
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr)
    );
    assert!(
        !everything.contains(&secret) && !everything.contains("hunter2"),
        "{everything}"
    );
}
