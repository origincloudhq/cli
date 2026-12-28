//! `origin compute get-instance-serial-output`, against a local server: what
//! a guest wrote is printed with nothing in it acting on the terminal, byte
//! for byte with `--raw`, as the answer's fields in `json`, and followed
//! with `--follow`.

mod common;

use std::collections::VecDeque;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use base64::Engine as _;
use common::{recording, success};
use fake_server::{Received, Response};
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

/// An answer refusing a request, with the platform's reason when given one,
/// and the wait it names.
fn refusal(code: u16, status: &str, reason: Option<&str>, delay: Option<&str>) -> Response {
    let mut details = Vec::new();
    if let Some(reason) = reason {
        details.push(json!({
            "@type": "type.googleapis.com/google.rpc.ErrorInfo",
            "reason": reason,
            "domain": "compute.origincloudapis.eu",
        }));
    }
    if let Some(delay) = delay {
        details.push(json!({
            "@type": "type.googleapis.com/google.rpc.RetryInfo",
            "retryDelay": delay,
        }));
    }
    let body = json!({"error": {
        "code": code,
        "status": status,
        "message": "refused",
        "details": details,
    }});
    let mut response = Response::json(body.to_string());
    response.status = code;
    response
}

/// Follows a server that answers the requests in the order of `answers`, and
/// every later one with nothing new, until it has had one request more than
/// `answers`. What was printed and said, and when each request came.
#[cfg(unix)]
async fn followed(
    flags: &[&str],
    answers: Vec<Response>,
) -> (String, String, Vec<(Instant, Received)>) {
    use std::io::Read as _;

    let wanted = answers.len() + 1;
    let answers = Mutex::new(VecDeque::from(answers));
    let came = Arc::new(Mutex::new(Vec::new()));
    let times = Arc::clone(&came);
    let server = recording(move |request| {
        times
            .lock()
            .unwrap()
            .push((Instant::now(), request.clone()));
        answers.lock().unwrap().pop_front().unwrap_or_else(|| {
            let recording = request.query_values("recording").pop().unwrap_or_default();
            let offset = request.query_values("offset").pop().unwrap_or_default();
            answer(&recording, offset.parse().unwrap_or(0), b"", json!({}))
        })
    })
    .await;
    let mut args = with(&["--follow"]);
    args.extend(flags);
    let mut child = server.spawn("compute", &args);

    let started = Instant::now();
    while came.lock().unwrap().len() < wanted && child.try_wait().unwrap().is_none() {
        assert!(started.elapsed().as_secs() < 90, "{:?}", server.requests());
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
    // Time to print what the last of `answers` brought.
    tokio::time::sleep(Duration::from_millis(300)).await;
    let interrupted = std::process::Command::new("kill")
        .args(["-INT", &child.id().to_string()])
        .status()
        .unwrap();
    assert!(interrupted.success());
    let status = child.wait().unwrap();

    let mut printed = String::new();
    child
        .stdout
        .take()
        .unwrap()
        .read_to_string(&mut printed)
        .unwrap();
    let mut said = String::new();
    child
        .stderr
        .take()
        .unwrap()
        .read_to_string(&mut said)
        .unwrap();
    assert_eq!(status.code(), Some(130), "{said}");
    let came = came.lock().unwrap().clone();
    (printed, said, came)
}

/// A refusal naming `delay` mid-follow is waited for a minute at most.
#[cfg(unix)]
async fn the_wait_is_bounded(delay: &str) {
    let (printed, said, came) = followed(
        &[],
        vec![
            answer("sr-1", 0, b"one\n", json!({})),
            refusal(429, "RESOURCE_EXHAUSTED", Some("RATE_LIMITED"), Some(delay)),
            answer("sr-1", 4, b"two\n", json!({})),
        ],
    )
    .await;
    assert_eq!(printed, "one\ntwo\n");
    assert!(said.contains("wait longer than 60 seconds"), "{said}");
    let waited = came[2].0 - came[1].0;
    assert!((55..75).contains(&waited.as_secs()), "{waited:?}");
}

#[cfg(unix)]
#[tokio::test(flavor = "multi_thread")]
async fn follow_bounds_a_wait_no_clock_can_hold() {
    the_wait_is_bounded("1e19s").await;
}

#[cfg(unix)]
#[tokio::test(flavor = "multi_thread")]
async fn follow_bounds_a_long_wait() {
    the_wait_is_bounded("3600s").await;
}

/// A gateway's refusal names no reason: it is retried all the same, and said
/// once.
#[cfg(unix)]
#[tokio::test(flavor = "multi_thread")]
async fn follow_retries_a_gateway_that_finds_no_host() {
    let (printed, said, _) = followed(
        &[],
        vec![
            answer("sr-1", 0, b"one\n", json!({})),
            refusal(503, "UNAVAILABLE", None, None),
            refusal(503, "UNAVAILABLE", None, None),
            answer("sr-1", 4, b"two\n", json!({})),
        ],
    )
    .await;
    assert_eq!(printed, "one\ntwo\n");
    assert_eq!(said.matches("can't be read now").count(), 1, "{said}");
}

#[cfg(unix)]
#[tokio::test(flavor = "multi_thread")]
async fn follow_goes_by_what_it_printed_not_by_next_offset() {
    let (printed, said, came) = followed(
        &[],
        vec![
            answer("sr-1", 0, b"one\n", json!({"nextOffset": "1"})),
            answer("sr-1", 4, b"two\n", json!({})),
        ],
    )
    .await;
    assert_eq!(printed, "one\ntwo\n");
    assert_eq!(came[1].1.query_values("offset"), ["4"]);
    assert!(said.contains("next offset, 1, isn't where"), "{said}");
}

#[cfg(unix)]
#[tokio::test(flavor = "multi_thread")]
async fn follow_says_once_that_output_is_missing() {
    let gone = json!({"truncated": true});
    let (printed, said, _) = followed(
        &["-o", "json"],
        vec![
            answer("sr-1", 0, b"one\n", json!({})),
            answer("sr-1", 100, b"", gone.clone()),
            answer("sr-1", 100, b"", gone.clone()),
            answer("sr-1", 100, b"", gone),
        ],
    )
    .await;
    assert_eq!(said.matches("output is missing").count(), 1, "{said}");
    // The first answer, and the one that found the gap.
    assert_eq!(printed.lines().count(), 2, "{printed}");
}

#[cfg(unix)]
#[tokio::test(flavor = "multi_thread")]
async fn follow_goes_on_when_the_recording_read_is_dropped() {
    let (printed, said, came) = followed(
        &[],
        vec![
            answer("sr-1", 0, b"one\n", json!({})),
            refusal(404, "NOT_FOUND", Some("NOT_FOUND"), None),
            answer("sr-2", 0, b"two\n", json!({})),
        ],
    )
    .await;
    assert_eq!(printed, "one\ntwo\n");
    assert!(said.contains("sr-1 is no longer kept"), "{said}");
    assert!(came[2].1.query_values("recording").is_empty());
    assert_eq!(came[2].1.query_values("offset"), ["0"]);
}

#[cfg(unix)]
#[tokio::test(flavor = "multi_thread")]
async fn follow_in_json_writes_one_answer_a_line() {
    let (printed, _, _) = followed(
        &["-o", "json"],
        vec![
            answer("sr-1", 0, b"one\n", json!({})),
            answer("sr-1", 4, HOSTILE, json!({})),
        ],
    )
    .await;
    let lines: Vec<Value> = printed
        .lines()
        .map(|line| serde_json::from_str(line).unwrap())
        .collect();
    assert_eq!(lines.len(), 2, "{printed}");
    assert_eq!(lines[0]["contents"], b64(b"one\n"));
    assert_eq!(lines[1]["contents"], b64(HOSTILE));
    assert_eq!(lines[1]["startOffset"], "4");
}

/// An escape sequence, a character and an override cut between two answers
/// reach the terminal no more than whole ones do.
#[cfg(unix)]
#[tokio::test(flavor = "multi_thread")]
async fn follow_makes_hostile_bytes_cut_between_answers_visible() {
    // ESC, then `[2J`; a bidirectional override and C1's CSI, each cut
    // inside its UTF-8.
    let pieces: [&[u8]; 3] = [b"a\x1b", b"[2J\xe2\x80", b"\xae\xc2\x9bb\n"];
    let mut start = 0;
    let answers = pieces
        .iter()
        .map(|piece| {
            let answered = answer("sr-1", start, piece, json!({}));
            start += piece.len();
            answered
        })
        .collect();
    let (printed, _, _) = followed(&[], answers).await;
    assert_eq!(printed, "a\\x1b[2J\\u{202e}\\u{9b}b\n");
}
