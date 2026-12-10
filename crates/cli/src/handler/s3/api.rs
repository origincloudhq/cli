//! The operations of the S3 endpoint the commands use, and the XML they
//! send and answer with. No request carries a server-side encryption
//! header: the endpoint refuses them.

use reqwest::header::HeaderMap;
use reqwest::{Method, Response};
use roxmltree::Node;

use super::client::{escaped_path, Client, Error, Request};
use super::location::S3Url;

#[derive(Debug, PartialEq, Eq)]
pub(super) struct Bucket {
    pub name: String,
    pub created: String,
}

#[derive(Debug, PartialEq, Eq)]
pub(super) struct Object {
    pub key: String,
    pub size: u64,
    pub modified: String,
    pub etag: String,
}

/// A page of `ListObjectsV2`.
#[derive(Debug, Default)]
pub(super) struct Page {
    pub objects: Vec<Object>,
    pub prefixes: Vec<String>,
    /// The token of the next page, `None` for the last.
    pub next: Option<String>,
}

/// A part of a multipart upload, uploaded.
#[derive(Debug)]
pub(super) struct Part {
    pub number: u64,
    pub etag: String,
}

fn object(method: Method, url: &S3Url) -> Result<Request, Error> {
    if url.key.is_empty() {
        return Err(Error::Other(format!("{url} names no object")));
    }
    Ok(Request::new(method, escaped_path(&url.bucket, &url.key)?))
}

pub(super) async fn list_buckets(client: &Client) -> Result<Vec<Bucket>, Error> {
    let mut buckets = Vec::new();
    let mut token = None;
    loop {
        let mut request = Request::new(Method::GET, "/");
        if let Some(token) = token.take() {
            request = request.query("continuation-token", token);
        }
        let body = client.xml(&request).await?;
        let document = parse(&body)?;
        let root = document.root_element();
        for list in children(root, "Buckets") {
            buckets.extend(children(list, "Bucket").map(|b| Bucket {
                name: text(b, "Name"),
                created: text(b, "CreationDate"),
            }));
        }
        token = Some(text(root, "ContinuationToken")).filter(|t| !t.is_empty());
        if token.is_none() {
            return Ok(buckets);
        }
    }
}

/// One page of the objects whose keys start with `url`'s, with the keys
/// sharing a part up to the next `delimiter` as one common prefix.
pub(super) async fn list_objects(
    client: &Client,
    url: &S3Url,
    delimiter: Option<&str>,
    token: Option<String>,
) -> Result<Page, Error> {
    let mut request = Request::new(Method::GET, escaped_path(&url.bucket, "")?)
        .query("list-type", "2")
        .query("prefix", url.key.as_str());
    if let Some(delimiter) = delimiter {
        request = request.query("delimiter", delimiter);
    }
    if let Some(token) = token {
        request = request.query("continuation-token", token);
    }
    page(&client.xml(&request).await?)
}

fn page(body: &str) -> Result<Page, Error> {
    let document = parse(body)?;
    let root = document.root_element();
    let objects = children(root, "Contents")
        .map(|c| {
            Ok(Object {
                key: text(c, "Key"),
                size: text(c, "Size")
                    .parse()
                    .map_err(|_| unexpected("an object without a size"))?,
                modified: text(c, "LastModified"),
                etag: text(c, "ETag"),
            })
        })
        .collect::<Result<_, Error>>()?;
    let prefixes = children(root, "CommonPrefixes")
        .map(|p| text(p, "Prefix"))
        .collect();
    let next = if text(root, "IsTruncated") == "true" {
        // Stopping here would pass a part of the listing off as all of it.
        let token = text(root, "NextContinuationToken");
        if token.is_empty() {
            return Err(unexpected(
                "a truncated listing without a continuation token",
            ));
        }
        Some(token)
    } else {
        None
    };
    Ok(Page {
        objects,
        prefixes,
        next,
    })
}

/// The headers of the object at `url`.
pub(super) async fn head_object(client: &Client, url: &S3Url) -> Result<HeaderMap, Error> {
    let response = client.send(&object(Method::HEAD, url)?).await?;
    Ok(response.headers().clone())
}

/// The object at `url`, from the byte at `from` on, its body unread.
pub(super) async fn get_object(
    client: &Client,
    url: &S3Url,
    from: u64,
    attempts: &mut u32,
) -> Result<Response, Error> {
    let mut request = object(Method::GET, url)?;
    if from > 0 {
        request = request.header("range", &format!("bytes={from}-"))?;
    }
    client.send_counting(&request, attempts).await
}

pub(super) async fn put_object(client: &Client, url: &S3Url, body: Vec<u8>) -> Result<(), Error> {
    let request = object(Method::PUT, url)?.body(body);
    client.send(&request).await.map(drop)
}

pub(super) async fn delete_object(client: &Client, url: &S3Url) -> Result<(), Error> {
    let request = object(Method::DELETE, url)?;
    client.send(&request).await.map(drop)
}

fn copy_source(source: &S3Url) -> Result<String, Error> {
    escaped_path(&source.bucket, &source.key)
}

