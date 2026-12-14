#[cfg(any(test, all(target_os = "wasi", target_env = "p2")))]
mod routes;

#[cfg(all(target_os = "wasi", target_env = "p2"))]
mod app;

#[cfg(all(target_os = "wasi", target_env = "p2", not(feature = "async-http")))]
wasmd_sdk::http::export!(app::State, app::handle);

#[cfg(all(target_os = "wasi", target_env = "p2", feature = "async-http"))]
wasmd_sdk::http::export_async!(app::State, app::handle);
