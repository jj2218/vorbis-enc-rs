//! The oracle build reproduces the strict aoTuV streams measured before the port (q 0.5; the
//! SHA-256 of the whole Ogg stream): thetest16/44/48 mono and the
//! 44.1 kHz stereo input; and the Lancer copy its 44.1 kHz mono stream (`920a75b0…`, the cc
//! release build: proves the baseline is Lancer as `vorbis_rs` builds it). Lancer is -O3 float
//! calling libm, so that hash holds only on the toolchain it was measured with
//! ([`LANCER_TOOLCHAIN`]); elsewhere (GitHub's runners: vorbis-enc 0.1.1's CI) the stream must be
//! Ogg within 10% of the strict stream's size, its hash printed. One summary line.
use aotuv_sys::{Mode, STRICT, encode, lancer, spike_pcm, thetest};
use std::io::Write;
use std::process::{Command, Stdio};

const HASHES: [(u32, usize, &str); 4] = [
    (
        16,
        1,
        "ed0a63e6dfeca084281674b5d2e32bbb6be01c42f085e06f7c7c30059a62458d",
    ),
    (
        44,
        1,
        "bb18461c79be3acfb6bdaea18b8342dc3fd50a9f4b88372540b565878d610528",
    ),
    (
        48,
        1,
        "b14adf6a90bb257b9a8bffb618d694e85f8fdbbcd071f957a890b2e43ca13afc",
    ),
    (
        44,
        2,
        "e9485694522b85ad0666a13de175ef44ac4e00dd0ed9005b50fefeca65cff547",
    ),
];

/// The toolchain Lancer's pinned hash was measured with (the dev container, 2026-11-21), as
/// `build.rs` names it.
const LANCER_TOOLCHAIN: &str = "gcc 12.2.0, glibc 2.36";

fn sha256(d: &[u8]) -> String {
    let mut c = Command::new("sha256sum")
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .spawn()
        .expect("sha256sum");
    c.stdin.take().unwrap().write_all(d).unwrap();
    let o = c.wait_with_output().unwrap();
    String::from_utf8_lossy(&o.stdout)[..64].to_string()
}

#[test]
fn spike_hashes() {
    for (khz, ch, want) in HASHES {
        let (rate, pcm) = thetest(khz);
        let s = encode(STRICT, rate as i64, Mode::Vbr(0.5), &spike_pcm(&pcm, ch)).unwrap();
        assert_eq!(sha256(&s), want, "thetest{khz} × {ch} ch");
    }
    let l = match lancer::API {
        Some(api) => {
            let (rate, pcm) = thetest(44);
            let s = encode(api, rate as i64, Mode::Vbr(0.5), &spike_pcm(&pcm, 1)).unwrap();
            let built = option_env!("AOTUV_LANCER_TOOLCHAIN").unwrap_or("unknown");
            if built == LANCER_TOOLCHAIN {
                assert_eq!(&sha256(&s)[..8], "920a75b0", "Lancer thetest44 ({built})");
                "; Lancer's 44.1 kHz mono too"
            } else {
                let strict = encode(STRICT, rate as i64, Mode::Vbr(0.5), &spike_pcm(&pcm, 1));
                let n = strict.unwrap().len();
                assert!(
                    s.starts_with(b"OggS"),
                    "Lancer thetest44 ({built}): no Ogg stream"
                );
                assert!(
                    s.len().abs_diff(n) * 10 <= n,
                    "Lancer thetest44 ({built}): {} bytes, strict {n}",
                    s.len()
                );
                println!(
                    "aotuv-sys: Lancer thetest44 on {built}: {}",
                    &sha256(&s)[..8]
                );
                "; Lancer's 44.1 kHz mono an Ogg stream (hash pinned on another toolchain)"
            }
        }
        None => "; no Lancer copy on this target",
    };
    println!(
        "aotuv-sys: the spike's 4 strict streams reproduce (thetest16/44/48 mono, 44.1 kHz stereo){l}"
    );
}
