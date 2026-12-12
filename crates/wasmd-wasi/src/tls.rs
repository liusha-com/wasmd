//! TLS client configuration is owned by the host. Guests cannot replace
//! the verifier, opt out of name checks or read the host's trust store.
use rustls::{
    ClientConfig, RootCertStore,
    pki_types::{CertificateDer, pem::PemObject as _},
};
use std::{io, path::Path, sync::Arc};

pub(crate) fn client_config(ca_file: Option<&Path>) -> io::Result<Arc<ClientConfig>> {
    let mut roots = RootCertStore::empty();
    if let Some(path) = ca_file {
        // An explicit trust bundle replaces system roots for this context.
        let input = std::fs::File::open(path)?;
        for der in CertificateDer::pem_reader_iter(io::BufReader::new(input)) {
            roots
                .add(der.map_err(io::Error::other)?)
                .map_err(io::Error::other)?;
        }
    } else {
        let native = rustls_native_certs::load_native_certs();
        roots.add_parsable_certificates(native.certs);
    }
    if roots.is_empty() {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            "no usable TLS trust anchors",
        ));
    }
    let config = ClientConfig::builder_with_provider(Arc::new(
        rustls::crypto::aws_lc_rs::default_provider(),
    ))
    .with_safe_default_protocol_versions()
    .map_err(io::Error::other)?
    .with_root_certificates(roots)
    .with_no_client_auth();
    Ok(Arc::new(config))
}
