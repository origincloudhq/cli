//! Moving content: uploads, whole or in parts, downloads, which stream, and
//! server-side copies. What a transfer leaves behind when it fails or is
//! interrupted, a multipart upload or a half-written file, is removed.

use std::future::Future;
use std::io::ErrorKind;
use std::path::{Path, PathBuf};

use reqwest::header::{HeaderMap, HeaderName, CONTENT_LENGTH, CONTENT_RANGE, ETAG};
use reqwest::Response;
use tokio::io::{AsyncRead, AsyncReadExt, AsyncWrite, AsyncWriteExt};

use super::api::{self, Part};
use super::client::{pause, Client, Error, ATTEMPTS};
use super::location::S3Url;

const MIB: u64 = 1024 * 1024;

/// A file larger than this is uploaded in parts.
const MULTIPART_ABOVE: u64 = 64 * MIB;

/// The size of an upload's parts.
const PART: u64 = 16 * MIB;

/// The most parts S3 takes in one upload.
const MOST_PARTS: u64 = 10_000;

/// The largest source `CopyObject` takes.
const MOST_COPIED_WHOLE: u64 = 5 * 1024 * MIB;

/// The size of a copy's parts, which the server copies itself.
const COPY_PART: u64 = 256 * MIB;

/// The exit status of a command stopped with Ctrl-C.
const INTERRUPTED: i32 = 130;

/// The headers of an object that a copy in parts has to set again:
/// `CopyObject` keeps them itself.
const OBJECT_HEADERS: [&str; 6] = [
    "cache-control",
    "content-disposition",
    "content-encoding",
    "content-language",
    "content-type",
    "expires",
];

/// What an upload reads.
pub(super) enum Source<'a> {
    Stdin,
    File(&'a Path),
}

/// Uploads `source` as the object `url`.
pub(super) async fn upload(client: &Client, source: Source<'_>, url: &S3Url) -> Result<(), Error> {
    match source {
        Source::Stdin => upload_parts(client, tokio::io::stdin(), url, PART).await,
        Source::File(path) => {
            let read = |e| local(path, e);
            let mut file = tokio::fs::File::open(path).await.map_err(read)?;
            let metadata = file.metadata().await.map_err(read)?;
            if metadata.is_dir() {
                return Err(Error::Other(format!("{} is a directory", path.display())));
            }
            // A pipe or a device says nothing of its length.
            if metadata.is_file() && metadata.len() <= MULTIPART_ABOVE {
                let mut body = Vec::new();
                file.read_to_end(&mut body).await.map_err(read)?;
                return api::put_object(client, url, body).await;
            }
            // Larger parts only for a file 16 MiB ones can't hold.
            let size = PART.max(metadata.len().div_ceil(MOST_PARTS));
            upload_parts(client, file, url, size).await
        }
    }
}

async fn upload_parts(
    client: &Client,
    mut source: impl AsyncRead + Unpin,
    url: &S3Url,
    size: u64,
) -> Result<(), Error> {
    multipart(client, url, HeaderMap::new(), |upload| async move {
        let mut parts = Vec::new();
        loop {
            let mut body = Vec::new();
            (&mut source)
                .take(size)
                .read_to_end(&mut body)
                .await
                .map_err(|e| Error::Other(format!("reading the source: {e}")))?;
            let last = (body.len() as u64) < size;
            // An upload has a part at least, if an empty one.
            if body.is_empty() && !parts.is_empty() {
                return Ok(parts);
            }
            let number = parts.len() as u64 + 1;
            if number > MOST_PARTS {
                return Err(Error::Other(format!(
                    "the source is larger than {MOST_PARTS} parts of {} MiB",
                    size / MIB
                )));
            }
            parts.push(api::upload_part(client, url, &upload, number, body).await?);
            if last {
                return Ok(parts);
            }
        }
    })
    .await
}

