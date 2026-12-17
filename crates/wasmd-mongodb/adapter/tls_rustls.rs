//! TLS is enforced by the host using the endpoint grants and CA bundle.
use crate::{
    error::{ErrorKind, Result},
    options::TlsOptions,
};

#[derive(Clone, Debug)]
pub(crate) struct TlsConfig;

impl TlsConfig {
    pub(crate) fn new(options: TlsOptions) -> Result<Self> {
        if options.allow_invalid_certificates == Some(true)
            || options.ca_file_path.is_some()
            || options.cert_key_file_path.is_some()
        {
            return Err(ErrorKind::InvalidTlsConfig {
                message: "wasmd verifies TLS. Configure trust with --tls-ca on the host.".into(),
            }
            .into());
        }
        Ok(Self)
    }
}
