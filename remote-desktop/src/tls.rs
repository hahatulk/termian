use tokio_rustls::rustls::{crypto::CryptoProvider, RootCertStore};

pub fn provider() -> CryptoProvider {
    #[cfg(not(target_os = "android"))]
    use tokio_rustls::rustls::crypto::aws_lc_rs as backend;
    #[cfg(target_os = "android")]
    use tokio_rustls::rustls::crypto::ring as backend;
    backend::default_provider()
}

pub fn roots() -> RootCertStore {
    let mut roots = RootCertStore::empty();
    #[cfg(target_os = "android")]
    roots.extend(webpki_roots::TLS_SERVER_ROOTS.iter().cloned());
    #[cfg(not(target_os = "android"))]
    roots.add_parsable_certificates(rustls_native_certs::load_native_certs().certs);
    roots
}
