use std::cell::RefCell;
use std::net::SocketAddr;
use std::path::PathBuf;

use ureq::http::Uri;
use ureq::tls::{Certificate, RootCerts, TlsConfig};
use ureq::unversioned::resolver::{ResolvedSocketAddrs, Resolver};
use ureq::unversioned::transport::{DefaultConnector, NextTimeout};

use super::{Agent, Credential, Http};

pub(crate) const STORAGE_HOST: &str = "productionresultssa0.blob.core.windows.net";
const STORAGE_CERT: &[u8] = include_bytes!("artifacts/test-storage.pem");

pub(crate) const TOKEN: &str = "ghs_synthetic_dispatch_fixture";

#[derive(Clone, Debug)]
pub(crate) struct Endpoint {
    pub(crate) address: SocketAddr,
    pub(crate) journal: PathBuf,
    pub(crate) setup_home: PathBuf,
    pub(crate) token: Option<&'static str>,
}

thread_local! {
    static ENDPOINT: RefCell<Option<Endpoint>> = const { RefCell::new(None) };
    static STORAGE: RefCell<Option<Agent>> = const { RefCell::new(None) };
}

impl Endpoint {
    pub(crate) fn scope<T>(&self, run: impl FnOnce() -> T) -> T {
        struct Reset;
        impl Drop for Reset {
            fn drop(&mut self) {
                ENDPOINT.take();
            }
        }
        ENDPOINT.with(|slot| {
            assert!(slot.borrow().is_none());
            slot.replace(Some(self.clone()));
        });
        let _reset = Reset;
        run()
    }
}

impl Resolver for Endpoint {
    fn resolve(
        &self,
        uri: &Uri,
        _config: &ureq::config::Config,
        _timeout: NextTimeout,
    ) -> Result<ResolvedSocketAddrs, ureq::Error> {
        assert_eq!(uri.scheme_str(), Some("https"));
        assert_eq!(uri.host(), Some("api.github.com"));
        let mut addresses = self.empty();
        addresses.push(self.address);
        Ok(addresses)
    }
}

pub(crate) fn journal_path() -> Option<PathBuf> {
    ENDPOINT.with_borrow(|slot| slot.as_ref().map(|endpoint| endpoint.journal.clone()))
}

pub(crate) fn setup_home() -> Option<PathBuf> {
    ENDPOINT.with_borrow(|slot| slot.as_ref().map(|endpoint| endpoint.setup_home.clone()))
}

pub(crate) fn http() -> Option<Http> {
    let endpoint = ENDPOINT.with_borrow(Clone::clone)?;
    let root = Certificate::from_pem(include_bytes!("fixture/root.pem")).unwrap();
    let tls = TlsConfig::builder()
        .root_certs(RootCerts::new_with_certs(&[root]))
        .build();
    let credential = endpoint
        .token
        .map(|token| Credential::parse(token).ok().unwrap());
    Some(Http {
        #[cfg(any(target_os = "linux", target_os = "macos"))]
        monitor: Default::default(),
        exhausted: Default::default(),
        agent: Agent::with_parts(Http::config(tls), DefaultConnector::default(), endpoint),
        credential,
    })
}

pub(crate) fn storage() -> Option<Agent> {
    STORAGE.with_borrow(Clone::clone)
}

pub(crate) fn storage_scope<T>(address: SocketAddr, run: impl FnOnce() -> T) -> T {
    #[derive(Debug)]
    struct Storage(SocketAddr);

    impl Resolver for Storage {
        fn resolve(
            &self,
            uri: &Uri,
            _: &ureq::config::Config,
            _: NextTimeout,
        ) -> Result<ResolvedSocketAddrs, ureq::Error> {
            assert_eq!(uri.scheme_str(), Some("https"));
            assert_eq!(uri.host(), Some(STORAGE_HOST));
            let mut addresses = self.empty();
            addresses.push(self.0);
            Ok(addresses)
        }
    }

    struct Reset;
    impl Drop for Reset {
        fn drop(&mut self) {
            STORAGE.take();
        }
    }

    let cert = Certificate::from_pem(STORAGE_CERT).unwrap();
    let tls = TlsConfig::builder()
        .root_certs(RootCerts::new_with_certs(&[cert]))
        .build();
    let agent = Agent::with_parts(
        Http::config(tls),
        DefaultConnector::default(),
        Storage(address),
    );
    assert!(STORAGE.replace(Some(agent)).is_none());
    let _reset = Reset;
    run()
}

pub(crate) fn storage_tls() -> rustls::ServerConfig {
    server_tls_with_cert(STORAGE_CERT)
}

pub(crate) fn server_tls() -> rustls::ServerConfig {
    server_tls_with_cert(include_bytes!("fixture/server.pem"))
}

fn server_tls_with_cert(certificate: &[u8]) -> rustls::ServerConfig {
    use rustls::pki_types::{CertificateDer, PrivateKeyDer, pem::PemObject};

    let leaf = CertificateDer::from_pem_slice(certificate).unwrap();
    let key = PrivateKeyDer::from_pem_slice(include_bytes!("fixture/test-only-key.pem")).unwrap();
    let provider = rustls::crypto::aws_lc_rs::default_provider();
    rustls::ServerConfig::builder_with_provider(provider.into())
        .with_safe_default_protocol_versions()
        .unwrap()
        .with_no_client_auth()
        .with_single_cert(vec![leaf], key)
        .unwrap()
}
