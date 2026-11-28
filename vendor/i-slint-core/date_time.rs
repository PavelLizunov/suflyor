// Copyright © SixtyFPS GmbH <info@slint.dev>
// SPDX-License-Identifier: GPL-3.0-only OR LicenseRef-Slint-Royalty-free-2.0 OR LicenseRef-Slint-Software-3.0

use crate::SharedString;
use alloc::string::String;
use jiff::{civil::Date, fmt::strtime::BrokenDownTime};

pub fn use_24_hour_format() -> bool {
    true
}

fn date_from_ymd(day: u32, month: u32, year: i32) -> Option<Date> {
    Date::new(
        i16::try_from(year).ok()?,
        i8::try_from(month).ok()?,
        i8::try_from(day).ok()?,
    )
    .ok()
}

/// Returns the number of days in a given month.
pub fn month_day_count(month: u32, year: i32) -> Option<i32> {
    date_from_ymd(1, month, year).map(|date| i32::from(date.days_in_month()))
}

pub fn month_offset(month: u32, year: i32) -> i32 {
    date_from_ymd(1, month, year)
        .map_or(0, |date| i32::from(date.weekday().to_sunday_zero_offset()))
}

// Keep Slint's existing non-localized Chrono aliases and century padding.
// Escaped percent signs must remain escaped, including an immediately following alias.
fn compatible_format(format: &str, date: Option<Date>) -> String {
    let mut out = String::with_capacity(format.len());
    let mut chars = format.chars();
    while let Some(ch) = chars.next() {
        if ch != '%' {
            out.push(ch);
            continue;
        }
        match chars.next() {
            Some('%') => out.push_str("%%"),
            Some('x' | 'D') => out.push_str(&compatible_format("%m/%d/%y", date)),
            Some('F') => out.push_str(&compatible_format("%Y-%m-%d", date)),
            Some('v') => out.push_str(&compatible_format("%e-%b-%Y", date)),
            Some('Y') if date.is_some_and(|d| d.year() < 0) => out.push_str("%05Y"),
            Some('G') if date.is_some_and(|d| d.iso_week_date().year() < 0) => out.push_str("%05G"),
            Some('y') if date.is_some_and(|d| d.year() < 0) => {
                if let Some(date) = date {
                    out.push_str(&alloc::format!("{:02}", date.year().rem_euclid(100)));
                }
            }
            Some('g') if date.is_some_and(|d| d.iso_week_date().year() < 0) => {
                if let Some(date) = date {
                    out.push_str(&alloc::format!(
                        "{:02}",
                        date.iso_week_date().year().rem_euclid(100)
                    ));
                }
            }
            Some('C') if date.is_some_and(|d| d.year() < 0) => {
                // Chrono's legacy century formatter casts to u8 before writing two digits.
                // Retain its bytes for existing format strings, even for BCE dates.
                if let Some(date) = date {
                    let century = date.year().div_euclid(100) as u8;
                    out.push(char::from(b'0' + century / 10));
                    out.push(char::from(b'0' + century % 10));
                }
            }
            Some('C') => out.push_str("%02C"),
            Some(ch) => {
                out.push('%');
                out.push(ch);
            }
            None => out.push('%'),
        }
    }
    out
}

fn has_directive(format: &str, wanted: char) -> bool {
    let mut chars = format.chars();
    while let Some(ch) = chars.next() {
        if ch != '%' {
            continue;
        }
        while let Some(ch) = chars.next() {
            if ch == wanted {
                return true;
            }
            if !(ch.is_ascii_digit() || matches!(ch, '-' | '_' | '^' | '#' | '.' | ':')) {
                break;
            }
        }
    }
    false
}

pub fn format_date(format: &str, day: u32, month: u32, year: i32) -> SharedString {
    let Some(date) = date_from_ymd(day, month, year) else {
        return SharedString::default();
    };
    match BrokenDownTime::from(date).to_string(compatible_format(format, Some(date))) {
        Ok(text) => SharedString::from(text.as_str()),
        Err(_) => SharedString::default(),
    }
}

