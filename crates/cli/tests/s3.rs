//! `origin s3` against a local server standing in for the S3 endpoint: what
//! each command sends, with the login's bearer token and no signature, how
//! it follows pages, uploads in parts and cleans up, streams a download,
//! retries, and reports the endpoint's errors.

mod common;

use std::io::{Read as _, Write as _};
use std::net::TcpListener;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::Arc;

use common::{failure, origin, recording, success, write_session, Recording};
use fake_server::{Received, Response};
use serde_json::json;

const MIB: usize = 1024 * 1024;

fn xml(body: impl Into<String>) -> Response {
    Response {
        status: 200,
        headers: vec![("Content-Type".to_owned(), "application/xml".to_owned())],
        body: body.into().into_bytes(),
    }
}

fn error(status: u16, code: &str) -> Response {
    xml(format!(
        "<Error><Code>{code}</Code><Message>{code} happened.</Message>\
         <RequestId>req-1</RequestId></Error>"
    ))
    .with_status(status)
}

fn empty() -> Response {
    xml("")
}

/// A `200` with no headers of its own.
fn bare() -> Response {
    Response {
        status: 200,
        headers: Vec::new(),
        body: Vec::new(),
    }
}

fn param(request: &Received, name: &str) -> Option<String> {
    request.query_values(name).into_iter().next()
}

/// A page of objects, and with `next` the token of another.
fn listing(keys: &[&str], prefixes: &[&str], next: Option<&str>) -> Response {
    let mut body = String::from("<ListBucketResult>");
    for key in keys {
        body.push_str(&format!(
            "<Contents><Key>{key}</Key><Size>3</Size>\
             <LastModified>2026-01-01T00:00:00.000Z</LastModified>\
             <ETag>&quot;e&quot;</ETag></Contents>"
        ));
    }
    for prefix in prefixes {
        body.push_str(&format!(
            "<CommonPrefixes><Prefix>{prefix}</Prefix></CommonPrefixes>"
        ));
    }
    match next {
        Some(token) => body.push_str(&format!(
            "<IsTruncated>true</IsTruncated><NextContinuationToken>{token}</NextContinuationToken>"
        )),
        None => body.push_str("<IsTruncated>false</IsTruncated>"),
    }
    body.push_str("</ListBucketResult>");
    xml(body)
}

/// The answers of a multipart upload that succeeds.
fn multipart(request: &Received) -> Response {
    match (request.method.as_str(), param(request, "partNumber")) {
        ("POST", None) if param(request, "uploads").is_some() => {
            xml("<InitiateMultipartUploadResult><UploadId>up/1+</UploadId></InitiateMultipartUploadResult>")
        }
        ("PUT", Some(number)) => empty().with_header("ETag", format!("\"part-{number}\"")),
        ("POST", None) => xml("<CompleteMultipartUploadResult/>"),
        _ => empty().with_status(204),
    }
}

/// Every request carries the login's token and is signed by nothing.
fn assert_bearer_only(server: &Recording) {
    let requests = server.requests();
    assert!(!requests.is_empty());
    for request in &requests {
        assert_eq!(
            request.header("authorization"),
            Some("Bearer stored-access"),
            "{request:?}"
        );
        for (name, _) in &request.headers {
            assert!(
                !name.eq_ignore_ascii_case("x-amz-content-sha256")
                    && !name.eq_ignore_ascii_case("x-amz-date")
                    && !name.starts_with("x-amz-server-side-encryption"),
                "{request:?}"
            );
        }
    }
}

fn s(output: &std::process::Output) -> String {
    format!(
        "{}{}",
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr)
    )
}

#[tokio::test(flavor = "multi_thread")]
async fn ls_lists_the_buckets() {
    let server = recording(|_| {
        xml(
            "<ListAllMyBucketsResult><Buckets><Bucket><Name>photos</Name>\
             <CreationDate>2026-01-01T00:00:00Z</CreationDate></Bucket></Buckets>\
             </ListAllMyBucketsResult>",
        )
    })
    .await;
    let printed = success(&server.run("s3", &["ls"]).await);
    assert_eq!(
        printed,
        json!({"buckets": [{"name": "photos", "creationDate": "2026-01-01T00:00:00Z"}]})
    );
    assert_eq!(server.requests()[0].path, "/");
    assert_bearer_only(&server);
}

