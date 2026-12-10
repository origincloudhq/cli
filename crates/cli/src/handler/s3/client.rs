//! How a request reaches the S3 endpoint: path-style, with the CLI's access
//! token as `Authorization: Bearer` and no signature, retried while the
//! endpoint is busy or the connection drops, and refused with the `Code`
//! and `Message` of the endpoint's XML error.

use std::sync::Arc;
use std::time::Duration;

use origincloud_core::credentials::Credentials;
use percent_encoding::{utf8_percent_encode, AsciiSet, NON_ALPHANUMERIC};
use reqwest::header::{HeaderMap, HeaderName, HeaderValue, CONTENT_LENGTH};
use reqwest::{Method, Response};

use crate::output::{Refusal, Refused};
use crate::sdk::credentials::describe;

/// The most times a request is sent.
pub(super) const ATTEMPTS: u32 = 5;

/// The pause before the second attempt, doubled before each one after.
const FIRST_PAUSE: Duration = Duration::from_millis(200);

/// What is escaped in a query's value: everything but the unreserved
/// characters.
const QUERY: &AsciiSet = &NON_ALPHANUMERIC
    .remove(b'-')
    .remove(b'.')
    .remove(b'_')
    .remove(b'~');

/// What is escaped in a path: as in a query, but the `/` between segments.
const PATH: &AsciiSet = &QUERY.remove(b'/');

/// `key` as a path holds it, and as `x-amz-copy-source` does. A `.` or `..`
/// segment is refused here: a URL can't carry one, escaped or not, without
/// it naming another object, and the endpoint takes none.
pub(super) fn escaped_path(bucket: &str, key: &str) -> Result<String, Error> {
    if key.split('/').any(|s| matches!(s, "." | "..")) {
        return Err(Error::Other(format!(
            "the key {key:?} has a `.` or `..` segment, which the S3 endpoint doesn't take"
        )));
    }
    let bucket = utf8_percent_encode(bucket, QUERY);
    Ok(match key {
        "" => format!("/{bucket}"),
        key => format!("/{bucket}/{}", utf8_percent_encode(key, PATH)),
    })
}

#[derive(Debug, thiserror::Error)]
pub(super) enum Error {
    /// The endpoint refused the request.
    #[error("{code}: {message}{}", request(.request_id))]
    S3 {
        code: String,
        message: String,
        request_id: String,
    },
    /// The request or its response didn't get through.
    #[error("{message}")]
    Transport { message: String, reset: bool },
    #[error("{0}")]
    Other(String),
}

fn request(id: &str) -> String {
    match id {
        "" => String::new(),
        id => format!(" (request id {id})"),
    }
}

impl Error {
    fn retryable(&self) -> bool {
        match self {
            Self::S3 { code, .. } => matches!(code.as_str(), "ServiceUnavailable" | "SlowDown"),
            Self::Transport { reset, .. } => *reset,
            Self::Other(_) => false,
        }
    }

    pub fn transport(err: &reqwest::Error) -> Self {
        let mut message = err.to_string();
        let mut reset = false;
        let mut source = std::error::Error::source(err);
        while let Some(cause) = source {
            if let Some(io) = cause.downcast_ref::<std::io::Error>() {
                use std::io::ErrorKind::*;
                reset |= matches!(
                    io.kind(),
                    ConnectionReset | ConnectionAborted | BrokenPipe | UnexpectedEof
                );
            }
            message.push_str(&format!(": {cause}"));
            source = cause.source();
        }
        // A connection that was made and then lost, before or during the
        // response: not one that couldn't be made at all.
        reset |= !err.is_connect() && (err.is_request() || err.is_body() || err.is_decode());
        Self::Transport { message, reset }
    }

