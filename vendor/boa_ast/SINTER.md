# Patched copy of boa_ast 0.22.0

From crates.io, `Unlicense OR MIT`, by the Boa contributors
(<https://github.com/boa-dev/boa>). Used through `[patch.crates-io]` in the workspace manifest.

One change, in `src/scope.rs`: a scope with more than 8 bindings finds them through a hash
index instead of a linear search. Bundles that declare thousands of names in one scope were
quadratic to parse and compile. Remove this copy once a boa release contains such an index.
