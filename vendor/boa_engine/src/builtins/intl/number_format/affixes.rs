//! The text around the digits of percentages and amounts of money.

use fixed_decimal::Decimal;
use writeable::Writeable;

use crate::builtins::intl::parts::{TypedPart, push};

/// Prefix and suffix for positive and negative numbers.
///
/// They are taken from ICU4X's formatting of 1 and -1, so that the number between them can be
/// formatted with the digit and grouping options of the page.
#[derive(Debug, Default)]
pub(crate) struct Affixes {
    positive: (String, String),
    negative: (String, String),
    /// Fraction digits ICU4X gave the number, which for money are the currency's own.
    pub(super) fraction_digits: u8,
}

impl Affixes {
    /// `format` formats a number with the pattern wanted.
    pub(super) fn new(mut format: impl FnMut(&Decimal) -> String) -> Option<Self> {
        let split = |text: String| {
            let start = text.find(char::is_numeric)?;
            let end = text.rfind(char::is_numeric)?;
            let end = end + text[end..].chars().next()?.len_utf8();
            let digits = text[start..end].chars().filter(|c| c.is_numeric()).count();
            Some((
                (text[..start].to_owned(), text[end..].to_owned()),
                digits.saturating_sub(1),
            ))
        };
        let (positive, fraction_digits) = split(format(&Decimal::from(1)))?;
        let (negative, _) = split(format(&Decimal::from(-1)))?;
        Some(Self {
            positive,
            negative,
            fraction_digits: u8::try_from(fraction_digits).ok()?,
        })
    }

    /// Puts the affixes for the sign around the parts of an unsigned number.
    pub(super) fn surround(
        &self,
        sign: fixed_decimal::Sign,
        number: Vec<TypedPart>,
    ) -> Vec<TypedPart> {
        let (prefix, suffix) = match sign {
            fixed_decimal::Sign::None => self.positive.clone(),
            fixed_decimal::Sign::Negative => self.negative.clone(),
            fixed_decimal::Sign::Positive => {
                let (prefix, suffix) = &self.negative;
                if prefix.contains(['-', '\u{2212}']) || suffix.contains(['-', '\u{2212}']) {
                    let plus = |s: &str| s.replace(['-', '\u{2212}'], "+");
                    (plus(prefix), plus(suffix))
                } else {
                    let (prefix, suffix) = &self.positive;
                    (format!("+{prefix}"), suffix.clone())
                }
            }
        };
        let mut parts = Vec::new();
        classify(&mut parts, &prefix);
        for (kind, value) in number {
            push(&mut parts, kind, &value);
        }
        classify(&mut parts, &suffix);
        parts
    }
}

/// Splits an affix into signs, spaces and the currency.
fn classify(parts: &mut Vec<TypedPart>, affix: &str) {
    let single = |c: char| match c {
        '%' | '\u{66a}' => Some("percentSign"),
        '-' | '\u{2212}' => Some("minusSign"),
        '+' => Some("plusSign"),
        '(' | ')' | '\u{200e}' | '\u{200f}' | '\u{61c}' => Some("literal"),
        _ => None,
    };
    let mut start = 0;
    for (i, c) in affix.char_indices() {
        if let Some(kind) = single(c) {
            word(parts, &affix[start..i], "currency");
            start = i + c.len_utf8();
            push(parts, kind, &affix[i..start]);
        }
    }
    word(parts, &affix[start..], "currency");
}

/// Appends text as a part of the given type, with the spaces around it as literals.
pub(super) fn word(parts: &mut Vec<TypedPart>, text: &str, kind: &'static str) {
    let inner = text.trim();
    if inner.is_empty() {
        push(parts, "literal", text);
        return;
    }
    let at = text.len() - text.trim_start().len();
    push(parts, "literal", &text[..at]);
    push(parts, kind, inner);
    push(parts, "literal", &text[at + inner.len()..]);
}

/// The text of a formatted value.
pub(super) fn text(value: &impl Writeable) -> String {
    value.write_to_string().into_owned()
}
