# Patched copy of boa_engine 0.22.0

From crates.io, `Unlicense OR MIT`, by the Boa contributors
(<https://github.com/boa-dev/boa>). Used through `[patch.crates-io]` in the workspace manifest.
Tests and benchmarks were left out of the copy.

One change: functions are compiled to bytecode when they are first called.

- `bytecompiler/function.rs`: `FunctionCompiler::compile_lazily` keeps the syntax tree and
  scopes in a `FunctionSource` and returns a `CodeBlock` with only what can be seen of a function
  without calling it (name, length, source text, flags).
- `vm/code_block.rs`: `CodeBlock::lazy`, and `callable_code`, which compiles on the first call.
- `builtins/function/mod.rs`: calls and constructions go through `callable_code`.

Class constructors, field initializers, functions made by `Function()`, and everything within
reach of a direct `eval` are still compiled at once: `eval` can add bindings to a scope while
the program runs. Parsing and early errors stay eager.

A function must be called in the `Context` that created it: its syntax tree refers to names in
that context's interner. Sinter has one context per page and never passes values between them.
Of boa's 1,098 engine tests, only `cross_context_function_call` fails for this reason; four
inline-cache tests need to look at the compiled code instead of the function's own.

`vendor/boa_ast` shares function bodies and parameters (`Rc`) for this.
