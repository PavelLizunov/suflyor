// Exercise the patched framework API through the actual host dependency graph.
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]
use i_slint_core::date_time::{format_date, month_day_count, month_offset, parse_date};

#[test]
fn leap_centuries_and_invalid_inputs() {
    for (year, days) in [(1900, 28), (2000, 29), (2024, 29), (2100, 28), (0, 29)] {
        assert_eq!(month_day_count(2, year), Some(days));
    }
    assert_eq!(month_day_count(12, 9999), Some(31));
    for month in [0, 13, 256, u32::MAX] {
        assert_eq!(month_day_count(month, 2024), None);
        assert_eq!(month_offset(month, 2024), 0);
    }
    for year in [i32::MIN, i32::MAX] {
        assert_eq!(month_day_count(1, year), None);
    }
    assert_eq!(format_date("%F", 29, 2, 1900).as_str(), "");
    assert_eq!(parse_date("1900-02-29", "%F"), None);
    assert_eq!(parse_date("2024-02-30", "%F"), None);
}
#[test]
fn sunday_based_offsets() {
    assert_eq!(month_offset(11, 2026), 0);
    assert_eq!(month_offset(6, 2026), 1);
    assert_eq!(month_offset(8, 2026), 6);
}
#[test]
fn legacy_format_aliases_and_literals() {
    for (format, expected) in [
        ("%F", "2024-07-09"),
        ("%x", "07/09/24"),
        ("%D", "07/09/24"),
        ("%%D %D", "%D 07/09/24"),
        ("%v", " 9-Jul-2024"),
        ("%%x %d/%m/%Y", "%x 09/07/2024"),
        ("%-d/%-m/%Y", "9/7/2024"),
        ("%a %A %b %B", "Tue Tuesday Jul July"),
        ("%j %u %w %U %W", "191 2 2 27 28"),
    ] {
        assert_eq!(
            format_date(format, 9, 7, 2024).as_str(),
            expected,
            "{format}"
        );
    }
    assert_eq!(format_date("%C %y %Y", 1, 1, 1).as_str(), "00 01 0001");
    assert_eq!(format_date("%G-W%V-%u", 1, 1, 2021).as_str(), "2020-W53-5");
    assert_eq!(format_date("%Y %y %C", 1, 1, -1).as_str(), "-0001 99 I5");
    assert_eq!(
        format_date("%x %v", 1, 1, -1).as_str(),
        "01/01/99  1-Jan--0001"
    );
    assert_eq!(format_date("%G %g", 1, 1, 0).as_str(), "-0001 99");
    assert_eq!(format_date("%", 1, 1, 2024).as_str(), "");
}
#[test]
fn parsing_aliases_iso_weeks_ordinals_and_legacy_year_window() {
    for (text, format, expected) in [
        ("2024-02-29", "%F", [29, 2, 2024]),
        ("02/29/24", "%x", [29, 2, 2024]),
        ("29-Feb-2024", "%v", [29, 2, 2024]),
        ("2020-W53-5", "%G-W%V-%u", [1, 1, 2021]),
        ("2024-060", "%Y-%j", [29, 2, 2024]),
        ("01/01/69", "%x", [1, 1, 2069]),
        ("01/01/69", "%D", [1, 1, 2069]),
        ("01/01/70", "%x", [1, 1, 1970]),
        ("Tue 01/01/69", "%a %x", [1, 1, 2069]),
    ] {
        assert_eq!(
            parse_date(text, format),
            Some(expected),
            "{text} / {format}"
        );
    }
    assert_eq!(parse_date("Monday 2024-02-29", "%A %F"), None);
    assert_eq!(parse_date("2024-02-29 trailing", "%F"), None);
    assert_eq!(parse_date("whatever", "%"), None);
}

#[test]
fn redundant_or_ambiguous_date_fields_are_rejected() {
    for (text, format) in [
        ("1969-01-01 69", "%F %y"),
        ("2069-01-01 69", "%F %y"),
        ("0005-01-01 05", "%F %y"),
        ("2024-01-01 69", "%F %y"),
        ("-0001-01-01 99", "%F %y"),
        ("69 2069-01-01", "%y %F"),
        ("20 24-01-01", "%C %y-%m-%d"),
        ("20-01-01", "%C-%m-%d"),
        ("2024-01-01 2025", "%F %Y"),
        ("2024-01-01 02", "%F %m"),
        ("2024-01-01 002", "%F %j"),
    ] {
        assert_eq!(parse_date(text, format), None, "{text} / {format}");
    }
}
