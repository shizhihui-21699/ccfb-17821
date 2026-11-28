//! 本地时间转换:用显式时区参数,彻底绕开 libc `localtime(3)`。
//!
//! libc 的 `localtime`/`mktime` 内部读 `TZ` 环境变量并缓存,正是
//! 线上段错误的另一半来源。这里改用 chrono-tz(自带时区数据库,
//! 纯 Rust、无环境变量读写),时区由调用方从配置快照里传入。

use chrono::{DateTime, TimeZone, Utc};
use chrono_tz::Tz;

/// 把 UTC 时间戳(秒)按 `tz` 格式化为本地时间字符串。
/// `tz` 来自调用方持有的 `AppConfig` 快照——同一次处理内时区不变。
pub fn format_local(unix_secs: i64, tz: Tz) -> String {
    let utc: DateTime<Utc> = Utc
        .timestamp_opt(unix_secs, 0)
        .single()
        .expect("valid unix timestamp");
    utc.with_timezone(&tz).format("%Y-%m-%d %H:%M:%S %Z").to_string()
}

/// 解析时区名;非法名字返回 `None`,调用方应拒绝该配置而不是
/// 静默回退(回退到 UTC 会把观测数据打上错误的时间戳)。
pub fn parse_tz(name: &str) -> Option<Tz> {
    name.parse::<Tz>().ok()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn converts_with_explicit_tz() {
        // 2024-01-01 00:00:00 UTC
        let ts = 1_704_067_200;
        assert_eq!(format_local(ts, Tz::UTC), "2024-01-01 00:00:00 UTC");
        assert_eq!(
            format_local(ts, Tz::Asia__Shanghai),
            "2024-01-01 08:00:00 CST"
        );
    }

    #[test]
    fn rejects_bad_tz_name() {
        assert!(parse_tz("Asia/Shanghai").is_some());
        assert!(parse_tz("Mars/Olympus").is_none());
    }
}
