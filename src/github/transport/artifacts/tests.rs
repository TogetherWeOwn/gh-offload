use std::io::{BufRead, BufReader, Write};
use std::net::{SocketAddr, TcpListener};
use std::num::NonZeroU32;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::thread;

use ring::digest::{SHA256, digest};
use rustls::pki_types::{CertificateDer, PrivateKeyDer, pem::PemObject};
use rustls::{ServerConfig, ServerConnection, StreamOwned};
use serde_json::{Value, json};
use ureq::tls::{Certificate, RootCerts, TlsConfig};
use ureq::unversioned::resolver::{ResolvedSocketAddrs, Resolver};
use ureq::unversioned::transport::{DefaultConnector, NextTimeout};
use zip::write::SimpleFileOptions;
use zip::{CompressionMethod, ZipWriter};

use super::*;
use crate::actions::artifacts::{PublicResultBinding, VerifiedArtifact, ZIP_LIMIT, read_with};
use crate::github::transport::API_VERSION;

const API_HOST: &str = "api.github.com";
const STORAGE_HOST: &str = "productionresultssa0.blob.core.windows.net";
const STORAGE_PATH: &str = "/fixture/result.zip?sig=synthetic-location";
const TOKEN: &str = "synthetic-artifact-caller";
const SHA: &str = "1111111111111111111111111111111111111111";
const NAME: &str = "gh-offload-result-v1-17-2";
const LIST: &str = "/repos/example/fixture/actions/runs/17/artifacts";
const DOWNLOAD: &str = "/repos/example/fixture/actions/artifacts/42/zip";
const RESULT: &[u8] = br#"{"fixture":true}"#;

const API_ROOT: &[u8] = include_bytes!("../fixture/root.pem");
const API_CERT: &[u8] = include_bytes!("../fixture/server.pem");
const STORAGE_CERT: &[u8] = include_bytes!("test-storage.pem");
const TEST_KEY: &[u8] = include_bytes!("../fixture/test-only-key.pem");

#[test]
fn https_reads_exact_paginated_result_without_forwarding_credentials() {
    let zip = archive(&[("result.json", RESULT)]);
    let artifact = metadata(&zip);
    let earlier = first_page(&artifact, false);
    let link = link_for(2);
    let api = vec![
        listing(1, 21, earlier).with("Link", &link),
        listing(2, 21, vec![artifact]),
        redirect(),
    ];
    let result = read_fixture(api, vec![download(zip.clone())]).ok().unwrap();
    assert_eq!(result.identity.name, NAME);
    assert_eq!(result.identity.id.get(), 42);
    assert_eq!(result.identity.archive_size, zip.len());
    assert_eq!(result.identity.digest, fixture_digest(&zip));
    assert_eq!(result.result_json, RESULT);
    assert_eq!(log::STATIC_MAX_LEVEL, log::LevelFilter::Off);
}

#[test]
fn https_withholds_expired_missing_unbound_or_oversized_metadata() {
    let artifact = metadata(&archive(&[("result.json", RESULT)]));
    for (field, value, expected) in [
        ("expired", json!(true), ArtifactError::Expired),
        (
            "expires_at",
            json!("2000-01-01T00:00:00Z"),
            ArtifactError::Expired,
        ),
        (
            "expires_at",
            json!("invalid"),
            ArtifactError::InvalidResponse,
        ),
        (
            "name",
            json!("gh-offload-result-v1-17-1"),
            ArtifactError::Missing,
        ),
        (
            "name",
            json!("gh-offload-result-v1-17-02"),
            ArtifactError::Missing,
        ),
        (
            "size_in_bytes",
            json!(ZIP_LIMIT + 1),
            ArtifactError::SizeLimit,
        ),
        ("digest", Value::Null, ArtifactError::MissingDigest),
        (
            "digest",
            json!("sha256:too-short"),
            ArtifactError::InvalidDigest,
        ),
    ] {
        let mut item = artifact.clone();
        item[field] = value;
        assert_eq!(
            read_fixture(vec![listing(1, 1, vec![item])], vec![]).err(),
            Some(expected),
            "{field}"
        );
    }
    for (field, value) in [
        ("id", json!(18)),
        ("repository_id", json!(4)),
        ("head_repository_id", json!(4)),
        (
            "head_sha",
            json!("2222222222222222222222222222222222222222"),
        ),
    ] {
        let mut item = artifact.clone();
        item["workflow_run"][field] = value;
        assert_eq!(
            read_fixture(vec![listing(1, 1, vec![item])], vec![]).err(),
            Some(ArtifactError::IdentityMismatch),
            "{field}"
        );
    }
    assert_eq!(
        read_fixture(vec![listing(1, 0, vec![])], vec![]).err(),
        Some(ArtifactError::Missing)
    );
}

