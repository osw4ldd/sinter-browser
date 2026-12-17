//! ES modules (`<script type=module>`, `import`/`export`).
//!
//! The embedder fetches the whole module graph before scripts run (see
//! [`module_requests`]) and hands the sources to the realm; the loader below
//! resolves `import` specifiers against the importing module's URL and serves
//! them from that map, so module evaluation never blocks on the network.
//! Bare specifiers (`import "react"`) need import maps, which are not supported.

use std::cell::RefCell;
use std::collections::HashMap;
use std::path::Path;
use std::rc::Rc;

use boa_engine::module::{ModuleLoader, Referrer};
use boa_engine::{Context, JsNativeError, JsResult, Module, Source};

/// Module source files a page may load (beyond this the graph is cut off).
pub const MAX_MODULES: usize = 256;

/// The specifiers a module imports statically (`import`, `export … from`),
/// in source order. Unparsable sources import nothing.
pub fn module_requests(source: &str) -> Vec<String> {
    use boa_engine::ast::scope::Scope;
    use boa_engine::interner::Interner;
    use boa_engine::parser::Parser;
    let mut interner = Interner::default();
    let scope = Scope::new_global();
    let Ok(module) =
        Parser::new(Source::from_bytes(source.as_bytes())).parse_module(&scope, &mut interner)
    else {
        return Vec::new();
    };
    module
        .items()
        .requests()
        .into_iter()
        .map(|sym| interner.resolve_expect(sym).to_string())
        .collect()
}

/// Resolves an import specifier against the importing module's URL. Only
/// URLs and relative paths (`./`, `../`, `/`) resolve; bare names do not.
pub fn resolve_specifier(specifier: &str, base: &str) -> Option<String> {
    let relative =
        specifier.starts_with("./") || specifier.starts_with("../") || specifier.starts_with('/');
    let url = if relative {
        url::Url::parse(base).ok()?.join(specifier).ok()?
    } else {
        url::Url::parse(specifier).ok()?
    };
    matches!(url.scheme(), "http" | "https" | "file" | "data").then(|| url.to_string())
}

/// Fetched module sources and the module records built from them.
#[derive(Debug, Default)]
pub(crate) struct PageModules {
    /// Source text by absolute URL.
    sources: RefCell<HashMap<String, String>>,
    /// Parsed modules by URL (each URL is evaluated once per realm).
    records: RefCell<HashMap<String, Module>>,
    /// URL of the document (referrer for scripts and dynamic imports from them).
    pub(crate) document_url: RefCell<String>,
}

impl PageModules {
    pub(crate) fn add_sources(&self, sources: impl IntoIterator<Item = (String, String)>) {
        let mut map = self.sources.borrow_mut();
        for (url, src) in sources {
            if map.len() >= MAX_MODULES {
                break;
            }
            map.entry(url).or_insert(src);
        }
    }

    /// Parses `source` as the module at `url` (cached per URL).
    pub(crate) fn record(&self, url: &str, source: &str, ctx: &mut Context) -> JsResult<Module> {
        if let Some(m) = self.records.borrow().get(url) {
            return Ok(m.clone());
        }
        let src = Source::from_bytes(source.as_bytes()).with_path(Path::new(url));
        let module = Module::parse(src, None, ctx)?;
        self.records
            .borrow_mut()
            .insert(url.to_owned(), module.clone());
        Ok(module)
    }

    fn load(&self, referrer: &Referrer, specifier: &str, ctx: &mut Context) -> JsResult<Module> {
        let base = match referrer {
            Referrer::Module(m) => m
                .path()
                .and_then(Path::to_str)
                .map(str::to_owned)
                .unwrap_or_else(|| self.document_url.borrow().clone()),
            _ => self.document_url.borrow().clone(),
        };
        let url = resolve_specifier(specifier, &base).ok_or_else(|| {
            JsNativeError::typ().with_message(format!(
                "Failed to resolve module specifier \"{specifier}\" (import maps are not supported)"
            ))
        })?;
        let source = self.sources.borrow().get(&url).cloned().ok_or_else(|| {
            JsNativeError::typ().with_message(format!("Failed to load module {url}"))
        })?;
        self.record(&url, &source, ctx)
    }
}

/// boa's hook into [`PageModules`].
#[derive(Debug)]
pub(crate) struct Loader(pub(crate) Rc<PageModules>);

impl ModuleLoader for Loader {
    fn load_imported_module(
        self: Rc<Self>,
        referrer: Referrer,
        request: boa_engine::module::ModuleRequest,
        context: &RefCell<&mut Context>,
    ) -> impl Future<Output = JsResult<Module>> {
        let specifier = request.specifier().to_std_string_escaped();
        let result = self
            .0
            .load(&referrer, &specifier, &mut context.borrow_mut());
        std::future::ready(result)
    }

    /// `import.meta.url`: the module's URL (the document URL plus a fragment for inline modules).
    fn init_import_meta(
        self: Rc<Self>,
        import_meta: &boa_engine::JsObject,
        module: &Module,
        context: &mut Context,
    ) {
        if let Some(url) = module.path().and_then(Path::to_str) {
            let _ = import_meta.set(
                boa_engine::js_string!("url"),
                boa_engine::JsString::from(url),
                false,
                context,
            );
        }
    }
}
