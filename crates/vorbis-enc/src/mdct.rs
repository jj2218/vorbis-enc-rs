//! The forward MDCT (`mdct.c`): `n` windowed samples to `n/2` coefficients, a split-radix
//! butterfly network over `n/2` points. Ported in the C's operation order (no contraction).

use core::f64::consts::PI;

/// `cPI3_8`, `cPI2_8`, `cPI1_8` (float literals in the C).
#[allow(clippy::excessive_precision)] // the C's literals as written
const PI3_8: f32 = 0.382_683_432_365_089_771_75;
#[allow(clippy::excessive_precision, clippy::approx_constant)] // the C's literal
const PI2_8: f32 = 0.707_106_781_186_547_524_41;
#[allow(clippy::excessive_precision)] // the C's literal
const PI1_8: f32 = 0.923_879_532_511_286_756_13;

/// `mdct_lookup`: the twiddles (`trig`: n + n/4), the bit reversal (`bitrev`: n/4) and the
/// output scale `4/n`.
#[derive(Clone, Debug)]
pub(crate) struct Mdct {
    n: usize,
    log2n: u32,
    pub(crate) trig: Vec<f32>,
    bitrev: Vec<usize>,
    scale: f32,
}

impl Mdct {
    /// `mdct_init`: `n` a power of two, 64…8192 (Vorbis block sizes; the envelope's 128).
    pub(crate) fn new(n: usize) -> Self {
        assert!(n.is_power_of_two() && (64..=8192).contains(&n));
        let n2 = n >> 1;
        // `rint(log((float)n)/log(2.f))`: exact for a power of two
        let log2n = n.trailing_zeros();
        let mut t = vec![0f32; n + n / 4];
        // the C's double expressions, rounded to float on store (`FLOAT_CONV`)
        for i in 0..n / 4 {
            let a = (PI / n as f64) * (4 * i) as f64;
            let b = (PI / (2 * n) as f64) * (2 * i + 1) as f64;
            t[i * 2] = a.cos() as f32;
            t[i * 2 + 1] = (-a.sin()) as f32;
            t[n2 + i * 2] = b.cos() as f32;
            t[n2 + i * 2 + 1] = b.sin() as f32;
        }
        for i in 0..n / 8 {
            let a = (PI / n as f64) * (4 * i + 2) as f64;
            t[n + i * 2] = (a.cos() * 0.5) as f32;
            t[n + i * 2 + 1] = (-a.sin() * 0.5) as f32;
        }
        let mask = (1usize << (log2n - 1)) - 1;
        let msb = 1usize << (log2n - 2);
        let mut bitrev = vec![0usize; n / 4];
        for i in 0..n / 8 {
            let mut acc = 0;
            let mut j = 0;
            while msb >> j != 0 {
                if (msb >> j) & i != 0 {
                    acc |= 1 << j;
                }
                j += 1;
            }
            // acc < mask (bit 0 is never set: i < n/8), so this is ≥ 0
            bitrev[i * 2] = ((!acc) & mask) - 1;
            bitrev[i * 2 + 1] = acc;
        }
        Mdct {
            n,
            log2n,
            trig: t,
            bitrev,
            scale: 4.0 / n as f32,
        }
    }

    /// `mdct_forward`: `inp[..n]` → `out[..n/2]`; `w[..n]` the work buffer (the C's
    /// `alloca`), any contents: every float is written before it is read.
    ///
    /// Lanes: every loop a zip over exact slices (ascending or descending, the C's pointer
    /// walks), so no index checks and LLVM vectorises; each element is the C's expression.
    pub(crate) fn forward(&self, inp: &[f32], out: &mut [f32], w: &mut [f32]) {
        let n = self.n;
        let (n2, n4, n8) = (n >> 1, n >> 2, n >> 3);
        let (q01, q23) = inp[..n].split_at(n2);
        let (q2, q3) = q23.split_at(n4);
        let out = &mut out[..n2];
        let tr = &self.trig;
        let w = &mut w[..n];
        {
            let (wa, rest) = w[n2..].split_at_mut(n8);
            let (wb, wc) = rest.split_at_mut(n2 - 2 * n8);
            // x0 descends from n2+n4-4, x1 ascends from n2+n4+1, t descends from n2-2; then
            // x0 from n2-4 and x1 from 1; then x0 from n-4 and x1 from n2+1
            prerotate(q2, q3, &tr[n2 - n8..n2], wa, |x0, x1| {
                (x0[2] + x1[1], x0[0] + x1[3])
            });
            prerotate(q01, q01, &tr[n8..n2 - n8], wb, |x0, x1| {
                (x0[2] - x1[1], x0[0] - x1[3])
            });
            prerotate(q3, q2, &tr[..n8], wc, |x0, x1| {
                (-x0[2] - x1[1], -x0[0] - x1[3])
            });
        }
        self.butterflies(&mut w[n2..], n2);
        self.bitreverse(w);
        let (lo, hi) = out.split_at_mut(n4);
        let scale = self.scale;
        for (((x, t), o0), o1) in w[..n2]
            .as_chunks::<2>()
            .0
            .iter()
            .zip(tr[n2..n].as_chunks::<2>().0.iter())
            .zip(lo.iter_mut())
            .zip(hi.iter_mut().rev())
        {
            *o0 = (x[0] * t[0] + x[1] * t[1]) * scale;
            *o1 = (x[0] * t[1] - x[1] * t[0]) * scale;
        }
    }

