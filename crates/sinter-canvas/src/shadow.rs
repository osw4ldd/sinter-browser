//! The blur of shadows: three box blurs, which the standard's Gaussian (sigma of half
//! `shadowBlur`) is within a few percent of.

use crate::{Error, alloc};

/// Largest standard deviation; a wider blur is invisible and only costs memory.
const MAX_SIGMA: f64 = 100.0;

/// The box blurs as (cells before, cells after), and how far they reach.
pub(crate) fn boxes(blur: f64) -> ([(usize, usize); 3], i32) {
    let sigma = (blur / 2.0).min(MAX_SIGMA);
    // Filter Effects, `feGaussianBlur`.
    let d = (sigma * 3.0 * std::f64::consts::TAU.sqrt() / 4.0 + 0.5).floor() as usize;
    if d < 2 {
        return ([(0, 0); 3], 0);
    }
    let h = d / 2;
    let passes = if d % 2 == 1 {
        [(h, h); 3]
    } else {
        [(h, h - 1), (h - 1, h), (h, h)]
    };
    let reach: usize = passes.iter().map(|p| p.0.max(p.1)).sum();
    (passes, reach as i32)
}

fn pass(line: &[u8], out: &mut [u8], (before, after): (usize, usize)) {
    let size = (before + after + 1) as u32;
    let at = |i: usize| line.get(i).map_or(0, |&v| u32::from(v));
    let mut sum: u32 = (0..after).map(at).sum();
    for (i, o) in out.iter_mut().enumerate() {
        sum += at(i + after);
        if let Some(gone) = i.checked_sub(before + 1) {
            sum -= at(gone);
        }
        *o = ((sum + size / 2) / size) as u8;
    }
}

/// Blurs an alpha buffer of `width` columns in place; outside it is transparent.
pub(crate) fn blur(data: &mut [u8], width: usize, blur: f64) -> Result<(), Error> {
    let (passes, reach) = boxes(blur);
    if reach == 0 || width == 0 {
        return Ok(());
    }
    let height = data.len() / width;
    let longest = width.max(height);
    let mut a = alloc(longest)?;
    let mut b = alloc(longest)?;
    let mut run = |a: &mut Vec<u8>, b: &mut Vec<u8>, n: usize| {
        for p in passes {
            pass(&a[..n], &mut b[..n], p);
            std::mem::swap(a, b);
        }
    };
    for row in data.chunks_exact_mut(width) {
        a[..width].copy_from_slice(row);
        run(&mut a, &mut b, width);
        row.copy_from_slice(&a[..width]);
    }
    for x in 0..width {
        for y in 0..height {
            a[y] = data[y * width + x];
        }
        run(&mut a, &mut b, height);
        for y in 0..height {
            data[y * width + x] = a[y];
        }
    }
    Ok(())
}
