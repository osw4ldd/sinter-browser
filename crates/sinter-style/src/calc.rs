//! Math functions: `calc()`, `min()`, `max()` and `clamp()` (CSS Values 4 §10).
//!
//! A result is a number or a [`Calc`]: `px + percent * basis` within bounds in px.
//! That covers sums, products and comparisons with a constant (`min(100%, 600px)`);
//! comparing two values that both depend on the basis is not supported, and the
//! declaration is then dropped like an invalid one.

use crate::css::Value;
use crate::values::{Length, Units, parse_length};

/// `(px + percent * basis)`, kept between `min` and `max` px.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Calc {
    pub px: f32,
    /// Fraction of the containing block (`50%` is `0.5`).
    pub percent: f32,
    pub min: f32,
    pub max: f32,
}

impl Calc {
    const fn linear(px: f32, percent: f32) -> Calc {
        Calc {
            px,
            percent,
            min: f32::NEG_INFINITY,
            max: f32::INFINITY,
        }
    }

    pub fn resolve(self, basis: f32) -> f32 {
        // Not `clamp`: the bounds may cross, and the lower one wins then.
        (self.px + self.percent * basis).min(self.max).max(self.min)
    }

    /// The value when it does not depend on the containing block.
    fn constant(self) -> Option<f32> {
        (self.percent == 0.0).then(|| self.resolve(0.0))
    }

    fn unbounded(self) -> bool {
        self.min == f32::NEG_INFINITY && self.max == f32::INFINITY
    }

    fn add(self, o: Calc) -> Option<Calc> {
        let shifted = |a: Calc, by: f32| Calc {
            px: a.px + by,
            percent: a.percent,
            min: a.min + by,
            max: a.max + by,
        };
        if let Some(c) = o.constant() {
            return Some(shifted(self, c));
        }
        if let Some(c) = self.constant() {
            return Some(shifted(o, c));
        }
        (self.unbounded() && o.unbounded())
            .then(|| Calc::linear(self.px + o.px, self.percent + o.percent))
    }

    fn scale(self, k: f32) -> Calc {
        // `inf * 0` is NaN: a zero factor makes the value constant.
        if k == 0.0 {
            return Calc::linear(0.0, 0.0);
        }
        let (a, b) = (self.min * k, self.max * k);
        Calc {
            px: self.px * k,
            percent: self.percent * k,
            min: a.min(b),
            max: a.max(b),
        }
    }

    fn at_most(self, c: f32) -> Calc {
        Calc {
            min: self.min.min(c),
            max: self.max.min(c),
            ..self
        }
    }

    fn at_least(self, c: f32) -> Calc {
        Calc {
            min: self.min.max(c),
            max: self.max.max(c),
            ..self
        }
    }

    fn into_length(self) -> Length {
        match self.constant() {
            Some(px) => Length::Px(px),
            None if self.px == 0.0 && self.unbounded() => Length::Percent(self.percent),
            None => Length::Calc(self),
        }
    }
}

#[derive(Debug, Clone, Copy)]
enum Term {
    Number(f32),
    Length(Calc),
}

fn is_math(name: &str) -> bool {
    matches!(name, "calc" | "-webkit-calc" | "min" | "max" | "clamp")
}

/// A length written as a math function.
pub(crate) fn length(v: &Value, em: f32, units: &Units) -> Option<Length> {
    match v {
        Value::Function(f, _) if is_math(f) => match term(v, em, units)? {
            Term::Length(c) => Some(c.into_length()),
            Term::Number(n) => (n == 0.0).then_some(Length::Px(0.0)),
        },
        _ => None,
    }
}

/// Replaces math functions that give a plain number or percentage by the result, so
/// properties and functions that take numbers need not know about them.
pub(crate) fn simplify(values: &mut [Value]) {
    for v in values {
        let Value::Function(name, args) = v else {
            continue;
        };
        if is_math(name) {
            let units = Units {
                rem: 16.0,
                vw: 0.0,
                vh: 0.0,
            };
            // Without lengths the units do not matter.
            if !has_dimension(args) {
                match term(v, 16.0, &units) {
                    Some(Term::Number(n)) => *v = Value::Number(n),
                    Some(Term::Length(c)) if c.px == 0.0 && c.unbounded() => {
                        *v = Value::Percentage(c.percent);
                    }
                    _ => {}
                }
            }
        } else {
            simplify(args);
        }
    }
}

fn has_dimension(values: &[Value]) -> bool {
    values.iter().any(|v| match v {
        Value::Dimension(..) => true,
        Value::Function(_, args) => has_dimension(args),
        _ => false,
    })
}

fn term(v: &Value, em: f32, units: &Units) -> Option<Term> {
    match v {
        Value::Number(n) => Some(Term::Number(*n)),
        Value::Percentage(p) => Some(Term::Length(Calc::linear(0.0, *p))),
        Value::Dimension(..) => match parse_length(v, em, units, false)? {
            Length::Px(p) => Some(Term::Length(Calc::linear(p, 0.0))),
            _ => None,
        },
        Value::Function(name, args) => {
            // Plain parentheses are a function without a name.
            if matches!(name.as_str(), "" | "calc" | "-webkit-calc") {
                return sum(args, em, units);
            }
            let mut parts = args
                .split(|a| *a == Value::Comma)
                .map(|part| sum(part, em, units));
            match name.as_str() {
                "min" | "max" => {
                    let first = parts.next()??;
                    parts.try_fold(first, |a, b| compare(a, b?, name == "min"))
                }
                "clamp" => {
                    let (Some(lo), Some(value), Some(hi), None) =
                        (parts.next(), parts.next(), parts.next(), parts.next())
                    else {
                        return None;
                    };
                    compare(lo?, compare(value?, hi?, true)?, false)
                }
                _ => None,
            }
        }
        _ => None,
    }
}

