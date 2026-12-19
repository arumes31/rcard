// Copyright (c) 2026 arumes31
//
// Permission is hereby granted, free of charge, to any person obtaining a copy
// of this software and associated documentation files (the "Software"), to deal
// in the Software without restriction, including without limitation the rights
// to use, copy, modify, merge, publish, distribute, sublicense, and/or sell
// copies of the Software, and to permit persons to whom the Software is
// furnished to do so, subject to the following conditions:
//
// The above copyright notice and this permission notice shall be included in
// all copies or substantial portions of the Software.
//
// THE SOFTWARE IS PROVIDED "AS IS", WITHOUT WARRANTY OF ANY KIND, EXPRESS OR
// IMPLIED, INCLUDING BUT NOT LIMITED TO THE WARRANTIES OF MERCHANTABILITY,
// FITNESS FOR A PARTICULAR PURPOSE AND NONINFRINGEMENT. IN NO EVENT SHALL THE
// AUTHORS OR COPYRIGHT HOLDERS BE LIABLE FOR ANY CLAIM, DAMAGES OR OTHER
// LIABILITY, WHETHER IN AN ACTION OF CONTRACT, TORT OR OTHERWISE, ARISING FROM,
// OUT OF OR IN CONNECTION WITH THE SOFTWARE OR THE USE OR OTHER DEALINGS IN THE
// SOFTWARE.

//! internal/service/fingerprint.go: goimagehash.PerceptionHash, bit for bit.
use super::goimg::{Img, Px, nfnt_bilinear, ycbcr_rgba};

/// The Go DCT tables (constant expressions, rounded once by the Go compiler).
const DCT64: [u64; 32] = [0x3ffffd886084cd0c, 0x3fffe9cdad01883a, 0x3fffc26470e19fd4, 0x3fff8764fa714ba9, 0x3fff38f3ac64e589, 0x3ffed740e7684963, 0x3ffe6288ec48e112, 0x3ffddb13b6ccc23c, 0x3ffd4134d14dc93a, 0x3ffc954b213411f5, 0x3ffbd7c0ac6f9529, 0x3ffb090a58150200, 0x3ffa29a7a0462782, 0x3ff93a22499263fc, 0x3ff83b0e0bff976e, 0x3ff72d0837efff97, 0x3ff610b7551d2cdf, 0x3ff4e6cabbe3e5ea, 0x3ff3affa292050ba, 0x3ff26d054cdd12e0, 0x3ff11eb3541b4b24, 0x3fef8ba4dbf89abc, 0x3fecc66e9931c45e, 0x3fe9ef7943a8ed89, 0x3fe7088530fa45a1, 0x3fe4135c94176602, 0x3fe111d262b1f678, 0x3fdc0b826a7e4f62, 0x3fd5e214448b3fcb, 0x3fcf564e56a97314, 0x3fc2d52092ce19f8, 0x3fa92155f7a36678];
const DCT32: [u64; 16] = [0x3ffff621e3796d7e, 0x3fffa7557f08a517, 0x3fff0a7efb9230d8, 0x3ffe212104f686e5, 0x3ffced7af43cc773, 0x3ffb728345196e3e, 0x3ff9b3e047f38741, 0x3ff7b5df226aafaf, 0x3ff57d69348ceca0, 0x3ff30ff7fce17036, 0x3ff073879922ffee, 0x3feb5d1009e15cc2, 0x3fe58f9a75ab1fdd, 0x3fdf19f97b215f1e, 0x3fd2c8106e8e613a, 0x3fb91f65f10dd825];
const DCT16: [u64; 8] = [0x3fffd88da3d12525, 0x3ffe9f4156c62dda, 0x3ffc38b2f180bdb1, 0x3ff8bc806b151741, 0x3ff44cf325091dd7, 0x3fee2b5d3806f63e, 0x3fe294062ed59f04, 0x3fc917a6bc29b438];
const DCT8: [u64; 4] = [0x3fff6297cff75cb0, 0x3ffa9b66290ea1a4, 0x3ff1c73b39ae68c9, 0x3fd8f8b83c69a60c];
const DCT4: [u64; 2] = [0x3ffd906bcf328d46, 0x3fe87de2a6aea964];
const DCT2: u64 = 0x3ff6a09e667f3bcd;

fn table(n: usize) -> &'static [u64] {
    match n {
        64 => &DCT64,
        32 => &DCT32,
        16 => &DCT16,
        8 => &DCT8,
        _ => &DCT4,
    }
}