#[test]
fn https_rejects_ambiguous_or_incomplete_listings_before_download() {
    let artifact = metadata(&archive(&[("result.json", RESULT)]));
    let mut other = artifact.clone();
    other["id"] = json!(43);
    for last in [artifact.clone(), other] {
        assert_eq!(
            read_fixture(
                vec![
                    listing(1, 21, first_page(&artifact, true)).with("Link", &link_for(2)),
                    listing(2, 21, vec![last]),
                ],
                vec![],
            )
            .err(),
            Some(ArtifactError::Ambiguous),
        );
    }
    for reply in [
        listing(1, 21, first_page(&artifact, true)),
        listing(1, 21, first_page(&artifact, true)).with("Link", &link_for(3)),
        listing(1, 1, vec![artifact.clone()]).with(
            "Link",
            &format!("<https://api.github.com{LIST}?per_page=20&page=2>; rel=\"last\""),
        ),
        listing(1, 1, vec![artifact.clone()]).with(
            "Link",
            &format!("<https://example.invalid{LIST}?per_page=20&page=2>; rel=\"next\""),
        ),
        listing(1, 2, vec![artifact.clone()]),
    ] {
        assert_eq!(
            read_fixture(vec![reply], vec![]).err(),
            Some(ArtifactError::IncompleteListing)
        );
    }
    assert_eq!(
        read_fixture(
            vec![
                listing(1, 21, first_page(&artifact, true)).with("Link", &link_for(2)),
                listing(2, 22, vec![artifact]),
            ],
            vec![]
        )
        .err(),
        Some(ArtifactError::IncompleteListing)
    );
    assert_eq!(
        read_fixture(vec![listing(1, 101, vec![])], vec![]).err(),
        Some(ArtifactError::ListingLimit)
    );
}

#[test]
fn https_rejects_unsafe_redirects_and_never_follows_a_second_hop() {
    let artifact = metadata(&archive(&[("result.json", RESULT)]));
    for target in [
        "https://example.invalid/result.zip?sig=synthetic",
        "https://pipelines.actions.githubusercontent.com/result.zip?sig=synthetic",
        "https://productionresultssa99.blob.core.windows.net/result.zip?sig=synthetic",
        "https://productionresultssa0.blob.core.windows.net.example.invalid/result.zip?sig=synthetic",
        "http://productionresultssa0.blob.core.windows.net/result.zip?sig=synthetic",
        "https://user@productionresultssa0.blob.core.windows.net/result.zip?sig=synthetic",
        "https://productionresultssa0.blob.core.windows.net:444/result.zip?sig=synthetic",
        "https://productionresultssa0.blob.core.windows.net:99999/result.zip?sig=synthetic",
        "https://productionresultssa0.blob.core.windows.net/result.zip?sig=synthetic#fragment",
        "/result.zip?sig=synthetic",
    ] {
        let reply = Reply::new(DOWNLOAD, 302).with("Location", target);
        assert_eq!(
            read_fixture(vec![listing(1, 1, vec![artifact.clone()]), reply], vec![]).err(),
            Some(ArtifactError::UnsafeRedirect),
        );
    }
    let duplicate = redirect().with("Location", &format!("https://{STORAGE_HOST}{STORAGE_PATH}"));
    assert_eq!(
        read_fixture(
            vec![listing(1, 1, vec![artifact.clone()]), duplicate],
            vec![]
        )
        .err(),
        Some(ArtifactError::UnsafeRedirect),
    );
    let second =
        Reply::new(STORAGE_PATH, 302).with("Location", &format!("https://{API_HOST}{DOWNLOAD}"));
    assert_eq!(
        read_fixture(
            vec![listing(1, 1, vec![artifact]), redirect()],
            vec![second]
        )
        .err(),
        Some(ArtifactError::UnexpectedStatus(302)),
    );
}

