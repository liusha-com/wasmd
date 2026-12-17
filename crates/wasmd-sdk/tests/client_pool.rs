#![cfg(all(
    feature = "mongodb",
    target_arch = "wasm32",
    target_os = "wasi",
    not(target_env = "p1")
))]

use std::{cell::Cell, rc::Rc, time::Duration};
use wasmd_sdk::mongodb::{ClientPool, error::Error, options::ClientOptions};

const URI: &str =
    "mongodb://localhost:27017/jobs?directConnection=true&maxPoolSize=2&socketTimeoutMS=15000";

#[test]
fn bson_identifiers_use_guest_randomness_and_round_trip() {
    use wasmd_sdk::mongodb::bson::{self, Document, Uuid, doc, oid::ObjectId};

    // ObjectId and UUID exercise different WASI random imports in a P3 component.
    let id = ObjectId::new();
    let session = Uuid::new();
    assert_ne!(id, ObjectId::new());
    assert_ne!(session, Uuid::new());
    assert_eq!(session.bytes()[6] >> 4, 4);
    let original = doc! { "_id": id, "session": session };
    let bytes = bson::to_vec(&original).unwrap();
    assert_eq!(bson::from_slice::<Document>(&bytes).unwrap(), original);
}

#[tokio::test(flavor = "current_thread")]
async fn concurrent_requests_and_later_calls_share_one_initializer() {
    let attempts = Rc::new(Cell::new(0));
    let count = Rc::clone(&attempts);
    let pool = ClientPool::with_options_fn(move || {
        count.set(count.get() + 1);
        async {
            tokio::task::yield_now().await;
            ClientOptions::parse(URI).await
        }
    });
    assert!(pool.get().is_none());
    assert_eq!(pool.credentials_configured(), None);
    assert_eq!(attempts.get(), 0);
    let (first, second) = tokio::join!(pool.client(), pool.client());
    for handle in [first, second, pool.client().await] {
        assert_eq!(handle.unwrap().default_database().unwrap().name(), "jobs");
    }
    assert!(pool.get().is_some());
    assert_eq!(pool.credentials_configured(), Some(false));
    assert_eq!(attempts.get(), 1);
    pool.shutdown().await;
}

#[tokio::test(flavor = "current_thread")]
async fn failed_initialization_is_retried() {
    let first = Cell::new(true);
    let pool = ClientPool::with_options_fn(move || {
        let fail = first.replace(false);
        async move {
            if fail {
                return Err(Error::custom("temporary error"));
            }
            ClientOptions::parse(URI).await
        }
    });
    assert!(pool.client().await.is_err());
    assert!(pool.get().is_none());
    assert_eq!(pool.credentials_configured(), None);
    drop(pool.client().await.unwrap());
    assert!(pool.get().is_some());
    pool.shutdown().await;
}

#[tokio::test(flavor = "current_thread")]
async fn uri_and_custom_options_are_supported() {
    let via_uri = ClientPool::from_uri("mongodb://user:password@localhost:27017/jobs");
    drop(via_uri.client().await.unwrap());
    assert_eq!(via_uri.credentials_configured(), Some(true));
    via_uri.shutdown().await;

    let mut options = ClientOptions::parse(URI).await.unwrap();
    options.max_pool_size = Some(3);
    options.server_selection_timeout = Some(Duration::from_secs(10));
    let configured = ClientPool::with_options(options);
    let client = configured.client().await.unwrap();
    assert_eq!(client.default_database().unwrap().name(), "jobs");
    drop(client);
    configured.shutdown().await;
}

#[tokio::test(flavor = "current_thread")]
async fn failed_uri_parsing_is_redacted() {
    let pool = ClientPool::from_uri("mongodb://user:private-value@localhost:bad-port/jobs");
    let error = pool.client().await.unwrap_err();
    assert!(!format!("{error:?}").contains("private-value"));
    assert!(!error.to_string().contains("private-value"));
    assert!(pool.get().is_none());
    pool.shutdown().await;
}

#[tokio::test(flavor = "current_thread")]
async fn shutdown_of_an_unused_pool_never_runs_the_loader() {
    let pool = ClientPool::with_options_fn(|| async { panic!("unexpected initialization") });
    pool.shutdown().await;
}
