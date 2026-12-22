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

//! A small model of Go's decoded image types and the exact pixel math of the Go
//! libraries the scan uses (image/color, image/draw, nfnt/resize Bilinear, bild
//! Lanczos), so perceptual hashes match the ones Go stored in `cards.phash`.
//!
//! Decoding uses the image crate. PNG maps onto the Go type exactly (IHDR colour
//! type, bit depth and tRNS decide it, like image/png). JPEG and lossy WebP decode
//! to RGB, which is converted back to Go's YCbCr with color.RGBToYCbCr; the JPEG
//! IDCT and chroma upsampling differ slightly from Go's, so those hashes can differ
//! by a few bits (measured in the tests).

/// Pixels in the layout of the Go type the Go decoder would have returned.
#[derive(Clone, Debug)]
pub enum Px {
    /// *image.RGBA (premultiplied 8-bit).
    Rgba(Vec<u8>),
    /// *image.NRGBA (non-premultiplied 8-bit).
    Nrgba(Vec<u8>),
    /// *image.Gray.
    Gray(Vec<u8>),
    /// *image.YCbCr 4:4:4, interleaved Y, Cb, Cr.
    Ycc(Vec<u8>),
    /// Any other type (Paletted, RGBA64, NRGBA64, Gray16, NYCbCrA): Go only reaches
    /// these through At().RGBA(), so the premultiplied 16-bit values are stored.
    Wide(Vec<u16>),
}

#[derive(Clone, Debug)]
pub struct Img {
    pub w: usize,
    pub h: usize,
    pub px: Px,
}

/// color.RGBToYCbCr.
pub fn rgb_to_ycbcr(r: u8, g: u8, b: u8) -> (u8, u8, u8) {
    let (r1, g1, b1) = (r as i32, g as i32, b as i32);
    let yy = (19595 * r1 + 38470 * g1 + 7471 * b1 + (1 << 15)) >> 16;
    let mut cb = -11056 * r1 - 21712 * g1 + 32768 * b1 + (257 << 15);
    cb = if (cb as u32) & 0xff000000 == 0 { cb >> 16 } else { !(cb >> 31) };
    let mut cr = 32768 * r1 - 27440 * g1 - 5328 * b1 + (257 << 15);
    cr = if (cr as u32) & 0xff000000 == 0 { cr >> 16 } else { !(cr >> 31) };
    (yy as u8, cb as u8, cr as u8)
}

/// color.YCbCr.RGBA (16-bit).
pub fn ycbcr_rgba(y: u8, cb: u8, cr: u8) -> [u32; 4] {
    let yy1 = y as i32 * 0x10101;
    let cb1 = cb as i32 - 128;
    let cr1 = cr as i32 - 128;
    let ch = |v: i32| -> u32 { if (v as u32) & 0xff000000 == 0 { (v >> 8) as u32 } else { (!(v >> 31) & 0xffff) as u32 } };
    [ch(yy1 + 91881 * cr1), ch(yy1 - 22554 * cb1 - 46802 * cr1), ch(yy1 + 116130 * cb1), 0xffff]
}

/// color.NRGBA.RGBA.
fn nrgba_rgba(r: u8, g: u8, b: u8, a: u8) -> [u32; 4] {
    let m = |c: u8| (c as u32 | (c as u32) << 8) * a as u32 / 0xff;
    [m(r), m(g), m(b), a as u32 | (a as u32) << 8]
}

impl Img {
    pub fn new_rgba(w: usize, h: usize) -> Img {
        Img { w, h, px: Px::Rgba(vec![0; w * h * 4]) }
    }

    /// img.At(x, y).RGBA() for a 0-based image.
    pub fn rgba64(&self, x: usize, y: usize) -> [u32; 4] {
        let i = y * self.w + x;
        match &self.px {
            Px::Rgba(p) => {
                let s = &p[i * 4..i * 4 + 4];
                let e = |c: u8| c as u32 | (c as u32) << 8;
                [e(s[0]), e(s[1]), e(s[2]), e(s[3])]
            }
            Px::Nrgba(p) => nrgba_rgba(p[i * 4], p[i * 4 + 1], p[i * 4 + 2], p[i * 4 + 3]),
            Px::Gray(p) => {
                let v = p[i] as u32 | (p[i] as u32) << 8;
                [v, v, v, 0xffff]
            }
            Px::Ycc(p) => ycbcr_rgba(p[i * 3], p[i * 3 + 1], p[i * 3 + 2]),
            Px::Wide(p) => [p[i * 4] as u32, p[i * 4 + 1] as u32, p[i * 4 + 2] as u32, p[i * 4 + 3] as u32],
        }
    }