#[tokio::test(flavor = "multi_thread")]
async fn ls_follows_the_continuation_token_over_two_pages() {
    let server = recording(|request| match param(request, "continuation-token") {
        None => listing(&["dir/a"], &["dir/sub/"], Some("t=/+2")),
        Some(_) => listing(&["dir/b"], &[], None),
    })
    .await;
    let printed = success(&server.run("s3", &["ls", "s3://my.bucket/dir/"]).await);
    let names: Vec<&str> = printed["objects"]
        .as_array()
        .unwrap()
        .iter()
        .map(|o| o["name"].as_str().unwrap())
        .collect();
    assert_eq!(
        names,
        [
            "s3://my.bucket/dir/sub/",
            "s3://my.bucket/dir/a",
            "s3://my.bucket/dir/b"
        ]
    );

    let requests = server.requests();
    assert_eq!(requests.len(), 2);
    for request in &requests {
        assert_eq!(request.path, "/my.bucket");
        assert_eq!(param(request, "list-type").as_deref(), Some("2"));
        assert_eq!(param(request, "prefix").as_deref(), Some("dir/"));
        assert_eq!(param(request, "delimiter").as_deref(), Some("/"));
    }
    assert_eq!(
        param(&requests[1], "continuation-token").as_deref(),
        Some("t=/+2")
    );
    assert_bearer_only(&server);
}

#[tokio::test(flavor = "multi_thread")]
async fn ls_recursive_has_no_delimiter() {
    let server = recording(|_| listing(&["a/b/c"], &[], None)).await;
    let output = server
        .run("s3", &["ls", "s3://b", "--recursive", "-o", "table"])
        .await;
    assert!(output.status.success(), "{}", s(&output));
    assert!(String::from_utf8_lossy(&output.stdout).contains("a/b/c"));
    assert_eq!(param(&server.requests()[0], "delimiter"), None);
}

#[tokio::test(flavor = "multi_thread")]
async fn a_small_file_is_one_put_with_its_key_escaped() {
    let server = recording(|_| empty()).await;
    let file = server.home.path().join("a b.txt");
    std::fs::write(&file, b"hello").unwrap();
    success(
        &server
            .run("s3", &["cp", file.to_str().unwrap(), "s3://b/dir/"])
            .await,
    );
    let requests = server.requests();
    assert_eq!(requests.len(), 1);
    assert_eq!(requests[0].method, "PUT");
    assert_eq!(requests[0].path, "/b/dir/a%20b.txt");
    assert_eq!(requests[0].body.as_ref(), b"hello");
    assert_bearer_only(&server);
}

#[tokio::test(flavor = "multi_thread")]
async fn a_file_above_64_mib_is_uploaded_in_16_mib_parts() {
    let server = recording(multipart).await;
    let file = server.home.path().join("big");
    let content: Vec<u8> = (0..64 * MIB + 1).map(|i| (i / MIB) as u8).collect();
    std::fs::write(&file, &content).unwrap();
    success(
        &server
            .run("s3", &["cp", file.to_str().unwrap(), "s3://b/big"])
            .await,
    );

    let requests = server.requests();
    assert_eq!(requests.len(), 7);
    assert_eq!(requests[0].method, "POST");
    assert_eq!(requests[0].query, "uploads=");
    let mut uploaded = Vec::new();
    for (index, part) in requests[1..6].iter().enumerate() {
        assert_eq!(param(part, "partNumber"), Some((index + 1).to_string()));
        assert_eq!(param(part, "uploadId").as_deref(), Some("up/1+"));
        assert_eq!(part.body.len(), if index < 4 { 16 * MIB } else { 1 });
        uploaded.extend_from_slice(&part.body);
    }
    assert!(uploaded == content, "the parts aren't the file");
    let complete = requests[6].text();
    assert_eq!(requests[6].method, "POST");
    assert!(
        complete.contains("<Part><PartNumber>5</PartNumber><ETag>\"part-5\"</ETag></Part>"),
        "{complete}"
    );
    assert_bearer_only(&server);
}

