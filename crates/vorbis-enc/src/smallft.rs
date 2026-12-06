//! The real forward FFT (`smallft.c`, FFTPACK's `rfftf`), as mapping0 runs it on each block
//! for the psychoacoustic model. Vorbis block sizes are powers of two, so only the radix-4 and
//! radix-2 passes (`dradf4`, `dradf2`) are ported; the general radix (`dradfg`, factors 3 and 5)
//! is never reached. In the C's operation order.

/// `drft_lookup`: `trigcache` (the first `n` floats are the transform's scratch, then the
/// twiddles `wa`) and `splitcache` (`ifac`: n, factor count, factors).
#[derive(Clone, Debug)]
pub(crate) struct Drft {
    n: usize,
    pub(crate) trigcache: Vec<f32>,
    splitcache: [i32; 32],
}

impl Drft {
    /// `drft_init`: `n` a power of two ≥ 2.
    pub(crate) fn new(n: usize) -> Self {
        assert!(n.is_power_of_two() && n >= 2);
        let mut d = Drft {
            n,
            trigcache: vec![0.0; 3 * n],
            splitcache: [0; 32],
        };
        drfti1(n, &mut d.trigcache[n..], &mut d.splitcache);
        d
    }

    /// `drft_forward`: `data[..n]` in place (FFTPACK's half-complex order).
    pub(crate) fn forward(&mut self, data: &mut [f32]) {
        let n = self.n;
        let (ch, wa) = self.trigcache.split_at_mut(n);
        drftf1(n, &mut data[..n], ch, wa, &self.splitcache);
    }
}

/// `drfti1`: factor `n` (4s first, then 2s, a 2 moved to the front) and the twiddles.
fn drfti1(n: usize, wa: &mut [f32], ifac: &mut [i32; 32]) {
    const NTRYH: [usize; 4] = [4, 2, 3, 5];
    #[allow(clippy::excessive_precision, clippy::approx_constant)] // the C's `static float tpi`
    const TPI: f32 = 6.283_185_307_179_586_48;
    let mut ntry = 0;
    let mut j = 0;
    let mut nl = n;
    let mut nf = 0;
    'next: loop {
        // L101
        ntry = if j < 4 { NTRYH[j] } else { ntry + 2 };
        j += 1;
        loop {
            // L104
            let nq = nl / ntry;
            if nl - ntry * nq != 0 {
                continue 'next;
            }
            nf += 1;
            ifac[nf + 1] = ntry as i32;
            nl = nq;
            if ntry == 2 && nf != 1 {
                for i in 1..nf {
                    let ib = nf - i + 1;
                    ifac[ib + 1] = ifac[ib];
                }
                ifac[2] = 2;
            }
            if nl == 1 {
                break 'next;
            }
        }
    }
    ifac[0] = n as i32;
    ifac[1] = nf as i32;
    let argh = TPI / n as f32;
    let mut is = 0;
    let mut l1 = 1;
    for k1 in 0..nf - 1 {
        let ip = ifac[k1 + 2] as usize;
        let mut ld = 0;
        let l2 = l1 * ip;
        let ido = n / l2;
        for _ in 0..ip - 1 {
            ld += l1;
            let mut i = is;
            let argld = ld as f32 * argh;
            let mut fi = 0f32;
            let mut ii = 2;
            while ii < ido {
                fi += 1.0;
                let arg = fi * argld;
                // the C's double cos/sin of the float argument, rounded to float on store
                wa[i] = (arg as f64).cos() as f32;
                wa[i + 1] = (arg as f64).sin() as f32;
                i += 2;
                ii += 2;
            }
            is += ido;
        }
        l1 = l2;
    }
}

