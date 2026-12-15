//! Web app files embedded in the binary.
//!
//! Scripts, styles and texts are served under a path that names the version (`/v0.2.17/app.js`), and
//! the page (never cached) points there. A new version therefore always loads its own files: proxies
//! such as Cloudflare rewrite `no-cache` on .js/.css into hours of browser caching, which left an
//! updated server running with the previous version's scripts.

use crate::http::Response;

const CSP: &str = "default-src 'self'; media-src 'self' blob:; img-src 'self' data:; connect-src 'self'; style-src 'self'; script-src 'self'; frame-ancestors 'none'; base-uri 'none'; form-action 'self'";

/// Where this version's code lives, e.g. "/v0.2.17/".
const PREFIX: &str = concat!("/v", env!("CARGO_PKG_VERSION"), "/");

/// Files that change with each version (loaded from `PREFIX`).
fn code(name: &str) -> Option<(&'static str, &'static [u8])> {
    Some(match name {
        "app.js" => ("text/javascript; charset=utf-8", include_bytes!("../web/app.js")),
        "player.js" => ("text/javascript; charset=utf-8", include_bytes!("../web/player.js")),
        "install.js" => ("text/javascript; charset=utf-8", include_bytes!("../web/install.js")),
        "admin.js" => ("text/javascript; charset=utf-8", include_bytes!("../web/admin.js")),
        "app.css" => ("text/css; charset=utf-8", include_bytes!("../web/app.css")),
        "i18n/en.json" => ("application/json", include_bytes!("../web/i18n/en.json")),
        "i18n/vi.json" => ("application/json", include_bytes!("../web/i18n/vi.json")),
        _ => return None,
    })
}

fn respond(ctype: &str, body: Vec<u8>, cache: &str) -> Response {
    Response::new(200, ctype, body)
        .with("Cache-Control", cache)
        .with("Content-Security-Policy", CSP)
        .with("X-Frame-Options", "DENY")
}

pub fn asset(path: &str) -> Option<Response> {
    // This version's code: the URL changes with every version, so it can be kept for good.
    if let Some((ctype, body)) = path.strip_prefix(PREFIX).and_then(code) {
        return Some(respond(ctype, body.to_vec(), "public, max-age=31536000, immutable"));
    }
    let (ctype, body): (&str, Vec<u8>) = match path {
        "/" | "/index.html" => {
            let page = include_str!("../web/index.html")
                .replace("\"/app.css\"", &format!("\"{PREFIX}app.css\""))
                .replace("\"/app.js\"", &format!("\"{PREFIX}app.js\""));
            ("text/html; charset=utf-8", page.into_bytes())
        }
        "/manifest.webmanifest" => ("application/manifest+json", include_bytes!("../web/manifest.webmanifest").to_vec()),
        "/icon.svg" => ("image/svg+xml", include_bytes!("../web/icon.svg").to_vec()),
        "/icon-192.png" => ("image/png", include_bytes!("../web/icon-192.png").to_vec()),
        "/icon-512.png" => ("image/png", include_bytes!("../web/icon-512.png").to_vec()),
        // Unversioned code paths, for a page loaded from an older version.
        p => {
            let (ctype, body) = code(p.strip_prefix('/')?)?;
            (ctype, body.to_vec())
        }
    };
    Some(respond(ctype, body, "no-cache"))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn page_points_at_this_version() {
        let page = String::from_utf8(asset("/").unwrap().body).unwrap();
        assert!(page.contains(&format!("src=\"{PREFIX}app.js\"")));
        assert!(page.contains(&format!("href=\"{PREFIX}app.css\"")));
        assert!(asset(&format!("{PREFIX}i18n/vi.json")).is_some());
        assert!(asset(&format!("{PREFIX}admin.js")).is_some());
        assert!(asset("/v0.0.1/admin.js").is_none());
        assert!(asset("/admin.js").is_some());
    }
}
