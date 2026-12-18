//! CSS syntax → rules. Tokenization is `cssparser` (CSS Syntax Level 3);
//! rule/declaration structure and selectors are parsed here.
//!
//! WebKit counterpart: `Source/WebCore/css/parser` (`CSSParser`, `CSSSelectorParser`).

use std::sync::Arc;

use cssparser::{Parser, Token};

use crate::media::MediaList;

use crate::selector::{
    AttrOp, AttrSel, Combinator, Compound, Pseudo, PseudoElement, Selector, StatePseudo,
};

/// A component value with tokens owned (so rules outlive the source text).
#[derive(Debug, Clone, PartialEq)]
pub enum Value {
    Ident(String),
    Number(f32),
    /// Fraction: `50%` is `0.5`.
    Percentage(f32),
    Dimension(f32, String),
    Hash(String),
    Str(String),
    Function(String, Vec<Value>),
    Comma,
    Slash,
    Delim(char),
}

#[derive(Debug, Clone, PartialEq)]
pub struct Declaration {
    /// Lower-cased property name.
    pub name: String,
    pub value: Vec<Value>,
    pub important: bool,
}

#[derive(Debug, Clone)]
pub struct Rule {
    pub selectors: Vec<Selector>,
    pub declarations: Vec<Declaration>,
    /// Enclosing `@media` conditions; the rule applies when all of them match.
    pub media: Vec<Arc<MediaList>>,
    /// An `@font-face` rule (no selectors) instead of a style rule.
    pub font_face: Option<Arc<crate::fonts::FontFace>>,
}

type PResult<T> = Result<T, cssparser::ParseError<()>>;

/// Parses a stylesheet. Invalid rules are dropped, as the CSS error-recovery rules require.
pub fn parse_stylesheet(css: &str) -> Vec<Rule> {
    let mut parser = Parser::new(css);
    let mut rules = Vec::new();
    parse_rule_list(&mut parser, &mut rules);
    rules
}

/// Parses the contents of a `style=""` attribute.
pub fn parse_declaration_list(css: &str) -> Vec<Declaration> {
    let mut parser = Parser::new(css);
    parse_declarations(&mut parser)
}

#[derive(Debug, Clone)]
enum PreludeTok {
    Ws,
    Ident(String),
    IdHash(String),
    Delim(char),
    Colon,
    Comma,
    Attr(Option<AttrSel>),
    /// Functional notation: lower-cased name and the raw argument text.
    Function(String, String),
    Other,
}

fn parse_rule_list(p: &mut Parser<'_>, out: &mut Vec<Rule>) {
    let mut prelude: Vec<PreludeTok> = Vec::new();
    while let Ok(tok) = p.next_including_whitespace().cloned() {
        match tok {
            Token::AtKeyword(name) => {
                prelude.clear();
                parse_at_rule(p, &name.to_ascii_lowercase(), out);
            }
            Token::CurlyBracketBlock => {
                let selectors = parse_selector_list(&prelude);
                prelude.clear();
                let decls = p.parse_nested_block(|p| -> PResult<_> { Ok(parse_declarations(p)) });
                if let (Some(selectors), Ok(declarations)) = (selectors, decls) {
                    out.push(Rule {
                        selectors,
                        declarations,
                        media: Vec::new(),
                        font_face: None,
                    });
                }
            }
            Token::CDO | Token::CDC => {}
            Token::WhiteSpace(_) => prelude.push(PreludeTok::Ws),
            // Case is kept: class names are case-sensitive; type selectors and
            // pseudo-class names are lowercased where they are read.
            Token::Ident(s) => prelude.push(PreludeTok::Ident(s.to_string())),
            Token::IDHash(s) => prelude.push(PreludeTok::IdHash(s.to_string())),
            Token::Delim(c) => prelude.push(PreludeTok::Delim(c)),
            Token::Colon => prelude.push(PreludeTok::Colon),
            Token::Comma => prelude.push(PreludeTok::Comma),
            Token::SquareBracketBlock => {
                let attr = p
                    .parse_nested_block(|p| -> PResult<_> { Ok(parse_attr(p)) })
                    .ok()
                    .flatten();
                prelude.push(PreludeTok::Attr(attr));
            }
            Token::Function(name) => {
                let name = name.to_ascii_lowercase();
                let start = p.position();
                let args = p
                    .parse_nested_block(|p| -> PResult<_> {
                        while p.next_including_whitespace_and_comments().is_ok() {}
                        Ok(p.slice_from(start).to_owned())
                    })
                    .unwrap_or_default();
                prelude.push(PreludeTok::Function(name, args));
            }
            _ => prelude.push(PreludeTok::Other),
        }
    }
}