    /// draw.Draw(rgba, rect, src, rect.Min, draw.Src) and RGBA.Set(At()): every Go
    /// fast path used here equals At().RGBA() >> 8.
    pub fn to_rgba_region(&self, x0: usize, y0: usize, w: usize, h: usize) -> Img {
        if let Px::Rgba(p) = &self.px {
            let mut out = Vec::with_capacity(w * h * 4);
            for y in y0..y0 + h {
                out.extend_from_slice(&p[(y * self.w + x0) * 4..(y * self.w + x0 + w) * 4]);
            }
            return Img { w, h, px: Px::Rgba(out) };
        }
        let mut out = Vec::with_capacity(w * h * 4);
        for y in y0..y0 + h {
            for x in x0..x0 + w {
                let c = self.rgba64(x, y);
                out.extend_from_slice(&[(c[0] >> 8) as u8, (c[1] >> 8) as u8, (c[2] >> 8) as u8, (c[3] >> 8) as u8]);
            }
        }
        Img { w, h, px: Px::Rgba(out) }
    }

    pub fn to_rgba(&self) -> Img {
        self.to_rgba_region(0, 0, self.w, self.h)
    }

    /// The RGBA bytes (bild's clone.AsShallowRGBA).
    pub fn rgba_bytes(&self) -> std::borrow::Cow<'_, [u8]> {
        match &self.px {
            Px::Rgba(p) => std::borrow::Cow::Borrowed(p),
            _ => match self.to_rgba().px {
                Px::Rgba(p) => std::borrow::Cow::Owned(p),
                _ => unreachable!(),
            },
        }
    }
}

// ---------- decoding ----------

#[derive(Debug)]
pub struct Header {
    pub format: &'static str,
    pub width: u32,
    pub height: u32,
    /// The Go colour model is RGBA64 or NRGBA64 (16-bit truecolour PNG).
    pub wide_model: bool,
}

fn png_info(data: &[u8]) -> Option<(u8, u8, bool)> {
    if data.len() < 33 || &data[12..16] != b"IHDR" {
        return None;
    }
    let (depth, ct) = (data[24], data[25]);
    let mut pos = 8;
    let mut trns = false;
    while pos + 8 <= data.len() {
        let len = u32::from_be_bytes(data[pos..pos + 4].try_into().ok()?) as usize;
        let kind = &data[pos + 4..pos + 8];
        if kind == b"tRNS" {
            trns = true;
        }
        if kind == b"IDAT" || kind == b"IEND" {
            break;
        }
        pos = pos.checked_add(12 + len)?;
    }
    Some((ct, depth, trns))
}

/// image.DecodeConfig: the registered format name and dimensions.
pub fn decode_config(data: &[u8]) -> Result<Header, String> {
    let format = match image::guess_format(data) {
        Ok(image::ImageFormat::Jpeg) => "jpeg",
        Ok(image::ImageFormat::Png) => "png",
        Ok(image::ImageFormat::WebP) => "webp",
        Ok(image::ImageFormat::Gif) => "gif",
        _ => return Err("image: unknown format".into()),
    };
    if format == "gif" {
        // GIF is registered in Go but never allowed for scans; report its name.
        let (w, h) = if data.len() >= 10 { (u16::from_le_bytes([data[6], data[7]]) as u32, u16::from_le_bytes([data[8], data[9]]) as u32) } else { return Err("unexpected EOF".into()) };
        return Ok(Header { format, width: w, height: h, wide_model: false });
    }
    let reader = image::ImageReader::with_format(std::io::Cursor::new(data), image::ImageFormat::from_extension(format).unwrap_or(image::ImageFormat::Jpeg));
    let (width, height) = reader.into_dimensions().map_err(|e| e.to_string())?;
    let wide_model = (format == "png" && png_info(data).is_some_and(|(ct, d, _)| d == 16 || ct == 3))
        || (format == "webp" && !data.windows(4).take(4096).any(|w| w == b"VP8L") && data.windows(4).take(4096).any(|w| w == b"ALPH"));
    Ok(Header { format, width, height, wide_model })
}