#[test]
fn http_dates_and_numeric_limits_honor_the_longest_delay() {
    let now = 1_800_000_000;
    let stamp = |seconds| {
        httpdate::fmt_http_date(UNIX_EPOCH + Duration::from_secs(seconds))
            .parse()
            .unwrap()
    };
    let limit = |seconds| ArtifactError::RateLimited {
        retry_after: Duration::from_secs(seconds),
    };
    let mut headers = HeaderMap::new();
    headers.append(header::RETRY_AFTER, stamp(now + 600));
    headers.append(header::RETRY_AFTER, "120".parse().unwrap());
    assert_eq!(limit_error_at(&headers, now), limit(600));
    headers.insert(header::DATE, stamp(now - 10));
    assert_eq!(limit_error_at(&headers, now), limit(610));
    headers.insert(
        "x-ratelimit-reset",
        (now + 720).to_string().parse().unwrap(),
    );
    assert_eq!(limit_error_at(&headers, now), limit(610));
    headers.insert("x-ratelimit-remaining", "0".parse().unwrap());
    assert_eq!(limit_error_at(&headers, now), limit(730));
    headers.clear();
    headers.insert(header::RETRY_AFTER, stamp(now - 90));
    assert_eq!(limit_error_at(&headers, now), limit(0));
}

#[test]
fn https_returns_backoff_and_consumes_only_one_download_location() {
    let throttled = Reply::new(&list_path(1), 403).with("Retry-After", "90");
    assert_eq!(
        read_fixture(vec![throttled], vec![]).err(),
        Some(ArtifactError::RateLimited {
            retry_after: Duration::from_secs(90)
        })
    );
    let zip = archive(&[("result.json", RESULT)]);
    for (delay, seconds) in [("90", 90), ("invalid", 60)] {
        assert_eq!(
            read_fixture(
                vec![
                    listing(1, 1, vec![metadata(&zip)]),
                    redirect().with("Retry-After", delay),
                ],
                vec![],
            )
            .err(),
            Some(ArtifactError::RateLimited {
                retry_after: Duration::from_secs(seconds),
            }),
        );
    }
    for (status, error) in [
        (
            429,
            ArtifactError::RateLimited {
                retry_after: Duration::from_secs(60),
            },
        ),
        (410, ArtifactError::Expired),
        (404, ArtifactError::Missing),
    ] {
        assert_eq!(
            read_fixture(
                vec![listing(1, 1, vec![metadata(&zip)]), redirect()],
                vec![Reply::new(STORAGE_PATH, status)]
            )
            .err(),
            Some(error)
        );
    }
}

