//! Build script for the shell binary.

use std::path::Path;

/// The application icon; see `design/logo/README.md`.
const ICON: &str = "../../design/logo/sinter.ico";

const RT_ICON: u16 = 3;
const RT_GROUP_ICON: u16 = 14;

fn main() {
    println!("cargo:rerun-if-changed=build.rs");
    println!("cargo:rerun-if-changed={ICON}");
    if std::env::var("CARGO_CFG_TARGET_ENV").as_deref() != Ok("msvc") {
        return;
    }
    // Scripts and style resolution now run on the UI (main) thread, like WebKit's
    // main-thread JS. boa's parser/VM and DOM recursion need more than Windows'
    // default 1 MiB main stack (a Wikipedia article overflowed it in debug builds).
    // Reserve 64 MiB (`sinter_js::STACK_SIZE`), enough for scripts that recurse through
    // the host up to the recursion limit; pages are committed lazily, so memory use only
    // grows on demand.
    println!("cargo:rustc-link-arg-bins=/STACK:67108864");

    let ico = std::fs::read(ICON).expect("the application icon exists");
    let out = std::env::var_os("OUT_DIR").expect("cargo sets OUT_DIR");
    let res = Path::new(&out).join("sinter.res");
    std::fs::write(&res, icon_resources(&ico)).expect("OUT_DIR is writable");
    // The MSVC linker takes compiled resource files directly.
    println!("cargo:rustc-link-arg-bins={}", res.display());
}

/// Converts an `.ico` file to a Win32 `.res` file with icon group 1, so that no
/// resource compiler is needed.
fn icon_resources(ico: &[u8]) -> Vec<u8> {
    let u16_at = |i: usize| u16::from_le_bytes([ico[i], ico[i + 1]]);
    let u32_at = |i: usize| u32::from_le_bytes([ico[i], ico[i + 1], ico[i + 2], ico[i + 3]]);
    assert_eq!((u16_at(0), u16_at(2)), (0, 1), "not an icon file");
    let count = u16_at(4);

    // A 32-bit resource file starts with an empty resource.
    let mut res = Vec::new();
    push_resource(&mut res, 0, 0, &[]);
    // The group directory is the file's directory with resource ids (1, 2, ...)
    // in place of file offsets.
    let mut group = ico[..6].to_vec();
    for i in 0..count {
        let entry = 6 + usize::from(i) * 16;
        let (size, offset) = (u32_at(entry + 8) as usize, u32_at(entry + 12) as usize);
        push_resource(&mut res, RT_ICON, i + 1, &ico[offset..offset + size]);
        group.extend_from_slice(&ico[entry..entry + 12]);
        group.extend_from_slice(&(i + 1).to_le_bytes());
    }
    push_resource(&mut res, RT_GROUP_ICON, 1, &group);
    res
}

/// Appends one resource (`RESOURCEHEADER`, data, padding to 4 bytes).
fn push_resource(res: &mut Vec<u8>, kind: u16, id: u16, data: &[u8]) {
    const HEADER_LEN: u32 = 32;
    // Moveable, pure and discardable; language neutral.
    let flags: u16 = if kind == 0 { 0 } else { 0x1030 };
    let len = u32::try_from(data.len()).expect("icon data fits in 32 bits");
    res.extend_from_slice(&len.to_le_bytes());
    res.extend_from_slice(&HEADER_LEN.to_le_bytes());
    for ordinal in [kind, id] {
        res.extend_from_slice(&0xFFFF_u16.to_le_bytes());
        res.extend_from_slice(&ordinal.to_le_bytes());
    }
    res.extend_from_slice(&0_u32.to_le_bytes()); // data version
    res.extend_from_slice(&flags.to_le_bytes());
    res.extend_from_slice(&0_u16.to_le_bytes()); // language
    res.extend_from_slice(&[0; 8]); // version, characteristics
    res.extend_from_slice(data);
    res.resize(res.len().next_multiple_of(4), 0);
}