fn parse_at_rule(p: &mut Parser<'_>, name: &str, out: &mut Vec<Rule>) {
    let start = p.position();
    loop {
        let tok = match p.next() {
            Ok(t) => t.clone(),
            Err(_) => return,
        };
        match tok {
            Token::Semicolon => return,
            Token::CurlyBracketBlock => {
                if name == "media" {
                    let prelude = p.slice_from(start).trim_end_matches('{');
                    let media = Arc::new(MediaList::parse(prelude));
                    let mut inner = Vec::new();
                    let _ = p.parse_nested_block(|p| -> PResult<_> {
                        parse_rule_list(p, &mut inner);
                        Ok(())
                    });
                    for mut r in inner {
                        r.media.push(media.clone());
                        out.push(r);
                    }
                } else if name == "font-face" {
                    let decls =
                        p.parse_nested_block(|p| -> PResult<_> { Ok(parse_declarations(p)) });
                    if let Some(face) = decls
                        .ok()
                        .and_then(|d| crate::fonts::FontFace::from_declarations(&d))
                    {
                        out.push(Rule {
                            selectors: Vec::new(),
                            declarations: Vec::new(),
                            media: Vec::new(),
                            font_face: Some(Arc::new(face)),
                        });
                    }
                }
                return;
            }
            _ => {}
        }
    }
}

fn parse_attr(p: &mut Parser<'_>) -> Option<AttrSel> {
    let name = match p.next().ok()? {
        Token::Ident(n) => n.to_ascii_lowercase(),
        _ => return None,
    };
    let op_tok = match p.next() {
        Ok(t) => t.clone(),
        Err(_) => {
            return Some(AttrSel {
                name,
                op: AttrOp::Exists,
            });
        }
    };
    let value = match p.next().ok()? {
        Token::Ident(v) | Token::QuotedString(v) => v.to_string(),
        _ => return None,
    };
    let op = match op_tok {
        Token::Delim('=') => AttrOp::Equals(value),
        Token::IncludeMatch => AttrOp::Includes(value),
        Token::DashMatch => AttrOp::DashMatch(value),
        Token::PrefixMatch => AttrOp::Prefix(value),
        Token::SuffixMatch => AttrOp::Suffix(value),
        Token::SubstringMatch => AttrOp::Substring(value),
        _ => return None,
    };
    Some(AttrSel { name, op })
}

/// Parses a standalone selector list (`querySelector`, `matches`); `None` when invalid.
pub fn parse_selectors(source: &str) -> Option<Vec<Selector>> {
    if source.contains(['{', '}', ';']) || source.trim().is_empty() {
        return None;
    }
    let mut rules = parse_stylesheet(&format!("{source}{{}}"));
    (rules.len() == 1).then(|| rules.remove(0).selectors)
}

/// Parses a selector list; `None` if any selector is syntactically invalid.
fn parse_selector_list(toks: &[PreludeTok]) -> Option<Vec<Selector>> {
    toks.split(|t| matches!(t, PreludeTok::Comma))
        .map(parse_selector)
        .collect()
}