/// A multipart upload of `url`, whose parts `parts` uploads, given the
/// upload's id: completed when they all are, aborted when one fails, the
/// completion does, or Ctrl-C stops the command.
async fn multipart<F, Fut>(
    client: &Client,
    url: &S3Url,
    headers: HeaderMap,
    parts: F,
) -> Result<(), Error>
where
    F: FnOnce(String) -> Fut,
    Fut: Future<Output = Result<Vec<Part>, Error>>,
{
    let upload = api::create_multipart_upload(client, url, headers).await?;
    let work = async {
        let parts = parts(upload.clone()).await?;
        api::complete_multipart_upload(client, url, &upload, &parts).await
    };
    let abort = || api::abort_multipart_upload(client, url, &upload);
    let left = |e: Error| {
        format!("aborting the multipart upload {upload} of {url} failed, and its parts remain: {e}")
    };
    tokio::select! {
        done = work => {
            let Err(failed) = done else {
                return Ok(());
            };
            if let Err(e) = abort().await {
                eprintln!("{}", left(e));
            }
            Err(failed)
        }
        Ok(()) = tokio::signal::ctrl_c() => {
            match abort().await {
                Ok(()) => eprintln!("Interrupted: aborted the multipart upload of {url}."),
                Err(e) => eprintln!("Interrupted: {}", left(e)),
            }
            std::process::exit(INTERRUPTED);
        }
    }
}

/// Copies `source` to `destination` on the server.
pub(super) async fn copy(
    client: &Client,
    source: &S3Url,
    destination: &S3Url,
) -> Result<(), Error> {
    let head = api::head_object(client, source).await?;
    let size = length(&head)
        .ok_or_else(|| Error::Other(format!("the S3 endpoint says nothing of {source}'s size")))?;
    if size <= MOST_COPIED_WHOLE {
        return api::copy_object(client, source, destination).await;
    }

    let mut headers = HeaderMap::new();
    for (name, value) in &head {
        if OBJECT_HEADERS.contains(&name.as_str()) || name.as_str().starts_with("x-amz-meta-") {
            headers.append(HeaderName::clone(name), value.clone());
        }
    }
    let part = COPY_PART.max(size.div_ceil(MOST_PARTS));
    let etag = head.get(ETAG).cloned();
    multipart(client, destination, headers, |upload| async move {
        let mut parts = Vec::new();
        for (index, first) in (0..size).step_by(part as usize).enumerate() {
            let range = (first, (first + part).min(size) - 1);
            let number = index as u64 + 1;
            parts.push(
                api::upload_part_copy(client, destination, &upload, number, source, range).await?,
            );
        }
        // Parts of two versions of the source are no copy of either.
        if api::head_object(client, source).await?.get(ETAG) != etag.as_ref() {
            return Err(Error::Other(format!(
                "{source} changed while it was copied"
            )));
        }
        Ok(parts)
    })
    .await
}

/// Downloads `url` to standard output, counting in `written` the bytes
/// that reached it.
pub(super) async fn download_to_stdout(
    client: &Client,
    url: &S3Url,
    written: &mut u64,
) -> Result<(), Error> {
    let mut attempts = 0;
    let response = api::get_object(client, url, 0, &mut attempts).await?;
    let mut stdout = tokio::io::stdout();
    stream(client, url, response, &mut attempts, &mut stdout, written).await
}