/// image.Decode into the Go image type of the format's Go decoder (256 MiB alloc cap).
pub fn decode(data: &[u8], format: &str) -> Result<Img, String> {
    decode_with_limit(data, format, 256 << 20)
}

/// image.Decode with an explicit decoder memory limit.
pub fn decode_with_limit(data: &[u8], format: &str, max_alloc: u64) -> Result<Img, String> {
    let fmt = match format {
        "jpeg" => image::ImageFormat::Jpeg,
        "png" => image::ImageFormat::Png,
        "webp" => image::ImageFormat::WebP,
        _ => return Err("image: unknown format".into()),
    };
    let mut reader = image::ImageReader::with_format(std::io::Cursor::new(data), fmt);
    let mut limits = image::Limits::default();
    limits.max_image_width = None;
    limits.max_image_height = None;
    limits.max_alloc = Some(max_alloc);
    reader.limits(limits);
    let dynimg = reader.decode().map_err(|e| e.to_string())?;
    let (w, h) = (dynimg.width() as usize, dynimg.height() as usize);
    let ycc = |rgb: &[u8]| -> Px {
        let mut out = Vec::with_capacity(w * h * 3);
        for p in rgb.as_chunks::<3>().0 {
            let (y, cb, cr) = rgb_to_ycbcr(p[0], p[1], p[2]);
            out.extend_from_slice(&[y, cb, cr]);
        }
        Px::Ycc(out)
    };
    let nrgba64 = |img: image::DynamicImage| -> Px {
        let raw = img.into_rgba16().into_raw();
        let mut out = Vec::with_capacity(raw.len());
        for p in raw.as_chunks::<4>().0 {
            let a = p[3] as u32;
            out.extend_from_slice(&[(p[0] as u32 * a / 0xffff) as u16, (p[1] as u32 * a / 0xffff) as u16, (p[2] as u32 * a / 0xffff) as u16, p[3]]);
        }
        Px::Wide(out)
    };
    let px = match format {
        "png" => {
            let (ct, depth, trns) = png_info(data).ok_or("png: invalid format")?;
            match (ct, depth == 16, trns) {
                (0, false, false) => Px::Gray(dynimg.into_luma8().into_raw()),
                (0, true, false) => {
                    let raw = dynimg.into_luma16().into_raw();
                    let mut out = Vec::with_capacity(raw.len() * 4);
                    for y in raw {
                        out.extend_from_slice(&[y, y, y, 0xffff]);
                    }
                    Px::Wide(out)
                }
                (2, false, false) => Px::Rgba(dynimg.into_rgba8().into_raw()),
                (2, true, false) => {
                    let raw = dynimg.into_rgb16().into_raw();
                    let mut out = Vec::with_capacity((raw.len() / 3) * 4);
                    for p in raw.as_chunks::<3>().0 {
                        out.extend_from_slice(&[p[0], p[1], p[2], 0xffff]);
                    }
                    Px::Wide(out)
                }
                (3, _, _) => {
                    let raw = dynimg.into_rgba8().into_raw();
                    let mut out = Vec::with_capacity(raw.len());
                    for p in raw.as_chunks::<4>().0 {
                        let c = nrgba_rgba(p[0], p[1], p[2], p[3]);
                        out.extend_from_slice(&[c[0] as u16, c[1] as u16, c[2] as u16, c[3] as u16]);
                    }
                    Px::Wide(out)
                }
                (_, true, _) => nrgba64(dynimg),
                _ => Px::Nrgba(dynimg.into_rgba8().into_raw()),
            }
        }
        "jpeg" => match dynimg {
            image::DynamicImage::ImageLuma8(g) => Px::Gray(g.into_raw()),
            other => ycc(&other.into_rgb8().into_raw()),
        },
        _ => {
            // x/image/webp: VP8L -> NRGBA, lossy with ALPH -> NYCbCrA, lossy -> YCbCr.
            let has = |tag: &[u8]| data.windows(4).take(4096).any(|w| w == tag);
            if has(b"VP8L") {
                Px::Nrgba(dynimg.into_rgba8().into_raw())
            } else if has(b"ALPH") {
                let raw = dynimg.into_rgba8().into_raw();
                let mut out = Vec::with_capacity(raw.len());
                for p in raw.as_chunks::<4>().0 {
                    let (y, cb, cr) = rgb_to_ycbcr(p[0], p[1], p[2]);
                    let c = ycbcr_rgba(y, cb, cr);
                    let a = p[3] as u32 * 0x101;
                    out.extend_from_slice(&[(c[0] * a / 0xffff) as u16, (c[1] * a / 0xffff) as u16, (c[2] * a / 0xffff) as u16, a as u16]);
                }
                Px::Wide(out)
            } else {
                ycc(&dynimg.into_rgb8().into_raw())
            }
        }
    };
    Ok(Img { w, h, px })
}

