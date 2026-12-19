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

//! internal/service image_decode.go, image_prepare.go and detection_claude_crops.go.
use super::detect::DetectError;
use super::goimg::{Img, Px, bild_lanczos, decode, decode_config};
use std::fmt;

pub const DEFAULT_MAX_BYTES: usize = 20 << 20;
pub const DEFAULT_MAX_PIXELS: i64 = 16 << 20;
const SOURCE_MAX_DIMENSION: usize = 2400;
const FULL_IMAGE_MAX_DIMENSION: usize = 1568;
const TITLE_BAND_HEIGHT: f64 = 0.30;
const INFO_BAND_HEIGHT: f64 = 0.32;
const BAND_MARGIN: f64 = 0.04;
const FALLBACK_TITLE_END: f64 = 0.34;
const FALLBACK_INFO_START: f64 = 0.66;
const BAND_MIN_HEIGHT: usize = 360;
const CARD_MIN_ASPECT: f64 = 0.52;
const CARD_MAX_ASPECT: f64 = 0.95;
const CARD_MIN_COVERAGE: f64 = 0.18;

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct GuideRect {
    pub min_x: f64,
    pub min_y: f64,
    pub max_x: f64,
    pub max_y: f64,
}

#[derive(Clone, Debug, Default)]
pub struct PrepareConfig {
    pub guide_crop: Option<GuideRect>,
    pub max_input_bytes: usize,
    pub max_pixels: i64,
    pub allowed_formats: Vec<String>,
}

/// normalizeImagePrepareConfig.
pub fn normalize(mut c: PrepareConfig) -> PrepareConfig {
    if c.max_input_bytes == 0 {
        c.max_input_bytes = DEFAULT_MAX_BYTES;
    }
    if c.max_pixels <= 0 {
        c.max_pixels = DEFAULT_MAX_PIXELS;
    }
    if c.allowed_formats.is_empty() {
        c.allowed_formats = vec!["jpeg".into(), "png".into(), "webp".into()];
        return c;
    }
    let mut out: Vec<String> = Vec::new();
    for f in &c.allowed_formats {
        let mut f = f.trim().to_lowercase();
        if f == "jpg" {
            f = "jpeg".into();
        }
        if !f.is_empty() && !out.contains(&f) {
            out.push(f);
        }
    }
    c.allowed_formats = out;
    c
}

/// ImageInputError.
#[derive(Debug, Clone, PartialEq)]
pub struct ImageInputError {
    pub reason: String,
    pub err: Option<String>,
}

impl fmt::Display for ImageInputError {
    fn fmt(&self, f: &mut fmt::Formatter) -> fmt::Result {
        match &self.err {
            Some(e) => write!(f, "invalid scan image: {}: {e}", self.reason),
            None => write!(f, "invalid scan image: {}", self.reason),
        }
    }
}

fn input_err(reason: impl Into<String>) -> ImageInputError {
    ImageInputError { reason: reason.into(), err: None }
}

fn pixel_limit(wide: bool, c: &PrepareConfig) -> i64 {
    if wide { c.max_pixels / 2 } else { c.max_pixels }
}

/// ValidateScanImage.
pub fn validate_scan_image(data: &[u8]) -> Result<(), ImageInputError> {
    let c = normalize(PrepareConfig::default());
    if data.is_empty() {
        return Err(input_err("image is empty"));
    }
    if data.len() > c.max_input_bytes {
        return Err(input_err(format!("image has {} bytes; limit is {}", data.len(), c.max_input_bytes)));
    }
    let h = decode_config(data).map_err(|e| ImageInputError { reason: "cannot decode image header".into(), err: Some(e) })?;
    if !c.allowed_formats.iter().any(|f| f == h.format) {
        return Err(input_err(format!("format {:?} is not allowed", h.format)));
    }
    if h.width == 0 || h.height == 0 {
        return Err(input_err("image dimensions must be positive"));
    }
    if h.width as i64 > pixel_limit(h.wide_model, &c) / h.height as i64 {
        return Err(input_err("image exceeds the pixel limit"));
    }
    Ok(())
}

