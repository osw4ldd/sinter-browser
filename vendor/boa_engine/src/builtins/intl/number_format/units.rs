//! The words around a number with a unit.
//!
//! ICU4X names only the units of time among the sanctioned ones. The others come
//! from the table below: CLDR's international symbols, which every locale can fall back to, and
//! the long names of English, German and Turkish.

use fixed_decimal::Decimal;
use icu_experimental::{
    dimension::units::{
        categorized_formatter::{CategorizedFormatter, CategorizedUnitsFormatterPreferences},
        options::{UnitsFormatterOptions, Width},
    },
    measure::category::{CategorizedMeasureUnit, Duration, MeasureUnitCategory},
};
use icu_locale::Locale;
use writeable::Writeable;

use super::UnitDisplay;

/// `(unit, symbol, English short, English singular, English plural, German, Turkish)`
type Row = [&'static str; 7];

#[rustfmt::skip]
const UNITS: &[Row] = &[
    ["acre", "ac", "ac", "acre", "acres", "Acres", "akre"],
    ["bit", "bit", "bit", "bit", "bits", "Bit", "bit"],
    ["byte", "B", "byte", "byte", "bytes", "Byte", "bayt"],
    ["celsius", "°C", "°C", "degree Celsius", "degrees Celsius", "Grad Celsius", "santigrat derece"],
    ["centimeter", "cm", "cm", "centimeter", "centimeters", "Zentimeter", "santimetre"],
    ["day", "d", "days", "day", "days", "Tage", "gün"],
    ["degree", "°", "deg", "degree", "degrees", "Grad", "derece"],
    ["fahrenheit", "°F", "°F", "degree Fahrenheit", "degrees Fahrenheit", "Grad Fahrenheit", "fahrenhayt derece"],
    ["fluid-ounce", "fl oz", "fl oz", "fluid ounce", "fluid ounces", "Flüssigunzen", "sıvı ons"],
    ["foot", "ft", "ft", "foot", "feet", "Fuß", "fit"],
    ["gallon", "gal", "gal", "gallon", "gallons", "Gallonen", "galon"],
    ["gigabit", "Gb", "Gb", "gigabit", "gigabits", "Gigabit", "gigabit"],
    ["gigabyte", "GB", "GB", "gigabyte", "gigabytes", "Gigabyte", "gigabayt"],
    ["gram", "g", "g", "gram", "grams", "Gramm", "gram"],
    ["hectare", "ha", "ha", "hectare", "hectares", "Hektar", "hektar"],
    ["hour", "h", "hr", "hour", "hours", "Stunden", "saat"],
    ["inch", "in", "in", "inch", "inches", "Zoll", "inç"],
    ["kilobit", "kb", "kb", "kilobit", "kilobits", "Kilobit", "kilobit"],
    ["kilobyte", "kB", "kB", "kilobyte", "kilobytes", "Kilobyte", "kilobayt"],
    ["kilogram", "kg", "kg", "kilogram", "kilograms", "Kilogramm", "kilogram"],
    ["kilometer", "km", "km", "kilometer", "kilometers", "Kilometer", "kilometre"],
    ["liter", "L", "L", "liter", "liters", "Liter", "litre"],
    ["megabit", "Mb", "Mb", "megabit", "megabits", "Megabit", "megabit"],
    ["megabyte", "MB", "MB", "megabyte", "megabytes", "Megabyte", "megabayt"],
    ["meter", "m", "m", "meter", "meters", "Meter", "metre"],
    ["microsecond", "μs", "μs", "microsecond", "microseconds", "Mikrosekunden", "mikrosaniye"],
    ["mile", "mi", "mi", "mile", "miles", "Meilen", "mil"],
    ["mile-scandinavian", "smi", "smi", "mile-scandinavian", "miles-scandinavian", "skandinavische Meilen", "İskandinav mili"],
    ["milliliter", "mL", "mL", "milliliter", "milliliters", "Milliliter", "mililitre"],
    ["millimeter", "mm", "mm", "millimeter", "millimeters", "Millimeter", "milimetre"],
    ["millisecond", "ms", "ms", "millisecond", "milliseconds", "Millisekunden", "milisaniye"],
    ["minute", "min", "min", "minute", "minutes", "Minuten", "dakika"],
    ["month", "m", "mths", "month", "months", "Monate", "ay"],
    ["nanosecond", "ns", "ns", "nanosecond", "nanoseconds", "Nanosekunden", "nanosaniye"],
    ["ounce", "oz", "oz", "ounce", "ounces", "Unzen", "ons"],
    ["percent", "%", "%", "percent", "percent", "Prozent", "yüzde"],
    ["petabyte", "PB", "PB", "petabyte", "petabytes", "Petabyte", "petabayt"],
    ["pound", "lb", "lb", "pound", "pounds", "Pfund", "libre"],
    ["second", "s", "sec", "second", "seconds", "Sekunden", "saniye"],
    ["stone", "st", "st", "stone", "stones", "Stones", "stone"],
    ["terabit", "Tb", "Tb", "terabit", "terabits", "Terabit", "terabit"],
    ["terabyte", "TB", "TB", "terabyte", "terabytes", "Terabyte", "terabayt"],
    ["week", "w", "wks", "week", "weeks", "Wochen", "hafta"],
    ["yard", "yd", "yd", "yard", "yards", "Yards", "yard"],
    ["year", "y", "yrs", "year", "years", "Jahre", "yıl"],
];

/// The text before and after `number` for a unit such as `byte` or `kilometer-per-hour`.
///
/// `value` is the rounded number, which plural forms depend on; `written` is it without a sign,
/// as `Intl.NumberFormat` writes it by default.
pub(super) fn around(
    locale: &Locale,
    unit: &str,
    display: UnitDisplay,
    value: &Decimal,
    written: &str,
) -> (String, String) {
    if let Some(text) = icu_text(locale, unit, display, value)
        && let Some((before, after)) = text.split_once(written)
    {
        // The sign is part of the number, which is written separately.
        let before = before.trim_end_matches(['-', '+', '\u{2212}']);
        return (before.to_owned(), after.to_owned());
    }

    let language = locale.id.language.as_str();
    let (unit, per) = match unit.split_once("-per-") {
        Some((unit, per)) => (unit, Some(per)),
        None => (unit, None),
    };
    let row = |name: &str| UNITS.iter().find(|row| row[0] == name);
    // The unit was checked against the sanctioned list, which the table covers.
    let Some(&[name, symbol, en_short, one, other, german, turkish]) = row(unit) else {
        return (String::new(), format!(" {unit}"));
    };
    let mut plain = value.clone();
    plain.set_sign(fixed_decimal::Sign::None);
    let singular = plain.to_string() == "1";
    let speed = |per| per == Some("hour") && matches!(name, "kilometer" | "mile");

    if display == UnitDisplay::Long && matches!(language, "en" | "de" | "tr") {
        let word = match language {
            "en" if singular => one,
            "en" => other,
            "de" => german,
            _ => turkish,
        };
        if language == "tr" {
            return match per {
                Some("hour") => ("saatte ".to_owned(), format!(" {word}")),
                Some(per) => (
                    String::new(),
                    format!(" {word}/{}", row(per).map_or(per, |r| r[1])),
                ),
                None if name == "percent" => ("yüzde ".to_owned(), String::new()),
                None => (String::new(), format!(" {word}")),
            };
        }
        let per = per.and_then(row).map_or_else(String::new, |r| {
            if language == "en" {
                format!(" per {}", r[3])
            } else if r[0] == "hour" {
                " pro Stunde".to_owned()
            } else {
                format!(" pro {}", r[1])
            }
        });
        return (String::new(), format!(" {word}{per}"));
    }

    let narrow = display == UnitDisplay::Narrow;
    let mut text = match language {
        "en" if narrow => match name {
            "foot" => "′",
            "inch" => "″",
            "pound" => "#",
            "fahrenheit" => "°",
            "byte" => "B",
            "degree" => "°",
            _ => en_short,
        },
        "en" => en_short,
        _ => symbol,
    }
    .to_owned();
    if speed(per) {
        if name == "mile" && language == "en" {
            "mph".clone_into(&mut text);
        } else {
            let hour = if language == "tr" { "sa" } else { "h" };
            text = format!("{symbol}/{hour}");
        }
    } else if let Some(per) = per {
        text = format!("{text}/{}", row(per).map_or(per, |r| r[1]));
    }
    let tight = matches!(name, "percent" | "celsius" | "fahrenheit" | "degree") && text != "deg";
    if (language == "en" && (narrow || tight)) || name == "percent" {
        if language == "tr" && name == "percent" {
            return (text, String::new());
        }
        let space = if language == "de" { "\u{a0}" } else { "" };
        return (String::new(), format!("{space}{text}"));
    }
    (String::new(), format!(" {text}"))
}

fn icu_text(locale: &Locale, unit: &str, display: UnitDisplay, value: &Decimal) -> Option<String> {
    fn format<C: MeasureUnitCategory>(
        locale: &Locale,
        unit: CategorizedMeasureUnit<C>,
        display: UnitDisplay,
        value: &Decimal,
    ) -> Option<String>
    where
        icu_experimental::provider::Baked: icu_provider::DataProvider<C::DataMarkerCore>,
    {
        let width = match display {
            UnitDisplay::Long => Width::Long,
            UnitDisplay::Short => Width::Short,
            UnitDisplay::Narrow => Width::Narrow,
        };
        let formatter = CategorizedFormatter::try_new_core(
            CategorizedUnitsFormatterPreferences::from(locale),
            unit,
            UnitsFormatterOptions::from(width),
        )
        .ok()?;
        Some(
            formatter
                .format_fixed_decimal(value)
                .write_to_string()
                .into_owned(),
        )
    }

    match unit {
        "nanosecond" => format(locale, Duration::nanosecond(), display, value),
        "microsecond" => format(locale, Duration::microsecond(), display, value),
        "millisecond" => format(locale, Duration::millisecond(), display, value),
        "second" => format(locale, Duration::second(), display, value),
        "minute" => format(locale, Duration::minute(), display, value),
        "hour" => format(locale, Duration::hour(), display, value),
        "day" => format(locale, Duration::day(), display, value),
        "week" => format(locale, Duration::week(), display, value),
        "month" => format(locale, Duration::month(), display, value),
        "year" => format(locale, Duration::year(), display, value),
        _ => None,
    }
}
