//! Display formatting (sizes, dates, durations).

const UNITS: [&str; 5] = ["B", "KB", "MB", "GB", "TB"];

/// "812 B", "3.4 MB", "120 GB".
pub fn size(n: i64) -> String {
    if n < 1024 {
        return format!("{n} B");
    }
    let mut v = n as f64;
    let mut i = 0;
    while v >= 1024.0 && i < UNITS.len() - 1 {
        v /= 1024.0;
        i += 1;
    }
    if v < 10.0 {
        format!("{v:.1} {}", UNITS[i])
    } else {
        format!("{} {}", v.round() as i64, UNITS[i])
    }
}

/// `m:ss` or `h:mm:ss`.
pub fn duration_ms(ms: f64) -> String {
    let t = (ms / 1000.0).round().max(0.0) as u64;
    let (h, m, s) = (t / 3600, (t % 3600) / 60, t % 60);
    if h > 0 {
        format!("{h}:{m:02}:{s:02}")
    } else {
        format!("{m}:{s:02}")
    }
}

pub fn duration_s(s: f64) -> String {
    duration_ms(s * 1000.0)
}

/// Locale date + time ("Dec 7, 2026, 3:04 PM"); empty for 0.
pub fn date(ms: i64) -> String {
    crate::platform::format_date(ms)
}

/// "12,345".
pub fn count(n: u64) -> String {
    let s = n.to_string();
    let mut out = String::with_capacity(s.len() + s.len() / 3);
    for (i, c) in s.chars().enumerate() {
        if i > 0 && (s.len() - i) % 3 == 0 {
            out.push(',');
        }
        out.push(c);
    }
    out
}

/// "1 item" / "3 items".
pub fn plural(n: u64, one: &str, many: &str) -> String {
    format!("{} {}", count(n), if n == 1 { one } else { many })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sizes() {
        assert_eq!(size(812), "812 B");
        assert_eq!(size(3 * 1024 * 1024 + 400 * 1024), "3.4 MB");
        assert_eq!(size(120 * 1024 * 1024 * 1024), "120 GB");
    }

    #[test]
    fn durations() {
        assert_eq!(duration_ms(65_000.0), "1:05");
        assert_eq!(duration_ms(3_725_000.0), "1:02:05");
    }

    #[test]
    fn counts() {
        assert_eq!(count(12345), "12,345");
        assert_eq!(count(999), "999");
        assert_eq!(count(1_000_000), "1,000,000");
    }
}