/// decodeScanImage.
pub fn decode_scan_image(data: &[u8], c: &PrepareConfig) -> Result<Img, ImageInputError> {
    let c = normalize(c.clone());
    if data.is_empty() {
        return Err(input_err("image is empty"));
    }
    if data.len() > c.max_input_bytes {
        return Err(input_err(format!("image has {} bytes; limit is {}", data.len(), c.max_input_bytes)));
    }
    let h = decode_config(data).map_err(|e| ImageInputError { reason: "cannot decode image header".into(), err: Some(e) })?;
    if !c.allowed_formats.iter().any(|f| f == h.format) {
        return Err(input_err(format!("format {:?} is not allowed", h.format)));
    }
    if h.width == 0 || h.height == 0 {
        return Err(input_err("image dimensions must be positive"));
    }
    let limit = pixel_limit(h.wide_model, &c);
    if h.width as i64 > limit / h.height as i64 {
        return Err(input_err(format!("image dimensions {}x{} exceed the {} pixel limit", h.width, h.height, limit)));
    }
    decode(data, h.format).map_err(|e| ImageInputError { reason: "cannot decode image pixels".into(), err: Some(e) })
}

/// applyImageOrientation.
pub fn apply_orientation(src: Img, orientation: i32) -> Img {
    let (w, h) = (src.w, src.h);
    if !(2..=8).contains(&orientation) || w == 0 || h == 0 {
        return src;
    }
    let (ow, oh) = if orientation >= 5 { (h, w) } else { (w, h) };
    let mut out = vec![0u8; ow * oh * 4];
    for y in 0..oh {
        for x in 0..ow {
            let (sx, sy) = match orientation {
                2 => (w - 1 - x, y),
                3 => (w - 1 - x, h - 1 - y),
                4 => (x, h - 1 - y),
                5 => (y, x),
                6 => (y, h - 1 - x),
                7 => (w - 1 - y, h - 1 - x),
                _ => (w - 1 - y, x),
            };
            let c = src.rgba64(sx, sy);
            let o = (y * ow + x) * 4;
            out[o..o + 4].copy_from_slice(&[(c[0] >> 8) as u8, (c[1] >> 8) as u8, (c[2] >> 8) as u8, (c[3] >> 8) as u8]);
        }
    }
    Img { w: ow, h: oh, px: Px::Rgba(out) }
}

/// getEXIFOrientation.
pub fn exif_orientation(b: &[u8]) -> i32 {
    if b.len() < 4 || b[0] != 0xff || b[1] != 0xd8 {
        return 0;
    }
    let mut pos = 2;
    while pos < b.len() {
        while pos < b.len() && b[pos] == 0xff {
            pos += 1;
        }
        if pos >= b.len() {
            break;
        }
        let marker = b[pos];
        pos += 1;
        if marker == 0xd9 || marker == 0xda {
            break;
        }
        if marker == 0x00 || marker == 0x01 || (0xd0..=0xd7).contains(&marker) {
            continue;
        }
        if pos + 2 > b.len() {
            break;
        }
        let seg = u16::from_be_bytes([b[pos], b[pos + 1]]) as usize;
        if seg < 2 || seg > b.len() - pos {
            break;
        }
        let payload = pos + 2;
        let end = pos + seg;
        if marker == 0xe1 && payload + 6 <= end && &b[payload..payload + 6] == b"Exif\0\0" {
            let o = parse_exif_orientation(&b[..end], payload);
            if o != 0 {
                return o;
            }
        }
        pos = end;
    }
    0
}

