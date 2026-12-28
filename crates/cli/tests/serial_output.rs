//! `origin compute get-instance-serial-output`, against a local server: what
//! a guest wrote is printed with nothing in it acting on the terminal, byte
//! for byte with `--raw`, as the answer's fields in `json`, and followed
//! with `--follow`.

mod common;

use base64::Engine as _;
use common::{recording, success};
use fake_server::Response;
use serde_json::{json, Value};

const COMMAND: &str = "get-instance-serial-output";
const SCOPE: [&str; 7] = [
    COMMAND,
    "--project",
    "p",
    "--zone",
    "z",
    "--instance",
    "i-1",
];

/// What a hostile guest prints: a new window title, a cleared screen, a
/// line overwritten, a lone CSI and bytes that aren't UTF-8.
const HOSTILE: &[u8] = b"boot\r\n\x1b]0;owned\x07\x1b[2Jreal\rfake\n\x9b31m\x00\xff\n";

fn b64(bytes: &[u8]) -> String {
    base64::engine::general_purpose::STANDARD.encode(bytes)
}

/// An answer holding `contents` of `recording` from `start`.
fn answer(recording: &str, start: usize, contents: &[u8], more: Value) -> Response {
    let mut answer = json!({
        "name": "projects/p/zones/z/instances/i-1/serialOutput",
        "contents": b64(contents),
        "recording": recording,
        "startOffset": start.to_string(),
        "nextOffset": (start + contents.len()).to_string(),
    });
    for (key, value) in more.as_object().unwrap() {
        answer[key] = value.clone();
    }
    Response::json(answer.to_string())
}

fn with<'a>(flags: &[&'a str]) -> Vec<&'a str> {
    SCOPE.iter().chain(flags).copied().collect()
}

#[tokio::test(flavor = "multi_thread")]
async fn hostile_output_is_made_visible() {
    let server = recording(|_| answer("sr-1", 0, HOSTILE, json!({}))).await;
    let output = server.run_without_format("compute", &SCOPE).await;
    assert_eq!(output.status.code(), Some(0), "{output:?}");
    assert_eq!(
        String::from_utf8(output.stdout).unwrap(),
        "boot\n\\x1b]0;owned\\x07\\x1b[2Jreal\\rfake\n\\x9b31m\\x00\\xff\n"
    );
    assert!(
        output.stderr.iter().all(|b| *b != 0x1b),
        "{:?}",
        output.stderr
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn raw_writes_the_bytes_unchanged() {
    let server = recording(|_| answer("sr-1", 0, HOSTILE, json!({}))).await;
    // `run` asks for `json`: `--raw` holds over it.
    let output = server.run("compute", &with(&["--raw"])).await;
    assert_eq!(output.status.code(), Some(0), "{output:?}");
    assert_eq!(output.stdout, HOSTILE);
}

#[tokio::test(flavor = "multi_thread")]
async fn the_flags_are_sent_and_truncation_is_said_on_standard_error() {
    let server = recording(|_| answer("sr-1", 100, b"later\n", json!({"truncated": true}))).await;
    let output = server
        .run_without_format(
            "compute",
            &with(&[
                "--recording",
                "sr-1",
                "--offset",
                "0",
                "--max-bytes",
                "4096",
            ]),
        )
        .await;
    assert_eq!(output.stdout, b"later\n");
    let said = String::from_utf8(output.stderr).unwrap();
    assert!(
        said.contains("missing before byte 100 of recording sr-1"),
        "{said}"
    );

    let request = &server.requests()[0];
    assert!(
        request
            .path
            .ends_with("/projects/p/zones/z/instances/i-1/serialOutput"),
        "{}",
        request.path
    );
    for (key, value) in [("recording", "sr-1"), ("offset", "0"), ("maxBytes", "4096")] {
        assert_eq!(request.query_values(key), [value], "{key}");
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn json_has_the_answer_s_fields() {
    let server = recording(|_| {
        answer(
            "sr-2",
            0,
            HOSTILE,
            json!({"previousRecording": "sr-1", "startTime": "2026-01-02T03:04:05Z"}),
        )
    })
    .await;
    let printed = success(&server.run("compute", &SCOPE).await);
    assert_eq!(printed["contents"], b64(HOSTILE));
    assert_eq!(printed["recording"], "sr-2");
    assert_eq!(printed["previousRecording"], "sr-1");
    assert_eq!(printed["startTime"], "2026-01-02T03:04:05Z");
    assert_eq!(printed["nextOffset"], HOSTILE.len().to_string());
}

/// `--follow` asks again from `nextOffset`, goes on into the next recording
/// once the current one has ended with nothing left, and stops at Ctrl-C.
#[cfg(unix)]
#[tokio::test(flavor = "multi_thread")]
async fn follow_prints_each_byte_once_across_recordings() {
    use std::io::Read as _;

    let server = recording(|request| {
        let one = |key| request.query_values(key).pop().unwrap_or_default();
        match (one("recording").as_str(), one("offset").as_str()) {
            // The first request, for the tail; a later one without a
            // recording asks which is the current one now.
            ("", "") if one("maxBytes").is_empty() => answer("sr-1", 10, b"first\r\n", json!({})),
            ("", "") => answer("sr-2", 0, b"s", json!({"previousRecording": "sr-1"})),
            ("sr-1", "17") => answer("sr-1", 17, b"", json!({"endTime": "2026-01-02T03:04:05Z"})),
            ("sr-2", "0") => answer("sr-2", 0, b"second\n", json!({})),
            ("sr-2", "7") => answer("sr-2", 7, b"", json!({})),
            other => panic!("unexpected request: {other:?}"),
        }
    })
    .await;
    let mut child = server.spawn("compute", &with(&["--follow"]));

    let started = std::time::Instant::now();
    while !server
        .requests()
        .iter()
        .any(|r| r.query_values("offset") == ["7"])
    {
        assert!(started.elapsed().as_secs() < 60, "{:?}", server.requests());
        tokio::time::sleep(std::time::Duration::from_millis(100)).await;
    }
    let interrupted = std::process::Command::new("kill")
        .args(["-INT", &child.id().to_string()])
        .status()
        .unwrap();
    assert!(interrupted.success());

    assert_eq!(child.wait().unwrap().code(), Some(130));
    let mut printed = String::new();
    child
        .stdout
        .take()
        .unwrap()
        .read_to_string(&mut printed)
        .unwrap();
    assert_eq!(printed, "first\nsecond\n");
    let mut said = String::new();
    child
        .stderr
        .take()
        .unwrap()
        .read_to_string(&mut said)
        .unwrap();
    assert!(said.contains("sr-1 has ended; following sr-2"), "{said}");
}