/// The smaller (`least`) or larger of two terms.
fn compare(a: Term, b: Term, least: bool) -> Option<Term> {
    Some(match (a, b) {
        (Term::Number(a), Term::Number(b)) => Term::Number(if least { a.min(b) } else { a.max(b) }),
        (Term::Length(a), Term::Length(b)) => {
            let (value, c) = match (a.constant(), b.constant()) {
                (_, Some(c)) => (a, c),
                (Some(c), _) => (b, c),
                _ => return None,
            };
            Term::Length(if least {
                value.at_most(c)
            } else {
                value.at_least(c)
            })
        }
        _ => return None,
    })
}

/// `product [ [+|-] product ]*`
fn sum(v: &[Value], em: f32, units: &Units) -> Option<Term> {
    let mut total: Option<Term> = None;
    let mut sign = 1.0;
    let mut start = 0;
    for i in 0..=v.len() {
        let op = match v.get(i) {
            Some(Value::Delim('+')) => 1.0,
            Some(Value::Delim('-')) => -1.0,
            Some(_) => continue,
            None => 1.0,
        };
        let part = scaled(product(&v[start..i], em, units)?, sign);
        total = Some(match (total, part) {
            (None, part) => part,
            (Some(Term::Number(a)), Term::Number(b)) => Term::Number(a + b),
            (Some(Term::Length(a)), Term::Length(b)) => Term::Length(a.add(b)?),
            _ => return None,
        });
        sign = op;
        start = i + 1;
    }
    total
}

fn scaled(t: Term, k: f32) -> Term {
    match t {
        Term::Number(n) => Term::Number(n * k),
        Term::Length(c) => Term::Length(c.scale(k)),
    }
}

/// `value [ [*|/] value ]*`
fn product(v: &[Value], em: f32, units: &Units) -> Option<Term> {
    let mut values = v.iter();
    let mut total = term(values.next()?, em, units)?;
    while let Some(op) = values.next() {
        let next = term(values.next()?, em, units)?;
        total = match (op, total, next) {
            (Value::Delim('*'), t, Term::Number(k)) | (Value::Delim('*'), Term::Number(k), t) => {
                scaled(t, k)
            }
            (Value::Slash, t, Term::Number(k)) if k != 0.0 => scaled(t, 1.0 / k),
            _ => return None,
        };
    }
    Some(total)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::css::parse_declaration_list;

    fn len(css: &str) -> Option<Length> {
        let units = Units {
            rem: 10.0,
            vw: 1000.0,
            vh: 500.0,
        };
        let d = parse_declaration_list(&format!("width: {css}"));
        parse_length(&d[0].value[0], 20.0, &units, false)
    }

    #[test]
    fn sums_and_products() {
        assert_eq!(len("calc(1px + 2 * (3px + 4px))"), Some(Length::Px(15.0)));
        assert_eq!(len("calc(2em - 1rem)"), Some(Length::Px(30.0)));
        assert_eq!(len("calc(100% / 4)"), Some(Length::Percent(0.25)));
        let l = len("calc(100% - 20px)").unwrap();
        assert_eq!(l.resolve(300.0), Some(280.0));
        assert_eq!(len("calc(1px + 2)"), None);
        assert_eq!(len("calc(1px * 2px)"), None);
        assert_eq!(len("calc(1px / 0)"), None);
        assert_eq!(len("calc()"), None);
    }

    #[test]
    fn comparisons() {
        let l = len("min(100%, 600px)").unwrap();
        assert_eq!(
            (l.resolve(500.0), l.resolve(900.0)),
            (Some(500.0), Some(600.0))
        );
        let l = len("clamp(100px, 50% + 10px, 300px)").unwrap();
        assert_eq!(l.resolve(0.0), Some(100.0));
        assert_eq!(l.resolve(200.0), Some(110.0));
        assert_eq!(l.resolve(2000.0), Some(300.0));
        let l = len("calc(-1 * min(100%, 50px) + 5px)").unwrap();
        assert_eq!(
            (l.resolve(20.0), l.resolve(90.0)),
            (Some(-15.0), Some(-45.0))
        );
        assert_eq!(len("max(1px, 2px, 3px)"), Some(Length::Px(3.0)));
        assert_eq!(len("min(10%, 1px + 5%)"), None);
    }

    #[test]
    fn numbers_are_folded() {
        let d = parse_declaration_list("color: rgb(calc(1 + 2), 0, 0); line-height: calc(3 / 2)");
        assert_eq!(d[1].value, vec![Value::Number(1.5)]);
        let Value::Function(_, args) = &d[0].value[0] else {
            panic!()
        };
        assert_eq!(args[0], Value::Number(3.0));
    }
}
