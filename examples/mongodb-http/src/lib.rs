#[cfg(any(test, target_os = "wasi"))]
mod routes;

#[cfg(target_os = "wasi")]
mod app;

#[cfg(target_os = "wasi")]
wasmd_http::export!(app::State, app::handle);
