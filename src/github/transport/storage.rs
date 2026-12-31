use ureq::http::{HeaderMap, Uri, header};
use ureq::{Agent, tls::TlsConfig};

use super::{Http, ReadIssue};

pub(super) fn agent() -> Agent {
    #[cfg(all(test, unix))]
    if let Some(storage) = super::fixture::storage() {
        return storage;
    }
    Http::config(TlsConfig::default()).into()
}

pub(super) fn signed_uri(raw: &str, allowed_host: impl FnOnce(&str) -> bool) -> Option<Uri> {
    if raw.len() > 8192 || raw.contains('#') {
        return None;
    }
    let uri: Uri = raw.parse().ok()?;
    let authority = uri.authority()?;
    let host = authority.host();
    let valid_authority =
        authority.as_str() == host || authority.as_str().strip_suffix(":443") == Some(host);
    if uri.scheme_str() != Some("https")
        || !valid_authority
        || uri.path() == "/"
        || uri.query().is_none_or(str::is_empty)
        || !allowed_host(host)
    {
        return None;
    }
    Some(uri)
}

pub(super) fn result_host(host: &str) -> bool {
    let blob_account = host
        .strip_prefix("productionresultssa")
        .and_then(|host| host.strip_suffix(".blob.core.windows.net"))
        .and_then(|number| {
            let parsed: u32 = number.parse().ok()?;
            (parsed.to_string() == number).then_some(parsed)
        });
    host == "results-receiver.actions.githubusercontent.com"
        || matches!(blob_account, Some(0..=19 | 30..=49 | 100..=199))
}

pub(super) fn single_header(
    headers: &HeaderMap,
    name: header::HeaderName,
) -> Result<Option<&str>, ReadIssue> {
    let mut values = headers.get_all(name).iter();
    let first = values
        .next()
        .map(|value| value.to_str())
        .transpose()
        .map_err(|_| ReadIssue::InvalidResponse)?;
    if values.next().is_some() {
        return Err(ReadIssue::InvalidResponse);
    }
    Ok(first)
}
