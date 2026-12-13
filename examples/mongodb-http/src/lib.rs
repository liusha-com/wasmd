#[cfg(any(test, target_os = "wasi"))]
mod routes;

#[cfg(target_os = "wasi")]
mod app;

#[cfg(all(target_os = "wasi", not(feature = "async-http")))]
wasmd_http::export!(app::State, app::handle);

#[cfg(all(target_os = "wasi", feature = "async-http"))]
wasmd_http::export_async!(app::State, app::handle);
