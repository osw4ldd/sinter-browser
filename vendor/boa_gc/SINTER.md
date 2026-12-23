# Patched copy of boa_gc 0.22.0

From crates.io, `Unlicense OR MIT`, by the Boa contributors
(<https://github.com/boa-dev/boa>). Used through `[patch.crates-io]` in the workspace manifest.

One change, in `src/lib.rs`: the first collection happens at 8 MB instead of 1 MB, and later
ones when the heap has doubled instead of grown by 43 %. Every collection visits the whole
heap; on YouTube's start page this saves 10 to 15 % of all processor cycles. Unit tests were
left out of the copy.
