# Patched copy of boa_engine 0.22.0

From crates.io, `Unlicense OR MIT`, by the Boa contributors
(<https://github.com/boa-dev/boa>). Used through `[patch.crates-io]` in the workspace manifest.
Tests and benchmarks were left out of the copy.

## Functions are compiled when they are first called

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

## Property searches along prototype chains are remembered

boa's inline caches cover an object and its direct prototype, for a few shapes per access.
`vm/inline_cache/chain.rs` adds a table for everything else that reading `object.name` can meet:
properties further up, missing ones, and accesses that see many shapes. An entry is keyed by the
object's shape and the access, and holds the object that has the property and its slot.

It relies on three rules:

- Every prototype a search went through is marked (`PropertyMap::in_chain`). When the shape of a
  marked object changes, all entries become invalid. Code that assigns `PropertyMap::shape`
  must call `shape_changes()` first.
- Shapes and accesses are compared by address, which only a collection can free, so entries from
  before the last collection (`boa_gc::collections()`) are not used.
- Objects with unique shapes or with internal methods of their own (proxies, strings) are left
  to the ordinary path.

## Adding properties is remembered

Constructors and object literals add the same properties to many objects, and each addition
searched the object (and its prototypes, for `o.x = v`) and then the transitions of its shape.
`Holder::Adds` in `chain.rs` keeps the shape that the object gets. An addition is remembered only
if it ran no code of the page and made an ordinary property (`chain::added`), and it is repeated
only on extensible objects that define properties the ordinary way (`chain::add`).

boa's `InlineCache` kept slots of the direct prototype without noticing when the prototype
changed, which read a wrong slot or panicked. These entries now follow the first rule above.

## Smaller changes

- `environments/runtime/declarative/function.rs`: the lists of bindings that `eval` added are
  made when it adds some, not for every call, and the slots are part of the environment.
- `native_function/mod.rs`: up to six arguments of a native call need no allocation.
- `vm/opcode/get/name.rs`: reading an outer variable does not copy its locator, unless a `with`
  or `eval` is in the way.
- `value/mod.rs`: integers in floating point form become index keys without a string.
- `builtins/object/for_in_iterator.rs`: visited keys go into a hash set only when a prototype has
  an enumerable property.
- `object/jsobject.rs`: `from_proto_and_data_with_shared_shape` is public.
- `builtins/regexp`: compiled patterns are kept by source and flags. A literal in a function was
  compiled again on every call.
- `bytecompiler/register.rs`: allocating a register no longer scans all used ones.

`vendor/boa_ast` shares function bodies and parameters (`Rc`) for this.

## `Intl`

Sinter builds with `intl_bundled`. Changes to `builtins/intl` and what it needs:

- `Cargo.toml`: `intl` also needs `temporal_rs` (it did not build without `temporal`), takes
  `icu_experimental` for percentages, money and relative times, and drops `sys-locale`.
- `context/mod.rs`: the time zone provider exists with `intl` alone.
- The default locale is `en-US`, as `navigator.language` says, not the operating system's.
- The default time zone is the one `Date` uses (`HostHooks::local_timezone_offset_seconds`).
  `resolvedOptions().timeZone` gives its offset, such as `+03:00`, or `UTC`: an IANA name would
  tell a page more than `Date` does.
- `DateTimeFormat`: numeric years have four digits outside `dateStyle`; `hour12`, `hourCycle`,
  `calendar` and `numberingSystem` reach the formatter; `2-digit` pads; full and long times and
  `timeZoneName` name the zone; `timeZone` resolves to the IANA name (was ICU's short code);
  `resolvedOptions` lists the components; `formatToParts`.
- `NumberFormat`: percent (printed `0`) and currency (threw) work; `NaN` and infinities format;
  `formatToParts`, also for compact money and percentages (the compact number between the
  affixes, without the currency's own fraction digits) and for scientific and engineering
  notation.
- `number_format/units.rs`: the unit style. ICU4X names the units of time; the others come from a
  table: CLDR's international symbols, with long names in English, German and Turkish (other
  languages get the symbol). Only hours, kilometres per hour and miles per hour are special in
  compounds.
- No option ECMA-402 allows throws: a date with a time (or zone name) that ICU4X cannot format
  together is formatted in two halves; `h24` writes midnight as 24; `dayPeriod` alone works.
- `relative_time_format`: new, with `context/intrinsics.rs` and `builtins/mod.rs`.
- `parts.rs`: what the `formatToParts` methods share.
- `Array` and typed array `toLocaleString` join with `,`, as other browsers do.

Still missing: `DisplayNames`, `DurationFormat`, `supportedValuesOf`, `formatRange`.
ICU4X has no CLDR date skeletons, so numeric dates are its short patterns with the month and day
padding corrected by a table (`pad_numeric_date`). `yMd`: `tr`, `de`, `nl`, `ja`, `cs`, `da`,
`nb`, `et`, `id`, `vi`, `sl`, `ka`, `pl`, `lv`, `ms`, `fr-BE`, `es-MX`, `es-CO`, `es-PE`,
`en-IN`, `en-IE`, `en-BE`; without a year only `tr`, `de`, `sv`. The expectations come from
CLDR 48 as shipped in Node; other locales may still differ. Narrow month and weekday names are
written over the long ones (Gregorian only). `month: 'short'` with a day and year is still
numeric in `de-DE`.
`resolvedOptions` reports `gregory` and `latn` for locales with another calendar or other digits
(`th-TH`, `ar-EG`), though they are used in the text.