    /// `mdct_butterflies`: the radix stages over `x[..points]`.
    fn butterflies(&self, x: &mut [f32], points: usize) {
        let tr = &self.trig;
        let mut stages = self.log2n as i32 - 5;
        stages -= 1;
        if stages > 0 {
            butterfly_first(tr, &mut x[..points]);
        }
        let mut i = 1;
        loop {
            stages -= 1;
            if stages <= 0 {
                break;
            }
            for c in x[..points].chunks_exact_mut(points >> i) {
                butterfly_generic(tr, c, 4 << i);
            }
            i += 1;
        }
        for c in x[..points].as_chunks_mut::<32>().0.iter_mut() {
            butterfly_32(c);
        }
    }

    /// `mdct_bitreverse`: reads `x[n/2..]`, writes `x[..n/2]` (w0 ascending, w1 descending).
    fn bitreverse(&self, x: &mut [f32]) {
        let n2 = self.n >> 1;
        let n4 = n2 >> 1;
        let (lo, hi) = x[..self.n].split_at_mut(n2);
        let (la, lb) = lo.split_at_mut(n4);
        // `bitrev` entries are even and < n2-1: the mask changes nothing and drops the checks
        let mask = n2 - 2;
        let pair = |b: usize| {
            let b = b & mask;
            (hi[b], hi[b + 1])
        };
        for (((b, t), a), z) in self.bitrev[..n4]
            .as_chunks::<4>()
            .0
            .iter()
            .zip(self.trig[self.n..self.n + n4].as_chunks::<4>().0.iter())
            .zip(la.as_chunks_mut::<4>().0.iter_mut())
            .zip(lb.rchunks_exact_mut(4))
        {
            let ((x00, x01), (x10, x11)) = (pair(b[0]), pair(b[1]));
            let r0 = x01 - x11;
            let r1 = x00 + x10;
            let r2 = r1 * t[0] + r0 * t[1];
            let r3 = r1 * t[1] - r0 * t[0];
            let r0 = (x01 + x11) * 0.5;
            let r1 = (x00 - x10) * 0.5;
            a[0] = r0 + r2;
            z[2] = r0 - r2;
            a[1] = r1 + r3;
            z[3] = r3 - r1;
            let ((x00, x01), (x10, x11)) = (pair(b[2]), pair(b[3]));
            let r0 = x01 - x11;
            let r1 = x00 + x10;
            let r2 = r1 * t[2] + r0 * t[3];
            let r3 = r1 * t[3] - r0 * t[2];
            let r0 = (x01 + x11) * 0.5;
            let r1 = (x00 - x10) * 0.5;
            a[2] = r0 + r2;
            z[0] = r0 - r2;
            a[3] = r1 + r3;
            z[1] = r3 - r1;
        }
    }
}

/// One pre-rotation loop of `mdct_forward`: `f` gives (r0, r1) from a descending 4-chunk of
/// `x0s` and an ascending one of `x1s`; the twiddles descend in pairs.
#[inline(always)]
fn prerotate(
    x0s: &[f32],
    x1s: &[f32],
    tp: &[f32],
    out: &mut [f32],
    f: impl Fn(&[f32], &[f32]) -> (f32, f32),
) {
    for (((x0, x1), t), o) in x0s
        .rchunks_exact(4)
        .zip(x1s.as_chunks::<4>().0.iter())
        .zip(tp.rchunks_exact(2))
        .zip(out.as_chunks_mut::<2>().0.iter_mut())
    {
        let (r0, r1) = f(x0, x1);
        o[0] = r1 * t[1] + r0 * t[0];
        o[1] = r1 * t[0] - r0 * t[1];
    }
}