/// `dradf2`: one radix-2 pass, `cc` → `ch`; `wa1` from offset `w`.
///
/// Lanes: the two input halves and each k's `2·ido` output block as exact slices, the twiddle
/// loop a zip over (re, im) pairs (ascending and descending outputs), so it has no index
/// checks and vectorises. Every element is the C's expression; only the address math moved
/// (each element is written once and `cc` is read-only, so the C's loop order doesn't matter).
fn dradf2(ido: usize, l1: usize, cc: &[f32], ch: &mut [f32], wa: &[f32], w: usize) {
    let t0 = l1 * ido;
    let (c0, c1) = cc[..2 * t0].split_at(t0);
    // twiddle pairs per k: the C's `i` = 2, 4, … < ido
    let m = if ido > 2 { (ido - 1) / 2 } else { 0 };
    let w1 = &wa[w..w + 2 * m];
    for ((o, a0), a1) in ch[..2 * t0]
        .chunks_exact_mut(2 * ido)
        .zip(c0.chunks_exact(ido))
        .zip(c1.chunks_exact(ido))
    {
        o[0] = a0[0] + a1[0];
        o[2 * ido - 1] = a0[0] - a1[0];
        if ido < 2 {
            continue;
        }
        let (q0, q1) = o.split_at_mut(ido);
        let (x0, x1) = (&a0[1..1 + 2 * m], &a1[1..1 + 2 * m]);
        let (ra, rb) = (&mut q0[1..1 + 2 * m], &mut q1[ido - 1 - 2 * m..ido - 1]);
        if ido >= ROW {
            dradf2_row(x0, x1, w1, ra, rb);
        } else {
            dradf2_body(x0, x1, w1, ra, rb);
        }
        if ido % 2 == 1 {
            continue;
        }
        // L105
        q1[0] = -a1[ido - 1];
        q0[ido - 1] = a0[ido - 1];
    }
}

/// Rows at least this long go out of line: as arguments the streams are distinct `noalias`
/// slices, so the loop vectoriser needs no runtime overlap checks. `ido` 4 (one pair) stays
/// inline (`BENCH=kern` fft 2048: 9.8 µs at 16, 12.0 at 4, 11.4 at 64).
const ROW: usize = 16;

#[inline(never)]
fn dradf2_row(x0: &[f32], x1: &[f32], w1: &[f32], ra: &mut [f32], rb: &mut [f32]) {
    dradf2_body(x0, x1, w1, ra, rb);
}

/// The twiddle loop: per pair, `ra` ascending (`ch[t6-1]`, `ch[t6]`), `rb` descending
/// (`ch[t4-1]`, `ch[t4]`).
#[inline(always)]
fn dradf2_body(x0: &[f32], x1: &[f32], w1: &[f32], ra: &mut [f32], rb: &mut [f32]) {
    for ((((x0, x1), w), a), b) in x0
        .as_chunks::<2>()
        .0
        .iter()
        .zip(x1.as_chunks::<2>().0.iter())
        .zip(w1.as_chunks::<2>().0.iter())
        .zip(ra.as_chunks_mut::<2>().0.iter_mut())
        .zip(rb.rchunks_exact_mut(2))
    {
        let tr2 = w[0] * x1[0] + w[1] * x1[1];
        let ti2 = w[0] * x1[1] - w[1] * x1[0];
        a[1] = x0[1] + ti2;
        b[1] = ti2 - x0[1];
        a[0] = x0[0] + tr2;
        b[0] = x0[0] - tr2;
    }
}

#[allow(clippy::excessive_precision, clippy::approx_constant)] // the C's `static float hsqt2`
const HSQT2: f32 = 0.707_106_781_186_547_52;

