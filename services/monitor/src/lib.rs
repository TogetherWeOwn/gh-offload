use hmac::{Hmac, Mac};
use serde::de::{MapAccess, Visitor, value::MapAccessDeserializer};
use serde::{Deserialize, Deserializer, Serialize};
use sha2::Sha256;
use std::marker::PhantomData;
use subtle::ConstantTimeEq;

#[cfg(target_arch = "wasm32")]
mod cloudflare;
#[cfg(test)]
mod tests;

const MAX_SAFE_INTEGER: u64 = (1 << 53) - 1;
const MAX_BODY: usize = 1024 * 1024;

pub const INSERT: &str = "INSERT INTO completions (repo, run) VALUES (?1, ?2)
    ON CONFLICT (repo, run) DO NOTHING";
pub const PAGE: &str = "SELECT id, repo, run FROM completions
    WHERE id > ?1 AND created > unixepoch() - 86400 ORDER BY id ASC LIMIT 256";
pub const EXPIRE: &str = "DELETE FROM completions WHERE created <= unixepoch() - 86400";

#[derive(Clone, Copy, Debug, Deserialize, Serialize, PartialEq, Eq)]
#[serde(try_from = "u64")]
pub struct Id(u64);

impl TryFrom<u64> for Id {
    type Error = &'static str;

    fn try_from(value: u64) -> Result<Self, Self::Error> {
        match value {
            1..=MAX_SAFE_INTEGER => Ok(Self(value)),
            _ => Err("invalid id"),
        }
    }
}

#[derive(Debug, PartialEq, Eq)]
pub struct Completion {
    pub repo: Id,
    pub run: Id,
}

#[derive(Deserialize, Serialize)]
pub struct Event {
    pub id: Id,
    pub repo: Id,
    pub run: Id,
}

#[derive(Serialize)]
pub struct Page {
    pub events: Vec<Event>,
}

// Serde's derived struct decoder also accepts positional arrays. Webhooks
// must identify the fields by name, including in the nested objects.
struct Object<T>(T);

impl<'de, T: Deserialize<'de>> Deserialize<'de> for Object<T> {
    fn deserialize<D: Deserializer<'de>>(decoder: D) -> Result<Self, D::Error> {
        struct NamedFields<T>(PhantomData<T>);

        impl<'de, T: Deserialize<'de>> Visitor<'de> for NamedFields<T> {
            type Value = T;

            fn expecting(&self, f: &mut std::fmt::Formatter) -> std::fmt::Result {
                f.write_str("a JSON object")
            }

            fn visit_map<M: MapAccess<'de>>(self, map: M) -> Result<T, M::Error> {
                T::deserialize(MapAccessDeserializer::new(map))
            }
        }

        decoder
            .deserialize_map(NamedFields(PhantomData))
            .map(Object)
    }
}

#[derive(Deserialize)]
struct Delivery {
    action: String,
    repository: Object<Repository>,
    workflow_run: Object<Run>,
}

#[derive(Deserialize)]
struct Repository {
    id: Id,
    private: bool,
    visibility: Option<String>,
}

#[derive(Deserialize)]
struct Run {
    id: Id,
    status: String,
    event: String,
    path: String,
    run_attempt: u64,
}

#[derive(Debug, PartialEq, Eq)]
pub enum Rejection {
    Unauthorized,
    TooLarge,
    BadRequest,
    Unavailable,
}

pub struct Hook {
    mac: Hmac<Sha256>,
    signature: [u8; 32],
    body: Vec<u8>,
}

impl Hook {
    pub fn new(secret: &str, signature: Option<&str>) -> Result<Self, Rejection> {
        if secret.is_empty() {
            return Err(Rejection::Unauthorized);
        }
        let digest = signature
            .and_then(|s| s.strip_prefix("sha256="))
            .ok_or(Rejection::Unauthorized)?;
        let mut signature = [0; 32];
        hex::decode_to_slice(digest, &mut signature).map_err(|_| Rejection::Unauthorized)?;
        let mac = Hmac::new_from_slice(secret.as_bytes()).map_err(|_| Rejection::Unauthorized)?;
        Ok(Self {
            mac,
            signature,
            body: Vec::new(),
        })
    }

    pub fn push(&mut self, chunk: &[u8]) -> Result<(), Rejection> {
        if chunk.len() > MAX_BODY - self.body.len() {
            return Err(Rejection::TooLarge);
        }
        self.mac.update(chunk);
        self.body.extend_from_slice(chunk);
        Ok(())
    }

    pub fn finish(self, event: &str, allowed: &str) -> Result<Option<Completion>, Rejection> {
        self.mac
            .verify_slice(&self.signature)
            .map_err(|_| Rejection::Unauthorized)?;
        // Signed pings and unrelated deliveries need only an acknowledgement.
        if event != "workflow_run" {
            return Ok(None);
        }
        let Object(Delivery {
            action,
            repository: Object(repository),
            workflow_run: Object(run),
        }) = match serde_json::from_slice(&self.body) {
            Ok(delivery) => delivery,
            Err(e) if e.is_data() => return Ok(None),
            Err(_) => return Err(Rejection::BadRequest),
        };
        if action != "completed"
            || run.status != "completed"
            || run.event != "workflow_dispatch"
            || run.path != ".github/workflows/codex-agent.yml"
            || run.run_attempt != 1
            || repository.private
            || !matches!(repository.visibility.as_deref(), None | Some("public"))
        {
            return Ok(None);
        }
        let repo = repository.id.0.to_string();
        Ok(allowed
            .split(',')
            .any(|entry| entry.trim() == repo)
            .then_some(Completion {
                repo: repository.id,
                run: run.id,
            }))
    }
}

pub fn read_cursor(
    token: &str,
    authorization: Option<&str>,
    query: Option<&str>,
) -> Result<u64, Rejection> {
    let bearer = authorization
        .and_then(|s| s.strip_prefix("Bearer "))
        .ok_or(Rejection::Unauthorized)?;
    if bearer.len() != 64
        || !bearer
            .bytes()
            .all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f'))
        || !bool::from(token.as_bytes().ct_eq(bearer.as_bytes()))
    {
        return Err(Rejection::Unauthorized);
    }
    query
        .and_then(|q| q.strip_prefix("after="))
        .filter(|s| s.bytes().all(|b| b.is_ascii_digit()))
        .and_then(|s| s.parse().ok())
        .filter(|&n| n <= MAX_SAFE_INTEGER)
        .ok_or(Rejection::BadRequest)
}