/// Four butterfly pairs of a radix stage, `hi`/`lo` eight floats apart by half the stage:
/// pair k (floats 2k, 2k+1) gets twiddle (`t0[k]`, `t1[k]`). Per float the C's `x1 += x2`,
/// `x2 = (x1 − x2)` rotated, in lanes.
#[inline(always)]
fn butterfly_block(hi: &mut [f32], lo: &mut [f32], t0: [f32; 4], t1: [f32; 4]) {
    let (hi, lo): (&mut [f32; 8], &mut [f32; 8]) = (hi.try_into().unwrap(), lo.try_into().unwrap());
    let mut r0 = [0f32; 4];
    let mut r1 = [0f32; 4];
    for k in 0..4 {
        r0[k] = hi[2 * k] - lo[2 * k];
        r1[k] = hi[2 * k + 1] - lo[2 * k + 1];
    }
    for e in 0..8 {
        hi[e] += lo[e];
    }
    for k in 0..4 {
        lo[2 * k] = r1[k] * t1[k] + r0[k] * t0[k];
        lo[2 * k + 1] = r1[k] * t0[k] - r0[k] * t1[k];
    }
}

/// `mdct_butterfly_first`: blocks from the top (x1 from points−8, x2 from points/2−8), the
/// twiddles ascending by 16 (pairs 6, 4, 2, 0 at t, t+4, t+8, t+12).
fn butterfly_first(tr: &[f32], x: &mut [f32]) {
    let points = x.len();
    let (lo, hi) = x.split_at_mut(points >> 1);
    for ((h, l), t) in hi
        .rchunks_exact_mut(8)
        .zip(lo.rchunks_exact_mut(8))
        .zip(tr.as_chunks::<16>().0.iter())
    {
        butterfly_block(h, l, [t[12], t[8], t[4], t[0]], [t[13], t[9], t[5], t[1]]);
    }
}

/// `mdct_butterfly_generic`: as [`butterfly_first`], pairs 6, 4, 2, 0 at t + 0, 1, 2, 3 ×
/// `trigint`.
fn butterfly_generic(tr: &[f32], x: &mut [f32], trigint: usize) {
    let points = x.len();
    let (lo, hi) = x.split_at_mut(points >> 1);
    let ti = trigint;
    for ((h, l), t) in hi
        .rchunks_exact_mut(8)
        .zip(lo.rchunks_exact_mut(8))
        .zip(tr.chunks_exact(4 * ti))
    {
        let t0 = [t[3 * ti], t[2 * ti], t[ti], t[0]];
        let t1 = [t[3 * ti + 1], t[2 * ti + 1], t[ti + 1], t[1]];
        butterfly_block(h, l, t0, t1);
    }
}

/// `mdct_butterfly_8`.
#[inline(always)]
fn butterfly_8(x: &mut [f32]) {
    let r0 = x[6] + x[2];
    let r1 = x[6] - x[2];
    let r2 = x[4] + x[0];
    let r3 = x[4] - x[0];
    x[6] = r0 + r2;
    x[4] = r0 - r2;
    let r0 = x[5] - x[1];
    let r2 = x[7] - x[3];
    x[0] = r1 + r0;
    x[2] = r1 - r0;
    let r0 = x[5] + x[1];
    let r1 = x[7] + x[3];
    x[3] = r2 + r3;
    x[1] = r2 - r3;
    x[7] = r1 + r0;
    x[5] = r1 - r0;
}

/// `mdct_butterfly_16`.
#[inline(always)]
fn butterfly_16(x: &mut [f32]) {
    let r0 = x[1] - x[9];
    let r1 = x[0] - x[8];
    x[8] += x[0];
    x[9] += x[1];
    x[0] = (r0 + r1) * PI2_8;
    x[1] = (r0 - r1) * PI2_8;
    let r0 = x[3] - x[11];
    let r1 = x[10] - x[2];
    x[10] += x[2];
    x[11] += x[3];
    x[2] = r0;
    x[3] = r1;
    let r0 = x[12] - x[4];
    let r1 = x[13] - x[5];
    x[12] += x[4];
    x[13] += x[5];
    x[4] = (r0 - r1) * PI2_8;
    x[5] = (r0 + r1) * PI2_8;
    let r0 = x[14] - x[6];
    let r1 = x[15] - x[7];
    x[14] += x[6];
    x[15] += x[7];
    x[6] = r0;
    x[7] = r1;
    butterfly_8(x);
    butterfly_8(&mut x[8..]);
}