fn parse_exif_orientation(d: &[u8], offset: usize) -> i32 {
    if d.len() < 6 || offset > d.len() - 6 || &d[offset..offset + 6] != b"Exif\0\0" {
        return 0;
    }
    let tiff = offset + 6;
    if d.len() < 8 || tiff > d.len() - 8 {
        return 0;
    }
    let le = match &d[tiff..tiff + 2] {
        b"II" => true,
        b"MM" => false,
        _ => return 0,
    };
    let u16_at = |i: usize| if le { u16::from_le_bytes([d[i], d[i + 1]]) } else { u16::from_be_bytes([d[i], d[i + 1]]) };
    let u32_at = |i: usize| if le { u32::from_le_bytes([d[i], d[i + 1], d[i + 2], d[i + 3]]) } else { u32::from_be_bytes([d[i], d[i + 1], d[i + 2], d[i + 3]]) };
    if u16_at(tiff + 2) != 42 {
        return 0;
    }
    let ifd_rel = u32_at(tiff + 4) as u64;
    let available = (d.len() - tiff - 2) as u64;
    if ifd_rel > available {
        return 0;
    }
    let ifd = tiff + ifd_rel as usize;
    let count = u16_at(ifd) as usize;
    let entries = ifd + 2;
    if count > (d.len() - entries) / 12 {
        return 0;
    }
    for i in 0..count {
        let e = entries + i * 12;
        if u16_at(e) != 0x0112 {
            continue;
        }
        if u16_at(e + 2) != 3 || u32_at(e + 4) != 1 {
            return 0;
        }
        let o = u16_at(e + 8) as i32;
        return if (1..=8).contains(&o) { o } else { 0 };
    }
    0
}

/// cropNormalized.
pub fn crop_normalized(src: &Img, c: GuideRect) -> Result<Img, ImageInputError> {
    for v in [c.min_x, c.min_y, c.max_x, c.max_y] {
        if !v.is_finite() || !(0.0..=1.0).contains(&v) {
            return Err(input_err("guide crop coordinates must be finite values from 0 to 1"));
        }
    }
    if c.min_x >= c.max_x || c.min_y >= c.max_y {
        return Err(input_err("guide crop must have positive width and height"));
    }
    let (w, h) = (src.w as f64, src.h as f64);
    let x0 = ((c.min_x * w).floor() as i64).max(0);
    let y0 = ((c.min_y * h).floor() as i64).max(0);
    let x1 = ((c.max_x * w).ceil() as i64).min(src.w as i64);
    let y1 = ((c.max_y * h).ceil() as i64).min(src.h as i64);
    if x0 >= x1 || y0 >= y1 {
        return Err(input_err("guide crop does not overlap the image"));
    }
    Ok(src.to_rgba_region(x0 as usize, y0 as usize, (x1 - x0) as usize, (y1 - y0) as usize))
}

/// pixelLuminance.
pub fn luminance(img: &Img, x: usize, y: usize) -> f64 {
    let [r, g, b, a] = img.rgba64(x, y);
    if a == 0 {
        return 255.0;
    }
    let alpha = a as f64 / 65535.0;
    let l = (0.2126 * r as f64 + 0.7152 * g as f64 + 0.0722 * b as f64) / 257.0;
    l * alpha + 255.0 * (1.0 - alpha)
}

/// strongestOuterEdges.
pub fn strongest_outer_edges(energy: &[f64]) -> (usize, usize, bool) {
    if energy.len() < 10 {
        return (0, energy.len(), false);
    }
    let maximum = energy.iter().fold(0.0f64, |m, v| m.max(*v));
    if maximum == 0.0 {
        return (0, energy.len(), false);
    }
    let threshold = maximum * 0.22;
    let (mut first, mut last) = (-1i64, -1i64);
    for (i, v) in energy.iter().enumerate() {
        if *v < threshold {
            continue;
        }
        if first == -1 {
            first = i as i64;
        }
        last = i as i64;
    }
    if first == -1 || last <= first {
        return (0, energy.len(), false);
    }
    (first as usize, last as usize + 1, true)
}

