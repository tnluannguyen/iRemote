use reqwest::StatusCode;

/// Normalize a user-supplied Control Plane URL (trim whitespace, strip trailing slashes,
/// auto-prepend `https://` when scheme is omitted for a domain).
pub fn normalize_server_url(raw: &str) -> Option<String> {
    let trimmed = raw.trim().trim_end_matches('/');
    if trimmed.is_empty() || trimmed.contains(char::is_whitespace) {
        return None;
    }
    if trimmed
        .get(..8)
        .is_some_and(|s| s.eq_ignore_ascii_case("https://"))
    {
        let rest = &trimmed[8..];
        if rest.is_empty() {
            return None;
        }
        return Some(format!("https://{rest}"));
    }
    if trimmed
        .get(..7)
        .is_some_and(|s| s.eq_ignore_ascii_case("http://"))
    {
        let rest = &trimmed[7..];
        if rest.is_empty() {
            return None;
        }
        return Some(format!("http://{rest}"));
    }
    if trimmed.contains("://") {
        return None;
    }
    Some(format!("https://{trimmed}"))
}

/// Build the ordered failover list: `[Primary, Backup #1, Backup #2, ...]`,
/// deduplicated case-insensitively while preserving priority order.
/// Returns an empty list when no server URL has been configured by the user.
pub fn build_server_candidates(primary_url: &str, backups: &[String]) -> Vec<String> {
    let mut list = Vec::new();
    let mut push_unique = |raw: &str| {
        if let Some(norm) = normalize_server_url(raw) {
            if !list
                .iter()
                .any(|existing: &String| existing.eq_ignore_ascii_case(&norm))
            {
                list.push(norm);
            }
        }
    };

    if let Some(primary) = normalize_server_url(primary_url) {
        push_unique(&primary);
    }

    for b in backups {
        push_unique(b);
    }
    list
}

/// True when an HTTP status code indicates server/origin unavailability (5xx including Cloudflare 520..530)
/// and the client/host should fail over to the next backup server.
pub fn should_failover_status(status: StatusCode) -> bool {
    status.is_server_error() || (520..=530).contains(&status.as_u16())
}

/// Detect whether the user typed a direct IP/hostname target (e.g. `192.168.1.100`, `100.64.0.5`,
/// `MY-LAPTOP`, `myhost.local`) instead of a 9-digit Device ID.
pub fn is_direct_host_target(raw: &str) -> bool {
    let t = raw.trim();
    if t.is_empty() {
        return false;
    }
    if t.parse::<std::net::IpAddr>().is_ok() {
        return true;
    }
    // 9 digits (with optional spaces/dashes) is a Device ID, not a direct host target.
    let digits_only: String = t.chars().filter(|c| c.is_ascii_digit()).collect();
    let only_id_chars = t
        .chars()
        .all(|c| c.is_ascii_digit() || c == ' ' || c == '-');
    if only_id_chars && digits_only.len() == 9 {
        return false;
    }
    // Hostname / mDNS / IP:port
    t.contains('.') || t.contains(':') || t.chars().any(|c| c.is_ascii_alphabetic())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn candidates_preserve_order_and_deduplicate() {
        let list = build_server_candidates(
            "https://relay.example.com/",
            &[
                "https://backup.example.com/".to_string(),
                "HTTPS://RELAY.EXAMPLE.COM".to_string(),
                "HTTPS://backup3.example.com/".to_string(),
                "backup2.example.com".to_string(),
            ],
        );
        assert_eq!(
            list,
            vec![
                "https://relay.example.com",
                "https://backup.example.com",
                "https://backup3.example.com",
                "https://backup2.example.com",
            ]
        );
    }

    #[test]
    fn empty_config_returns_no_candidates() {
        let list = build_server_candidates("", &[]);
        assert!(list.is_empty());
    }

    #[test]
    fn direct_host_target_detection() {
        assert!(!is_direct_host_target("123 456 789"));
        assert!(!is_direct_host_target("123456789"));
        assert!(is_direct_host_target("192.168.1.130"));
        assert!(is_direct_host_target("100.64.0.5"));
        assert!(is_direct_host_target("MY-LAPTOP"));
        assert!(is_direct_host_target("desktop.local"));
    }
}
