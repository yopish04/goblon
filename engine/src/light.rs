//! Light mixing: halftone dots seen from a little distance. The eye (like any colour
//! meter) averages the light that the dots and the bare shirt between them reflect,
//! i.e. linear sRGB values (Murray-Davies), not the stored sRGB numbers: 50 % white
//! dots on a black shirt look like sRGB 188, not 128. Used by the precise tone
//! (`render::Tone::Presisi`) and by the zoomed-out previews.

use std::sync::OnceLock;

use rayon::prelude::*;

/// sRGB value (0..1) -> linear light, exact
#[inline]
pub fn lin_exact(c: f32) -> f32 {
    let c = c.clamp(0.0, 1.0);
    if c <= 0.04045 {
        c / 12.92
    } else {
        ((c + 0.055) / 1.055).powf(2.4)
    }
}

/// linear light (0..1) -> sRGB value, exact
#[inline]
pub fn srgb_exact(c: f32) -> f32 {
    let c = c.clamp(0.0, 1.0);
    if c <= 0.003_130_8 {
        c * 12.92
    } else {
        1.055 * c.powf(1.0 / 2.4) - 0.055
    }
}

const N: usize = 4096;

/// both conversions as tables (4096 steps, linear in between: within 3e-5 of the exact
/// curves), for the per-pixel work
pub struct Light {
    to_lin: Vec<f32>,
    to_srgb: Vec<f32>,
    lin8: [f32; 256],
}

/// the shared tables
pub fn light() -> &'static Light {
    static L: OnceLock<Light> = OnceLock::new();
    L.get_or_init(|| {
        let mut lin8 = [0f32; 256];
        for (i, v) in lin8.iter_mut().enumerate() {
            *v = lin_exact(i as f32 / 255.0);
        }
        Light {
            to_lin: (0..=N).map(|i| lin_exact(i as f32 / N as f32)).collect(),
            to_srgb: (0..=N).map(|i| srgb_exact(i as f32 / N as f32)).collect(),
            lin8,
        }
    })
}

#[inline]
fn lerp(t: &[f32], v: f32) -> f32 {
    // NaN and below 0 -> 0, above 1 -> 1
    let x = if v > 0.0 { v.min(1.0) * N as f32 } else { 0.0 };
    let i = (x as usize).min(N - 1);
    t[i] + (t[i + 1] - t[i]) * (x - i as f32)
}

impl Light {
    /// sRGB value 0..1 -> linear light (clamped to 0..1)
    #[inline]
    pub fn lin(&self, v: f32) -> f32 {
        lerp(&self.to_lin, v)
    }

    /// linear light 0..1 -> sRGB value (clamped to 0..1)
    #[inline]
    pub fn srgb(&self, v: f32) -> f32 {
        lerp(&self.to_srgb, v)
    }

    /// an 8-bit sRGB value -> linear light (exact)
    #[inline]
    pub fn lin8(&self, v: u8) -> f32 {
        self.lin8[v as usize]
    }
}

/// how far `t` is from the shirt `s` (both linear, per channel), as the share of the
/// way to the farthest value the channel can reach (0 or 1): the smallest share of
/// printed pixels that can mix to `t` with dots of some colour in 0..1
#[inline]
pub fn reach(t: [f32; 3], s: [f32; 3]) -> f32 {
    let mut d = 0f32;
    for ch in 0..3 {
        let v = if t[ch] > s[ch] {
            (t[ch] - s[ch]) / (1.0 - s[ch]).max(1e-6)
        } else {
            (s[ch] - t[ch]) / s[ch].max(1e-6)
        };
        d = d.max(v);
    }
    d.min(1.0)
}

/// straight-alpha RGBA8 that, drawn over the shirt colour `shirt` (sRGB 0..1) the way
/// screens blend (on sRGB values), shows the light mix of `n` pixels: `opaque` of them
/// print, their linear colours adding up to `sum`, the others are bare shirt. Alpha is
/// the printed share, raised only as far as the mixed colour needs (light dots on a dark
/// shirt mix lighter than any colour at their share would show when blended on sRGB
/// values)
pub fn seen_over(sum: [f32; 3], opaque: f32, n: f32, shirt: [f32; 3]) -> [u8; 4] {
    if !(opaque > 0.0 && n > 0.0) {
        return [0; 4];
    }
    let a = (opaque / n).min(1.0);
    let mut t = [0f32; 3];
    for ch in 0..3 {
        t[ch] = srgb_exact((sum[ch] + (n - opaque).max(0.0) * lin_exact(shirt[ch])) / n);
    }
    // the share of colour (at most 1) that blended on sRGB values reaches t
    let a2 = a.max(reach(t, shirt)).min(1.0);
    let mut o = [0u8; 4];
    for ch in 0..3 {
        let c = (t[ch] - (1.0 - a2) * shirt[ch]) / a2.max(1e-6);
        o[ch] = (c.clamp(0.0, 1.0) * 255.0).round() as u8;
    }
    o[3] = (a2 * 255.0).round() as u8;
    o
}

