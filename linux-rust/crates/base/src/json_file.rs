//! Reading of JSON files that a person may have edited.

/// The bytes without a leading UTF-8 byte order mark (EF BB BF). Some editors write the mark, serde_json
/// refuses it, the Windows program's reader skips it, so the same file must work here.
pub fn text(bytes: &[u8]) -> &[u8] {
    bytes.strip_prefix(b"\xEF\xBB\xBF").unwrap_or(bytes)
}
