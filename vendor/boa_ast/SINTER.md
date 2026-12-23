# Patched copy of boa_ast 0.22.0

From crates.io, `Unlicense OR MIT`, by the Boa contributors
(<https://github.com/boa-dev/boa>). Used through `[patch.crates-io]` in the workspace manifest.

Two changes. In `src/scope.rs`, a scope with more than 8 bindings finds them through a hash
index instead of a linear search. Bundles that declare thousands of names in one scope were
quadratic to parse and compile. In
`src/function`, function bodies and parameter lists are shared (`Rc`), so that `boa_engine`
can keep them and compile a function on its first call.