/// Downloads `url` into the file `path`. A regular file is written beside
/// its place and moved there once whole, so that a failed download leaves
/// what was there; anything else, such as `/dev/null` or a pipe, is written
/// to as it is.
pub(super) async fn download_to_file(
    client: &Client,
    url: &S3Url,
    path: &Path,
) -> Result<(), Error> {
    // Asked first, so that a missing object leaves no file.
    let mut attempts = 0;
    let response = api::get_object(client, url, 0, &mut attempts).await?;
    let write = |e| local(path, e);

    let existing = match std::fs::metadata(path) {
        Ok(metadata) => Some(metadata),
        Err(e) if e.kind() == ErrorKind::NotFound => None,
        Err(e) => return Err(write(e)),
    };
    let through = match &existing {
        Some(metadata) => !metadata.is_file(),
        // A link to nothing: write what it names.
        None => path.is_symlink(),
    };
    if through {
        let mut file = tokio::fs::File::create(path).await.map_err(write)?;
        return stream(client, url, response, &mut attempts, &mut file, &mut 0).await;
    }

    // A link to a file stays one: its file is replaced.
    let target = match existing {
        Some(_) => std::fs::canonicalize(path).map_err(write)?,
        None => path.to_owned(),
    };
    let partial = partial_of(&target);
    let mut file = tokio::fs::File::create_new(&partial).await.map_err(write)?;
    let work = async {
        if let Some(metadata) = existing {
            file.set_permissions(metadata.permissions())
                .await
                .map_err(write)?;
        }
        stream(client, url, response, &mut attempts, &mut file, &mut 0).await?;
        tokio::fs::rename(&partial, &target).await.map_err(write)
    };
    let done = tokio::select! {
        done = work => done,
        Ok(()) = tokio::signal::ctrl_c() => {
            let _ = std::fs::remove_file(&partial);
            eprintln!("Interrupted: {url} was not downloaded.");
            std::process::exit(INTERRUPTED);
        }
    };
    if done.is_err() {
        let _ = std::fs::remove_file(&partial);
    }
    done
}

/// Where `target` is written until it is whole.
fn partial_of(target: &Path) -> PathBuf {
    let mut name = std::ffi::OsString::from(".");
    name.push(target.file_name().unwrap_or_default());
    name.push(format!(".{}.part", uuid::Uuid::new_v4().simple()));
    target.with_file_name(name)
}

/// Writes the body of `response`, the object `url`, to `sink`, a chunk at a
/// time. A connection that drops is resumed from the byte reached, while
/// attempts remain.
async fn stream(
    client: &Client,
    url: &S3Url,
    mut response: Response,
    attempts: &mut u32,
    sink: &mut (impl AsyncWrite + Unpin),
    written: &mut u64,
) -> Result<(), Error> {
    let write = |e| Error::Other(format!("writing {url}'s content: {e}"));
    let mut total = length(response.headers());
    let mut etag = response.headers().get(ETAG).cloned();
    loop {
        match response.chunk().await {
            Ok(Some(chunk)) => {
                sink.write_all(&chunk).await.map_err(write)?;
                *written += chunk.len() as u64;
            }
            Ok(None) => break,
            Err(e) => {
                let dropped = Error::transport(&e);
                if *attempts >= ATTEMPTS {
                    return Err(dropped);
                }
                pause(*attempts).await;
                response = api::get_object(client, url, *written, attempts).await?;
                if *written == 0 {
                    total = length(response.headers());
                    etag = response.headers().get(ETAG).cloned();
                } else if response.headers().get(ETAG) != etag.as_ref()
                    || !resumes(&response, *written, total)
                {
                    return Err(Error::Other(format!(
                        "the download of {url} dropped ({dropped}) and can't be resumed: the \
                         object changed, or the endpoint didn't answer with the rest of it"
                    )));
                }
            }
        }
    }
    sink.flush().await.map_err(write)?;
    match total {
        Some(total) if total != *written => Err(Error::Other(format!(
            "{url} is {total} bytes, but {written} arrived"
        ))),
        _ => Ok(()),
    }
}

/// Whether `response` is the rest of an object of `total` bytes from the
/// byte at `from`.
fn resumes(response: &Response, from: u64, total: Option<u64>) -> bool {
    let range = response
        .headers()
        .get(CONTENT_RANGE)
        .and_then(|v| v.to_str().ok());
    response.status() == reqwest::StatusCode::PARTIAL_CONTENT
        && range.is_some_and(|range| {
            range.starts_with(&format!("bytes {from}-"))
                && total.is_none_or(|total| range.ends_with(&format!("/{total}")))
        })
}

/// `Content-Length`, read from the header: a `HEAD` has no body to measure.
fn length(headers: &HeaderMap) -> Option<u64> {
    headers.get(CONTENT_LENGTH)?.to_str().ok()?.parse().ok()
}

fn local(path: &Path, err: std::io::Error) -> Error {
    Error::Other(format!("{}: {err}", path.display()))
}
