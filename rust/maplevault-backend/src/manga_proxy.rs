use base64::{engine::general_purpose::URL_SAFE_NO_PAD, Engine as _};
use hmac::{Hmac, Mac};
use sha2::Sha256;
use std::time::{SystemTime, UNIX_EPOCH};
use subtle::ConstantTimeEq;
use url::Url;

type HmacSha256 = Hmac<Sha256>;

pub const PROXY_TTL_MS: u64 = 12 * 60 * 60 * 1000;
pub const MAX_URL_LENGTH: usize = 4096;
pub const MAX_PROXY_IMAGE_BYTES: usize = 20 * 1024 * 1024;

/// If `raw` is a signed `/manga/online/page-proxy` URL, extracts and validates the original upstream HTTPS URL
/// so SQLite always stores clean permanent URLs rather than expiring localhost proxy links.
pub fn extract_original_url_from_proxy(raw: &str) -> String {
    if !raw.contains("/manga/online/page-proxy") {
        return raw.to_string();
    }
    let parsed = Url::parse(raw)
        .or_else(|_| Url::parse(&format!("http://localhost{raw}")))
        .ok();
    if let Some(u) = parsed {
        let mut provider: Option<String> = None;
        let mut encoded: Option<String> = None;
        for (k, v) in u.query_pairs() {
            if k == "provider" {
                provider = Some(v.into_owned());
            } else if k == "url" {
                encoded = Some(v.into_owned());
            }
        }
        if let Some(enc) = encoded {
            if let Ok(bytes) = URL_SAFE_NO_PAD.decode(enc.as_bytes()) {
                if let Ok(decoded) = String::from_utf8(bytes) {
                    if let Some(p) = provider.as_deref() {
                        if let Some(safe) = validate_manga_page_url(p, &decoded) {
                            return safe;
                        }
                    } else if decoded.starts_with("https://") {
                        return decoded;
                    }
                }
            }
        }
    }
    raw.to_string()
}

fn is_allowed_host(provider_id: &str, host: &str) -> bool {
    let h = host.to_ascii_lowercase();
    match provider_id {
        "mangadex" => h == "uploads.mangadex.org" || h.ends_with(".mangadex.network"),
        "zonatmo" => h == "zonatmo.org" || h.ends_with(".zonatmo.org"),
        "shademanga" => h == "cdn.shademanga.com",
        _ => false,
    }
}

/// Mirrors `validateMangaPageUrl` in `app/backend/src/manga/mangaPageProxy.ts`.
pub fn validate_manga_page_url(provider_id: &str, value: &str) -> Option<String> {
    if value.is_empty() || value.len() > MAX_URL_LENGTH {
        return None;
    }
    let mut parsed = Url::parse(value).ok()?;
    let host = parsed.host_str()?.to_ascii_lowercase();
    if parsed.scheme() != "https"
        || !is_allowed_host(provider_id, &host)
        || !parsed.username().is_empty()
        || parsed.password().is_some()
    {
        return None;
    }
    parsed.set_fragment(None);
    Some(parsed.to_string())
}

fn sign_payload(secret: &str, payload: &str) -> String {
    let mut mac = HmacSha256::new_from_slice(secret.as_bytes()).expect("HMAC accepts any key len");
    mac.update(payload.as_bytes());
    URL_SAFE_NO_PAD.encode(mac.finalize().into_bytes())
}

fn now_ms() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_millis() as u64
}

pub fn create_manga_page_proxy_path(
    provider_id: &str,
    page_url: &str,
    secret: &str,
) -> Option<String> {
    create_manga_page_proxy_path_at(provider_id, page_url, secret, now_ms() + PROXY_TTL_MS)
}

pub fn create_manga_page_proxy_path_at(
    provider_id: &str,
    page_url: &str,
    secret: &str,
    expires_ms: u64,
) -> Option<String> {
    let safe_url = validate_manga_page_url(provider_id, page_url)?;
    let encoded_url = URL_SAFE_NO_PAD.encode(safe_url.as_bytes());
    let payload = format!("{provider_id}.{encoded_url}.{expires_ms}");
    let sig = sign_payload(secret, &payload);
    Some(format!(
        "/manga/online/page-proxy?provider={provider_id}&url={encoded_url}&exp={expires_ms}&sig={sig}"
    ))
}