#[test]
fn https_checks_actual_zip_size_and_digest_and_bounds_chunked_downloads() {
    let zip = archive(&[("result.json", RESULT)]);
    let artifact = metadata(&zip);
    let mut corrupt = zip.clone();
    corrupt[0] ^= 1;
    let mut short = zip.clone();
    short.pop();
    for (item, reply, expected) in [
        (
            artifact.clone(),
            download(corrupt),
            ArtifactError::DigestMismatch,
        ),
        (artifact, download(short), ArtifactError::SizeMismatch),
        (
            {
                let mut item = metadata(&zip);
                item["size_in_bytes"] = json!(ZIP_LIMIT);
                item
            },
            Reply::new(STORAGE_PATH, 200).chunked(vec![0; ZIP_LIMIT + 1]),
            ArtifactError::SizeLimit,
        ),
    ] {
        assert_eq!(
            read_fixture(vec![listing(1, 1, vec![item]), redirect()], vec![reply]).err(),
            Some(expected),
        );
    }
    let corrupt_zip = b"synthetic data with a matching digest".to_vec();
    assert_eq!(
        read_fixture(
            vec![listing(1, 1, vec![metadata(&corrupt_zip)]), redirect()],
            vec![download(corrupt_zip)],
        )
        .err(),
        Some(ArtifactError::InvalidArchive),
    );
}

#[test]
fn https_withholds_archives_with_wrong_members_even_when_the_digest_matches() {
    let mut duplicate = archive(&[("result.json", RESULT), ("second.json", RESULT)]);
    let mut local_path_mismatch = archive(&[("result.json", RESULT)]);
    let mut encrypted = local_path_mismatch.clone();
    let mut unsupported = local_path_mismatch.clone();
    // Alter synthetic ZIP headers to exercise entries the writer won't emit.
    replace_bytes(&mut duplicate, b"second.json", b"result.json");
    local_path_mismatch[30..41].copy_from_slice(b"../bad.json");
    encrypted[6] |= 1;
    unsupported[8] = 99;
    let mut link = ZipWriter::new_stream(Vec::new());
    link.add_symlink("result.json", "elsewhere", SimpleFileOptions::default())
        .unwrap();
    let link = link.finish().unwrap().into_inner();

    for zip in [
        duplicate,
        local_path_mismatch,
        encrypted,
        unsupported,
        link,
        archive(&[("../result.json", RESULT)]),
        archive(&[("dir/result.json", RESULT)]),
        archive(&[("result.json", RESULT), ("extra.txt", b"fixture")]),
    ] {
        assert_eq!(
            read_fixture(
                vec![listing(1, 1, vec![metadata(&zip)]), redirect()],
                vec![download(zip)],
            )
            .err(),
            Some(ArtifactError::InvalidArchive),
        );
    }
    let zip = archive(&[("result.json", &[b'x'; 16 * 1024 + 1])]);
    assert_eq!(
        read_fixture(
            vec![listing(1, 1, vec![metadata(&zip)]), redirect()],
            vec![download(zip)],
        )
        .err(),
        Some(ArtifactError::SizeLimit),
    );
}

fn replace_bytes(bytes: &mut [u8], from: &[u8], to: &[u8]) {
    let positions: Vec<_> = bytes
        .windows(from.len())
        .enumerate()
        .filter_map(|(index, bytes)| (bytes == from).then_some(index))
        .collect();
    for index in positions {
        bytes[index..index + from.len()].copy_from_slice(to);
    }
}

fn first_page(item: &Value, matched: bool) -> Vec<Value> {
    let mut page: Vec<_> = (1..=20)
        .map(|id| {
            let mut row = item.clone();
            row["name"] = json!(format!("other-{id}"));
            row["id"] = json!(id);
            row
        })
        .collect();
    if matched {
        page[0] = item.clone();
    }
    page
}

fn archive(entries: &[(&str, &[u8])]) -> Vec<u8> {
    let mut writer = ZipWriter::new_stream(Vec::new());
    let options = SimpleFileOptions::default().compression_method(CompressionMethod::Deflated);
    for &(name, contents) in entries {
        writer.start_file(name, options).unwrap();
        writer.write_all(contents).unwrap();
    }
    writer.finish().unwrap().into_inner()
}

