//! NV12 to BGRA conversion.
//!
//! Decoders produce NV12: a plane of luma, then one of interleaved chroma at half
//! the resolution. The matrix and range come from the stream or, when it does not
//! say, from the picture height as in other browsers.

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Matrix {
    Bt601,
    Bt709,
    Bt2020,
}

impl Matrix {
    /// What untagged video of this height uses.
    pub fn guess(height: u32) -> Self {
        if height >= 720 {
            Matrix::Bt709
        } else {
            Matrix::Bt601
        }
    }
}

/// A decoded surface.
#[derive(Debug, Clone, Copy)]
pub struct Nv12<'a> {
    pub luma: &'a [u8],
    pub chroma: &'a [u8],
    /// Bytes from one row to the next, in both planes.
    pub stride: usize,
    /// The visible part.
    pub x: usize,
    pub y: usize,
    pub width: usize,
    pub height: usize,
    pub matrix: Matrix,
    /// Luma uses 0 to 255 instead of 16 to 235.
    pub full_range: bool,
}

/// Fractional bits of the fixed-point factors.
const BITS: u32 = 13;

/// Factors of the conversion, fixed point.
#[derive(Clone, Copy)]
struct Factors {
    black: i32,
    luma: i32,
    red_v: i32,
    green_u: i32,
    green_v: i32,
    blue_u: i32,
}

impl Factors {
    fn new(matrix: Matrix, full_range: bool) -> Self {
        let (kr, kb) = match matrix {
            Matrix::Bt601 => (0.299, 0.114),
            Matrix::Bt709 => (0.2126, 0.0722),
            Matrix::Bt2020 => (0.2627, 0.0593),
        };
        let kg = 1.0 - kr - kb;
        let (black, luma, chroma) = if full_range {
            (0, 1.0, 1.0)
        } else {
            (16, 255.0 / 219.0, 255.0 / 224.0)
        };
        let fixed = |v: f64| (v * f64::from(1 << BITS)).round() as i32;
        let (v, u) = (2.0 * (1.0 - kr) * chroma, 2.0 * (1.0 - kb) * chroma);
        Factors {
            black,
            luma: fixed(luma),
            red_v: fixed(v),
            green_u: fixed(u * kb / kg),
            green_v: fixed(v * kr / kg),
            blue_u: fixed(u),
        }
    }

    #[inline(always)]
    fn pixel(self, y: u8, u: u8, v: u8) -> [u8; 4] {
        let (u, v) = (i32::from(u) - 128, i32::from(v) - 128);
        let y = (i32::from(y) - self.black) * self.luma + (1 << (BITS - 1));
        let byte = |c: i32| (c >> BITS).clamp(0, 255) as u8;
        [
            byte(y + self.blue_u * u),
            byte(y - self.green_u * u - self.green_v * v),
            byte(y + self.red_v * v),
            255,
        ]
    }

    fn row(self, luma: &[u8], chroma: &[u8], out: &mut [u8]) {
        let (pairs, last) = out.as_chunks_mut::<8>();
        let (lumas, last_luma) = luma.as_chunks::<2>();
        let chromas = chroma.as_chunks::<2>().0;
        for ((o, y), c) in pairs.iter_mut().zip(lumas).zip(chromas) {
            let (a, b) = (self.pixel(y[0], c[0], c[1]), self.pixel(y[1], c[0], c[1]));
            *o = [a[0], a[1], a[2], a[3], b[0], b[1], b[2], b[3]];
        }
        if let (Some(&y), Some(c)) = (last_luma.first(), chromas.last()) {
            last.copy_from_slice(&self.pixel(y, c[0], c[1]));
        }
    }
}

