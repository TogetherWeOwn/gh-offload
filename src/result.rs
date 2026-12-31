use std::fmt;
use std::marker::PhantomData;
use std::num::{NonZeroU32, NonZeroU64};

use serde::de::{MapAccess, Visitor, value::MapAccessDeserializer};
use serde::{Deserialize, Deserializer, Serialize};

use crate::journal::Id;
use crate::request::CommitSha;

pub const RESULT_FILE_NAME: &str = "result.json";
pub const MAX_RESULT_BYTES: usize = 16 * 1024;
pub const MAX_ARCHIVE_BYTES: usize = 256 * 1024;

/// Bind the receipt to a saved claim and an independently verified GitHub run attempt.
pub struct ExpectedReceipt<'a> {
    pub request_id: Id,
    pub repository_id: NonZeroU64,
    pub actor_id: NonZeroU64,
    pub run_id: NonZeroU64,
    pub attempt: NonZeroU32,
    pub workflow_sha: &'a str,
    pub source_sha: &'a str,
}

#[derive(Clone, Copy, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(tag = "state", rename_all = "snake_case", deny_unknown_fields)]
pub enum TaskOutcome {
    Exited { exit_code: u8 },
    StartFailed {},
    Signaled {},
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum ReceiptError {
    Size,
    Invalid,
    Identity,
}

impl fmt::Display for ReceiptError {
    fn fmt(&self, out: &mut fmt::Formatter<'_>) -> fmt::Result {
        out.write_str(match self {
            Self::Size => "result receipt must contain 1 to 16384 bytes",
            Self::Invalid => "invalid version 1 result receipt",
            Self::Identity => "result receipt does not match the approved run attempt",
        })
    }
}

impl std::error::Error for ReceiptError {}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Receipt {
    schema_version: u8,
    request_id: String,
    repository_id: String,
    actor_id: String,
    run_id: String,
    attempt: NonZeroU32,
    job: String,
    workflow_sha: String,
    source_sha: String,
    #[serde(deserialize_with = "deserialize_object")]
    outcome: TaskOutcome,
}

impl ExpectedReceipt<'_> {
    pub fn artifact_name(&self) -> String {
        format!("gh-offload-result-v1-{}-{}", self.run_id, self.attempt)
    }

    /// Validate the sole root member of an already checked result ZIP.
    /// The caller verifies the artifact's origin, archive layout, and transfer integrity.
    pub fn validate(&self, bytes: &[u8]) -> Result<TaskOutcome, ReceiptError> {
        if bytes.is_empty() || bytes.len() > MAX_RESULT_BYTES {
            return Err(ReceiptError::Size);
        }
        let mut json = serde_json::Deserializer::from_slice(bytes);
        let receipt: Receipt = deserialize_object(&mut json).map_err(|_| ReceiptError::Invalid)?;
        json.end().map_err(|_| ReceiptError::Invalid)?;
        if receipt.schema_version != 1
            || receipt.job != "public-check"
            || !is_canonical_sha(&receipt.workflow_sha)
            || !is_canonical_sha(&receipt.source_sha)
        {
            return Err(ReceiptError::Invalid);
        }
        if receipt.request_id != format!("req_{}", self.request_id)
            || receipt.repository_id != self.repository_id.to_string()
            || receipt.actor_id != self.actor_id.to_string()
            || receipt.run_id != self.run_id.to_string()
            || receipt.attempt != self.attempt
            || receipt.workflow_sha != self.workflow_sha
            || receipt.source_sha != self.source_sha
        {
            return Err(ReceiptError::Identity);
        }
        Ok(receipt.outcome)
    }
}

fn is_canonical_sha(text: &str) -> bool {
    CommitSha::parse(text).is_some_and(|sha| sha.as_str() == text)
}

pub(crate) fn deserialize_object<'de, D: Deserializer<'de>, T: Deserialize<'de>>(
    deserializer: D,
) -> Result<T, D::Error> {
    struct Object<T>(PhantomData<T>);

    impl<'de, T: Deserialize<'de>> Visitor<'de> for Object<T> {
        type Value = T;

        fn expecting(&self, out: &mut fmt::Formatter<'_>) -> fmt::Result {
            out.write_str("a JSON object")
        }

        fn visit_map<M: MapAccess<'de>>(self, map: M) -> Result<T, M::Error> {
            T::deserialize(MapAccessDeserializer::new(map))
        }
    }

    deserializer.deserialize_map(Object(PhantomData))
}