fn parse_selector(toks: &[PreludeTok]) -> Option<Selector> {
    let mut compounds: Vec<Compound> = Vec::new();
    let mut combinators: Vec<Combinator> = Vec::new();
    let mut cur = Compound::default();
    let mut has_cur = false;
    let mut pending: Option<Combinator> = None;
    let mut i = 0;

    let flush = |cur: &mut Compound, has: &mut bool, compounds: &mut Vec<Compound>| {
        if *has {
            compounds.push(std::mem::take(cur));
            *has = false;
        }
    };

    while i < toks.len() {
        let t = &toks[i];
        // Starting a new compound after a combinator.
        let starts_simple = !matches!(t, PreludeTok::Ws | PreludeTok::Delim('>' | '+' | '~'));
        if starts_simple && !has_cur && !compounds.is_empty() {
            combinators.push(pending.take().unwrap_or(Combinator::Descendant));
        }
        match t {
            PreludeTok::Ws => {
                if has_cur {
                    flush(&mut cur, &mut has_cur, &mut compounds);
                    pending.get_or_insert(Combinator::Descendant);
                }
            }
            PreludeTok::Delim(c @ ('>' | '+' | '~')) => {
                flush(&mut cur, &mut has_cur, &mut compounds);
                if compounds.is_empty() {
                    return None; // leading combinator (relative selector) unsupported
                }
                pending = Some(match c {
                    '>' => Combinator::Child,
                    '+' => Combinator::NextSibling,
                    _ => Combinator::SubsequentSibling,
                });
            }
            PreludeTok::Ident(name) => {
                if has_cur {
                    return None; // type selector must come first
                }
                cur.tag = Some(name.to_ascii_lowercase());
                has_cur = true;
            }
            PreludeTok::Delim('*') => has_cur = true,
            PreludeTok::Delim('.') => match toks.get(i + 1) {
                Some(PreludeTok::Ident(c)) => {
                    cur.classes.push(c.clone());
                    has_cur = true;
                    i += 1;
                }
                _ => return None,
            },
            PreludeTok::IdHash(id) => {
                cur.id = Some(id.clone());
                has_cur = true;
            }
            PreludeTok::Attr(Some(a)) => {
                cur.attrs.push(a.clone());
                has_cur = true;
            }
            PreludeTok::Colon => {
                has_cur = true;
                // `::name`, and the legacy single-colon `:before` / `:after`.
                let element = match (toks.get(i + 1), toks.get(i + 2)) {
                    (Some(PreludeTok::Colon), Some(PreludeTok::Ident(n))) => {
                        i += 1;
                        Some(n.to_ascii_lowercase())
                    }
                    (Some(PreludeTok::Ident(n)), _)
                        if matches!(
                            n.to_ascii_lowercase().as_str(),
                            "before" | "after" | "first-line" | "first-letter"
                        ) =>
                    {
                        Some(n.to_ascii_lowercase())
                    }
                    (Some(PreludeTok::Colon), _) => {
                        i += 1;
                        Some(String::new())
                    }
                    _ => None,
                };
                if let Some(name) = element {
                    match name.as_str() {
                        "before" => cur.element = Some(PseudoElement::Before),
                        "after" => cur.element = Some(PseudoElement::After),
                        // Other pseudo-elements never match.
                        _ => cur.pseudos.push(Pseudo::Never),
                    }
                    if matches!(
                        toks.get(i + 1),
                        Some(PreludeTok::Ident(_) | PreludeTok::Function(..))
                    ) {
                        i += 1;
                    }
                    i += 1;
                    continue;
                }
                let pseudo = match toks.get(i + 1) {
                    Some(PreludeTok::Ident(name)) => match name.to_ascii_lowercase().as_str() {
                        "link" | "any-link" => Pseudo::AnyLink,
                        "root" => Pseudo::Root,
                        "first-child" => Pseudo::nth(0, 1, false, false),
                        "last-child" => Pseudo::nth(0, 1, false, true),
                        "only-child" => Pseudo::OnlyChild { of_type: false },
                        "first-of-type" => Pseudo::nth(0, 1, true, false),
                        "last-of-type" => Pseudo::nth(0, 1, true, true),
                        "only-of-type" => Pseudo::OnlyChild { of_type: true },
                        "empty" => Pseudo::Empty,
                        "checked" => Pseudo::Checked,
                        "disabled" => Pseudo::Disabled(true),
                        "enabled" => Pseudo::Disabled(false),
                        "required" => Pseudo::Required(true),
                        "optional" => Pseudo::Required(false),
                        "hover" => Pseudo::State(StatePseudo::Hover),
                        "active" => Pseudo::State(StatePseudo::Active),
                        "focus" => Pseudo::State(StatePseudo::Focus),
                        "focus-within" => Pseudo::State(StatePseudo::FocusWithin),
                        "focus-visible" => Pseudo::State(StatePseudo::FocusVisible),
                        // `:visited` never matches (privacy: history is not exposed).
                        _ => Pseudo::Never,
                    },
                    Some(PreludeTok::Function(name, args)) => functional_pseudo(name, args)?,
                    _ => return None,
                };
                i += 1;
                cur.pseudos.push(pseudo);
            }
            _ => return None,
        }
        i += 1;
    }
    flush(&mut cur, &mut has_cur, &mut compounds);
    if compounds.is_empty() || combinators.len() + 1 != compounds.len() {
        return None;
    }
    Some(Selector::new(compounds, combinators))
}