/// cropToContentEdges.
pub fn crop_to_content_edges(src: Img) -> Img {
    let (w, h) = (src.w, src.h);
    if w < 100 || h < 100 {
        return src;
    }
    let mut col = vec![0f64; w];
    let mut row = vec![0f64; h];
    let lum: Vec<f64> = (0..h).flat_map(|y| (0..w).map(move |x| (x, y))).map(|(x, y)| luminance(&src, x, y)).collect();
    for y in 1..h {
        for x in 1..w {
            let cur = lum[y * w + x];
            col[x] += (cur - lum[y * w + x - 1]).abs();
            row[y] += (cur - lum[(y - 1) * w + x]).abs();
        }
    }
    let (left, right, cok) = strongest_outer_edges(&col);
    let (top, bottom, rok) = strongest_outer_edges(&row);
    if !cok || !rok {
        return src;
    }
    let px = 2.max(w / 100);
    let py = 2.max(h / 100);
    let left = left.saturating_sub(px);
    let right = w.min(right + px);
    let top = top.saturating_sub(py);
    let bottom = h.min(bottom + py);
    if right - left < w * 55 / 100 || bottom - top < h * 55 / 100 {
        return src;
    }
    if left < w / 50 && right > w - w / 50 && top < h / 50 && bottom > h - h / 50 {
        return src;
    }
    src.to_rgba_region(left, top, right - left, bottom - top)
}

/// resizeToMaxDimension (bild Lanczos).
pub fn resize_to_max(src: Img, maximum: usize) -> Img {
    let longest = src.w.max(src.h);
    if longest <= maximum || longest == 0 {
        return src;
    }
    let scale = maximum as f64 / longest as f64;
    let w = 1.max((src.w as f64 * scale).round() as usize);
    let h = 1.max((src.h as f64 * scale).round() as usize);
    bild_lanczos(&src, w, h)
}

/// prepareScanSource.
pub fn prepare_scan_source(data: &[u8], src: Img, c: &PrepareConfig, max_dim: usize) -> Result<Img, DetectError> {
    let mut orientation = exif_orientation(data);
    let mut src = src;
    if let Some(guide) = c.guide_crop {
        // shortcut: the guide crop is defined on the upright frame, so it still
        // orients the full-resolution image first (no caller sets GuideCrop today).
        src = apply_orientation(src, orientation);
        orientation = 1;
        src = crop_normalized(&src, guide).map_err(|e| DetectError::Input("apply guide crop: ".into(), e))?;
    }
    Ok(crop_to_content_edges(apply_orientation(resize_to_max(src, max_dim), orientation)))
}

/// encodeScanJPEG: flattened on white, quality 95. The bytes go to the vision API
/// only; the Rust encoder is not byte-identical to Go's image/jpeg.
pub fn encode_jpeg(src: &Img) -> Result<Vec<u8>, String> {
    let rgba = src.rgba_bytes();
    let mut rgb = Vec::with_capacity(src.w * src.h * 3);
    for p in rgba.as_chunks::<4>().0 {
        // draw.Over of premultiplied src onto opaque white.
        let ia = 255 - p[3] as u32;
        for &c in &p[..3] {
            rgb.push((c as u32 + (255 * ia + 127) / 255).min(255) as u8);
        }
    }
    let mut out = Vec::new();
    image::codecs::jpeg::JpegEncoder::new_with_quality(&mut out, 95)
        .encode(&rgb, src.w as u32, src.h as u32, image::ExtendedColorType::Rgb8)
        .map_err(|e| e.to_string())?;
    Ok(out)
}

fn clamp_unit(v: f64) -> f64 {
    0.999f64.min(0.001f64.max(v))
}

