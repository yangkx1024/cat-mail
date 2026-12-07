//! Shared formatting for message metadata (sizes, dates, names, and subjects) across
//! frontends.
//!
//! Callers escape or style the returned text.

use catmail_types::Address;

/// Formats a byte count using powers of 1024 (for example, `512 B`, `1.5 KB`, `12.3 MB`).
pub fn size(bytes: u64) -> String {
    const UNITS: [&str; 4] = ["KB", "MB", "GB", "TB"];
    if bytes < 1024 {
        return format!("{bytes} B");
    }
    let mut value = bytes as f64 / 1024.0;
    let mut unit = 0;
    while value >= 1024.0 && unit < UNITS.len() - 1 {
        value /= 1024.0;
        unit += 1;
    }
    format!("{value:.1} {}", UNITS[unit])
}

/// Formats a Unix timestamp as a local date (`2026-10-19 14:05`), or returns an empty
/// string if `timestamp` is `None` or invalid.
pub fn date(timestamp: Option<i64>) -> String {
    local_date(timestamp).unwrap_or_default()
}

/// Formats a Unix timestamp as a local date (`2026-10-19 14:05`), returning `None` when
/// `timestamp` is `None` or invalid.
pub(crate) fn local_date(timestamp: Option<i64>) -> Option<String> {
    let timestamp = jiff::Timestamp::from_second(timestamp?).ok()?;
    Some(
        timestamp
            .to_zoned_datetime(jiff::tz::TimeZone::system())
            .strftime("%Y-%m-%d %H:%M")
            .to_string(),
    )
}

/// Returns the address's display name, or its email address when no display name is set.
pub fn name(address: &Address) -> &str {
    address.name.as_deref().unwrap_or(&address.email)
}

/// Joins the display names (falling back to email addresses) with `, `, such as `Bob, Carol`.
pub fn names<'a>(list: impl IntoIterator<Item = &'a Address>) -> String {
    list.into_iter().map(name).collect::<Vec<_>>().join(", ")
}

/// Formats each address as `Name <a@example.com>` and joins them with `, `.
pub fn addresses(list: &[Address]) -> String {
    list.iter()
        .map(Address::to_string)
        .collect::<Vec<_>>()
        .join(", ")
}

/// Returns the first sender's display name (or email address) for message list rows.
pub fn sender(from: &[Address]) -> &str {
    from.first().map(name).unwrap_or_default()
}

/// Returns the trimmed subject, or `(no subject)` when missing or blank.
pub fn subject(subject: Option<&str>) -> &str {
    match subject.map(str::trim) {
        Some(subject) if !subject.is_empty() => subject,
        _ => "(no subject)",
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sizes() {
        assert_eq!(size(0), "0 B");
        assert_eq!(size(512), "512 B");
        assert_eq!(size(1536), "1.5 KB");
        assert_eq!(size(3 * 1024 * 1024), "3.0 MB");
    }

    #[test]
    fn names_and_addresses() {
        let list = [
            Address {
                name: Some("张三".into()),
                email: "zhang@example.com".into(),
            },
            Address {
                name: None,
                email: "b@example.com".into(),
            },
        ];
        assert_eq!(addresses(&list), "张三 <zhang@example.com>, b@example.com");
        assert_eq!(names(&list), "张三, b@example.com");
        assert_eq!(sender(&list), "张三");
        assert_eq!(sender(&list[1..]), "b@example.com");
        assert_eq!(sender(&[]), "");
    }

    #[test]
    fn subjects() {
        assert_eq!(subject(Some(" Hi ")), "Hi");
        assert_eq!(subject(Some("  ")), "(no subject)");
        assert_eq!(subject(None), "(no subject)");
    }

    #[test]
    fn dates() {
        assert_eq!(date(None), "");
        assert_eq!(date(Some(0)).len(), "1970-01-01 00:00".len());
    }
}