// ---------- Go math.Sin (pure Go on amd64; libm can differ in the last bit) ----------

const SIN: [f64; 6] = [1.589_623_015_765_465_6e-10, -2.505_074_776_285_780_7e-8, 2.755_731_362_138_572_2e-6, -1.984_126_982_958_954e-4, 8.333_333_333_322_118e-3, -1.666_666_666_666_663e-1];
const COS: [f64; 6] = [-1.135_853_652_138_768_2e-11, 2.087_570_084_197_473e-9, -2.755_731_417_929_674e-7, 2.480_158_728_885_170_4e-5, -1.388_888_888_887_305_6e-3, 4.166_666_666_666_659_5e-2];
const PI4A: f64 = 7.853_981_256_484_985e-1;
const PI4B: f64 = 3.774_894_707_930_798e-8;
const PI4C: f64 = 2.695_151_429_079_059_5e-15;
/// The Go constant 4/Pi, rounded once.
const FOUR_OVER_PI: f64 = 1.2732395447351626861510701069801148962756771659236515899813387524711743810738122807209104221300246876;

/// math.Sin for |x| < 2^29 (all arguments here are small).
pub fn go_sin(x: f64) -> f64 {
    if x == 0.0 || x.is_nan() {
        return x;
    }
    if x.is_infinite() {
        return f64::NAN;
    }
    let (mut x, mut sign) = (x, false);
    if x < 0.0 {
        x = -x;
        sign = true;
    }
    let mut j = (x * FOUR_OVER_PI) as u64;
    let mut y = j as f64;
    if j & 1 == 1 {
        j += 1;
        y += 1.0;
    }
    j &= 7;
    let z = ((x - y * PI4A) - y * PI4B) - y * PI4C;
    if j > 3 {
        sign = !sign;
        j -= 4;
    }
    let zz = z * z;
    let y = if j == 1 || j == 2 {
        1.0 - 0.5 * zz + zz * zz * ((((((COS[0] * zz) + COS[1]) * zz + COS[2]) * zz + COS[3]) * zz + COS[4]) * zz + COS[5])
    } else {
        z + z * zz * ((((((SIN[0] * zz) + SIN[1]) * zz + SIN[2]) * zz + SIN[3]) * zz + SIN[4]) * zz + SIN[5])
    };
    if sign { -y } else { y }
}

// ---------- bild transform.Resize(…, Lanczos) ----------

/// The Go constant math.Pi*math.Pi, rounded once.
const PI_SQUARED: f64 = 9.869604401089358618834490999876151135313699407240790626413349376220044822419205243001773403718552232;

fn lanczos(x: f64) -> f64 {
    let x = x.abs();
    if x == 0.0 {
        1.0
    } else if x < 3.0 {
        (3.0 * go_sin(std::f64::consts::PI * x) * go_sin(std::f64::consts::PI * (x / 3.0))) / (PI_SQUARED * x * x)
    } else {
        0.0
    }
}

fn clamp_round(v: f64) -> u8 {
    v.clamp(0.0, 255.0) as u8
}

