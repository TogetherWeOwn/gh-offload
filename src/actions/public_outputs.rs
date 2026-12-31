use serde::Serialize;

pub(super) const MAX_FILES: usize = 8;
const MAX_PATH_BYTES: usize = 240;

/// Exact public file paths in canonical order.
#[derive(Debug, Serialize)]
#[serde(transparent)]
pub struct PublicOutputs(Vec<String>);

#[derive(Debug, PartialEq, Eq)]
pub struct InvalidPublicOutputs;

impl fmt::Display for InvalidPublicOutputs {
    fn fmt(&self, out: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(
            out,
            "expected 1 to {MAX_FILES} distinct relative public output paths of up to {MAX_PATH_BYTES} ASCII bytes"
        )
    }
}

impl std::error::Error for InvalidPublicOutputs {}

impl PublicOutputs {
    pub fn new(mut paths: Vec<String>) -> Result<Self, InvalidPublicOutputs> {
        if !(1..=MAX_FILES).contains(&paths.len()) || !paths.iter().all(|path| valid_path(path)) {
            return Err(InvalidPublicOutputs);
        }
        paths.sort_unstable();
        if paths.windows(2).any(|pair| pair[0] == pair[1]) {
            return Err(InvalidPublicOutputs);
        }
        Ok(Self(paths))
    }

    pub fn paths(&self) -> &[String] {
        &self.0
    }
}

pub(super) fn valid_path(path: &str) -> bool {
    let basic = |byte: u8| byte.is_ascii_alphanumeric() || matches!(byte, b'_' | b'-');
    path.len() <= MAX_PATH_BYTES
        && path.split('/').all(|segment| {
            let mut bytes = segment.bytes();
            bytes.next().is_some_and(basic) && bytes.all(|byte| basic(byte) || byte == b'.')
        })
}
use std::fmt;
