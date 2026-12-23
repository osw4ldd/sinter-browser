//! Custom properties (`--name`) and `var()` (CSS Variables 1).

use std::borrow::Cow;
use std::collections::{HashMap, HashSet};
use std::rc::Rc;

use crate::calc;
use crate::css::{Declaration, Value};

/// A property whose substituted value grows beyond this many component values is
/// invalid; without a limit a few nested variables could use all memory.
const MAX_VALUES: usize = 10_000;

/// The custom properties of an element: its own, then the inherited ones.
#[derive(Debug, Default)]
pub(crate) struct Vars {
    /// `None`: explicitly the guaranteed-invalid value (`initial`, a cycle).
    own: HashMap<String, Option<Vec<Value>>>,
    parent: Option<Rc<Vars>>,
}

impl Vars {
    fn get(&self, name: &str) -> Option<&Vec<Value>> {
        let mut scope = self;
        loop {
            if let Some(v) = scope.own.get(name) {
                return v.as_ref();
            }
            scope = scope.parent.as_deref()?;
        }
    }

    /// The custom properties of an element with these declarations (in cascade order)
    /// whose parent has `parent`.
    pub(crate) fn cascade(parent: &Rc<Vars>, decls: &[&Declaration]) -> Rc<Vars> {
        let raw: HashMap<&str, &Declaration> = decls
            .iter()
            .filter(|d| d.name.starts_with("--"))
            .map(|d| (d.name.as_str(), *d))
            .collect();
        if raw.is_empty() {
            return parent.clone();
        }
        let mut vars = Vars {
            own: HashMap::new(),
            parent: Some(parent.clone()),
        };
        let mut active = HashSet::new();
        for name in raw.keys() {
            vars.compute(name, &raw, &mut active);
        }
        Rc::new(vars)
    }

    /// Computes own property `name` and the own properties it uses.
    fn compute<'a>(
        &mut self,
        name: &str,
        raw: &HashMap<&'a str, &'a Declaration>,
        active: &mut HashSet<&'a str>,
    ) {
        if self.own.contains_key(name) {
            return;
        }
        let Some((&name, d)) = raw.get_key_value(name) else {
            return;
        };
        let value = match d.value.as_slice() {
            [Value::Ident(k)] if matches!(k.as_str(), "inherit" | "unset" | "revert") => {
                let inherited = self.parent.as_ref().and_then(|p| p.get(name));
                inherited.cloned()
            }
            [Value::Ident(k)] if k == "initial" => None,
            v if !d.uses_vars => Some(v.to_vec()),
            v => {
                if !active.insert(name) {
                    // A cycle: every property in it is invalid.
                    self.own.insert(name.to_owned(), None);
                    return;
                }
                let value = substitute(v, &mut |used| {
                    self.compute(used, raw, active);
                    self.get(used).cloned()
                });
                active.remove(name);
                if self.own.contains_key(name) {
                    return;
                }
                value
            }
        };
        self.own.insert(name.to_owned(), value);
    }

    /// Declarations with their `var()`s replaced; custom properties are left out.
    pub(crate) fn apply<'a>(&self, decls: &[&'a Declaration]) -> Vec<Cow<'a, Declaration>> {
        decls
            .iter()
            .filter(|d| !d.name.starts_with("--"))
            .map(|&d| {
                if !d.uses_vars {
                    return Cow::Borrowed(d);
                }
                let mut value = substitute(&d.value, &mut |name| self.get(name).cloned())
                    // Invalid at computed-value time: as if `unset`.
                    .unwrap_or_else(|| vec![Value::Ident("unset".into())]);
                calc::simplify(&mut value);
                Cow::Owned(Declaration {
                    value,
                    uses_vars: false,
                    ..d.clone()
                })
            })
            .collect()
    }
}

/// Whether a value contains `var()` or `env()`.
pub(crate) fn uses_vars(values: &[Value]) -> bool {
    values.iter().any(|v| match v {
        Value::Function(f, args) => f == "var" || f == "env" || uses_vars(args),
        _ => false,
    })
}

/// Replaces `var()` and `env()`; `None` when a variable without a fallback is missing.
fn substitute(
    values: &[Value],
    lookup: &mut dyn FnMut(&str) -> Option<Vec<Value>>,
) -> Option<Vec<Value>> {
    let mut out = Vec::with_capacity(values.len());
    for v in values {
        match v {
            Value::Function(f, args) if f == "var" || f == "env" => {
                let found = match args.first() {
                    Some(Value::Ident(name)) if f == "var" => lookup(name),
                    // The window has no notch or rounded corners to avoid.
                    Some(Value::Ident(name)) if name.starts_with("safe-area-inset-") => {
                        Some(vec![Value::Dimension(0.0, "px".into())])
                    }
                    _ => None,
                };
                match (found, args.get(1)) {
                    (Some(value), _) => out.extend(value),
                    (None, Some(Value::Comma)) => out.extend(substitute(&args[2..], lookup)?),
                    (None, _) => return None,
                }
            }
            Value::Function(f, args) if uses_vars(args) => {
                out.push(Value::Function(f.clone(), substitute(args, lookup)?));
            }
            v => out.push(v.clone()),
        }
        if out.len() > MAX_VALUES {
            return None;
        }
    }
    Some(out)
}