/// `dradf4`: one radix-4 pass, `cc` → `ch`; `wa1`, `wa2`, `wa3` from offsets `w1`, `w2`, `w3`.
///
/// Lanes as in [`dradf2`]: the four input quarters and each k's `4·ido` output block as exact
/// slices; `ido` 1 (the DC butterfly only) runs across k.
#[allow(clippy::too_many_arguments)]
fn dradf4(
    ido: usize,
    l1: usize,
    cc: &[f32],
    ch: &mut [f32],
    wa: &[f32],
    w1: usize,
    w2: usize,
    w3: usize,
) {
    let t0 = l1 * ido;
    let (c0, rest) = cc[..4 * t0].split_at(t0);
    let (c1, rest) = rest.split_at(t0);
    let (c2, c3) = rest.split_at(t0);
    let ch = &mut ch[..4 * t0];
    if ido == 1 {
        for ((((o, &a0), &a1), &a2), &a3) in ch
            .as_chunks_mut::<4>()
            .0
            .iter_mut()
            .zip(c0)
            .zip(c1)
            .zip(c2)
            .zip(c3)
        {
            let tr1 = a1 + a3;
            let tr2 = a0 + a2;
            o[0] = tr1 + tr2;
            o[3] = tr2 - tr1;
            o[1] = a0 - a2;
            o[2] = a3 - a1;
        }
        return;
    }
    let m = if ido > 2 { (ido - 1) / 2 } else { 0 };
    let w = [
        &wa[w1..w1 + 2 * m],
        &wa[w2..w2 + 2 * m],
        &wa[w3..w3 + 2 * m],
    ];
    for ((((o, a0), a1), a2), a3) in ch
        .chunks_exact_mut(4 * ido)
        .zip(c0.chunks_exact(ido))
        .zip(c1.chunks_exact(ido))
        .zip(c2.chunks_exact(ido))
        .zip(c3.chunks_exact(ido))
    {
        let tr1 = a1[0] + a3[0];
        let tr2 = a0[0] + a2[0];
        o[0] = tr1 + tr2;
        o[4 * ido - 1] = tr2 - tr1;
        o[2 * ido - 1] = a0[0] - a2[0];
        o[2 * ido] = a3[0] - a1[0];
        let (q01, q23) = o.split_at_mut(2 * ido);
        let (q0, q1) = q01.split_at_mut(ido);
        let (q2, q3) = q23.split_at_mut(ido);
        if ido != 2 {
            let x = [
                &a0[1..1 + 2 * m],
                &a1[1..1 + 2 * m],
                &a2[1..1 + 2 * m],
                &a3[1..1 + 2 * m],
            ];
            let r = [
                &mut q0[1..1 + 2 * m],
                &mut q1[ido - 1 - 2 * m..ido - 1],
                &mut q2[1..1 + 2 * m],
                &mut q3[ido - 1 - 2 * m..ido - 1],
            ];
            if ido >= ROW {
                dradf4_row(x, w, r);
            } else {
                dradf4_body(x, w, r);
            }
            if ido & 1 == 1 {
                continue;
            }
        }
        // L105
        let ti1 = -HSQT2 * (a1[ido - 1] + a3[ido - 1]);
        let tr1 = HSQT2 * (a1[ido - 1] - a3[ido - 1]);
        q0[ido - 1] = tr1 + a0[ido - 1];
        q2[ido - 1] = a0[ido - 1] - tr1;
        q1[0] = ti1 - a2[ido - 1];
        q3[0] = ti1 + a2[ido - 1];
    }
}

#[inline(never)]
fn dradf4_row(x: [&[f32]; 4], w: [&[f32]; 3], r: [&mut [f32]; 4]) {
    dradf4_body(x, w, r);
}

/// The twiddle loop: per pair, outputs 0 and 2 ascending, 1 and 3 descending (the C's
/// `t2..t6` walks).
#[inline(always)]
fn dradf4_body(x: [&[f32]; 4], w: [&[f32]; 3], r: [&mut [f32]; 4]) {
    let [a0, a1, a2, a3] = x;
    let [w1, w2, w3] = w;
    let [ra, rb, rc, rd] = r;
    for ((((((((((x0, x1), x2), x3), w1), w2), w3), oa), ob), oc), od) in a0
        .as_chunks::<2>()
        .0
        .iter()
        .zip(a1.as_chunks::<2>().0.iter())
        .zip(a2.as_chunks::<2>().0.iter())
        .zip(a3.as_chunks::<2>().0.iter())
        .zip(w1.as_chunks::<2>().0.iter())
        .zip(w2.as_chunks::<2>().0.iter())
        .zip(w3.as_chunks::<2>().0.iter())
        .zip(ra.as_chunks_mut::<2>().0.iter_mut())
        .zip(rb.rchunks_exact_mut(2))
        .zip(rc.as_chunks_mut::<2>().0.iter_mut())
        .zip(rd.rchunks_exact_mut(2))
    {
        let cr2 = w1[0] * x1[0] + w1[1] * x1[1];
        let ci2 = w1[0] * x1[1] - w1[1] * x1[0];
        let cr3 = w2[0] * x2[0] + w2[1] * x2[1];
        let ci3 = w2[0] * x2[1] - w2[1] * x2[0];
        let cr4 = w3[0] * x3[0] + w3[1] * x3[1];
        let ci4 = w3[0] * x3[1] - w3[1] * x3[0];
        let tr1 = cr2 + cr4;
        let tr4 = cr4 - cr2;
        let ti1 = ci2 + ci4;
        let ti4 = ci2 - ci4;
        let ti2 = x0[1] + ci3;
        let ti3 = x0[1] - ci3;
        let tr2 = x0[0] + cr3;
        let tr3 = x0[0] - cr3;
        oa[0] = tr1 + tr2;
        oa[1] = ti1 + ti2;
        ob[0] = tr3 - ti4;
        ob[1] = tr4 - ti3;
        oc[0] = ti4 + tr3;
        oc[1] = tr4 + ti3;
        od[0] = tr2 - tr1;
        od[1] = ti1 - ti2;
    }
}

