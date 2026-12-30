//! Reading the RFC 3339 timestamps that agents write to their files and services report.

use jiff::Timestamp;

/// The Unix time of an RFC 3339 timestamp in milliseconds, or `None` if `raw` is not one. It is
/// negative before 1970. Other ISO 8601 forms are read too, as long as they have an offset.
pub(crate) fn rfc3339_ms(raw: &str) -> Option<i64> {
    raw.parse::<Timestamp>().ok().map(Timestamp::as_millisecond)
}

#[cfg(test)]
mod tests {
    use super::*;
    use rstest::rstest;

    /// 2026-12-10T06:26:57Z.
    const SECONDS: i64 = 1_796_884_017_000;

    #[rstest]
    #[case::utc("2026-12-10T06:26:57Z", SECONDS)]
    #[case::lower_case("2026-12-10t06:26:57z", SECONDS)]
    #[case::space("2026-12-10 06:26:57Z", SECONDS)]
    #[case::positive_offset("2026-12-10T11:56:57+05:30", SECONDS)]
    #[case::negative_offset("2026-12-09T22:26:57-08:00", SECONDS)]
    #[case::unknown_local_offset("2026-12-10T06:26:57-00:00", SECONDS)]
    #[case::tenths("2026-12-10T06:26:57.6Z", SECONDS + 600)]
    #[case::milliseconds("2026-12-10T06:26:57.681Z", SECONDS + 681)]
    #[case::microseconds_are_cut_off("2026-12-10T06:26:57.681999Z", SECONDS + 681)]
    #[case::nanoseconds_are_cut_off("2026-12-10T06:26:57.681999999+00:00", SECONDS + 681)]
    #[case::iso_8601_offset("2026-12-10T06:26:57+0000", SECONDS)]
    #[case::leap_day("2028-02-29T00:00:00Z", 1_835_395_200_000)]
    #[case::epoch("1970-01-01T00:00:00Z", 0)]
    #[case::before_the_epoch("1969-12-31T23:59:59Z", -1_000)]
    #[case::go_zero_time("0001-01-01T00:00:00Z", -62_135_596_800_000)]
    #[case::last_day("9999-12-30T00:00:00Z", 253_402_128_000_000)]
    fn reads_rfc3339(#[case] raw: &str, #[case] expected: i64) {
        assert_eq!(rfc3339_ms(raw), Some(expected));
    }

    #[rstest]
    #[case::empty("")]
    #[case::words("not-a-time")]
    #[case::date("2026-12-10")]
    #[case::no_offset("2026-12-10T06:26:57")]
    #[case::unix_time("1796884017")]
    #[case::month_13("2026-13-10T06:26:57Z")]
    #[case::no_such_day("2026-02-29T06:26:57Z")]
    #[case::hour_24("2026-12-10T24:00:00Z")]
    #[case::minute_60("2026-12-10T06:60:00Z")]
    #[case::offset_too_large("2026-12-10T06:26:57+99:00")]
    #[case::empty_fraction("2026-12-10T06:26:57.Z")]
    #[case::trailing_text("2026-12-10T06:26:57Z and more")]
    #[case::go_string("2026-12-10 06:26:57.681 +0000 UTC")]
    #[case::not_ascii("２０２６-12-10T06:26:57Z")]
    fn refuses_anything_else(#[case] raw: &str) {
        assert_eq!(rfc3339_ms(raw), None);
    }
}
