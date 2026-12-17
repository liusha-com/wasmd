#[cfg(any(test, all(target_os = "wasi", not(target_env = "p1"))))]
mod routes;

#[cfg(all(target_os = "wasi", not(target_env = "p1")))]
mod app;

#[cfg(all(
    target_os = "wasi",
    not(target_env = "p1"),
    not(feature = "async-http")
))]
wasmd_sdk::http::export!(app::State, app::handle);

#[cfg(all(target_os = "wasi", not(target_env = "p1"), feature = "async-http"))]
wasmd_sdk::http::export_async!(app::State, app::handle);
