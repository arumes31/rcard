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

//! The ±3° rotation of image_processor.go; hashing is the scan port
//! (`crate::scan::fingerprint::perception_hash`, goimagehash bit for bit).
use crate::scan::goimg::{Img, Px};

// Go's math.Sincos(±3·π/180), so rotation sampling cannot differ in the last bit.
const SIN3: u64 = 0x3faacbc748efc90d;
const COS3: u64 = 0x3feff4c5ed12e61d;

/// Go: rotateImage (nearest neighbour, white background) for ±3 degrees, into *image.NRGBA.
pub fn rotate(img: &Img, degrees: i32) -> Img {
    let (w, h) = (img.w, img.h);
    let mut out = vec![255u8; w * h * 4];
    let sine = if degrees < 0 { -f64::from_bits(SIN3) } else { f64::from_bits(SIN3) };
    let cosine = f64::from_bits(COS3);
    let cx = (w as f64 - 1.0) / 2.0;
    let cy = (h as f64 - 1.0) / 2.0;
    for y in 0..h {
        for x in 0..w {
            let dx = x as f64 - cx;
            let dy = y as f64 - cy;
            let nx = (cosine * dx + sine * dy + cx).round() as i64;
            let ny = (-sine * dx + cosine * dy + cy).round() as i64;
            if nx >= 0 && (nx as usize) < w && ny >= 0 && (ny as usize) < h {
                let (sx, sy) = (nx as usize, ny as usize);
                let d = (y * w + x) * 4;
                if let Px::Nrgba(p) = &img.px {
                    let s = (sy * w + sx) * 4;
                    out[d..d + 4].copy_from_slice(&p[s..s + 4]);
                    continue;
                }
                // color.NRGBAModel.Convert(source.At(x, y)).
                let c = img.rgba64(sx, sy);
                let a = c[3];
                for k in 0..3 {
                    out[d + k] = match a {
                        0xffff => (c[k] >> 8) as u8,
                        0 => 0,
                        _ => ((c[k] * 0xffff / a) >> 8) as u8,
                    };
                }
                out[d + 3] = (a >> 8) as u8;
            }
        }
    }
    Img { w, h, px: Px::Nrgba(out) }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::scan::fingerprint::perception_hash;

    /// Hashes computed by goimagehash in Go for PNGs written by Go (rust/testdata/catalog).
    #[test]
    fn png_hashes_match_go() {
        let dir = format!("{}/testdata/catalog", env!("CARGO_MANIFEST_DIR"));
        let want: serde_json::Value = serde_json::from_str(&std::fs::read_to_string(format!("{dir}/phash.json")).unwrap()).unwrap();
        for (name, hashes) in want.as_object().unwrap() {
            let img = crate::scan::goimg::decode(&std::fs::read(format!("{dir}/{name}.png")).unwrap(), "png").unwrap();
            assert_eq!(matches!(img.px, Px::Rgba(_)), hashes["decoded_type_rgba"] == 1, "{name}: decoded type");
            assert_eq!(perception_hash(&img), hashes["full"].as_i64().unwrap(), "{name} full");
            assert_eq!(perception_hash(&rotate(&img, -3)), hashes["rotate_-3"].as_i64().unwrap(), "{name} -3");
            assert_eq!(perception_hash(&rotate(&img, 3)), hashes["rotate_+3"].as_i64().unwrap(), "{name} +3");
        }
    }

    /// Prints `name full rotate_-3 rotate_+3` for every file in PHASH_DIR, the format of the
    /// Go side of the hash histogram check: `cargo test -- --ignored phash_dir`.
    #[test]
    #[ignore = "needs PHASH_DIR"]
    fn phash_dir() {
        let dir = std::env::var("PHASH_DIR").expect("PHASH_DIR");
        let mut names: Vec<_> = std::fs::read_dir(&dir).unwrap().map(|e| e.unwrap().path()).collect();
        names.sort();
        for n in names {
            let data = std::fs::read(&n).unwrap();
            let format = match crate::catalog::image::sniff_image_type(&data) {
                Ok((mime, _)) => &mime["image/".len()..],
                Err(e) => panic!("{}: {}", n.display(), e.msg),
            };
            let img = crate::scan::goimg::decode(&data, format).unwrap();
            let name = n.file_name().unwrap().to_string_lossy();
            println!("PH {name} {} {} {}", perception_hash(&img), perception_hash(&rotate(&img, -3)), perception_hash(&rotate(&img, 3)));
        }
    }
}