/// Mirrors `verifyMangaPageProxy` in `app/backend/src/manga/mangaPageProxy.ts`.
pub fn verify_manga_page_proxy(
    provider_id: &str,
    encoded_url: &str,
    expires_value: &str,
    signature: &str,
    secret: &str,
) -> Option<String> {
    verify_manga_page_proxy_at(provider_id, encoded_url, expires_value, signature, secret, now_ms())
}

pub fn verify_manga_page_proxy_at(
    provider_id: &str,
    encoded_url: &str,
    expires_value: &str,
    signature: &str,
    secret: &str,
    current_ms: u64,
) -> Option<String> {
    let expires: u64 = expires_value.parse().ok()?;
    if expires < current_ms {
        return None;
    }
    let decoded_bytes = URL_SAFE_NO_PAD.decode(encoded_url.as_bytes()).ok()?;
    let safe_url = String::from_utf8(decoded_bytes).ok()?;
    let payload = format!("{provider_id}.{encoded_url}.{expires}");
    let expected = sign_payload(secret, &payload);

    let a = expected.as_bytes();
    let b = signature.as_bytes();
    if a.len() != b.len() || !bool::from(a.ct_eq(b)) {
        return None;
    }
    validate_manga_page_url(provider_id, &safe_url)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn validates_allowed_hosts_and_rejects_ssrf() {
        assert!(validate_manga_page_url("mangadex", "https://uploads.mangadex.org/data/1.jpg").is_some());
        assert!(validate_manga_page_url("mangadex", "https://s1.mangadex.network/data/1.jpg").is_some());
        assert!(validate_manga_page_url("zonatmo", "https://img.zonatmo.org/a.webp").is_some());
        assert!(validate_manga_page_url("shademanga", "https://cdn.shademanga.com/p1.png").is_some());

        // Reject HTTP, credentials, wrong provider, localhost
        assert!(validate_manga_page_url("mangadex", "http://uploads.mangadex.org/data/1.jpg").is_none());
        assert!(validate_manga_page_url("mangadex", "https://user:pass@uploads.mangadex.org/a.jpg").is_none());
        assert!(validate_manga_page_url("mangadex", "https://127.0.0.1/secret").is_none());
        assert!(validate_manga_page_url("shademanga", "https://evil.shademanga.com/p.png").is_none());
    }

    #[test]
    fn sign_and_verify_roundtrip_and_tamper_rejection() {
        let secret = "test-shared-token-abcdef";
        let url = "https://uploads.mangadex.org/data/abc/1.png#frag";
        let path = create_manga_page_proxy_path_at("mangadex", url, secret, 1_000_000).unwrap();
        let parsed = Url::parse(&format!("http://localhost{path}")).unwrap();
        let q: std::collections::HashMap<_, _> = parsed.query_pairs().collect();

        let verified = verify_manga_page_proxy_at(
            &q["provider"],
            &q["url"],
            &q["exp"],
            &q["sig"],
            secret,
            999_999,
        );
        assert_eq!(
            verified.as_deref(),
            Some("https://uploads.mangadex.org/data/abc/1.png")
        );

        // Expired
        assert!(verify_manga_page_proxy_at(&q["provider"], &q["url"], &q["exp"], &q["sig"], secret, 1_000_001).is_none());
        // Wrong secret
        assert!(verify_manga_page_proxy_at(&q["provider"], &q["url"], &q["exp"], &q["sig"], "wrong", 999_999).is_none());
        // Wrong provider
        assert!(verify_manga_page_proxy_at("zonatmo", &q["provider"], &q["exp"], &q["sig"], secret, 999_999).is_none());

        // Extract clean original URL from proxy path
        assert_eq!(extract_original_url_from_proxy(&format!("http://127.0.0.1:5000{path}")), "https://uploads.mangadex.org/data/abc/1.png");
        assert_eq!(extract_original_url_from_proxy("https://uploads.mangadex.org/covers/a/b.jpg"), "https://uploads.mangadex.org/covers/a/b.jpg");
    }
}