    /// The error as a command fails with it, after `what` it was doing.
    pub fn failed(self, what: &str) -> anyhow::Error {
        let description = format!("{what}: {self}");
        match self {
            Self::S3 {
                code, request_id, ..
            } => Refused {
                description,
                refusal: Refusal {
                    reason: code,
                    request_id,
                    ..Refusal::default()
                },
            }
            .into(),
            _ => anyhow::anyhow!(description),
        }
    }

    /// The endpoint's error from an XML `<Error>` in `body`, `None` for a
    /// body that is none.
    pub fn from_xml(body: &str, request_id: &str) -> Option<Self> {
        let document = roxmltree::Document::parse(body).ok()?;
        let root = document.root_element();
        if root.tag_name().name() != "Error" {
            return None;
        }
        let field = |name: &str| {
            root.children()
                .find(|c| c.tag_name().name() == name)
                .and_then(|c| c.text())
                .unwrap_or_default()
                .to_owned()
        };
        Some(Self::S3 {
            code: field("Code"),
            message: field("Message"),
            request_id: Some(field("RequestId"))
                .filter(|id| !id.is_empty())
                .unwrap_or_else(|| request_id.to_owned()),
        })
    }

    /// What a refusal without an XML error says, such as a `HEAD`'s, which
    /// has no body.
    fn from_status(status: reqwest::StatusCode, request_id: &str) -> Self {
        let code = match status.as_u16() {
            403 => "AccessDenied",
            404 => "NotFound",
            503 => "ServiceUnavailable",
            _ => "HttpError",
        };
        Self::S3 {
            code: code.to_owned(),
            message: format!("the endpoint answered {status}"),
            request_id: request_id.to_owned(),
        }
    }
}

/// A request, which can be sent again.
pub(super) struct Request {
    pub method: Method,
    /// The escaped path, from [`escaped_path`], or `/`.
    pub path: String,
    pub query: Vec<(&'static str, String)>,
    pub headers: HeaderMap,
    pub body: bytes::Bytes,
}

impl Request {
    pub fn new(method: Method, path: impl Into<String>) -> Self {
        Self {
            method,
            path: path.into(),
            query: Vec::new(),
            headers: HeaderMap::new(),
            body: bytes::Bytes::new(),
        }
    }

    pub fn query(mut self, name: &'static str, value: impl Into<String>) -> Self {
        self.query.push((name, value.into()));
        self
    }

    pub fn header(mut self, name: &'static str, value: &str) -> Result<Self, Error> {
        let value = HeaderValue::from_str(value)
            .map_err(|_| Error::Other(format!("{value:?} can't be sent in the {name} header")))?;
        self.headers.insert(HeaderName::from_static(name), value);
        Ok(self)
    }

    pub fn body(mut self, body: impl Into<bytes::Bytes>) -> Self {
        self.body = body.into();
        self
    }
}

pub(super) struct Client {
    http: reqwest::Client,
    /// The endpoint's base URL, without a final `/`.
    endpoint: String,
    /// The credentials every command calls the API with, which hand out the
    /// token `origin id token` prints and renew it as it expires.
    credentials: Arc<dyn Credentials>,
}

impl Client {
    pub fn new(endpoint: &str, credentials: Arc<dyn Credentials>) -> anyhow::Result<Self> {
        let http = reqwest::Client::builder()
            .user_agent(format!("origin-cli/{}", env!("CARGO_PKG_VERSION")))
            // The token is for the endpoint alone.
            .redirect(reqwest::redirect::Policy::none())
            .connect_timeout(Duration::from_secs(30))
            // Idle time, not the whole request's: an object takes as long
            // as it takes, and the endpoint answers a long copy late.
            .read_timeout(Duration::from_secs(300))
            .build()?;
        Ok(Self {
            http,
            endpoint: endpoint.trim_end_matches('/').to_owned(),
            credentials,
        })
    }