/// `drftf1`: the passes, alternating between `c` and the scratch `ch`.
fn drftf1(n: usize, c: &mut [f32], ch: &mut [f32], wa: &[f32], ifac: &[i32; 32]) {
    let nf = ifac[1] as usize;
    let mut na = true;
    let mut l2 = n;
    let mut iw = n;
    for k1 in 0..nf {
        let kh = nf - k1;
        let ip = ifac[kh + 1] as usize;
        let l1 = l2 / ip;
        let ido = n / l2;
        iw -= (ip - 1) * ido;
        na = !na;
        // `wa+iw-1` etc.: offsets into `wa`, the C's 1-based twiddle pointers
        let w = iw - 1;
        match (ip, na) {
            (4, true) => dradf4(ido, l1, ch, c, wa, w, w + ido, w + 2 * ido),
            (4, false) => dradf4(ido, l1, c, ch, wa, w, w + ido, w + 2 * ido),
            (2, true) => dradf2(ido, l1, ch, c, wa, w),
            (2, false) => dradf2(ido, l1, c, ch, wa, w),
            _ => unreachable!("radix {ip}: n is a power of two"),
        }
        l2 = l1;
    }
    if !na {
        c.copy_from_slice(ch);
    }
}

#[cfg(all(test, oracle))]
mod vs_c {
    use super::*;
    use crate::testutil::{Rng, bits, signal};
    use aotuv_sys::Drft as CDrft;

    /// Every power of two 2…8192 (the block sizes are 64…8192): `trigcache`, `splitcache`.
    #[test]
    fn drft_tables_match_c() {
        for k in 1..=13 {
            let n = 1 << k;
            let (r, c) = (Drft::new(n), CDrft::new(n));
            let (ct, cs) = c.tables();
            assert_eq!(bits(&r.trigcache), bits(ct), "trigcache n {n}");
            assert_eq!(&r.splitcache[..], cs, "splitcache n {n}");
        }
    }

    /// 200k transforms over every size, every signal class at every size (the class drawn
    /// from the generator, not from the case number the size comes from); outputs bit for bit.
    #[test]
    fn drft_forward_matches_c() {
        let mut r = Rng::new(12);
        let sizes: Vec<usize> = (1..=13).map(|k| 1 << k).collect();
        let mut rs: Vec<Drft> = sizes.iter().map(|&n| Drft::new(n)).collect();
        let mut cs: Vec<CDrft> = sizes.iter().map(|&n| CDrft::new(n)).collect();
        for case in 0..200_000u64 {
            // half the cases at 2, a quarter at 4, …: every size gets about the same work
            let k = (case % 8192).trailing_zeros().min(12) as usize;
            let n = sizes[k];
            let class = r.u64();
            let mut x = signal(&mut r, class, n);
            let mut xc = x.clone();
            rs[k].forward(&mut x);
            cs[k].forward(&mut xc);
            assert_eq!(bits(&x), bits(&xc), "n {n} case {case}");
        }
    }
}
