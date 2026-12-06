use serde::Deserialize;

#[derive(Clone, Copy, Deserialize)]
#[serde(rename_all = "snake_case")]
pub(super) enum Kind {
    Duration,
    DataSize,
    Date,
    Instant,
    Version,
}

impl Kind {
    pub fn unit(self) -> &'static str {
        match self {
            Self::Duration => "ns",
            Self::DataSize => "bytes",
            Self::Date => "calendar_date",
            Self::Instant => "utc",
            Self::Version => "semver",
        }
    }

    pub fn normalize(self, value: &str) -> Option<String> {
        match self {
            Self::Duration | Self::DataSize => {
                let split = value.find(|ch: char| !ch.is_ascii_digit() && ch != '.')?;
                let (number, unit) = value.split_at(split);
                let (whole, fraction) = number.split_once('.').unwrap_or((number, ""));
                let whole: u64 = whole.parse().ok()?;
                if fraction.len() > 9 || number.ends_with('.') {
                    return None;
                }
                let fractional = if fraction.is_empty() {
                    0
                } else {
                    fraction.parse::<u32>().ok()?
                };
                let scale = 10_i128.pow(fraction.len() as u32);
                let multiplier = match (self, unit.trim()) {
                    (Self::Duration, "ns" | "nanosecond" | "nanoseconds" | "纳秒") => 1,
                    (
                        Self::Duration,
                        "µs" | "μs" | "us" | "microsecond" | "microseconds" | "微秒",
                    ) => 1_000,
                    (Self::Duration, "ms" | "millisecond" | "milliseconds" | "毫秒") => 1_000_000,
                    (Self::Duration, "s" | "sec" | "second" | "seconds" | "秒") => 1_000_000_000,
                    (Self::Duration, "min" | "minute" | "minutes" | "分钟") => 60_000_000_000,
                    (Self::Duration, "h" | "hour" | "hours" | "小时") => 3_600_000_000_000,
                    (Self::Duration, "d" | "day" | "days" | "天" | "日") => 86_400_000_000_000,
                    (Self::Duration, "wk" | "week" | "weeks" | "周") => 604_800_000_000_000,
                    (Self::DataSize, "B" | "byte" | "bytes" | "字节") => 1,
                    (Self::DataSize, "kB" | "KB") => 1_000,
                    (Self::DataSize, "MB") => 1_000_000,
                    (Self::DataSize, "GB") => 1_000_000_000,
                    (Self::DataSize, "TB") => 1_000_000_000_000,
                    (Self::DataSize, "KiB") => 1 << 10,
                    (Self::DataSize, "MiB") => 1 << 20,
                    (Self::DataSize, "GiB") => 1 << 30,
                    (Self::DataSize, "TiB") => 1_u64 << 40,
                    _ => return None,
                };
                let total = (i128::from(whole) * scale + i128::from(fractional))
                    .checked_mul(i128::from(multiplier))?;
                (total % scale == 0).then(|| (total / scale).to_string())
            }
            Self::Date
                if value.len() == 10
                    && value.as_bytes()[4] == b'-'
                    && value.as_bytes()[7] == b'-' =>
            {
                let date: jiff::civil::Date = value.parse().ok()?;
                (date.to_string() == value).then(|| date.to_string())
            }
            Self::Date => None,
            Self::Instant => {
                let (date, time) = value.split_once('T')?;
                if Self::Date.normalize(date).is_none()
                    || !(time.ends_with('Z') || time.contains('+') || time.contains('-'))
                    || !time
                        .bytes()
                        .all(|ch| ch.is_ascii_digit() || b":.+-Z".contains(&ch))
                {
                    return None;
                }
                value
                    .parse::<jiff::Timestamp>()
                    .ok()
                    .map(|timestamp| timestamp.to_string())
            }
            Self::Version => {
                let version = value.strip_prefix('v').unwrap_or(value);
                let (release, build) = version.split_once('+').unwrap_or((version, ""));
                let (core, pre) = release.split_once('-').unwrap_or((release, ""));
                let parts = core.split('.');
                if parts.clone().count() != 3
                    || !parts.clone().all(|part| integer(part))
                    || version.contains('+') && !identifiers(build, false)
                    || release.contains('-') && !identifiers(pre, true)
                {
                    return None;
                }
                Some(version.to_owned())
            }
        }
    }
}

fn integer(text: &str) -> bool {
    !text.is_empty()
        && text.bytes().all(|ch| ch.is_ascii_digit())
        && (text.len() == 1 || !text.starts_with('0'))
}

fn identifiers(text: &str, prerelease: bool) -> bool {
    text.split('.').all(|id| {
        !id.is_empty()
            && id
                .bytes()
                .all(|ch| ch.is_ascii_alphanumeric() || ch == b'-')
            && (!prerelease || !id.bytes().all(|ch| ch.is_ascii_digit()) || integer(id))
    })
}
