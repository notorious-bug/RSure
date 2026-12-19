//! Content type identification, as Active Storage does through Marcel: the file's own bytes decide
//! when they are recognised, otherwise the type the client declared, otherwise the extension.

/// The stored content type of an upload.
pub fn identify(bytes: &[u8], filename: &str, declared: Option<&str>) -> String {
    if let Some(from_bytes) = from_magic(bytes) {
        return from_bytes.to_string();
    }
    if let Some(declared) = declared.map(normalise).filter(|d| !d.is_empty()) {
        return declared;
    }
    from_extension(filename)
        .unwrap_or("application/octet-stream")
        .to_string()
}

fn normalise(declared: &str) -> String {
    declared
        .split(';')
        .next()
        .unwrap_or_default()
        .trim()
        .to_ascii_lowercase()
}

/// The formats Sure accepts for attachments, recognised by their first bytes.
fn from_magic(bytes: &[u8]) -> Option<&'static str> {
    if bytes.starts_with(&[0xFF, 0xD8, 0xFF]) {
        Some("image/jpeg")
    } else if bytes.starts_with(&[0x89, b'P', b'N', b'G', 0x0D, 0x0A, 0x1A, 0x0A]) {
        Some("image/png")
    } else if bytes.starts_with(b"GIF87a") || bytes.starts_with(b"GIF89a") {
        Some("image/gif")
    } else if bytes.len() >= 12 && &bytes[0..4] == b"RIFF" && &bytes[8..12] == b"WEBP" {
        Some("image/webp")
    } else if bytes.starts_with(b"%PDF-") {
        Some("application/pdf")
    } else {
        None
    }
}

fn from_extension(filename: &str) -> Option<&'static str> {
    let extension = filename.rsplit_once('.')?.1.to_ascii_lowercase();
    match extension.as_str() {
        "jpg" | "jpeg" => Some("image/jpeg"),
        "png" => Some("image/png"),
        "gif" => Some("image/gif"),
        "webp" => Some("image/webp"),
        "pdf" => Some("application/pdf"),
        "txt" => Some("text/plain"),
        _ => None,
    }
}
