//! Calendar arithmetic in the proleptic Gregorian calendar, after Howard
//! Hinnant's `days_from_civil` and `civil_from_days`: RFC 3339 times as
//! transcripts and git write them, and UTC dates for labels.

/// A moment as a calendar date and time of day.
pub(crate) struct Civil {
    pub year: i64,
    /// 1 to 12.
    pub month: i64,
    pub day: i64,
    pub hour: i64,
    pub minute: i64,
    pub second: i64,
}

pub(crate) fn utc_civil(unix_seconds: i64) -> Civil {
    let days = unix_seconds.div_euclid(86_400);
    let second_of_day = unix_seconds.rem_euclid(86_400);
    let shifted = days + 719_468;
    let era = shifted.div_euclid(146_097);
    let day_of_era = shifted.rem_euclid(146_097);
    let year_of_era =
        (day_of_era - day_of_era / 1_460 + day_of_era / 36_524 - day_of_era / 146_096) / 365;
    let day_of_year = day_of_era - (365 * year_of_era + year_of_era / 4 - year_of_era / 100);
    let month_index = (5 * day_of_year + 2) / 153;
    let day = day_of_year - (153 * month_index + 2) / 5 + 1;
    let month = if month_index < 10 {
        month_index + 3
    } else {
        month_index - 9
    };

    Civil {
        year: year_of_era + era * 400 + i64::from(month <= 2),
        month,
        day,
        hour: second_of_day / 3_600,
        minute: second_of_day % 3_600 / 60,
        second: second_of_day % 60,
    }
}

/// `12 Mar 10:42` in UTC.
pub(crate) fn utc_day_minute(unix_seconds: i64) -> String {
    const MONTHS: [&str; 12] = [
        "Jan", "Feb", "Mar", "Apr", "May", "Jun", "Jul", "Aug", "Sep", "Oct", "Nov", "Dec",
    ];
    let at = utc_civil(unix_seconds);

    format!(
        "{} {} {:02}:{:02}",
        at.day,
        MONTHS[(at.month - 1) as usize],
        at.hour,
        at.minute
    )
}

/// An RFC 3339 time in Unix milliseconds. A time without a zone names no
/// instant; digits past milliseconds are dropped.
pub(crate) fn rfc3339_millis(time: &str) -> Option<i64> {
    let digits = |text: Option<&str>| -> Option<i64> {
        let text = text?;

        text.bytes()
            .all(|b| b.is_ascii_digit())
            .then(|| text.parse().ok())
            .flatten()
    };
    let bytes = time.as_bytes();

    if !matches!(
        bytes.get(..17)?,
        [
            _,
            _,
            _,
            _,
            b'-',
            _,
            _,
            b'-',
            _,
            _,
            b'T' | b't' | b' ',
            _,
            _,
            b':',
            _,
            _,
            b':'
        ]
    ) {
        return None;
    }

    let (month, day) = (digits(time.get(5..7))?, digits(time.get(8..10))?);
    let (hour, minute, second) = (
        digits(time.get(11..13))?,
        digits(time.get(14..16))?,
        digits(time.get(17..19))?,
    );

    if !(1..=12).contains(&month)
        || !(1..=31).contains(&day)
        || hour > 23
        || minute > 59
        || second > 60
    {
        return None;
    }

    let mut zone = time.get(19..)?;
    let mut millis = 0;

    if let Some(fraction) = zone.strip_prefix('.') {
        let length = fraction.bytes().take_while(u8::is_ascii_digit).count();

        if length == 0 {
            return None;
        }

        for (place, digit) in fraction
            .bytes()
            .take(3)
            .take_while(u8::is_ascii_digit)
            .enumerate()
        {
            millis += i64::from(digit - b'0') * [100, 10, 1][place];
        }

        zone = &fraction[length..];
    }

    let offset_minutes = match zone.as_bytes() {
        [b'Z' | b'z'] => 0,
        [sign @ (b'+' | b'-'), _, _, b':', _, _] => {
            let minutes = digits(zone.get(1..3))? * 60 + digits(zone.get(4..6))?;
            if *sign == b'+' { minutes } else { -minutes }
        }
        _ => return None,
    };
    let days = days_from_civil(digits(time.get(..4))?, month, day);
    let minutes = days * 24 * 60 + hour * 60 + minute - offset_minutes;
    Some((minutes * 60 + second) * 1000 + millis)
}

/// Days since 1970-01-01.
fn days_from_civil(year: i64, month: i64, day: i64) -> i64 {
    let year = if month <= 2 { year - 1 } else { year };
    let era = year.div_euclid(400);
    let year_of_era = year - era * 400;
    let day_of_year = (153 * ((month + 9) % 12) + 2) / 5 + day - 1;
    let day_of_era = year_of_era * 365 + year_of_era / 4 - year_of_era / 100 + day_of_year;
    era * 146_097 + day_of_era - 719_468
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_utc_date_written_in_rfc_3339_reads_back_as_the_same_instant() {
        // Seeded xorshift over years 0001 to 9999, leap days included.
        let mut state: u64 = 0x9e37_79b9_7f4a_7c15;

        for _ in 0..10_000 {
            state ^= state << 13;
            state ^= state >> 7;
            state ^= state << 17;
            let seconds = (state % 315_537_897_600) as i64 - 62_135_596_800;
            let at = utc_civil(seconds);
            let written = format!(
                "{:04}-{:02}-{:02}T{:02}:{:02}:{:02}.250+02:30",
                at.year, at.month, at.day, at.hour, at.minute, at.second
            );

            assert_eq!(
                rfc3339_millis(&written),
                Some((seconds - 9_000) * 1000 + 250),
                "{written}"
            );
        }
    }

    #[test]
    fn a_time_without_a_zone_or_out_of_range_names_no_instant() {
        for time in [
            "2026-01-01T00:00:00",
            "2026-13-01T00:00:00Z",
            "2026-01-01T24:00:00Z",
            "2026-01-01T00:00:00.Z",
            "2026-01-01T00:00:00+0200",
            "２026-01-01T00:00:00Z",
        ] {
            assert_eq!(rfc3339_millis(time), None, "{time}");
        }
    }
}
