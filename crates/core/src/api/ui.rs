//! The React UI, embedded in the binary at build time (ui/dist).

use axum::body::Body;
use axum::http::{Method, StatusCode, Uri, header};
use axum::response::{IntoResponse, Response};
use rust_embed::RustEmbed;

#[derive(RustEmbed)]
#[folder = "../../ui/dist/"]
struct Assets;

fn asset(path: &str) -> Option<Response> {
    let file = Assets::get(path)?;
    let mime = mime_guess::from_path(path).first_or_octet_stream();
    // Vite puts a content hash in every asset name, so they never change.
    let cache = if path.starts_with("assets/") { "public, max-age=31536000, immutable" } else { "no-store" };
    Some(
        (
            [(header::CONTENT_TYPE, mime.as_ref().to_string()), (header::CACHE_CONTROL, cache.to_string())],
            Body::from(file.data.into_owned()),
        )
            .into_response(),
    )
}

/// Any GET that is not an API route: a file of the UI, or the UI's page for
/// its own routes (/p/WEB, /t/WEB-12, ...).
pub async fn serve(method: Method, uri: Uri) -> Response {
    if method != Method::GET && method != Method::HEAD {
        return (StatusCode::METHOD_NOT_ALLOWED, "Method not allowed").into_response();
    }
    let path = uri.path().trim_start_matches('/');
    if path.starts_with("api/") {
        return (StatusCode::NOT_FOUND, "No such API route").into_response();
    }
    if !path.is_empty() {
        if let Some(r) = asset(path) {
            return r;
        }
        if path.starts_with("assets/") || path.contains('.') {
            return (StatusCode::NOT_FOUND, "Not found").into_response();
        }
    }
    asset("index.html").unwrap_or_else(|| {
        (
            StatusCode::SERVICE_UNAVAILABLE,
            [(header::CONTENT_TYPE, "text/plain; charset=utf-8")],
            "This build of Crewline has no UI. Build it with: npm --prefix ui run build",
        )
            .into_response()
    })
}
