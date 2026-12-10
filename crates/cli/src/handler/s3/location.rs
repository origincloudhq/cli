//! What a command is given: `s3://BUCKET/KEY`, a local path, or `-`.

use std::ffi::OsStr;
use std::fmt;
use std::path::PathBuf;

use anyhow::{bail, Context};

const SCHEME: &str = "s3://";

/// `s3://BUCKET[/KEY]`. The key is empty when the URL names the bucket
/// alone, and is also what a listing takes as its prefix.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct S3Url {
    pub bucket: String,
    pub key: String,
}

impl S3Url {
    pub fn parse(url: &str) -> anyhow::Result<Self> {
        let rest = url
            .strip_prefix(SCHEME)
            .with_context(|| format!("{url:?} isn't an s3:// URL, such as s3://BUCKET/KEY"))?;
        let (bucket, key) = rest.split_once('/').unwrap_or((rest, ""));
        if matches!(bucket, "" | "." | "..") {
            bail!("{url:?} names no bucket: give it as s3://BUCKET/KEY");
        }
        Ok(Self {
            bucket: bucket.to_owned(),
            key: key.to_owned(),
        })
    }

    pub fn with_key(&self, key: impl Into<String>) -> Self {
        Self {
            bucket: self.bucket.clone(),
            key: key.into(),
        }
    }
}

impl fmt::Display for S3Url {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{SCHEME}{}/{}", self.bucket, self.key)
    }
}

/// One side of `cp`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) enum Location {
    /// `-`: standard input as the source, standard output as the
    /// destination.
    Stdio,
    Local(PathBuf),
    S3(S3Url),
}

impl Location {
    pub fn parse(arg: &OsStr) -> anyhow::Result<Self> {
        Ok(match arg.to_str() {
            Some("-") => Self::Stdio,
            Some(url) if url.starts_with(SCHEME) => Self::S3(S3Url::parse(url)?),
            _ if arg.is_empty() => bail!("an empty argument isn't a path"),
            _ => Self::Local(PathBuf::from(arg)),
        })
    }
}

/// The file name a key ends in, which a destination that is a directory
/// takes; an error for one that ends in none, or in one that would name
/// another directory.
pub(super) fn file_name(key: &str) -> anyhow::Result<&str> {
    match key.rsplit('/').next() {
        Some(name) if !matches!(name, "" | "." | "..") => Ok(name),
        _ => bail!("the key {key:?} ends in no file name: name the destination whole"),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn an_s3_url_is_a_bucket_and_a_key() {
        let url = |s: &str| S3Url::parse(s).map(|u| (u.bucket, u.key));
        assert_eq!(url("s3://b").unwrap(), ("b".into(), "".into()));
        assert_eq!(url("s3://b/").unwrap(), ("b".into(), "".into()));
        assert_eq!(url("s3://a.b/c/d/").unwrap(), ("a.b".into(), "c/d/".into()));
        assert_eq!(url("s3://b//x").unwrap(), ("b".into(), "/x".into()));
        for bad in ["s3://", "s3:///k", "s3://../k", "b/k", "S3://b/k"] {
            assert!(url(bad).is_err(), "{bad}");
        }
    }

    #[test]
    fn a_side_of_cp_is_stdio_a_path_or_a_url() {
        let side = |s: &str| Location::parse(OsStr::new(s)).unwrap();
        assert_eq!(side("-"), Location::Stdio);
        assert_eq!(side("./-"), Location::Local("./-".into()));
        assert!(matches!(side("s3://b/k"), Location::S3(_)));
        assert!(Location::parse(OsStr::new("")).is_err());
    }

    #[test]
    fn a_key_s_file_name_never_leaves_its_directory() {
        assert_eq!(file_name("a/b.txt").unwrap(), "b.txt");
        for bad in ["", "a/", "a/..", "."] {
            assert!(file_name(bad).is_err(), "{bad:?}");
        }
    }
}
