use std::path::{Path, PathBuf};
use url::Url;

pub const MAX_EXTERNAL_URL_LEN: usize = 4096;

/// All 28 dangerous extensions from `app/desktop/electron/preload.ts`.
pub const DANGEROUS_EXTENSIONS: &[&str] = &[
    ".exe", ".bat", ".cmd", ".sh", ".ps1", ".psm1", ".psd1", ".vbs", ".vbe", ".js", ".jse",
    ".wsf", ".wsh", ".msi", ".msc", ".reg", ".hta", ".cpl", ".scr", ".inf", ".pif", ".lnk",
    ".com", ".app", ".dmg", ".deb", ".rpm", ".run",
];

/// Validates that an external URL is strictly `http:` or `https:` without embedded credentials.
pub fn is_safe_external_url(raw: &str) -> Option<String> {
    let trimmed = raw.trim();
    if trimmed.is_empty() || trimmed.len() > MAX_EXTERNAL_URL_LEN {
        return None;
    }
    let parsed = Url::parse(trimmed).ok()?;
    if !matches!(parsed.scheme(), "http" | "https")
        || !parsed.username().is_empty()
        || parsed.password().is_some()
    {
        return None;
    }
    Some(parsed.to_string())
}

/// Checks that a file path does not end with a known executable/script extension.
pub fn is_safe_file_extension(file_path: &str) -> bool {
    let lower = file_path.trim().to_ascii_lowercase();
    !lower.is_empty() && !DANGEROUS_EXTENSIONS.iter().any(|ext| lower.ends_with(ext))
}

/// Authoritative Rust-side local path validation closing Electron `S8` arbitrary-path risk.
/// Rejects relative paths, dangerous extensions, path traversal, and targets outside `allowed_roots`.
pub fn validate_safe_local_path(raw_path: &str, allowed_roots: &[PathBuf]) -> Result<PathBuf, String> {
    let trimmed = raw_path.trim();
    if trimmed.is_empty() {
        return Err("Ruta de archivo vacía.".to_string());
    }
    if !is_safe_file_extension(trimmed) {
        return Err("Extensión de archivo no permitida por seguridad.".to_string());
    }
    let target = Path::new(trimmed);
    if !target.is_absolute() {
        return Err("La ruta debe ser absoluta.".to_string());
    }
    if allowed_roots.is_empty() {
        return Err("No hay directorios permitidos configurados.".to_string());
    }

    let canon_target = target
        .canonicalize()
        .map_err(|_| "La ruta solicitada no existe o no es accesible.".to_string())?;

    for root in allowed_roots {
        if let Ok(canon_root) = root.canonicalize() {
            if canon_target.starts_with(&canon_root) {
                return Ok(canon_target);
            }
        }
    }

    Err("La ruta está fuera de los directorios permitidos de MapleVault.".to_string())
}