/// bild's resampleHorizontal followed by resampleVertical (Lanczos, support 3).
pub fn bild_lanczos(src: &Img, width: usize, height: usize) -> Img {
    if width == 0 || height == 0 || src.w == 0 || src.h == 0 {
        return Img::new_rgba(0, 0);
    }
    let pix = src.rgba_bytes();
    let (sw, sh) = (src.w, src.h);
    // Horizontal (row-major traversal for cache locality; bit-identical per-pixel op order).
    let delta = sw as f64 / width as f64;
    let scale = delta.max(1.0);
    let radius = (scale * 3.0).ceil();
    let mut tmp = vec![0u8; width * sh * 4];
    let h_weights: Vec<Vec<(usize, f64)>> = (0..width)
        .map(|x| {
            let ix = (x as f64 + 0.5) * delta - 0.5;
            let start = ((ix - radius + 0.5) as i64).max(0) as usize;
            let end = ((ix + radius) as i64).min(sw as i64 - 1);
            (start as i64..=end).map(|kx| (kx as usize, lanczos((kx as f64 - ix) / scale))).collect()
        })
        .collect();
    for y in 0..sh {
        let srow = &pix[y * sw * 4..(y + 1) * sw * 4];
        let drow = &mut tmp[y * width * 4..(y + 1) * width * 4];
        for (x, weights) in h_weights.iter().enumerate() {
            let (mut r, mut g, mut b, mut a, mut sum) = (0.0, 0.0, 0.0, 0.0, 0.0);
            for &(kx, f) in weights {
                let p = kx * 4;
                r += srow[p] as f64 * f;
                g += srow[p + 1] as f64 * f;
                b += srow[p + 2] as f64 * f;
                a += srow[p + 3] as f64 * f;
                sum += f;
            }
            let d = x * 4;
            drow[d] = clamp_round(r / sum + 0.5);
            drow[d + 1] = clamp_round(g / sum + 0.5);
            drow[d + 2] = clamp_round(b / sum + 0.5);
            drow[d + 3] = clamp_round(a / sum + 0.5);
        }
    }
    // Vertical.
    let delta = sh as f64 / height as f64;
    let scale = delta.max(1.0);
    let radius = (scale * 3.0).ceil();
    let mut out = vec![0u8; width * height * 4];
    for y in 0..height {
        let iy = (y as f64 + 0.5) * delta - 0.5;
        let start = ((iy - radius + 0.5) as i64).max(0) as usize;
        let end = ((iy + radius) as i64).min(sh as i64 - 1);
        let weights: Vec<(usize, f64)> = (start as i64..=end).map(|ky| (ky as usize, lanczos((ky as f64 - iy) / scale))).collect();
        for x in 0..width {
            let (mut r, mut g, mut b, mut a, mut sum) = (0.0, 0.0, 0.0, 0.0, 0.0);
            for &(ky, f) in &weights {
                let p = ky * width * 4 + x * 4;
                r += tmp[p] as f64 * f;
                g += tmp[p + 1] as f64 * f;
                b += tmp[p + 2] as f64 * f;
                a += tmp[p + 3] as f64 * f;
                sum += f;
            }
            let d = y * width * 4 + x * 4;
            out[d] = clamp_round(r / sum + 0.5);
            out[d + 1] = clamp_round(g / sum + 0.5);
            out[d + 2] = clamp_round(b / sum + 0.5);
            out[d + 3] = clamp_round(a / sum + 0.5);
        }
    }
    Img { w: width, h: height, px: Px::Rgba(out) }
}

// ---------- nfnt/resize.Resize(w, h, img, Bilinear) ----------

fn linear(v: f64) -> f64 {
    let v = v.abs();
    if v <= 1.0 { 1.0 - v } else { 0.0 }
}

/// createWeights8 / createWeights16 (`unit` is 256 or 65536).
fn weights(dy: usize, scale: f64, unit: f64) -> (Vec<i32>, Vec<i64>, usize) {
    let len = 2 * (scale.ceil().max(1.0) as usize);
    let factor = (1.0 / scale).min(1.0);
    let mut coeffs = vec![0i32; dy * len];
    let mut start = vec![0i64; dy];
    for y in 0..dy {
        let mut ix = scale * (y as f64 + 0.5) - 0.5;
        start[y] = ix as i64 - len as i64 / 2 + 1;
        ix -= start[y] as f64;
        for i in 0..len {
            let v = linear((ix - i as f64) * factor) * unit;
            coeffs[y * len + i] = if unit == 256.0 { v as i16 as i32 } else { v as i32 };
        }
    }
    (coeffs, start, len)
}

