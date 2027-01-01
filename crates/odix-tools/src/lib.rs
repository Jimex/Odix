pub mod anchors;
pub mod convert;
pub mod export;
pub mod links;
pub mod mdxfast;
pub mod merge;
pub mod odix_source;
pub mod plain;
pub mod resources;
pub mod sortcheck;
pub mod source_text;
pub mod templates;
pub mod toc;
pub mod user_data;
pub mod views;

pub use odix_build::{job, TempFile};

/// "YYYY-MM-DDTHH:MM:SSZ" for the current time, without a date crate.
pub fn now_iso8601() -> String {
    iso8601(std::time::SystemTime::now())
}

/// A time as [`now_iso8601`] writes it.
pub fn iso8601(t: std::time::SystemTime) -> String {
    let secs = t
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_secs() as i64)
        .unwrap_or(0);
    let days = secs.div_euclid(86400);
    let rem = secs.rem_euclid(86400);
    // Howard Hinnant's civil_from_days.
    let z = days + 719468;
    let era = z.div_euclid(146097);
    let doe = z - era * 146097;
    let yoe = (doe - doe / 1460 + doe / 36524 - doe / 146096) / 365;
    let y = yoe + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = doy - (153 * mp + 2) / 5 + 1;
    let m = if mp < 10 { mp + 3 } else { mp - 9 };
    let y = if m <= 2 { y + 1 } else { y };
    format!("{y:04}-{m:02}-{d:02}T{:02}:{:02}:{:02}Z", rem / 3600, rem % 3600 / 60, rem % 60)
}