fn fixture_digest(zip: &[u8]) -> String {
    let hex: String = digest(&SHA256, zip)
        .as_ref()
        .iter()
        .map(|byte| format!("{byte:02x}"))
        .collect();
    format!("sha256:{hex}")
}

fn metadata(zip: &[u8]) -> Value {
    json!({
        "id": 42,
        "name": NAME,
        "size_in_bytes": zip.len(),
        "archive_download_url": "https://example.invalid/ignored",
        "expired": false,
        "expires_at": "2099-01-01T00:00:00Z",
        "digest": fixture_digest(zip),
        "workflow_run": { "id": 17, "repository_id": 3, "head_repository_id": 3, "head_sha": SHA }
    })
}

fn list_path(page: u32) -> String {
    format!("{LIST}?per_page=20&page={page}")
}

fn link_for(page: u32) -> String {
    format!(
        "<https://api.github.com/repositories/3/actions/runs/17/artifacts?page={page}&per_page=20>; rel=\"next\""
    )
}

fn listing(page: u32, total_count: u32, artifacts: Vec<Value>) -> Reply {
    let mut reply = Reply::new(&list_path(page), 200);
    reply.body =
        serde_json::to_vec(&json!({ "total_count": total_count, "artifacts": artifacts })).unwrap();
    reply
}

fn redirect() -> Reply {
    Reply::new(DOWNLOAD, 302)
        .with("Location", &format!("https://{STORAGE_HOST}{STORAGE_PATH}"))
        .with("Set-Cookie", "fixture=synthetic; Secure")
}

fn download(body: Vec<u8>) -> Reply {
    Reply {
        body,
        ..Reply::new(STORAGE_PATH, 200)
    }
}

struct Reply {
    path: String,
    status: u16,
    headers: Vec<(String, String)>,
    body: Vec<u8>,
    chunked: bool,
}

impl Reply {
    fn new(path: &str, status: u16) -> Self {
        Self {
            path: path.into(),
            status,
            headers: vec![],
            body: vec![],
            chunked: false,
        }
    }

    fn with(mut self, name: &str, value: &str) -> Self {
        self.headers.push((name.into(), value.into()));
        self
    }

    fn chunked(mut self, body: Vec<u8>) -> Self {
        self.body = body;
        self.chunked = true;
        self
    }

    fn send(self, mut stream: impl Write) {
        write!(
            stream,
            "HTTP/1.1 {} Fixture\r\nConnection: close\r\n",
            self.status
        )
        .unwrap();
        for (name, value) in self.headers {
            write!(stream, "{name}: {value}\r\n").unwrap();
        }
        if self.chunked {
            write!(
                stream,
                "Transfer-Encoding: chunked\r\n\r\n{:x}\r\n",
                self.body.len()
            )
            .unwrap();
            stream.write_all(&self.body).unwrap();
            stream.write_all(b"\r\n0\r\n\r\n").unwrap();
        } else {
            write!(stream, "Content-Length: {}\r\n\r\n", self.body.len()).unwrap();
            stream.write_all(&self.body).unwrap();
        }
        stream.flush().unwrap();
    }
}

#[derive(Debug)]
struct Loopback {
    host: &'static str,
    address: SocketAddr,
}

impl Resolver for Loopback {
    fn resolve(
        &self,
        uri: &Uri,
        _: &ureq::config::Config,
        _: NextTimeout,
    ) -> Result<ResolvedSocketAddrs, ureq::Error> {
        assert_eq!(uri.scheme_str(), Some("https"));
        assert_eq!(uri.host(), Some(self.host));
        let mut addresses = self.empty();
        addresses.push(self.address);
        Ok(addresses)
    }
}

