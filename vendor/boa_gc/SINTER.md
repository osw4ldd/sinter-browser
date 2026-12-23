# Patched copy of boa_gc 0.22.0

From crates.io, `Unlicense OR MIT`, by the Boa contributors
(<https://github.com/boa-dev/boa>). Used through `[patch.crates-io]` in the workspace manifest.

Three changes, all in `src/lib.rs`. The first collection happens at 8 MB instead of 1 MB, and later
ones when the heap has doubled instead of grown by 43 %. Every collection visits the whole
heap; on YouTube's start page this saves 10 to 15 % of all processor cycles.

Every dropped `Gc` asks whether garbage is being dropped right now. It now looks at a counter of
sweeping threads first and reads the thread local only when that is not 0.

`collections()` tells how often this thread has collected; `boa_engine` uses it to know that
addresses are still valid. Unit tests were left out of the copy.
