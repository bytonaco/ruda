//! Hand-rolled number, date-order and list formatting for the three
//! locales (no ICU4X, no OS formatters). Numbers plug into Fluent through
//! [`fluent_number`]. The Share timer is `h:mm:ss` in every locale and
//! needs none of this.

use super::Locale;
use fluent_bundle::FluentValue;

/// Per-locale separators.
struct Table {
    decimal: char,
    group: char,
    /// Fewest integer digits that get grouped: Spanish writes 1234 but
    /// 12.345.
    min_group_digits: usize,
}

fn table(locale: Locale) -> Table {
    match locale {
        Locale::En => Table {
            decimal: '.',
            group: ',',
            min_group_digits: 4,
        },
        Locale::Es => Table {
            decimal: ',',
            group: '.',
            min_group_digits: 5,
        },
        Locale::PtBr => Table {
            decimal: ',',
            group: '.',
            min_group_digits: 4,
        },
    }
}

/// A plain decimal such as `-1234.5` (digits, one optional `.`, optional
/// leading `-`) written the way `locale` writes it.
pub fn decimal(plain: &str, locale: Locale) -> String {
    let t = table(locale);
    let (sign, rest) = match plain.strip_prefix('-') {
        Some(rest) => ("-", rest),
        None => ("", plain),
    };
    let (int, frac) = match rest.split_once('.') {
        Some((int, frac)) => (int, Some(frac)),
        None => (rest, None),
    };
    let mut out = String::from(sign);
    if int.len() >= t.min_group_digits {
        for (i, digit) in int.chars().enumerate() {
            if i > 0 && (int.len() - i) % 3 == 0 {
                out.push(t.group);
            }
            out.push(digit);
        }
    } else {
        out.push_str(int);
    }
    if let Some(frac) = frac {
        out.push(t.decimal);
        out.push_str(frac);
    }
    out
}

pub fn integer(n: i64, locale: Locale) -> String {
    decimal(&n.to_string(), locale)
}

/// A calendar date in the locale's order: `M/D/YYYY` in English,
/// `D/M/YYYY` in Spanish and Brazilian Portuguese.
pub fn date(year: u32, month: u32, day: u32, locale: Locale) -> String {
    match locale {
        Locale::En => format!("{month}/{day}/{year}"),
        Locale::Es | Locale::PtBr => format!("{day}/{month}/{year}"),
    }
}

/// "Ana, Bruno and Carla": the locale's separator and conjunction.
pub fn list<S: AsRef<str>>(items: &[S], locale: Locale) -> String {
    match items {
        [] => String::new(),
        [one] => one.as_ref().to_string(),
        [first, last] => {
            let and = conjunction(last.as_ref(), locale);
            format!("{} {and} {}", first.as_ref(), last.as_ref())
        }
        [init @ .., last] => {
            let head: Vec<&str> = init.iter().map(AsRef::as_ref).collect();
            let and = conjunction(last.as_ref(), locale);
            // English keeps the serial comma; Spanish and Portuguese do not.
            let comma = if locale == Locale::En { "," } else { "" };
            format!("{}{comma} {and} {}", head.join(", "), last.as_ref())
        }
    }
}

fn conjunction(next: &str, locale: Locale) -> &'static str {
    match locale {
        Locale::En => "and",
        Locale::PtBr => "e",
        // "y" becomes "e" before an i- sound ("Ana e Ignacio").
        Locale::Es => {
            let lower = next.trim_start().to_lowercase();
            let i_sound = lower.starts_with(['i', 'í'])
                || (lower.starts_with("hi")
                    && !lower.starts_with("hie")
                    && !lower.starts_with("hia"));
            if i_sound { "e" } else { "y" }
        }
    }
}

/// Fluent's number formatter: separators of the active locale. Anything
/// that is not a number is left to Fluent.
pub fn fluent_number<M>(value: &FluentValue, _memoizer: &M) -> Option<String> {
    let FluentValue::Number(number) = value else {
        return None;
    };
    let mut plain = number.value.to_string();
    if plain.contains(['e', 'E']) || !number.value.is_finite() {
        return None;
    }
    if let Some(min) = number.options.minimum_fraction_digits {
        let have = plain.split_once('.').map_or(0, |(_, f)| f.len());
        if have < min {
            if have == 0 {
                plain.push('.');
            }
            plain.push_str(&"0".repeat(min - have));
        }
    }
    if !number.options.use_grouping {
        // `useGrouping=false`: separators only.
        let t = table(super::current());
        return Some(plain.replace('.', &t.decimal.to_string()));
    }
    Some(decimal(&plain, super::current()))
}