/// cardBounds: (min_x, min_y, max_x, max_y) or None.
pub fn card_bounds(src: &Img) -> Option<(usize, usize, usize, usize)> {
    let (w, h) = (src.w, src.h);
    if w < 120 || h < 120 {
        return None;
    }
    let mut col = vec![0f64; w];
    let mut row = vec![0f64; h];
    let step = 1.max(w.min(h) / 400);
    let mut y = step;
    while y < h {
        let mut x = step;
        while x < w {
            let cur = luminance(src, x, y);
            col[x] += (cur - luminance(src, x - step, y)).abs();
            row[y] += (cur - luminance(src, x, y - step)).abs();
            x += step;
        }
        y += step;
    }
    let (left, right, cok) = strongest_outer_edges(&col);
    let (top, bottom, rok) = strongest_outer_edges(&row);
    if !cok || !rok {
        return None;
    }
    let (bw, bh) = (right - left, bottom - top);
    if bw < step * 4 || bh < step * 4 {
        return None;
    }
    let coverage = (bw * bh) as f64 / (w * h) as f64;
    let aspect = bw as f64 / bh as f64;
    if coverage < CARD_MIN_COVERAGE || !(CARD_MIN_ASPECT..=CARD_MAX_ASPECT).contains(&aspect) {
        return None;
    }
    Some((left, top, right, bottom))
}

/// claudeBands.
pub fn claude_bands(src: &Img) -> [GuideRect; 2] {
    let Some((cx0, cy0, cx1, cy1)) = card_bounds(src) else {
        return [
            GuideRect { min_x: 0.0, min_y: 0.0, max_x: 1.0, max_y: FALLBACK_TITLE_END },
            GuideRect { min_x: 0.0, min_y: FALLBACK_INFO_START, max_x: 1.0, max_y: 1.0 },
        ];
    };
    let (cw, ch) = ((cx1 - cx0) as f64, (cy1 - cy0) as f64);
    let to_x = |x: f64| clamp_unit(x / src.w as f64);
    let to_y = |y: f64| clamp_unit(y / src.h as f64);
    let x1 = to_x(cx0 as f64 - cw * BAND_MARGIN);
    let x2 = to_x(cx1 as f64 + cw * BAND_MARGIN);
    let title_end = to_y(cy0 as f64 + ch * TITLE_BAND_HEIGHT);
    let info_start = to_y(cy1 as f64 - ch * INFO_BAND_HEIGHT);
    [
        GuideRect { min_x: x1, min_y: 0.0, max_x: x2, max_y: 0.10f64.max(title_end) },
        GuideRect { min_x: x1, min_y: 0.90f64.min(info_start), max_x: x2, max_y: 1.0 },
    ]
}

/// magnifyClaudeBand.
pub fn magnify_band(band: Img) -> Img {
    let (w, h) = (band.w, band.h);
    if h >= BAND_MIN_HEIGHT || h == 0 || w == 0 {
        return band;
    }
    let scale = 3f64.min(BAND_MIN_HEIGHT as f64 / h as f64);
    if scale <= 1.0 {
        return band;
    }
    bild_lanczos(&band, 1.max((w as f64 * scale).round() as usize), 1.max((h as f64 * scale).round() as usize))
}

/// claudePreparedImageVariants: the full card plus title and information strips,
/// and the prepared source used for the fingerprint tie-break.
pub fn claude_prepared_variants(data: &[u8], c: &PrepareConfig) -> Result<(Vec<Vec<u8>>, Img), DetectError> {
    let c = normalize(c.clone());
    let src = decode_scan_image(data, &c).map_err(|e| DetectError::Input(String::new(), e))?;
    let src = prepare_scan_source(data, src, &c, SOURCE_MAX_DIMENSION)?;
    let full = encode_jpeg(&resize_to_max(src.clone(), FULL_IMAGE_MAX_DIMENSION)).map_err(DetectError::Claude)?;
    let mut variants = vec![full];
    if src.w > src.h {
        return Ok((variants, src));
    }
    for band in claude_bands(&src) {
        let Ok(cropped) = crop_normalized(&src, band) else { continue };
        let Ok(encoded) = encode_jpeg(&magnify_band(cropped)) else { continue };
        variants.push(encoded);
    }
    Ok((variants, src))
}

/// ImageVariantsForDiagnostics.
#[allow(dead_code)] // the diagnostics command is not ported
pub fn image_variants_for_diagnostics(data: &[u8], c: &PrepareConfig) -> Result<Vec<Vec<u8>>, DetectError> {
    claude_prepared_variants(data, c).map(|v| v.0)
}
