/// Formats a byte count using binary units, e.g. `1.5 GB`.
pub fn format_bytes(bytes: f64) -> String {
    const UNITS: [&str; 7] = ["B", "KB", "MB", "GB", "TB", "PB", "EB"];
    let mut value = bytes.max(0.0);
    let mut unit = 0usize;
    while value >= 1024.0 && unit < UNITS.len() - 1 {
        value /= 1024.0;
        unit += 1;
    }
    if unit == 0 {
        format!("{:.0} {}", value, UNITS[unit])
    } else {
        format!("{:.1} {}", value, UNITS[unit])
    }
}

/// Formats a byte rate (bytes per second), e.g. `1.2 MB/s`.
pub fn format_rate(bytes_per_second: f64) -> String {
    format!("{}/s", format_bytes(bytes_per_second))
}

/// Formats a percentage with one decimal, e.g. `37.5%`.
pub fn format_percent(value: f64) -> String {
    format!("{:.1}%", value.clamp(0.0, 100.0))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn formats_small_byte_counts_without_decimals() {
        assert_eq!(format_bytes(0.0), "0 B");
        assert_eq!(format_bytes(512.0), "512 B");
    }

    #[test]
    fn scales_through_binary_units() {
        assert_eq!(format_bytes(1024.0), "1.0 KB");
        assert_eq!(format_bytes(1536.0), "1.5 KB");
        assert_eq!(format_bytes(1024.0 * 1024.0 * 2.5), "2.5 MB");
        assert_eq!(format_bytes(1024.0f64.powi(4)), "1.0 TB");
    }

    #[test]
    fn caps_at_exabytes() {
        let huge = 1024.0f64.powi(9);
        let formatted = format_bytes(huge);
        assert!(formatted.ends_with(" EB"), "unexpected: {}", formatted);
    }

    #[test]
    fn negative_input_is_clamped() {
        assert_eq!(format_bytes(-5.0), "0 B");
    }

    #[test]
    fn rate_appends_suffix() {
        assert_eq!(format_rate(2048.0), "2.0 KB/s");
    }

    #[test]
    fn percent_clamps_and_formats() {
        assert_eq!(format_percent(37.55), "37.5%");
        assert_eq!(format_percent(-1.0), "0.0%");
        assert_eq!(format_percent(120.0), "100.0%");
    }
}