/// A server-side copy, which keeps the source's metadata.
pub(super) async fn copy_object(
    client: &Client,
    source: &S3Url,
    destination: &S3Url,
) -> Result<(), Error> {
    let request =
        object(Method::PUT, destination)?.header("x-amz-copy-source", &copy_source(source)?)?;
    client.xml(&request).await.map(drop)
}

/// Starts a multipart upload of `url`, with `headers` as the object's, and
/// answers its id.
pub(super) async fn create_multipart_upload(
    client: &Client,
    url: &S3Url,
    headers: HeaderMap,
) -> Result<String, Error> {
    let mut request = object(Method::POST, url)?.query("uploads", "");
    request.headers = headers;
    let body = client.xml(&request).await?;
    let id = text(parse(&body)?.root_element(), "UploadId");
    if id.is_empty() {
        return Err(unexpected("a multipart upload without an id"));
    }
    Ok(id)
}

fn part(url: &S3Url, upload: &str, number: u64) -> Result<Request, Error> {
    Ok(object(Method::PUT, url)?
        .query("partNumber", number.to_string())
        .query("uploadId", upload))
}

pub(super) async fn upload_part(
    client: &Client,
    url: &S3Url,
    upload: &str,
    number: u64,
    body: Vec<u8>,
) -> Result<Part, Error> {
    let response = client.send(&part(url, upload, number)?.body(body)).await?;
    let etag = response
        .headers()
        .get("etag")
        .and_then(|v| v.to_str().ok())
        .ok_or_else(|| unexpected("an uploaded part without an ETag"))?;
    Ok(Part {
        number,
        etag: etag.to_owned(),
    })
}

/// Copies the bytes `first` to `last`, both included, of `source` as a
/// part.
pub(super) async fn upload_part_copy(
    client: &Client,
    url: &S3Url,
    upload: &str,
    number: u64,
    source: &S3Url,
    (first, last): (u64, u64),
) -> Result<Part, Error> {
    let request = part(url, upload, number)?
        .header("x-amz-copy-source", &copy_source(source)?)?
        .header("x-amz-copy-source-range", &format!("bytes={first}-{last}"))?;
    let body = client.xml(&request).await?;
    let etag = text(parse(&body)?.root_element(), "ETag");
    if etag.is_empty() {
        return Err(unexpected("a copied part without an ETag"));
    }
    Ok(Part { number, etag })
}

pub(super) async fn complete_multipart_upload(
    client: &Client,
    url: &S3Url,
    upload: &str,
    parts: &[Part],
) -> Result<(), Error> {
    let mut body = String::from("<CompleteMultipartUpload>");
    for part in parts {
        body.push_str(&format!(
            "<Part><PartNumber>{}</PartNumber><ETag>{}</ETag></Part>",
            part.number,
            escape(&part.etag)
        ));
    }
    body.push_str("</CompleteMultipartUpload>");
    let request = object(Method::POST, url)?
        .query("uploadId", upload)
        .body(body);
    client.xml(&request).await.map(drop)
}

pub(super) async fn abort_multipart_upload(
    client: &Client,
    url: &S3Url,
    upload: &str,
) -> Result<(), Error> {
    let request = object(Method::DELETE, url)?.query("uploadId", upload);
    client.send(&request).await.map(drop)
}

fn escape(text: &str) -> String {
    text.replace('&', "&amp;")
        .replace('<', "&lt;")
        .replace('>', "&gt;")
}

fn unexpected(what: &str) -> Error {
    Error::Other(format!("the S3 endpoint answered with {what}"))
}

fn parse(body: &str) -> Result<roxmltree::Document<'_>, Error> {
    roxmltree::Document::parse(body)
        .map_err(|e| unexpected(&format!("XML that doesn't parse: {e}")))
}

fn children<'a, 'i>(node: Node<'a, 'i>, name: &'static str) -> impl Iterator<Item = Node<'a, 'i>> {
    node.children()
        .filter(move |c| c.is_element() && c.tag_name().name() == name)
}

/// The text of `node`'s element `name`, empty without one.
fn text(node: Node<'_, '_>, name: &'static str) -> String {
    children(node, name)
        .next()
        .and_then(|c| c.text())
        .unwrap_or_default()
        .to_owned()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_page_is_its_objects_prefixes_and_token() {
        let page = page(
            "<ListBucketResult xmlns=\"http://s3.amazonaws.com/doc/2006-03-01/\">\
             <IsTruncated>true</IsTruncated><NextContinuationToken>t</NextContinuationToken>\
             <Contents><Key>a &amp; b</Key><Size>3</Size>\
             <LastModified>2026-01-01T00:00:00Z</LastModified><ETag>\"e\"</ETag></Contents>\
             <CommonPrefixes><Prefix>d/</Prefix></CommonPrefixes></ListBucketResult>",
        )
        .unwrap();
        assert_eq!(page.objects[0].key, "a & b");
        assert_eq!(page.objects[0].size, 3);
        assert_eq!(page.prefixes, ["d/"]);
        assert_eq!(page.next.as_deref(), Some("t"));
    }

    #[test]
    fn a_truncated_page_without_a_token_is_no_listing() {
        assert!(page("<R><IsTruncated>true</IsTruncated></R>").is_err());
    }
}