impl Nv12<'_> {
    /// The visible part as opaque BGRA, or `None` if the surface is too small for it.
    pub fn to_bgra(self) -> Option<Vec<u8>> {
        // Chroma covers pairs of columns and rows.
        let (x, y) = (self.x & !1, self.y & !1);
        let (width, height) = (self.width, self.height);
        let wide = width.next_multiple_of(2);
        if width == 0
            || height == 0
            || x + wide > self.stride
            || (y + height - 1) * self.stride + x + width > self.luma.len()
            || (y + height - 1) / 2 * self.stride + x + wide > self.chroma.len()
        {
            return None;
        }
        let factors = Factors::new(self.matrix, self.full_range);
        let mut out = vec![0; width * height * 4];
        let convert = |first: usize, rows: &mut [u8]| {
            for (i, out) in rows.chunks_exact_mut(width * 4).enumerate() {
                let row = y + first + i;
                let luma = &self.luma[row * self.stride + x..][..width];
                let chroma = &self.chroma[row / 2 * self.stride + x..][..wide];
                factors.row(luma, chroma, out);
            }
        };
        // Large pictures are shared out between threads.
        let threads = if height >= 720 {
            std::thread::available_parallelism().map_or(1, |n| n.get().min(4))
        } else {
            1
        };
        let rows = height.div_ceil(threads);
        std::thread::scope(|s| {
            let mut parts = out.chunks_mut(rows * width * 4).enumerate();
            let own = parts.next();
            for (i, part) in parts {
                s.spawn(move || convert(i * rows, part));
            }
            if let Some((_, part)) = own {
                convert(0, part);
            }
        });
        Some(out)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A 2x2 picture of one color.
    fn one(y: u8, u: u8, v: u8, matrix: Matrix, full_range: bool) -> [u8; 4] {
        let out = Nv12 {
            luma: &[y; 4],
            chroma: &[u, v],
            stride: 2,
            x: 0,
            y: 0,
            width: 2,
            height: 2,
            matrix,
            full_range,
        }
        .to_bgra()
        .unwrap();
        assert_eq!(out.len(), 16);
        assert!(out.as_chunks::<4>().0.iter().all(|p| *p == out[..4]));
        [out[0], out[1], out[2], out[3]]
    }

    fn near(got: [u8; 4], want: [u8; 4]) {
        let ok = got.iter().zip(want).all(|(a, b)| a.abs_diff(b) <= 2);
        assert!(ok, "{got:?}, not {want:?}");
    }

    #[test]
    fn known_colors() {
        for m in [Matrix::Bt601, Matrix::Bt709, Matrix::Bt2020] {
            near(one(16, 128, 128, m, false), [0, 0, 0, 255]);
            near(one(235, 128, 128, m, false), [255, 255, 255, 255]);
            near(one(128, 128, 128, m, true), [128, 128, 128, 255]);
            // Out of range values are clamped.
            near(one(255, 128, 128, m, false), [255, 255, 255, 255]);
            near(one(0, 128, 128, m, false), [0, 0, 0, 255]);
        }
        let red = [0, 0, 255, 255];
        near(one(81, 90, 240, Matrix::Bt601, false), red);
        near(one(63, 102, 240, Matrix::Bt709, false), red);
        near(one(74, 97, 240, Matrix::Bt2020, false), red);
        near(one(76, 85, 255, Matrix::Bt601, true), red);
        near(one(32, 240, 118, Matrix::Bt709, false), [255, 0, 0, 255]);
    }

    #[test]
    fn visible_part_of_a_surface() {
        // 6x4 surface with an odd-sized 3x3 picture at (2, 0); luma numbers the pixels.
        let luma: Vec<u8> = (0..24).map(|i| 100 + i).collect();
        let chroma = [128; 12];
        let pic = Nv12 {
            luma: &luma,
            chroma: &chroma,
            stride: 6,
            x: 2,
            y: 0,
            width: 3,
            height: 3,
            matrix: Matrix::Bt601,
            full_range: true,
        };
        let grey: Vec<u8> = pic.to_bgra().unwrap().iter().step_by(4).copied().collect();
        assert_eq!(grey, [102, 103, 104, 108, 109, 110, 114, 115, 116]);

        // Surfaces that are too small are refused, not read past the end.
        for (luma, chroma, x) in [
            (&luma[..16], &chroma[..], 2),
            (&luma[..], &chroma[..8], 2),
            (&luma[..], &chroma[..], 4),
        ] {
            let small = Nv12 {
                luma,
                chroma,
                x,
                ..pic
            };
            assert!(small.to_bgra().is_none());
        }
    }

    #[test]
    fn large_pictures_equal_small_ones() {
        // Rows are converted in parallel; every one must land in its place.
        let (w, h) = (64, 1000);
        let luma: Vec<u8> = (0..w * h).map(|i| (i / w % 200) as u8 + 20).collect();
        let pic = Nv12 {
            luma: &luma,
            chroma: &vec![128; w * h / 2],
            stride: w,
            x: 0,
            y: 0,
            width: w,
            height: h,
            matrix: Matrix::Bt709,
            full_range: true,
        };
        let out = pic.to_bgra().unwrap();
        for y in 0..h {
            assert_eq!(out[y * w * 4], (y % 200) as u8 + 20, "row {y}");
        }
    }
}
