use super::*;

#[test]
fn authenticated_transport_is_direct_https_and_redirects_remain_visible() {
    let credential = Credential::parse("ghs_synthetic_fixture").ok().unwrap();
    assert!(credential.0.is_sensitive());
    assert!(Credential::parse("synthetic\r\nX-Leak: forbidden").is_err());
    let transport = Http::new(Some(credential));
    let config = transport.agent.config();
    assert!(config.https_only());
    assert!(config.proxy().is_none());
    assert_eq!(config.max_redirects(), 0);
    assert!(!config.max_redirects_will_error());
}

#[test]
fn http_errors_have_safe_distinct_meanings() {
    for (status, typed_reason) in [
        (301, "redirected"),
        (302, "redirected"),
        (401, "authentication_required"),
        (403, "forbidden"),
        (404, "missing_or_inaccessible"),
        (429, "rate_limited"),
        (503, "unexpected_status"),
    ] {
        let mut headers = HeaderMap::new();
        headers.insert(
            "location",
            HeaderValue::from_static("https://example.invalid/synthetic"),
        );
        let issue = check_status(StatusCode::from_u16(status).unwrap(), &headers);
        assert_eq!(
            serde_json::to_value(issue.err().unwrap()).unwrap(),
            typed_reason
        );
    }
    let mut headers = HeaderMap::new();
    headers.insert("x-ratelimit-remaining", HeaderValue::from_static("0"));
    let issue = check_status(StatusCode::FORBIDDEN, &headers).err().unwrap();
    assert_eq!(serde_json::to_value(issue).unwrap(), "rate_limited");
}