fn read_fixture(api: Vec<Reply>, storage: Vec<Reply>) -> Result<VerifiedArtifact, ArtifactError> {
    let done = Arc::new(AtomicBool::new(false));
    let (api_agent, api_server) = serve(API_HOST, API_ROOT, API_CERT, api, Arc::clone(&done));
    let (storage_agent, storage_server) = serve(
        STORAGE_HOST,
        STORAGE_CERT,
        STORAGE_CERT,
        storage,
        Arc::clone(&done),
    );
    let mut api = authenticated_api(TOKEN).unwrap();
    api.agent = api_agent;
    let transport = ArtifactTransport {
        api: &api,
        storage: storage_agent,
        budget: &|| Ok(None),
    };
    let binding = PublicResultBinding::new(
        "example/fixture",
        NonZeroU64::new(3).unwrap(),
        SHA,
        NonZeroU64::new(17).unwrap(),
        NonZeroU32::new(2).unwrap(),
    )
    .unwrap();
    let result = read_with(&binding, &transport);
    done.store(true, Ordering::Release);
    api_server.join().unwrap();
    storage_server.join().unwrap();
    result
}

fn serve(
    host: &'static str,
    root: &[u8],
    leaf: &[u8],
    replies: Vec<Reply>,
    done: Arc<AtomicBool>,
) -> (Agent, thread::JoinHandle<()>) {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    listener.set_nonblocking(true).unwrap();
    let address = listener.local_addr().unwrap();
    let root = Certificate::from_pem(root).unwrap();
    let tls = TlsConfig::builder()
        .root_certs(RootCerts::new_with_certs(&[root]))
        .build();
    let agent = Agent::with_parts(
        Http::config(tls),
        DefaultConnector::default(),
        Loopback { host, address },
    );
    let config = Arc::new(
        ServerConfig::builder_with_provider(rustls::crypto::aws_lc_rs::default_provider().into())
            .with_safe_default_protocol_versions()
            .unwrap()
            .with_no_client_auth()
            .with_single_cert(
                vec![CertificateDer::from_pem_slice(leaf).unwrap()],
                PrivateKeyDer::from_pem_slice(TEST_KEY).unwrap(),
            )
            .unwrap(),
    );
    let worker = thread::spawn(move || {
        let mut replies = replies.into_iter();
        loop {
            let socket = match listener.accept() {
                Ok((socket, _)) => socket,
                Err(error) if error.kind() == std::io::ErrorKind::WouldBlock => {
                    if done.load(Ordering::Acquire) {
                        break;
                    }
                    thread::sleep(Duration::from_millis(2));
                    continue;
                }
                Err(error) => panic!("fixture accept failed: {error}"),
            };
            let reply = replies.next().expect("unexpected request");
            socket.set_nonblocking(false).unwrap();
            socket
                .set_read_timeout(Some(Duration::from_secs(5)))
                .unwrap();
            socket
                .set_write_timeout(Some(Duration::from_secs(5)))
                .unwrap();
            let conn = ServerConnection::new(Arc::clone(&config)).unwrap();
            let mut stream = StreamOwned::new(conn, socket);
            let mut reader = BufReader::new(&mut stream);
            let mut request = String::new();
            while !request.ends_with("\r\n\r\n") {
                assert_ne!(reader.read_line(&mut request).unwrap(), 0);
            }
            assert!(request.starts_with(&format!("GET {} HTTP/1.1\r\n", reply.path)));
            let headers = request.to_ascii_lowercase();
            assert!(headers.contains(&format!("\r\nhost: {host}\r\n")));
            assert!(!headers.contains("\r\ncookie:"));
            assert!(!headers.contains("\r\nproxy-authorization:"));
            if host == API_HOST {
                assert!(headers.contains(&format!("\r\nauthorization: bearer {TOKEN}\r\n")));
                assert!(headers.contains(&format!("\r\nx-github-api-version: {API_VERSION}\r\n")));
            } else {
                assert!(!headers.contains("\r\nauthorization:"));
                assert!(!headers.contains("\r\nx-github-api-version:"));
            }
            reply.send(&mut stream);
        }
        assert!(replies.next().is_none(), "expected requests remained");
    });
    (agent, worker)
}
