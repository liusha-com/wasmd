//! MongoDB Rust driver for Wasmd core guests. Run prepare.py before building.
pub use mongodb::*;

// Compile the same timer adapter as the generated driver, without its native
// integration-test suite or a live server.
#[cfg(test)]
#[path = "../adapter/timing.rs"]
mod timing;

use mongodb::options::{ClientOptions, Compressor, Credential, ServerAddress, Tls, TlsOptions};
use std::{env, io, time::Duration};

fn invalid(message: &'static str) -> error::Error {
    io::Error::new(io::ErrorKind::InvalidInput, message).into()
}

fn flag(value: Option<&str>) -> error::Result<Option<bool>> {
    match value {
        Some("1" | "true") => Ok(Some(true)),
        Some("0" | "false") => Ok(Some(false)),
        None => Ok(None),
        _ => Err(invalid("Expected true, false, 1 or 0 for a MongoDB flag")),
    }
}

/// Read a MongoDB URI or the individual MONGO_HOST, MONGO_PORT, MONGO_TLS,
/// MONGO_USERNAME, MONGO_PASSWORD and MONGO_AUTH_DB variables from this guest.
/// MONGO_ZLIB can optionally enable or disable negotiation for either form.
///
/// # Errors
/// Returns an error on malformed configuration or failed DNS discovery.
pub async fn options_from_env() -> error::Result<ClientOptions> {
    options_with(|key| match env::var(key) {
        Ok(value) => Ok(Some(value)),
        Err(env::VarError::NotPresent) => Ok(None),
        Err(env::VarError::NotUnicode(_)) => Err(invalid("Invalid MongoDB environment encoding")),
    })
    .await
}

async fn options_with(
    get: impl Fn(&str) -> error::Result<Option<String>>,
) -> error::Result<ClientOptions> {
    let mut options = if let Some(uri) = get("MONGO_URI")? {
        // Driver parser errors can include a connection string with credentials.
        ClientOptions::parse(uri)
            .await
            .map_err(|_| invalid("Cannot parse or resolve MONGO_URI"))?
    } else {
        let host = get("MONGO_HOST")?.unwrap_or_else(|| "localhost".into());
        let port = get("MONGO_PORT")?
            .as_deref()
            .unwrap_or("27017")
            .parse::<std::num::NonZeroU16>()
            .map_err(|_| invalid("Invalid MONGO_PORT"))?;
        let mut options = ClientOptions::builder()
            .hosts(vec![ServerAddress::Tcp {
                host,
                port: Some(port.get()),
            }])
            .direct_connection(true)
            .server_selection_timeout(Duration::from_secs(30))
            .connect_timeout(Duration::from_secs(10))
            .build();
        if flag(get("MONGO_TLS")?.as_deref())?.unwrap_or(true) {
            options.tls = Some(Tls::Enabled(TlsOptions::default()));
        }
        match (get("MONGO_USERNAME")?, get("MONGO_PASSWORD")?) {
            (Some(user), Some(password)) => {
                options.credential = Some(
                    Credential::builder()
                        .username(user)
                        .password(password)
                        .source(get("MONGO_AUTH_DB")?.unwrap_or_else(|| "admin".into()))
                        .build(),
                );
            }
            (None, None) => {}
            _ => return Err(invalid("Set MONGO_USERNAME and MONGO_PASSWORD together")),
        }
        options
    };
    match flag(get("MONGO_ZLIB")?.as_deref())? {
        Some(true) if options.compressors.as_ref().is_none_or(Vec::is_empty) => {
            options.compressors = Some(vec![Compressor::Zlib { level: None }]);
        }
        Some(false) => options.compressors = None,
        _ => {}
    }
    Ok(options)
}

#[cfg(test)]
mod tests {
    use super::*;

    async fn parse(values: &[(&str, &str)]) -> error::Result<ClientOptions> {
        options_with(|name| {
            Ok(values
                .iter()
                .find(|(key, _)| *key == name)
                .map(|(_, value)| (*value).into()))
        })
        .await
    }

    #[tokio::test(flavor = "current_thread")]
    async fn defaults_use_verified_tls_and_no_compressor() {
        let options = parse(&[]).await.unwrap();
        assert!(matches!(options.tls, Some(Tls::Enabled(_))));
        assert!(options.compressors.is_none());
        assert!(options.credential.is_none());
        assert_eq!(options.hosts[0].to_string(), "localhost:27017");
    }

    #[tokio::test(flavor = "current_thread")]
    async fn builder_enables_zlib_explicitly() {
        let options = parse(&[("MONGO_TLS", "false"), ("MONGO_ZLIB", "true")])
            .await
            .unwrap();
        assert!(options.tls.is_none());
        assert_eq!(
            options.compressors,
            Some(vec![Compressor::Zlib { level: None }])
        );
    }

    #[tokio::test(flavor = "current_thread")]
    async fn uri_preserves_zlib_level_and_pool_limits() {
        let uri = "mongodb://localhost/demo?compressors=zlib&zlibCompressionLevel=4&maxPoolSize=3";
        let options = parse(&[("MONGO_URI", uri), ("MONGO_ZLIB", "1")])
            .await
            .unwrap();
        assert_eq!(
            options.compressors,
            Some(vec![Compressor::Zlib { level: Some(4) }])
        );
        assert_eq!(options.max_pool_size, Some(3));
        assert_eq!(options.default_database.as_deref(), Some("demo"));
        let options = parse(&[("MONGO_URI", uri), ("MONGO_ZLIB", "0")])
            .await
            .unwrap();
        assert!(options.compressors.is_none());
    }

    #[tokio::test(flavor = "current_thread")]
    async fn invalid_configuration_is_rejected_without_displaying_secrets() {
        for entry in [
            ("MONGO_PORT", "0"),
            ("MONGO_TLS", "bad"),
            ("MONGO_ZLIB", "bad"),
            ("MONGO_PASSWORD", "test-secret"),
            ("MONGO_URI", "http://test-secret"),
        ] {
            let err = parse(&[entry]).await.unwrap_err();
            assert!(!format!("{err:?}").contains("test-secret"));
        }
    }
}