/// DCT1DFast64 and its forwardTransformStatic32/16/8 helpers share one shape.
fn forward(input: &mut [f64]) {
    let n = input.len();
    if n == 4 {
        return forward4(input);
    }
    let half = n / 2;
    let tab = table(n);
    let mut temp = [0f64; 64];
    for i in 0..half {
        let (x, y) = (input[i], input[n - 1 - i]);
        temp[i] = x + y;
        temp[i + half] = (x - y) / f64::from_bits(tab[i]);
    }
    forward(&mut temp[..half]);
    forward(&mut temp[half..n]);
    for i in 0..half - 1 {
        input[i * 2] = temp[i];
        input[i * 2 + 1] = temp[i + half] + temp[i + half + 1];
    }
    input[n - 2] = temp[half - 1];
    input[n - 1] = temp[n - 1];
}

fn forward4(input: &mut [f64]) {
    let (x0, y0, x1, y1) = (input[0], input[3], input[1], input[2]);
    let mut t0 = x0 + y0;
    let mut t1 = x1 + y1;
    let mut t2 = (x0 - y0) / f64::from_bits(DCT4[0]);
    let mut t3 = (x1 - y1) / f64::from_bits(DCT4[1]);
    let (x, y) = (t0, t1);
    t0 += t1;
    t1 = (x - y) / f64::from_bits(DCT2);
    let (x, y) = (t2, t3);
    t2 += t3;
    t3 = (x - y) / f64::from_bits(DCT2);
    input[0] = t0;
    input[1] = t2 + t3;
    input[2] = t1;
    input[3] = t3;
}

fn gray(r: u32, g: u32, b: u32) -> f64 {
    0.299 * (r / 257) as f64 + 0.587 * (g / 257) as f64 + 0.114 * (b / 256) as f64
}

/// goimagehash.PerceptionHash(img).GetHash() as the int64 Go stored.
pub fn perception_hash(img: &Img) -> i64 {
    let resized = nfnt_bilinear(img, 64, 64);
    let mut px = vec![0f64; 4096];
    if resized.w == 64 && resized.h == 64 {
        for i in 0..64 {
            for j in 0..64 {
                let c = match &resized.px {
                    Px::Ycc(p) => {
                        let k = (i * 64 + j) * 3;
                        ycbcr_rgba(p[k], p[k + 1], p[k + 2])
                    }
                    _ => resized.rgba64(j, i),
                };
                px[j + i * 64] = gray(c[0], c[1], c[2]);
            }
        }
    }
    for i in 0..64 {
        forward(&mut px[i * 64..i * 64 + 64]);
    }
    for i in 0..64 {
        let mut row = [0f64; 64];
        for j in 0..64 {
            row[j] = px[i + j * 64];
        }
        forward(&mut row);
        for j in 0..64 {
            px[i + j * 64] = row[j];
        }
    }
    let mut flat = [0f64; 64];
    for i in 0..8 {
        for j in 0..8 {
            flat[8 * i + j] = px[i * 64 + j];
        }
    }
    let median = median_fast64(flat);
    let mut hash = 0u64;
    for (idx, p) in flat.iter().enumerate() {
        if *p > median {
            hash |= 1 << (64 - idx - 1);
        }
    }
    hash as i64
}

/// etcs.MedianOfPixelsFast64: Go's quickselect, whose result averages two slots
/// of the partially partitioned array (not always the true median).
fn median_fast64(mut seq: [f64; 64]) -> f64 {
    let k = 32;
    let (mut low, mut hi) = (0usize, 63usize);
    while low < hi {
        let pivot = low / 2 + hi / 2;
        let pv = seq[pivot];
        let mut store = low;
        seq.swap(pivot, hi);
        for i in low..hi {
            if seq[i] < pv {
                seq.swap(store, i);
                store += 1;
            }
        }
        seq.swap(hi, store);
        if k <= store {
            hi = store;
        } else {
            low = store + 1;
        }
    }
    seq[k - 1] / 2.0 + seq[k] / 2.0
}

pub fn hamming_distance(a: u64, b: u64) -> i64 {
    (a ^ b).count_ones() as i64
}

/// HashDistance.
#[allow(dead_code)] // used by the duplicate-photo checks once ported
pub fn hash_distance(a: i64, b: i64) -> i64 {
    hamming_distance(a as u64, b as u64)
}

/// FingerprintService with the SCAN_PHASH_* thresholds.
#[derive(Clone, Debug)]
pub struct Fingerprint {
    pub high_conf: i64,
    pub potential: i64,
}