/// `mdct_butterfly_32`.
fn butterfly_32(x: &mut [f32]) {
    let r0 = x[30] - x[14];
    let r1 = x[31] - x[15];
    x[30] += x[14];
    x[31] += x[15];
    x[14] = r0;
    x[15] = r1;
    let r0 = x[28] - x[12];
    let r1 = x[29] - x[13];
    x[28] += x[12];
    x[29] += x[13];
    x[12] = r0 * PI1_8 - r1 * PI3_8;
    x[13] = r0 * PI3_8 + r1 * PI1_8;
    let r0 = x[26] - x[10];
    let r1 = x[27] - x[11];
    x[26] += x[10];
    x[27] += x[11];
    x[10] = (r0 - r1) * PI2_8;
    x[11] = (r0 + r1) * PI2_8;
    let r0 = x[24] - x[8];
    let r1 = x[25] - x[9];
    x[24] += x[8];
    x[25] += x[9];
    x[8] = r0 * PI3_8 - r1 * PI1_8;
    x[9] = r1 * PI3_8 + r0 * PI1_8;
    let r0 = x[22] - x[6];
    let r1 = x[7] - x[23];
    x[22] += x[6];
    x[23] += x[7];
    x[6] = r1;
    x[7] = r0;
    let r0 = x[4] - x[20];
    let r1 = x[5] - x[21];
    x[20] += x[4];
    x[21] += x[5];
    x[4] = r1 * PI1_8 + r0 * PI3_8;
    x[5] = r1 * PI3_8 - r0 * PI1_8;
    let r0 = x[2] - x[18];
    let r1 = x[3] - x[19];
    x[18] += x[2];
    x[19] += x[3];
    x[2] = (r1 + r0) * PI2_8;
    x[3] = (r1 - r0) * PI2_8;
    let r0 = x[0] - x[16];
    let r1 = x[1] - x[17];
    x[16] += x[0];
    x[17] += x[1];
    x[0] = r1 * PI3_8 + r0 * PI1_8;
    x[1] = r1 * PI1_8 - r0 * PI3_8;
    butterfly_16(x);
    butterfly_16(&mut x[16..]);
}

#[cfg(all(test, oracle))]
mod vs_c {
    use super::*;
    use crate::testutil::{Rng, bits, signal};
    use aotuv_sys::Mdct as CMdct;

    /// Every size the encoder can ask for (block sizes 64…8192, the envelope's 128): `trig`
    /// and `bitrev` equal the C's (its libm `cos`/`sin` vs Rust's: the same double, rounded).
    #[test]
    fn mdct_tables_match_c() {
        for k in 6..=13 {
            let n = 1 << k;
            let (r, c) = (Mdct::new(n), CMdct::new(n));
            let (ct, cb) = c.tables();
            assert_eq!(bits(&r.trig), bits(ct), "trig n {n}");
            let cb: Vec<usize> = cb.iter().map(|&b| b as usize).collect();
            assert_eq!(r.bitrev, cb, "bitrev n {n}");
        }
    }

    /// 200k transforms over every size, every signal class at every size (the class drawn
    /// from the generator, not from the case number the size comes from); outputs bit for bit.
    #[test]
    fn mdct_forward_matches_c() {
        let mut r = Rng::new(11);
        let sizes: Vec<usize> = (6..=13).map(|k| 1 << k).collect();
        let (rs, cs): (Vec<_>, Vec<_>) =
            sizes.iter().map(|&n| (Mdct::new(n), CMdct::new(n))).unzip();
        for case in 0..200_000u64 {
            // half the cases at 64, a quarter at 128, …: every size gets the same work
            let k = (case % 128).trailing_zeros().min(7) as usize;
            let n = sizes[k];
            let class = r.u64();
            let x = signal(&mut r, class, n);
            let (mut y, mut yc) = (vec![f32::NAN; n / 2], vec![f32::NAN; n / 2]);
            // a NaN work buffer: every float is written before it is read
            rs[k].forward(&x, &mut y, &mut vec![f32::NAN; n]);
            cs[k].forward(&x, &mut yc);
            assert_eq!(bits(&y), bits(&yc), "n {n} case {case}");
        }
    }
}
