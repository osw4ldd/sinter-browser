//! Build script for the shell binary.

fn main() {
    // Scripts and style resolution now run on the UI (main) thread, like WebKit's
    // main-thread JS. boa's parser/VM and DOM recursion need more than Windows'
    // default 1 MiB main stack (a Wikipedia article overflowed it in debug builds).
    // Reserve 16 MiB; pages are committed lazily, so memory use only grows on demand.
    if std::env::var("CARGO_CFG_TARGET_ENV").as_deref() == Ok("msvc") {
        println!("cargo:rustc-link-arg-bins=/STACK:16777216");
    }
}