/// box average (f x f pixels each) of an RGBA8 region [x0, x0 + tw f) x [y0, ..) of a
/// w x h print, as the light mix over `shirt` (see `seen_over`): what the print looks
/// like from a distance. Alpha weights the pixel (0 = bare shirt)
#[allow(clippy::too_many_arguments)]
pub fn box_light(px: &[u8], w: usize, h: usize, x0: usize, y0: usize, tw: usize, th: usize, f: usize, shirt: [f32; 3]) -> Vec<u8> {
    let l = light();
    let mut out = vec![0u8; tw * th * 4];
    out.par_chunks_mut((tw * 4).max(1)).enumerate().for_each(|(ty, row)| {
        for tx in 0..tw {
            let (mut n, mut op, mut s) = (0f32, 0f32, [0f32; 3]);
            for dy in 0..f {
                let y = y0 + ty * f + dy;
                if y >= h {
                    break;
                }
                for dx in 0..f {
                    let x = x0 + tx * f + dx;
                    if x >= w {
                        break;
                    }
                    let p = &px[(y * w + x) * 4..(y * w + x) * 4 + 4];
                    n += 1.0;
                    if p[3] > 0 {
                        let a = p[3] as f32 / 255.0;
                        op += a;
                        for ch in 0..3 {
                            s[ch] += a * l.lin8(p[ch]);
                        }
                    }
                }
            }
            row[tx * 4..tx * 4 + 4].copy_from_slice(&seen_over(s, op, n, shirt));
        }
    });
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn tables_match_the_curves() {
        let l = light();
        for i in 0..=10_000 {
            let v = i as f32 / 10_000.0;
            assert!((l.lin(v) - lin_exact(v)).abs() < 3e-5, "lin {v}");
            assert!((l.srgb(v) - srgb_exact(v)).abs() < 3e-5, "srgb {v}");
            assert!((srgb_exact(lin_exact(v)) - v).abs() < 1e-4);
        }
        assert_eq!(l.lin(-1.0), 0.0);
        assert_eq!(l.lin(f32::NAN), 0.0);
        assert_eq!(l.lin(2.0), 1.0);
        for v in 0..=255u8 {
            assert_eq!(l.lin8(v), lin_exact(v as f32 / 255.0));
        }
    }

    /// blend `o` over `shirt` the way the screen does (sRGB values)
    fn blend(o: [u8; 4], shirt: [f32; 3]) -> [f32; 3] {
        let a = o[3] as f32 / 255.0;
        [0, 1, 2].map(|ch| a * o[ch] as f32 / 255.0 + (1.0 - a) * shirt[ch])
    }

    #[test]
    fn seen_over_shows_the_light_mix() {
        // half the pixels white on black: linear 0.5 = sRGB 0.735
        let o = seen_over([2.0; 3], 2.0, 4.0, [0.0; 3]);
        let b = blend(o, [0.0; 3]);
        assert!((b[0] - srgb_exact(0.5)).abs() < 3.0 / 255.0, "{o:?} {b:?}");
        // half black on white: linear 0.5 again
        let o = seen_over([0.0; 3], 2.0, 4.0, [1.0; 3]);
        assert!((blend(o, [1.0; 3])[1] - srgb_exact(0.5)).abs() < 3.0 / 255.0, "{o:?}");
        // red dots on navy, any share: the blend is the light mix
        let navy = [0.12, 0.23, 0.54];
        for k in 1..=8 {
            let (op, n) = (k as f32, 8.0);
            let o = seen_over([op, 0.0, 0.0], op, n, navy);
            let want = [0, 1, 2].map(|ch| srgb_exact((op * [1.0, 0.0, 0.0][ch] + (n - op) * lin_exact(navy[ch])) / n));
            let got = blend(o, navy);
            for ch in 0..3 {
                assert!((got[ch] - want[ch]).abs() < 3.0 / 255.0, "{k}: {o:?} {got:?} {want:?}");
            }
        }
        // nothing printed: transparent; everything printed: the colour itself, opaque
        assert_eq!(seen_over([0.0; 3], 0.0, 9.0, navy), [0; 4]);
        let c = [0.2f32, 0.5, 0.9];
        let o = seen_over(c.map(|v| 3.0 * lin_exact(v)), 3.0, 3.0, navy);
        assert_eq!(o[3], 255);
        for ch in 0..3 {
            assert!((o[ch] as f32 - c[ch] * 255.0).abs() <= 1.0, "{o:?}");
        }
    }

    #[test]
    fn box_light_averages_light() {
        // a 2 x 2 checker of white / transparent on a black shirt, one output pixel
        let px = [255, 255, 255, 255, 0, 0, 0, 0, 0, 0, 0, 0, 255, 255, 255, 255];
        let o = box_light(&px, 2, 2, 0, 0, 1, 1, 2, [0.0; 3]);
        let b = blend([o[0], o[1], o[2], o[3]], [0.0; 3]);
        assert!((b[0] - srgb_exact(0.5)).abs() < 3.0 / 255.0, "{o:?}");
    }
}
