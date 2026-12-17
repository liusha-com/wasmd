#![cfg(all(target_os = "wasi", not(target_env = "p1")))]

use mongodb::{
    Client,
    error::ErrorKind,
    event::sdam::{SdamEventHandler, ServerHeartbeatFailedEvent},
    options::{ClientOptions, ServerAddress},
};
use std::{
    collections::HashSet,
    sync::{Arc, Mutex},
    time::Duration,
};

#[derive(Default)]
struct DeniedHeartbeats(Mutex<HashSet<ServerAddress>>);

impl SdamEventHandler for DeniedHeartbeats {
    fn handle_server_heartbeat_failed_event(&self, event: ServerHeartbeatFailedEvent) {
        // Wasmd socket permission denial (ENOTCAPABLE). Count only connections denied by the host.
        if matches!(&*event.failure.kind, ErrorKind::Io(error) if error.raw_os_error() == Some(76))
        {
            self.0.lock().unwrap().insert(event.server_address);
        }
    }
}

#[tokio::test(flavor = "current_thread")]
async fn immediate_shutdown_releases_concurrent_monitor_updates() {
    let seeds: Vec<ServerAddress> = ["127.0.0.1:27017", "127.0.0.1:27018"]
        .iter()
        .map(|host| host.parse().unwrap())
        .collect();
    for iteration in 0..4 {
        let denied = Arc::new(DeniedHeartbeats::default());
        let options = ClientOptions::builder()
            .hosts(seeds.clone())
            .sdam_event_handler(denied.clone() as Arc<dyn SdamEventHandler>)
            .build();
        let client = Client::with_options(options).unwrap();
        // Queue shutdown before yielding to the topology and its monitor tasks.
        tokio::time::timeout(Duration::from_secs(5), client.shutdown())
            .await
            .unwrap_or_else(|_| {
                panic!("shutdown waited on a monitor update in iteration {iteration}")
            });
        assert_eq!(
            *denied.0.lock().unwrap(),
            seeds.iter().cloned().collect(),
            "expected a denied heartbeat from each monitor in iteration {iteration}"
        );
    }
}
