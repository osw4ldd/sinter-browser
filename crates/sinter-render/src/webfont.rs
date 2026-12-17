//! Web font containers (WOFF 1, WOFF 2) unpacked to plain sfnt
//! (TrueType / OpenType) data that the platform font system loads.

use std::io::Read;

/// Largest font file accepted, packed or unpacked.
const MAX_FONT_BYTES: usize = 32 << 20;

/// sfnt bytes for a downloaded font file, or `None` when it is not a font
/// this engine can load.
pub fn to_sfnt(data: &[u8]) -> Option<Vec<u8>> {
    if data.len() > MAX_FONT_BYTES || data.len() < 12 {
        return None;
    }
    let sfnt = match &data[..4] {
        b"wOF2" => woff2::decode::convert_woff2_to_ttf(&mut &data[..]).ok()?,
        b"wOFF" => woff1(data)?,
        [0, 1, 0, 0] | b"OTTO" | b"true" => data.to_vec(),
        _ => return None,
    };
    (sfnt.len() <= MAX_FONT_BYTES && sfnt.len() >= 12).then_some(sfnt)
}

fn be16(d: &[u8], at: usize) -> Option<u16> {
    Some(u16::from_be_bytes(d.get(at..at + 2)?.try_into().ok()?))
}

fn be32(d: &[u8], at: usize) -> Option<u32> {
    Some(u32::from_be_bytes(d.get(at..at + 4)?.try_into().ok()?))
}

/// WOFF 1.0 (W3C Recommendation, 2012): zlib-compressed tables.
fn woff1(d: &[u8]) -> Option<Vec<u8>> {
    let flavor = be32(d, 4)?;
    let num = usize::from(be16(d, 12)?);
    if num == 0 || num > 512 {
        return None;
    }
    // Output: sfnt header, table records, then 4-byte aligned table data.
    let mut entry_selector = 0u16;
    while (2usize << entry_selector) <= num {
        entry_selector += 1;
    }
    let search_range = (1u16 << entry_selector) * 16;
    let mut out = Vec::new();
    out.extend_from_slice(&flavor.to_be_bytes());
    out.extend_from_slice(&(num as u16).to_be_bytes());
    out.extend_from_slice(&search_range.to_be_bytes());
    out.extend_from_slice(&entry_selector.to_be_bytes());
    out.extend_from_slice(&((num as u16) * 16 - search_range).to_be_bytes());
    let mut data_at = 12 + num * 16;
    let mut tables = Vec::with_capacity(num);
    for k in 0..num {
        let e = 44 + k * 20;
        let (tag, offset, comp, orig, checksum) = (
            be32(d, e)?,
            be32(d, e + 4)? as usize,
            be32(d, e + 8)? as usize,
            be32(d, e + 12)? as usize,
            be32(d, e + 16)?,
        );
        if orig > MAX_FONT_BYTES || comp > orig {
            return None;
        }
        let packed = d.get(offset..offset.checked_add(comp)?)?;
        let table = if comp == orig {
            packed.to_vec()
        } else {
            let mut t = Vec::with_capacity(orig);
            flate2::read::ZlibDecoder::new(packed)
                .take(orig as u64)
                .read_to_end(&mut t)
                .ok()?;
            if t.len() != orig {
                return None;
            }
            t
        };
        out.extend_from_slice(&tag.to_be_bytes());
        out.extend_from_slice(&checksum.to_be_bytes());
        out.extend_from_slice(&(data_at as u32).to_be_bytes());
        out.extend_from_slice(&(orig as u32).to_be_bytes());
        data_at += orig.next_multiple_of(4);
        if data_at > MAX_FONT_BYTES {
            return None;
        }
        tables.push(table);
    }
    for t in tables {
        let pad = t.len().next_multiple_of(4) - t.len();
        out.extend_from_slice(&t);
        out.extend(std::iter::repeat_n(0, pad));
    }
    Some(out)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Write;

    #[test]
    fn woff1_round_trips_to_sfnt() {
        // A two-table sfnt-like payload; one table compressed, one stored.
        let a = b"abcdefabcdefabcdefabcdefabcdefabcdef".to_vec();
        let b = b"xyz".to_vec();
        let mut z = flate2::write::ZlibEncoder::new(Vec::new(), flate2::Compression::best());
        z.write_all(&a).expect("compress");
        let za = z.finish().expect("compress");
        let mut w = Vec::new();
        w.extend_from_slice(b"wOFF");
        w.extend_from_slice(&0x0001_0000u32.to_be_bytes());
        w.extend_from_slice(&[0; 4]); // length (unchecked)
        w.extend_from_slice(&2u16.to_be_bytes());
        w.resize(44, 0);
        let data0 = 44 + 2 * 20;
        let data1 = data0 + za.len();
        for (tag, off, comp, orig) in [
            (*b"aaaa", data0, za.len(), a.len()),
            (*b"bbbb", data1, b.len(), b.len()),
        ] {
            w.extend_from_slice(&tag);
            for n in [off, comp, orig, 7] {
                w.extend_from_slice(&(n as u32).to_be_bytes());
            }
        }
        w.extend_from_slice(&za);
        w.extend_from_slice(&b);
        let sfnt = to_sfnt(&w).expect("decodes");
        assert_eq!(&sfnt[..6], &[0, 1, 0, 0, 0, 2]);
        let off_a = be32(&sfnt, 12 + 8).expect("offset") as usize;
        assert_eq!(&sfnt[off_a..off_a + a.len()], &a[..]);
        let off_b = be32(&sfnt, 28 + 8).expect("offset") as usize;
        assert_eq!(off_b % 4, 0);
        assert_eq!(&sfnt[off_b..off_b + 3], b"xyz");
        assert!(to_sfnt(b"not a font at all").is_none());
    }
}