/// `:not()`, `:is()`, `:where()`, `:has()`, `:nth-*()` and friends. `None`
/// drops the rule (invalid argument); unknown functions never match.
fn functional_pseudo(name: &str, args: &str) -> Option<Pseudo> {
    let list = |s: &str| parse_selectors(s).filter(|l| l.iter().all(|s| s.element().is_none()));
    Some(match name {
        "not" => Pseudo::Not(list(args)?),
        // Forgiving selector lists: an invalid argument just never matches.
        "is" | "matches" | "-webkit-any" | "-moz-any" => {
            Pseudo::Is(list(args).unwrap_or_default(), true)
        }
        "where" => Pseudo::Is(list(args).unwrap_or_default(), false),
        "has" => {
            let a = args.trim();
            match a.strip_prefix('>') {
                Some(rest) => Pseudo::Has(list(rest)?, true),
                None if a.starts_with(['+', '~']) => Pseudo::Never,
                None => Pseudo::Has(list(a)?, false),
            }
        }
        "nth-child" | "nth-last-child" | "nth-of-type" | "nth-last-of-type" => {
            let (formula, of) = match args.split_once(" of ") {
                Some((f, s)) if name == "nth-child" || name == "nth-last-child" => {
                    (f, Some(list(s)?))
                }
                _ => (args, None),
            };
            let (a, b) = parse_nth(formula)?;
            Pseudo::Nth {
                a,
                b,
                of_type: name.ends_with("of-type"),
                last: name.contains("last"),
                of,
            }
        }
        "lang" => Pseudo::Lang(args.trim().trim_matches(['"', '\'']).to_ascii_lowercase()),
        _ => Pseudo::Never,
    })
}

/// `An+B` microsyntax (CSS Syntax 3 §6): `odd`, `even`, `5`, `-n+3`, `2n + 1`.
fn parse_nth(s: &str) -> Option<(i32, i32)> {
    let s: String = s
        .split_whitespace()
        .collect::<String>()
        .to_ascii_lowercase();
    match s.as_str() {
        "odd" => return Some((2, 1)),
        "even" => return Some((2, 0)),
        _ => {}
    }
    let Some(npos) = s.find('n') else {
        return s.parse().ok().map(|b| (0, b));
    };
    let a = match &s[..npos] {
        "" | "+" => 1,
        "-" => -1,
        x => x.parse().ok()?,
    };
    let b = match &s[npos + 1..] {
        "" => 0,
        x => x.strip_prefix('+').unwrap_or(x).parse().ok()?,
    };
    Some((a, b))
}

fn token_to_value(p: &mut Parser<'_>, tok: Token<'_>) -> Option<Value> {
    Some(match tok {
        Token::Ident(s) => Value::Ident(s.to_ascii_lowercase()),
        Token::Number { value, .. } => Value::Number(value),
        Token::Percentage { unit_value, .. } => Value::Percentage(unit_value),
        Token::Dimension { value, unit, .. } => Value::Dimension(value, unit.to_ascii_lowercase()),
        Token::Hash(s) | Token::IDHash(s) => Value::Hash(s.to_string()),
        Token::QuotedString(s) => Value::Str(s.to_string()),
        Token::UnquotedUrl(s) => Value::Function("url".into(), vec![Value::Str(s.to_string())]),
        Token::Comma => Value::Comma,
        Token::Delim('/') => Value::Slash,
        Token::Delim(c) => Value::Delim(c),
        Token::Function(name) => {
            let name = name.to_ascii_lowercase();
            let args = p
                .parse_nested_block(|p| -> PResult<_> {
                    let mut v = Vec::new();
                    while let Ok(t) = p.next() {
                        let t = t.clone();
                        if let Some(x) = token_to_value(p, t) {
                            v.push(x);
                        }
                    }
                    Ok(v)
                })
                .unwrap_or_default();
            Value::Function(name, args)
        }
        _ => return None,
    })
}

