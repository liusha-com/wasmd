//! The Wasmd MongoDB driver plus one lazily initialized client per application state.
pub use wasmd_mongodb_driver::*;

use options::ClientOptions;
use std::{future::Future, pin::Pin};
use tokio::sync::OnceCell;

type OptionsFuture = Pin<Box<dyn Future<Output = error::Result<ClientOptions>>>>;

struct Initialized {
    client: Client,
    credentials_configured: bool,
}

/// Shares a driver's connection pool between requests on one Wasm instance.
///
/// Keep one of these in application state. Every call to [`Self::client`]
/// clones the same driver handle after successful initialization. Concurrent
/// callers wait for the same initialization attempt. An error or cancellation
/// leaves the cell available for another attempt.
pub struct ClientPool {
    load: Box<dyn Fn() -> OptionsFuture>,
    initialized: OnceCell<Initialized>,
}

impl Default for ClientPool {
    fn default() -> Self {
        Self::new()
    }
}

impl ClientPool {
    /// Load the guest's MongoDB settings with [`options_from_env`] on first use.
    #[must_use]
    pub fn new() -> Self {
        Self::with_options_fn(options_from_env)
    }

    /// Parse a connection string lazily. Parser diagnostics are redacted
    /// because the URI may contain credentials.
    #[must_use]
    pub fn from_uri(uri: impl Into<String>) -> Self {
        let uri = uri.into();
        Self::with_options_fn(move || {
            let uri = uri.clone();
            async move {
                ClientOptions::parse(uri)
                    .await
                    .map_err(|_| error::Error::custom("Cannot parse or resolve MongoDB URI"))
            }
        })
    }

    /// Build a client lazily from already resolved driver options.
    #[must_use]
    pub fn with_options(options: ClientOptions) -> Self {
        Self::with_options_fn(move || std::future::ready(Ok(options.clone())))
    }

    /// Load application-specific settings on demand. The initializer runs
    /// inside the guest runtime and can be retried after failure.
    #[must_use]
    pub fn with_options_fn<F>(load: impl Fn() -> F + 'static) -> Self
    where
        F: Future<Output = error::Result<ClientOptions>> + 'static,
    {
        Self {
            load: Box::new(move || Box::pin(load())),
            initialized: OnceCell::new(),
        }
    }

    /// Return a cheap client handle backed by the driver's shared pool.
    /// A successful return confirms client creation. Run a command to verify
    /// database reachability and access.
    ///
    /// # Errors
    /// Returns the options loader or driver initialization error.
    pub async fn client(&self) -> error::Result<Client> {
        let shared = self
            .initialized
            .get_or_try_init(|| async {
                let options = (self.load)().await?;
                Ok::<_, error::Error>(Initialized {
                    credentials_configured: options.credential.is_some(),
                    client: Client::with_options(options)?,
                })
            })
            .await?;
        Ok(shared.client.clone())
    }

    /// Inspect the current client without starting an initialization attempt.
    #[must_use]
    pub fn get(&self) -> Option<&Client> {
        self.initialized.get().map(|shared| &shared.client)
    }

    /// Whether the initialized options included credentials. Returns `None`
    /// until initialization succeeds. This does not verify authentication.
    #[must_use]
    pub fn credentials_configured(&self) -> Option<bool> {
        self.initialized
            .get()
            .map(|shared| shared.credentials_configured)
    }

    /// Shut down the driver's shared pool after all requests and cursors
    /// have finished. An unused pool needs no initialization or I/O.
    pub async fn shutdown(self) {
        if let Some(shared) = self.initialized.into_inner() {
            shared.client.shutdown().await;
        }
    }
}