#[tokio::test(flavor = "multi_thread")]
async fn standard_input_is_uploaded_in_parts() {
    let server = recording(multipart).await;
    let input = vec![7; 16 * MIB + 3];
    success(
        &server
            .run_with_stdin("s3", &["cp", "-", "s3://b/k"], &input)
            .await,
    );
    let requests = server.requests();
    let sizes: Vec<usize> = requests[1..3].iter().map(|r| r.body.len()).collect();
    assert_eq!((requests.len(), sizes), (4, vec![16 * MIB, 3]));

    let server = recording(multipart).await;
    success(
        &server
            .run_with_stdin("s3", &["cp", "-", "s3://b/empty"], b"")
            .await,
    );
    let requests = server.requests();
    assert_eq!(requests.len(), 3);
    assert!(requests[1].body.is_empty());
}

#[tokio::test(flavor = "multi_thread")]
async fn a_failing_part_aborts_the_upload() {
    let server = recording(|request| match param(request, "partNumber").as_deref() {
        Some("2") => error(400, "IncompleteBody"),
        _ => multipart(request),
    })
    .await;
    let output = server
        .run_with_stdin("s3", &["cp", "-", "s3://b/k"], &vec![0; 32 * MIB])
        .await;
    let message = failure(&output);
    assert!(
        message.contains("IncompleteBody: IncompleteBody happened."),
        "{message}"
    );
    let requests = server.requests();
    let methods: Vec<&str> = requests.iter().map(|r| r.method.as_str()).collect();
    assert_eq!(methods, ["POST", "PUT", "PUT", "DELETE"]);
    assert_eq!(param(&requests[3], "uploadId").as_deref(), Some("up/1+"));
    assert_bearer_only(&server);
}

/// The endpoint answers `200` to a long request before it knows how it
/// ends: the error is in the body.
#[tokio::test(flavor = "multi_thread")]
async fn an_error_in_a_200_answer_fails_and_aborts() {
    let server = recording(|request| {
        if request.method == "POST" && param(request, "uploadId").is_some() {
            return error(200, "InternalError");
        }
        multipart(request)
    })
    .await;
    let output = server
        .run_with_stdin("s3", &["cp", "-", "s3://b/k"], b"x")
        .await;
    assert!(failure(&output).contains("InternalError"));
    assert_eq!(server.requests().last().unwrap().method, "DELETE");
}

#[tokio::test(flavor = "multi_thread")]
async fn a_download_streams_to_a_file_or_standard_output() {
    let content: Vec<u8> = (0..5 * MIB).map(|i| (i % 251) as u8).collect();
    let served = content.clone();
    let server = recording(move |_| Response {
        status: 200,
        headers: Vec::new(),
        body: served.clone(),
    })
    .await;
    let dir = server.home.path().join("out");
    std::fs::create_dir(&dir).unwrap();
    success(
        &server
            .run("s3", &["cp", "s3://b/d/obj.bin", dir.to_str().unwrap()])
            .await,
    );
    assert!(std::fs::read(dir.join("obj.bin")).unwrap() == content);
    assert_eq!(std::fs::read_dir(&dir).unwrap().count(), 1);

    let output = server.run("s3", &["cp", "s3://b/d/obj.bin", "-"]).await;
    assert!(output.status.success(), "{}", s(&output));
    assert!(output.stdout == content, "standard output isn't the object");
    assert_eq!(server.requests()[0].path, "/b/d/obj.bin");
    assert_bearer_only(&server);
}

#[tokio::test(flavor = "multi_thread")]
async fn a_failed_download_leaves_the_destination_as_it_was() {
    let server = recording(|_| error(404, "NoSuchKey")).await;
    let file = server.home.path().join("kept");
    std::fs::write(&file, b"old").unwrap();
    let output = server
        .run("s3", &["cp", "s3://b/gone", file.to_str().unwrap()])
        .await;
    assert!(failure(&output).contains("NoSuchKey"));
    assert_eq!(std::fs::read(&file).unwrap(), b"old");
}