fn parse_declarations(p: &mut Parser<'_>) -> Vec<Declaration> {
    let mut out = Vec::new();
    loop {
        // name
        let name = match p.next() {
            Ok(Token::Ident(n)) => n.to_ascii_lowercase(),
            Ok(Token::Semicolon) => continue,
            Ok(_) => {
                skip_to_semicolon(p);
                continue;
            }
            Err(_) => break,
        };
        if !matches!(p.next(), Ok(Token::Colon)) {
            skip_to_semicolon(p);
            continue;
        }
        let mut value = Vec::new();
        let mut ended = false;
        while !ended {
            let tok = match p.next() {
                Ok(t) => t.clone(),
                Err(_) => break,
            };
            match tok {
                Token::Semicolon => ended = true,
                Token::CurlyBracketBlock => {} // nested rules are skipped
                t => {
                    if let Some(v) = token_to_value(p, t) {
                        value.push(v);
                    }
                }
            }
        }
        let important = matches!(value.as_slice(), [.., Value::Delim('!'), Value::Ident(i)] if i == "important");
        if important {
            value.truncate(value.len() - 2);
        }
        if !value.is_empty() {
            out.push(Declaration {
                name,
                value,
                important,
            });
        }
    }
    out
}

fn skip_to_semicolon(p: &mut Parser<'_>) {
    while let Ok(t) = p.next() {
        if matches!(t, Token::Semicolon) {
            return;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_rules_and_declarations() {
        let rules =
            parse_stylesheet("h1, .a > p#x { color: red; margin: 0 auto !important } /* c */ p{}");
        assert_eq!(rules.len(), 2);
        assert_eq!(rules[0].selectors.len(), 2);
        let d = &rules[0].declarations;
        assert_eq!(d[0].name, "color");
        assert_eq!(d[0].value, vec![Value::Ident("red".into())]);
        assert!(d[1].important);
        assert_eq!(
            d[1].value,
            vec![Value::Number(0.0), Value::Ident("auto".into())]
        );
    }

    #[test]
    fn drops_invalid_selector_rule_but_keeps_next() {
        let rules = parse_stylesheet("a..b { color: red } p { color: blue }");
        assert_eq!(rules.len(), 1);
    }

    #[test]
    fn media_screen_kept_features_and_print_skipped() {
        let rules = parse_stylesheet(
            "@media screen { p { color: red } } @media print { p { color: blue } } @media (max-width: 10px) { a {} } @import url(x.css);",
        );
        // Media conditions are kept on the rules and evaluated per viewport.
        let vp = crate::media::Viewport {
            width: 800.0,
            height: 600.0,
        };
        let live: Vec<_> = rules
            .iter()
            .filter(|r| r.media.iter().all(|m| m.matches(vp)))
            .collect();
        assert_eq!((rules.len(), live.len()), (3, 1));
    }

    #[test]
    fn standalone_selectors() {
        assert_eq!(parse_selectors("p.a, #b > c").map(|s| s.len()), Some(2));
        assert!(parse_selectors("p{} q").is_none());
        assert!(parse_selectors("").is_none());
    }

    #[test]
    fn parses_functions() {
        let d = parse_declaration_list("color: rgb(1, 2, 3); width: 50%");
        assert_eq!(
            d[0].value,
            vec![Value::Function(
                "rgb".into(),
                vec![
                    Value::Number(1.0),
                    Value::Comma,
                    Value::Number(2.0),
                    Value::Comma,
                    Value::Number(3.0)
                ]
            )]
        );
        assert_eq!(d[1].value, vec![Value::Percentage(0.5)]);
    }
}