// BrokenDownTime stores one value per field: repeated directives can overwrite
// each other. Accept one representation per field instead of silently returning
// a different date for a redundant or inconsistent format.
fn unambiguous_date_fields(format: &str) -> bool {
    let mut fields = 0u8;
    let mut chars = format.chars();
    while let Some(ch) = chars.next() {
        if ch != '%' {
            continue;
        }
        let Some(mut ch) = chars.next() else {
            return false;
        };
        if ch == '%' {
            continue;
        }
        while ch.is_ascii_digit() || matches!(ch, '-' | '_' | '^' | '#' | '.' | ':') {
            let Some(next) = chars.next() else {
                return false;
            };
            ch = next;
        }
        let bit = match ch {
            'Y' | 'y' | 'G' | 'g' => 1,
            'C' => return false, // A century is not a complete year.
            'm' | 'b' | 'h' | 'B' => 2,
            'd' | 'e' => 4,
            'a' | 'A' | 'u' | 'w' => 8,
            'j' => 16,
            'U' | 'W' | 'V' => 32,
            _ => 0,
        };
        if fields & bit != 0 {
            return false;
        }
        fields |= bit;
    }
    // Month/day, ordinal day and week number are alternate date representations.
    !(fields & 16 != 0 && fields & (2 | 4 | 32) != 0 || fields & 32 != 0 && fields & (2 | 4) != 0)
}

pub fn parse_date(date: &str, format: &str) -> Option<[i32; 3]> {
    let format = compatible_format(format, None);
    if !unambiguous_date_fields(&format) {
        return None;
    }
    let mut parsed = BrokenDownTime::parse(&format, date).ok()?;
    // Chrono's two-digit-year window ends at 2069; POSIX/Jiff ends at 2068.
    // Correct the fields before date/weekday consistency is validated.
    if has_directive(&format, 'y')
        && !has_directive(&format, 'Y')
        && !has_directive(&format, 'C')
        && parsed.year() == Some(1969)
    {
        parsed.set_year(Some(2069)).ok()?;
    }
    if has_directive(&format, 'g')
        && !has_directive(&format, 'G')
        && parsed.iso_week_year() == Some(1969)
    {
        parsed.set_iso_week_year(Some(2069)).ok()?;
    }
    let date = parsed.to_date().ok()?;
    Some([
        i32::from(date.day()),
        i32::from(date.month()),
        i32::from(date.year()),
    ])
}

#[cfg(feature = "std")]
pub fn date_now() -> [i32; 3] {
    // Jiff also supplies the JavaScript clock for Slint's existing web target.
    let date = jiff::ZonedDateTime::now().date();
    [
        i32::from(date.day()),
        i32::from(date.month()),
        i32::from(date.year()),
    ]
}

#[cfg(not(feature = "std"))]
pub fn date_now() -> [i32; 3] {
    [-1, -1, -1]
}

#[cfg(feature = "ffi")]
mod ffi {
    #![allow(unsafe_code)]

    use super::*;

    #[unsafe(no_mangle)]
    pub extern "C" fn slint_date_time_use_24_hour_format() -> bool {
        use_24_hour_format()
    }

    #[unsafe(no_mangle)]
    pub extern "C" fn slint_date_time_month_day_count(month: u32, year: i32) -> i32 {
        month_day_count(month, year).unwrap_or(0)
    }

    #[unsafe(no_mangle)]
    pub extern "C" fn slint_date_time_month_offset(month: u32, year: i32) -> i32 {
        month_offset(month, year)
    }

    #[unsafe(no_mangle)]
    pub extern "C" fn slint_date_time_format_date(
        format: &SharedString,
        day: u32,
        month: u32,
        year: i32,
        out: &mut SharedString,
    ) {
        *out = format_date(format, day, month, year)
    }

    #[unsafe(no_mangle)]
    pub extern "C" fn slint_date_time_date_now(d: &mut i32, m: &mut i32, y: &mut i32) {
        [*d, *m, *y] = date_now();
    }

    #[unsafe(no_mangle)]
    pub extern "C" fn slint_date_time_parse_date(
        date: &SharedString,
        format: &SharedString,
        d: &mut i32,
        m: &mut i32,
        y: &mut i32,
    ) -> bool {
        if let Some(x) = parse_date(date, format) {
            [*d, *m, *y] = x;
            true
        } else {
            false
        }
    }
}