/// A server whose first answer drops halfway through its body, and whose
/// second is the rest, with `etag`. Answers the requests it read.
fn dropping(etag: &'static str) -> (String, std::thread::JoinHandle<Vec<String>>) {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let url = format!("http://{}", listener.local_addr().unwrap());
    let served = std::thread::spawn(move || {
        let answers = [
            "HTTP/1.1 200 OK\r\nETag: \"v1\"\r\nContent-Length: 10\r\nConnection: close\r\n\r\n\
             01234"
                .to_owned(),
            format!(
                "HTTP/1.1 206 Partial Content\r\nETag: {etag}\r\nContent-Length: 5\r\n\
                 Content-Range: bytes 5-9/10\r\nConnection: close\r\n\r\n56789"
            ),
        ];
        let mut requests = Vec::new();
        for answer in answers {
            let (mut stream, _) = listener.accept().unwrap();
            let mut request = Vec::new();
            let mut byte = [0];
            while !request.ends_with(b"\r\n\r\n") {
                stream.read_exact(&mut byte).unwrap();
                request.push(byte[0]);
            }
            requests.push(String::from_utf8(request).unwrap().to_lowercase());
            stream.write_all(answer.as_bytes()).unwrap();
        }
        requests
    });
    (url, served)
}

#[tokio::test(flavor = "multi_thread")]
async fn a_dropped_download_resumes_where_it_stopped() {
    let home = tempfile::tempdir().unwrap();
    write_session(home.path());
    let (url, served) = dropping("\"v1\"");
    let output = origin(
        home.path(),
        &["s3", "cp", "s3://b/k", "-"],
        &[("ORIGINCLOUD_S3_ENDPOINT", &url)],
    )
    .await;
    assert!(output.status.success(), "{}", s(&output));
    assert_eq!(output.stdout, b"0123456789");
    let requests = served.join().unwrap();
    assert!(requests[1].contains("range: bytes=5-"), "{requests:?}");

    // Of another version, the rest isn't taken.
    let (url, served) = dropping("\"v2\"");
    let output = origin(
        home.path(),
        &["s3", "cp", "s3://b/k", "-"],
        &[("ORIGINCLOUD_S3_ENDPOINT", &url)],
    )
    .await;
    assert_eq!(output.status.code(), Some(1));
    assert_eq!(output.stdout, b"01234");
    assert!(s(&output).contains("can't be resumed"), "{}", s(&output));
    served.join().unwrap();
}

#[tokio::test(flavor = "multi_thread")]
async fn a_copy_is_made_by_the_server() {
    let server = recording(|request| match request.method.as_str() {
        "HEAD" => empty().with_header("Content-Length", "3"),
        _ => xml("<CopyObjectResult><ETag>e</ETag></CopyObjectResult>"),
    })
    .await;
    success(&server.run("s3", &["cp", "s3://a/x y", "s3://b/copy"]).await);
    let requests = server.requests();
    assert_eq!(requests.len(), 2);
    assert_eq!(requests[1].path, "/b/copy");
    assert_eq!(requests[1].header("x-amz-copy-source"), Some("/a/x%20y"));
    assert_bearer_only(&server);
}

#[tokio::test(flavor = "multi_thread")]
async fn a_copy_above_5_gib_is_made_in_parts() {
    const SIZE: u64 = 5 * 1024 * 1024 * 1024 + 1;
    const PART: u64 = 256 * 1024 * 1024;
    let server = recording(|request| match request.method.as_str() {
        "HEAD" => bare()
            .with_header("Content-Length", SIZE.to_string())
            .with_header("Content-Type", "video/mp4")
            .with_header("x-amz-meta-owner", "me")
            .with_header("ETag", "\"v1\""),
        "PUT" => xml("<CopyPartResult><ETag>\"p\"</ETag></CopyPartResult>"),
        _ => multipart(request),
    })
    .await;
    success(&server.run("s3", &["cp", "s3://a/big", "s3://b/"]).await);
    let requests = server.requests();
    let create = &requests[1];
    assert_eq!(create.path, "/b/big");
    assert_eq!(create.header("content-type"), Some("video/mp4"));
    assert_eq!(create.header("x-amz-meta-owner"), Some("me"));
    let ranges: Vec<&str> = requests
        .iter()
        .filter_map(|r| r.header("x-amz-copy-source-range"))
        .collect();
    assert_eq!(ranges.len(), 21);
    assert_eq!(ranges[0], format!("bytes=0-{}", PART - 1));
    assert_eq!(ranges[20], format!("bytes={}-{}", 20 * PART, SIZE - 1));
    assert_eq!(requests.last().unwrap().method, "POST");
}

