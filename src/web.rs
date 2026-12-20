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

/// Files that change with each version (loaded from `PREFIX`), each with its gzip copy made by build.rs.
fn code(name: &str) -> Option<(&'static str, &'static [u8], &'static [u8])> {
    macro_rules! file {
        ($ctype:expr, $name:literal) => {
            (
                $ctype,
                include_bytes!(concat!("../web/", $name)),
                include_bytes!(concat!(env!("OUT_DIR"), "/web/", $name, ".gz")),
            )
        };
    }
    const JS: &str = "text/javascript; charset=utf-8";
    Some(match name {
        "app.js" => file!(JS, "app.js"),
        "player.js" => file!(JS, "player.js"),
        "install.js" => file!(JS, "install.js"),
        "admin.js" => file!(JS, "admin.js"),
        "app.css" => file!("text/css; charset=utf-8", "app.css"),
        "i18n/en.json" => file!("application/json", "i18n/en.json"),
        "i18n/vi.json" => file!("application/json", "i18n/vi.json"),
        _ => return None,
    })
}

/// Whether an Accept-Encoding header allows gzip (and does not refuse it with `q=0`).
pub fn accepts_gzip(accept_encoding: Option<&str>) -> bool {
    accept_encoding.is_some_and(|v| {
        v.split(',').any(|part| {
            let mut it = part.split(';');
            let coding = it.next().unwrap_or("").trim();
            let refused = it.any(|p| p.trim().strip_prefix("q=").and_then(|q| q.trim().parse::<f32>().ok()) == Some(0.0));
            (coding.eq_ignore_ascii_case("gzip") || coding == "*") && !refused
        })
    })
}

/// A code file, gzipped when the browser accepts it.
fn code_response(ctype: &str, raw: &[u8], gz: &[u8], gzip: bool, cache: &str) -> Response {
    let res = if gzip {
        respond(ctype, gz.to_vec(), cache).with("Content-Encoding", "gzip")
    } else {
        respond(ctype, raw.to_vec(), cache)
    };
    res.with("Vary", "Accept-Encoding")
}

fn respond(ctype: &str, body: Vec<u8>, cache: &str) -> Response {
    Response::new(200, ctype, body)
        .with("Cache-Control", cache)
        .with("Content-Security-Policy", CSP)
        .with("X-Frame-Options", "DENY")
}

/// The web file at `path`, if any; `gzip`: the browser accepts gzip (see `accepts_gzip`).
pub fn asset(path: &str, gzip: bool) -> Option<Response> {
    // This version's code: the URL changes with every version, so it can be kept for good.
    if let Some((ctype, raw, gz)) = path.strip_prefix(PREFIX).and_then(code) {
        return Some(code_response(ctype, raw, gz, gzip, "public, max-age=31536000, immutable"));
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
            let (ctype, raw, gz) = code(p.strip_prefix('/')?)?;
            return Some(code_response(ctype, raw, gz, gzip, "no-cache"));
        }
    };
    Some(respond(ctype, body, "no-cache"))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn page_points_at_this_version() {
        let page = String::from_utf8(asset("/", false).unwrap().body).unwrap();
        assert!(page.contains(&format!("src=\"{PREFIX}app.js\"")));
        assert!(page.contains(&format!("href=\"{PREFIX}app.css\"")));
        assert!(asset(&format!("{PREFIX}i18n/vi.json"), false).is_some());
        assert!(asset(&format!("{PREFIX}admin.js"), false).is_some());
        assert!(asset("/v0.0.1/admin.js", false).is_none());
        assert!(asset("/admin.js", false).is_some());
    }

    fn header<'a>(r: &'a Response, name: &str) -> Option<&'a str> {
        r.headers.iter().find(|(k, _)| k == name).map(|(_, v)| v.as_str())
    }

    #[test]
    fn code_is_gzipped_when_accepted() {
        use std::io::Read;
        for name in ["app.js", "player.js", "install.js", "admin.js", "app.css", "i18n/en.json", "i18n/vi.json"] {
            let plain = asset(&format!("{PREFIX}{name}"), false).unwrap();
            assert_eq!(header(&plain, "Content-Encoding"), None);
            assert_eq!(header(&plain, "Vary"), Some("Accept-Encoding"));
            let gz = asset(&format!("{PREFIX}{name}"), true).unwrap();
            assert_eq!(header(&gz, "Content-Encoding"), Some("gzip"));
            assert!(gz.body.len() < plain.body.len() / 2, "{name}: {} -> {}", plain.body.len(), gz.body.len());
            let mut back = Vec::new();
            flate2::read::GzDecoder::new(&gz.body[..]).read_to_end(&mut back).unwrap();
            assert_eq!(back, plain.body, "{name}");
        }
        // unversioned fallback too; the page and icons stay plain
        assert_eq!(header(&asset("/app.js", true).unwrap(), "Content-Encoding"), Some("gzip"));
        assert_eq!(header(&asset("/", true).unwrap(), "Content-Encoding"), None);
        assert_eq!(header(&asset("/icon-192.png", true).unwrap(), "Content-Encoding"), None);
    }

    #[test]
    fn accept_encoding() {
        assert!(accepts_gzip(Some("gzip, deflate, br, zstd")));
        assert!(accepts_gzip(Some("br;q=1.0, GZIP;q=0.5")));
        assert!(accepts_gzip(Some("*")));
        assert!(!accepts_gzip(None));
        assert!(!accepts_gzip(Some("identity")));
        assert!(!accepts_gzip(Some("br, gzip;q=0")));
        assert!(!accepts_gzip(Some("x-gzip-like")));
    }
}
