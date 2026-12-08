//! Web app files embedded in the binary.

use crate::http::Response;

const CSP: &str = "default-src 'self'; media-src 'self' blob:; img-src 'self' data:; connect-src 'self'; style-src 'self'; script-src 'self'; frame-ancestors 'none'; base-uri 'none'; form-action 'self'";

pub fn asset(path: &str) -> Option<Response> {
    let (ctype, body): (&str, &[u8]) = match path {
        "/" | "/index.html" => ("text/html; charset=utf-8", include_bytes!("../web/index.html")),
        "/app.js" => ("text/javascript; charset=utf-8", include_bytes!("../web/app.js")),
        "/player.js" => ("text/javascript; charset=utf-8", include_bytes!("../web/player.js")),
        "/install.js" => ("text/javascript; charset=utf-8", include_bytes!("../web/install.js")),
        "/admin.js" => ("text/javascript; charset=utf-8", include_bytes!("../web/admin.js")),
        "/app.css" => ("text/css; charset=utf-8", include_bytes!("../web/app.css")),
        "/i18n/en.json" => ("application/json", include_bytes!("../web/i18n/en.json")),
        "/i18n/vi.json" => ("application/json", include_bytes!("../web/i18n/vi.json")),
        "/manifest.webmanifest" => ("application/manifest+json", include_bytes!("../web/manifest.webmanifest")),
        "/icon.svg" => ("image/svg+xml", include_bytes!("../web/icon.svg")),
        "/icon-192.png" => ("image/png", include_bytes!("../web/icon-192.png")),
        "/icon-512.png" => ("image/png", include_bytes!("../web/icon-512.png")),
        _ => return None,
    };
    Some(
        Response::new(200, ctype, body.to_vec())
            .with("Cache-Control", "no-cache")
            .with("Content-Security-Policy", CSP)
            .with("X-Frame-Options", "DENY"),
    )
}