/// One transposing pass over 8-bit pixels with `ch` channels; `premul` applies
/// resizeNRGBA's alpha premultiplication on the input.
#[allow(clippy::too_many_arguments)]
fn pass8(input: &[u8], in_w: usize, in_h: usize, ch: usize, premul: bool, out_w: usize, scale: f64) -> Vec<u8> {
    // Output is out_w columns (from the input's width) by in_h rows, stored transposed:
    // out has width in_h and height out_w.
    let (coeffs, start, len) = weights(out_w, scale, 256.0);
    let max_x = in_w as i64 - 1;
    let mut out = vec![0u8; in_h * out_w * ch];
    for x in 0..in_h {
        let row = &input[x * in_w * ch..];
        for y in 0..out_w {
            let mut acc = [0i64; 4];
            let mut sum = 0i64;
            for i in 0..len {
                let c = coeffs[y * len + i] as i64;
                if c == 0 {
                    continue;
                }
                let xi = (start[y] + i as i64).clamp(0, max_x.max(0)) as usize * ch;
                if premul {
                    let a = row[xi + 3] as i64;
                    acc[0] += c * (row[xi] as i64 * a / 0xff);
                    acc[1] += c * (row[xi + 1] as i64 * a / 0xff);
                    acc[2] += c * (row[xi + 2] as i64 * a / 0xff);
                    acc[3] += c * a;
                } else {
                    for k in 0..ch {
                        acc[k] += c * row[xi + k] as i64;
                    }
                }
                sum += c;
            }
            let o = (y * in_h + x) * ch;
            for k in 0..ch {
                out[o + k] = if sum == 0 { 0 } else { (acc[k] / sum).clamp(0, 255) as u8 };
            }
        }
    }
    out
}

fn pass16(input: &[u16], in_w: usize, in_h: usize, out_w: usize, scale: f64) -> Vec<u16> {
    let (coeffs, start, len) = weights(out_w, scale, 65536.0);
    let max_x = in_w as i64 - 1;
    let mut out = vec![0u16; in_h * out_w * 4];
    for x in 0..in_h {
        for y in 0..out_w {
            let mut acc = [0i64; 4];
            let mut sum = 0i64;
            for i in 0..len {
                let c = coeffs[y * len + i] as i64;
                if c == 0 {
                    continue;
                }
                let xi = (start[y] + i as i64).clamp(0, max_x.max(0)) as usize;
                let p = (x * in_w + xi) * 4;
                for k in 0..4 {
                    acc[k] += c * input[p + k] as i64;
                }
                sum += c;
            }
            let o = (y * in_h + x) * 4;
            for k in 0..4 {
                out[o + k] = if sum == 0 { 0 } else { (acc[k] / sum).clamp(0, 65535) as u16 };
            }
        }
    }
    out
}

pub fn nfnt_bilinear(img: &Img, width: usize, height: usize) -> Img {
    if width == 0 || height == 0 {
        return Img::new_rgba(0, 0);
    }
    if (width == img.w && height == img.h) || img.w == 0 || img.h == 0 {
        return img.clone();
    }
    let sx = img.w as f64 / width as f64;
    let sy = img.h as f64 / height as f64;
    let (w, h) = (img.w, img.h);
    let px = match &img.px {
        Px::Rgba(p) => Px::Rgba(pass8(&pass8(p, w, h, 4, false, width, sx), h, width, 4, false, height, sy)),
        Px::Nrgba(p) => Px::Rgba(pass8(&pass8(p, w, h, 4, true, width, sx), h, width, 4, false, height, sy)),
        Px::Gray(p) => Px::Gray(pass8(&pass8(p, w, h, 1, false, width, sx), h, width, 1, false, height, sy)),
        Px::Ycc(p) => Px::Ycc(pass8(&pass8(p, w, h, 3, false, width, sx), h, width, 3, false, height, sy)),
        Px::Wide(p) => Px::Wide(pass16(&pass16(p, w, h, width, sx), h, width, height, sy)),
    };
    Img { w: width, h: height, px }
}