#[tokio::test(flavor = "multi_thread")]
async fn rm_recursive_deletes_each_object_under_the_directory() {
    let server = recording(|request| match request.method.as_str() {
        "GET" => match param(request, "continuation-token") {
            None => listing(&["logs/1", "logs/2"], &[], Some("next")),
            Some(_) => listing(&["logs/d/3"], &[], None),
        },
        _ => empty().with_status(204),
    })
    .await;
    let printed = success(
        &server
            .run("s3", &["rm", "s3://b/logs", "--recursive", "--yes"])
            .await,
    );
    assert_eq!(
        printed["deleted"],
        json!(["s3://b/logs/1", "s3://b/logs/2", "s3://b/logs/d/3"])
    );
    let requests = server.requests();
    assert_eq!(param(&requests[0], "prefix").as_deref(), Some("logs/"));
    assert_eq!(param(&requests[0], "delimiter"), None);
    let deleted: Vec<&str> = requests
        .iter()
        .filter(|r| r.method == "DELETE")
        .map(|r| r.path.as_str())
        .collect();
    assert_eq!(deleted, ["/b/logs/1", "/b/logs/2", "/b/logs/d/3"]);
    assert_bearer_only(&server);
}

#[tokio::test(flavor = "multi_thread")]
async fn rm_needs_yes_and_sends_nothing_without_it() {
    let server = recording(|_| empty().with_status(204)).await;
    for args in [&["rm", "s3://b/k"][..], &["rm", "s3://b", "--recursive"]] {
        let message = failure(&server.run("s3", args).await);
        assert!(message.contains("--yes"), "{message}");
    }
    assert!(server.requests().is_empty());
    success(&server.run("s3", &["rm", "s3://b/k", "--yes"]).await);
    assert_eq!(server.requests()[0].method, "DELETE");
}

#[tokio::test(flavor = "multi_thread")]
async fn an_error_s_code_and_message_fail_the_command() {
    let server = recording(|_| error(403, "AccessDenied")).await;
    let output = server.run("s3", &["ls", "s3://b"]).await;
    assert_eq!(output.status.code(), Some(1));
    let printed: serde_json::Value = serde_json::from_slice(&output.stdout).unwrap();
    assert_eq!(printed["reason"], "AccessDenied");
    assert_eq!(printed["requestId"], "req-1");
    assert_eq!(
        printed["description"],
        "listing s3://b/: AccessDenied: AccessDenied happened. (request id req-1)"
    );
    assert_eq!(server.requests().len(), 1);

    let output = server.run("s3", &["ls", "s3://b", "-o", "table"]).await;
    assert_eq!(output.status.code(), Some(1));
    assert!(String::from_utf8_lossy(&output.stderr).contains("AccessDenied happened."));
}

#[tokio::test(flavor = "multi_thread")]
async fn a_busy_endpoint_is_asked_again_at_most_five_times() {
    let calls = Arc::new(AtomicUsize::new(0));
    let counted = Arc::clone(&calls);
    let server = recording(move |_| match counted.fetch_add(1, Ordering::SeqCst) {
        0 => error(503, "SlowDown"),
        1 => error(503, "ServiceUnavailable"),
        _ => listing(&["a"], &[], None),
    })
    .await;
    success(&server.run("s3", &["ls", "s3://b"]).await);
    assert_eq!(calls.load(Ordering::SeqCst), 3);

    let server = recording(|_| error(503, "SlowDown")).await;
    let output = server.run("s3", &["rm", "s3://b/k", "--yes"]).await;
    assert!(failure(&output).contains("SlowDown"));
    assert_eq!(server.requests().len(), 5);
}

#[tokio::test(flavor = "multi_thread")]
async fn a_key_a_url_can_t_hold_is_refused() {
    let server = recording(|_| empty().with_status(204)).await;
    let output = server.run("s3", &["rm", "s3://b/a/../c", "--yes"]).await;
    assert!(failure(&output).contains("segment"));
    assert!(server.requests().is_empty());
}