    /// Sends `request` once; an answer that isn't a success is the error.
    async fn once(&self, request: &Request) -> Result<Response, Error> {
        // Asked for each attempt: it is renewed while a long transfer runs.
        let token = self
            .credentials
            .token()
            .await
            .map_err(|e| Error::Other(describe(&e)))?;
        let mut url = format!("{}{}", self.endpoint, request.path);
        for (i, (name, value)) in request.query.iter().enumerate() {
            let separator = if i == 0 { '?' } else { '&' };
            let value = utf8_percent_encode(value, QUERY);
            url.push_str(&format!("{separator}{name}={value}"));
        }
        let mut sent = self
            .http
            .request(request.method.clone(), url)
            .headers(request.headers.clone())
            .bearer_auth(token);
        if matches!(request.method, Method::PUT | Method::POST) {
            sent = sent
                .header(CONTENT_LENGTH, request.body.len())
                .body(request.body.clone());
        }
        let response = sent.send().await.map_err(|e| Error::transport(&e))?;
        if response.status().is_success() {
            return Ok(response);
        }
        let status = response.status();
        let id = request_id(response.headers());
        let body = response.text().await.unwrap_or_default();
        Err(Error::from_xml(&body, &id).unwrap_or_else(|| Error::from_status(status, &id)))
    }

    /// Sends `request`, counting each attempt in `attempts`, which a caller
    /// that sends again itself, such as a download resuming, shares.
    pub async fn send_counting(
        &self,
        request: &Request,
        attempts: &mut u32,
    ) -> Result<Response, Error> {
        loop {
            *attempts += 1;
            match self.once(request).await {
                Err(err) if err.retryable() && *attempts < ATTEMPTS => pause(*attempts).await,
                answered => return answered,
            }
        }
    }

    pub async fn send(&self, request: &Request) -> Result<Response, Error> {
        self.send_counting(request, &mut 0).await
    }

    /// Sends `request` and reads its XML answer whole. An `<Error>` is the
    /// error whatever the status: the endpoint answers `200` to a long copy
    /// before it knows how it ends.
    pub async fn xml(&self, request: &Request) -> Result<String, Error> {
        let mut attempts = 0;
        loop {
            attempts += 1;
            let answered = async {
                let response = self.once(request).await?;
                let id = request_id(response.headers());
                let body = response.text().await.map_err(|e| Error::transport(&e))?;
                match Error::from_xml(&body, &id) {
                    Some(err) => Err(err),
                    None => Ok(body),
                }
            }
            .await;
            match answered {
                Err(err) if err.retryable() && attempts < ATTEMPTS => pause(attempts).await,
                answered => return answered,
            }
        }
    }
}

/// The pause after the `attempts` made so far.
pub(super) async fn pause(attempts: u32) {
    tokio::time::sleep(FIRST_PAUSE * 2u32.saturating_pow(attempts.saturating_sub(1))).await;
}

fn request_id(headers: &HeaderMap) -> String {
    headers
        .get("x-amz-request-id")
        .and_then(|v| v.to_str().ok())
        .unwrap_or_default()
        .to_owned()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_path_is_the_bucket_then_the_key_escaped() {
        assert_eq!(escaped_path("a.b", "").unwrap(), "/a.b");
        assert_eq!(
            escaped_path("b", "dir/a b+c?#%.txt").unwrap(),
            "/b/dir/a%20b%2Bc%3F%23%25.txt"
        );
        for bad in ["..", "a/../b", "./a", "a/."] {
            assert!(escaped_path("b", bad).is_err(), "{bad}");
        }
    }

    #[test]
    fn an_xml_error_is_its_code_and_message() {
        let body = "<?xml version=\"1.0\"?><Error><Code>NoSuchKey</Code>\
                    <Message>The key doesn't exist.</Message></Error>";
        let err = Error::from_xml(body, "r-1").unwrap();
        assert_eq!(
            err.to_string(),
            "NoSuchKey: The key doesn't exist. (request id r-1)"
        );
        assert!(!err.retryable());
        assert!(Error::from_xml("<CopyObjectResult/>", "").is_none());
    }
}
