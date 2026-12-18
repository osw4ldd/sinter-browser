//! Optional script profiler (off by default; see [`crate::Realm::enable_profile`]).
//!
//! Records where script time goes: wall time per entry into the realm, call
//! counts and inclusive time per native DOM binding, and the distinct uncaught
//! errors (missing APIs show up as `X is not defined` / `is not a function`).
//! With the profiler off, each hook costs one `Option` check on the host state.

use std::collections::HashMap;
use std::time::{Duration, Instant};

use boa_engine::Context;

use crate::host::host;

/// One entry into the realm.
#[derive(Debug)]
pub(crate) struct Entry {
    pub kind: &'static str,
    pub label: String,
    pub ms: f64,
}

#[derive(Debug, Default)]
pub(crate) struct Native {
    pub calls: u64,
    pub total: Duration,
}

#[derive(Debug, Default)]
pub(crate) struct Profile {
    pub entries: Vec<Entry>,
    pub natives: HashMap<(&'static str, &'static str), Native>,
    /// Uncaught error message to count.
    pub errors: HashMap<String, u64>,
    pub error_total: u64,
    /// Nodes in the document when the realm last gave it back.
    pub nodes: usize,
}

impl Profile {
    pub(crate) fn record_entry(&mut self, kind: &'static str, label: &str, d: Duration) {
        self.entries.push(Entry {
            kind,
            label: label.to_owned(),
            ms: ms(d),
        });
    }

    pub(crate) fn record_error(&mut self, message: &str) {
        self.error_total += 1;
        *self.errors.entry(message.to_owned()).or_default() += 1;
    }

    /// The report as JSON (see `docs/` for the schema; keys are stable).
    pub(crate) fn to_json(&self, wrappers: usize) -> String {
        let script_ms: f64 = self.entries.iter().map(|e| e.ms).sum();
        let mut natives: Vec<_> = self
            .natives
            .iter()
            .map(|((name, suffix), n)| (format!("{name}{suffix}"), n))
            .collect();
        natives.sort_by(|a, b| b.1.total.cmp(&a.1.total).then(a.0.cmp(&b.0)));
        let native_ms: f64 = natives.iter().map(|(_, n)| ms(n.total)).sum();
        let mut errors: Vec<_> = self.errors.iter().collect();
        errors.sort_by(|a, b| b.1.cmp(a.1).then(a.0.cmp(b.0)));

        let mut o = String::from("{\n");
        o += &format!("  \"script_ms\": {script_ms:.3},\n");
        o += &format!("  \"native_ms\": {native_ms:.3},\n");
        o += &format!("  \"wrappers\": {wrappers},\n");
        o += &format!("  \"dom_nodes\": {},\n", self.nodes);
        o += &format!("  \"exceptions\": {},\n", self.error_total);
        o += "  \"entries\": [";
        for (i, e) in self.entries.iter().enumerate() {
            o += if i == 0 { "\n" } else { ",\n" };
            o += &format!(
                "    {{\"kind\": {}, \"label\": {}, \"ms\": {:.3}}}",
                quote(e.kind),
                quote(&e.label),
                e.ms
            );
        }
        o += "\n  ],\n  \"native\": [";
        for (i, (name, n)) in natives.iter().enumerate() {
            o += if i == 0 { "\n" } else { ",\n" };
            o += &format!(
                "    {{\"name\": {}, \"calls\": {}, \"ms\": {:.3}}}",
                quote(name),
                n.calls,
                ms(n.total)
            );
        }
        o += "\n  ],\n  \"errors\": [";
        for (i, (msg, count)) in errors.iter().enumerate() {
            o += if i == 0 { "\n" } else { ",\n" };
            o += &format!("    {{\"message\": {}, \"count\": {count}}}", quote(msg));
        }
        o += "\n  ]\n}\n";
        o
    }
}

fn ms(d: Duration) -> f64 {
    d.as_secs_f64() * 1000.0
}

/// JSON string literal.
fn quote(s: &str) -> String {
    let mut o = String::with_capacity(s.len() + 2);
    o.push('"');
    for c in s.chars() {
        match c {
            '"' => o.push_str("\\\""),
            '\\' => o.push_str("\\\\"),
            '\n' => o.push_str("\\n"),
            '\r' => o.push_str("\\r"),
            '\t' => o.push_str("\\t"),
            c if (c as u32) < 0x20 => o.push_str(&format!("\\u{:04x}", c as u32)),
            c => o.push(c),
        }
    }
    o.push('"');
    o
}

/// Runs a native binding, timing it when profiling is on.
pub(crate) fn native<R>(
    ctx: &mut Context,
    name: &'static str,
    suffix: &'static str,
    f: impl FnOnce(&mut Context) -> R,
) -> R {
    let on = host(ctx).borrow().profile.is_some();
    if !on {
        return f(ctx);
    }
    let start = Instant::now();
    let r = f(ctx);
    let d = start.elapsed();
    if let Some(p) = host(ctx).borrow_mut().profile.as_mut() {
        let n = p.natives.entry((name, suffix)).or_default();
        n.calls += 1;
        n.total += d;
    }
    r
}

/// Whether the profiler is on.
pub(crate) fn enabled(ctx: &Context) -> bool {
    host(ctx).borrow().profile.is_some()
}

/// Records an entry that took `d`.
pub(crate) fn entry(ctx: &Context, kind: &'static str, label: &str, d: Duration) {
    if let Some(p) = host(ctx).borrow_mut().profile.as_mut() {
        p.record_entry(kind, label, d);
    }
}
