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

//! Golden values produced by the Go code (internal/service in Docker, golang:1.27.5)
//! for the same images: goimagehash.PerceptionHash of the decoded image ("raw")
//! and of claudePreparedImageVariants' prepared source ("prepared").
use super::fingerprint::{hamming_distance, perception_hash};
use super::goimg::{Img, Px, decode, decode_config, go_sin};
use super::prepare::*;

/// The synthetic card of the Go golden test (zz_golden_test.go synth).
fn synth(w: usize, h: usize) -> Img {
    let mut p = vec![0u8; w * h * 4];
    for y in 0..h {
        for x in 0..w {
            let (mut r, mut g, mut b) = (((x * 7 + y * 3) % 256) as u8, ((x * x / 31 + y) % 256) as u8, ((x ^ y) % 256) as u8);
            if x > w / 8 && x < w * 7 / 8 && y > h / 10 && y < h * 9 / 10 {
                (r, g, b) = (240 - r / 4, 230 - g / 5, 200 - b / 3);
            }
            p[(y * w + x) * 4..(y * w + x) * 4 + 4].copy_from_slice(&[r, g, b, 255]);
        }
    }
    Img { w, h, px: Px::Rgba(p) }
}

fn raw_and_prepared(data: &[u8]) -> (i64, i64, usize, usize) {
    let h = decode_config(data).unwrap();
    let img = decode(data, h.format).unwrap();
    let (_, prepared) = claude_prepared_variants(data, &PrepareConfig::default()).unwrap();
    (perception_hash(&img), perception_hash(&prepared), prepared.w, prepared.h)
}

#[test]
fn go_sin_matches_go_bits() {
    assert_eq!(go_sin(2.5).to_bits(), 0x3fe326af0dcfcab0);
}

#[test]
fn png_hashes_match_go_exactly() {
    for (data, raw, prepared, w, h) in [
        (&include_bytes!("testdata/synth_rgb.png")[..], -8863036791154931051i64, -3041572074529598475i64, 176, 228),
        (include_bytes!("testdata/synth_gray.png"), -8863036791154931051, -3041571524891227179, 176, 232),
        (include_bytes!("testdata/synth_nrgba.png"), -7674064060683750889, -3061816196109544873, 176, 228),
        (include_bytes!("testdata/synth_pal.png"), -8718965618658955266, -3104411070361130694, 176, 232),
        (include_bytes!("testdata/synth_rgb16.png"), -8863036791154931051, -3041571937090645259, 176, 228),
        (include_bytes!("../../../static/img/icon-192.png"), -2622726221257862503, -2622726221257862503, 192, 192),
    ] {
        assert_eq!(raw_and_prepared(data), (raw, prepared, w, h));
    }
}

#[test]
fn synthetic_resize_paths_match_go_exactly() {
    let c = normalize(PrepareConfig::default());
    for ((w, h), raw, prepared, (pw, ph), full, band_hashes) in [
        ((1800, 2600), -9116857490369533265i64, -3399606587032982566i64, (1560, 1968), -3399606587032982566i64, [(1558, 601, -3446613608250790613i64), (1558, 638, -3399039230375810352)]),
        ((3000, 2000), -3087077887270944832, -3417335387334234221, (2318, 1313), -3417335383039266926, [(2318, 447, -3446613608251052245), (2318, 447, -3400165125988012080)]),
        ((640, 900), -9115520395104016384, -3111376219484955137, (565, 738), -3111376219484955137, [(904, 360, -3161424412458538197), (848, 360, -3110775864680961324)]),
    ] {
        let big = synth(w, h);
        assert_eq!(perception_hash(&big), raw, "raw {w}x{h}");
        let p = prepare_scan_source(&[], big, &c, 2400).unwrap();
        assert_eq!((p.w, p.h), (pw, ph));
        assert_eq!(perception_hash(&p), prepared, "prepared {w}x{h}");
        assert_eq!(perception_hash(&resize_to_max(p.clone(), 1568)), full, "full {w}x{h}");
        for (band, (bw, bh, hash)) in claude_bands(&p).iter().zip(band_hashes) {
            let m = magnify_band(crop_normalized(&p, *band).unwrap());
            assert_eq!((m.w, m.h, perception_hash(&m)), (bw, bh, hash), "band {w}x{h}");
        }
    }
}

#[test]
fn band_geometry_matches_go() {
    let (_, p) = claude_prepared_variants(include_bytes!("testdata/synth_rgb.png"), &PrepareConfig::default()).unwrap();
    let b = claude_bands(&p);
    assert_eq!((b[0].min_x, b[0].max_x, b[0].max_y), (0.001, 0.999, 0.30350877192982456));
    assert_eq!(b[1].min_y, 0.6768421052631579);
}

/// JPEG and lossy WebP decode through a different IDCT/upsampler than Go, so the
/// hashes are close, not equal. Go stores catalog hashes, the scan compares with a
/// threshold (SCAN_PHASH_HIGH_CONF 5 / POTENTIAL 10), so the drift must stay small.
#[test]
fn lossy_hashes_stay_close_to_go() {
    for (name, data, raw, prepared) in [
        ("synth_q90.jpg", &include_bytes!("testdata/synth_q90.jpg")[..], -8863036791154931051i64, -3041571524891227179i64),
        ("browser-furret.jpg", include_bytes!("testdata/browser-furret.jpg"), -1483147101039458939, -2131665417181813619),
        ("botanical.webp", include_bytes!("../../../static/img/auth/botanical.webp"), -8020803913283177618, -8020803913283177618),
        ("logo-128.webp", include_bytes!("../../../static/img/logo-128.webp"), -2695363215045256359, -7669284289942488724),
    ] {
        let (r, p, _, _) = raw_and_prepared(data);
        let (dr, dp) = (hamming_distance(r as u64, raw as u64), hamming_distance(p as u64, prepared as u64));
        eprintln!("{name}: raw distance {dr}, prepared distance {dp}");
        assert!(dr <= 4 && dp <= 4, "{name}: raw {dr} prepared {dp}");
    }
}

#[test]
fn validate_rejects_like_go() {
    assert_eq!(validate_scan_image(b"").unwrap_err().to_string(), "invalid scan image: image is empty");
    assert!(validate_scan_image(b"not an image").unwrap_err().to_string().starts_with("invalid scan image: cannot decode image header: "));
    assert_eq!(validate_scan_image(b"GIF89a\x01\x00\x01\x00\x00\x00\x00").unwrap_err().to_string(), "invalid scan image: format \"gif\" is not allowed");
    assert!(validate_scan_image(include_bytes!("testdata/synth_rgb.png")).is_ok());
}

#[test]
fn exif_orientation_is_read_from_app1() {
    // SOI, APP1 Exif (big-endian TIFF, one IFD entry: orientation 6), EOI.
    let mut tiff = b"MM\x00\x2a\x00\x00\x00\x08\x00\x01".to_vec();
    tiff.extend_from_slice(&[0x01, 0x12, 0x00, 0x03, 0x00, 0x00, 0x00, 0x01, 0x00, 0x06, 0x00, 0x00]);
    let mut seg = b"Exif\x00\x00".to_vec();
    seg.extend_from_slice(&tiff);
    let mut jpeg = vec![0xff, 0xd8, 0xff, 0xe1];
    jpeg.extend_from_slice(&((seg.len() + 2) as u16).to_be_bytes());
    jpeg.extend_from_slice(&seg);
    jpeg.extend_from_slice(&[0xff, 0xd9]);
    assert_eq!(exif_orientation(&jpeg), 6);
    assert_eq!(exif_orientation(b"\x89PNG"), 0);
    let src = Img { w: 2, h: 1, px: Px::Rgba(vec![1, 1, 1, 255, 2, 2, 2, 255]) };
    let rotated = apply_orientation(src, 6);
    assert_eq!((rotated.w, rotated.h), (1, 2));
}

#[test]
fn json_floats_match_go() {
    use super::{go_float, go_json_float};
    assert_eq!(go_json_float(99.0), "99");
    assert_eq!(go_json_float(12.5), "12.5");
    assert_eq!(go_json_float(0.0), "0");
    assert_eq!(go_json_float(1e21), "1e+21");
    assert_eq!(go_json_float(1e-7), "1e-7");
    assert_eq!(go_float(87.00000000000001), "87.00000000000001");
    assert_eq!(go_float(1234567.0), "1.234567e+06");
}

// ---- detection_claude_crops_test.go / image_prepare_test.go ----

fn gray_frame(w: usize, h: usize, card: Option<(usize, usize, usize, usize)>) -> Img {
    let mut p = vec![0u8; w * h * 4];
    for y in 0..h {
        for x in 0..w {
            let s = match card {
                Some((x0, y0, x1, y1)) if x >= x0 && x < x1 && y >= y0 && y < y1 => 220,
                Some(_) => 8,
                None => 0,
            };
            p[(y * w + x) * 4..(y * w + x) * 4 + 4].copy_from_slice(&[s, s, s, if card.is_some() { 255 } else { 0 }]);
        }
    }
    Img { w, h, px: Px::Rgba(p) }
}

#[test]
fn claude_bands_follow_the_card_instead_of_the_frame() {
    let photo = gray_frame(400, 600, Some((80, 90, 320, 520)));
    let (x0, y0, x1, y1) = card_bounds(&photo).expect("card located");
    assert!((70..=90).contains(&x0) && (310..=330).contains(&x1), "x {x0}..{x1}");
    assert!((80..=100).contains(&y0) && (510..=530).contains(&y1), "y {y0}..{y1}");
    let [title, info] = claude_bands(&photo);
    assert!(title.min_y == 0.0 && (0.33..=0.40).contains(&title.max_y), "{title:?}");
    assert!((0.60..=0.68).contains(&info.min_y) && info.max_y == 1.0, "{info:?}");
    assert!((0.15..=0.22).contains(&title.min_x) && (0.78..=0.86).contains(&title.max_x), "{title:?}");
}

#[test]
fn claude_bands_fall_back_to_generous_strips() {
    let [title, info] = claude_bands(&gray_frame(200, 300, None));
    assert_eq!((title.min_y, title.max_y), (0.0, 0.34));
    assert_eq!((info.min_y, info.max_y), (0.66, 1.0));
}

/// uprightTestCard.
fn upright_test_card(w: usize, h: usize) -> Img {
    let mut p = vec![0u8; w * h * 4];
    for y in 0..h {
        for x in 0..w {
            let px = if y < h / 5 {
                [220, 20, 20, 255]
            } else if y > h * 3 / 5 && x < w / 2 {
                [20, 20, 220, 255]
            } else {
                [(x * 255 / w) as u8, 200, 60, 255]
            };
            p[(y * w + x) * 4..(y * w + x) * 4 + 4].copy_from_slice(&px);
        }
    }
    Img { w, h, px: Px::Rgba(p) }
}

/// exifJPEG: quality-95 JPEG with an APP1 Exif segment carrying the orientation.
fn exif_jpeg(img: &Img, orientation: u16) -> Vec<u8> {
    let rgb: Vec<u8> = img.rgba_bytes().as_chunks::<4>().0.iter().flat_map(|p| [p[0], p[1], p[2]]).collect();
    let mut raw = Vec::new();
    image::codecs::jpeg::JpegEncoder::new_with_quality(&mut raw, 95).encode(&rgb, img.w as u32, img.h as u32, image::ExtendedColorType::Rgb8).unwrap();
    let mut tiff = b"MM\x00\x2a\x00\x00\x00\x08\x00\x01\x01\x12\x00\x03\x00\x00\x00\x01\x00\x00\x00\x00\x00\x00\x00\x00".to_vec();
    tiff[18..20].copy_from_slice(&orientation.to_be_bytes());
    let mut payload = b"Exif\x00\x00".to_vec();
    payload.extend_from_slice(&tiff);
    let mut out = raw[..2].to_vec();
    out.extend_from_slice(&[0xff, 0xe1]);
    out.extend_from_slice(&((payload.len() + 2) as u16).to_be_bytes());
    out.extend_from_slice(&payload);
    out.extend_from_slice(&raw[2..]);
    out
}

/// sensorJPEG: the pixels rotated counter-clockwise, the tag says "rotate back".
fn sensor_jpeg(upright: &Img) -> Vec<u8> {
    exif_jpeg(&apply_orientation(upright.clone(), 8), 6)
}

#[test]
fn prepare_scan_source_applies_exif_orientation_after_resize() {
    let data = sensor_jpeg(&upright_test_card(900, 1300));
    assert_eq!(exif_orientation(&data), 6);
    let src = decode_scan_image(&data, &PrepareConfig::default()).unwrap();
    let p = prepare_scan_source(&data, src, &PrepareConfig::default(), 600).unwrap();
    assert!(p.w < p.h && p.w.max(p.h) <= 600, "{}x{}", p.w, p.h);
    let px = |x: usize, y: usize| p.rgba64(x, y).map(|v| v >> 8);
    let top = px(p.w / 2, p.h / 20);
    assert!(top[0] > 180 && top[1] < 80 && top[2] < 80, "title band must be at the top, got {top:?}");
    let corner = px(p.w / 5, p.h - p.h / 10);
    assert!(corner[2] > 180 && corner[0] < 80 && corner[1] < 80, "blue block must be bottom-left, got {corner:?}");
}

#[test]
fn scan_pixel_limit_bounds_decoded_bytes() {
    fn png<P: image::PixelWithColorType>(img: &image::ImageBuffer<P, Vec<P::Subpixel>>) -> Vec<u8>
    where
        [P::Subpixel]: image::EncodableLayout,
    {
        let mut out = std::io::Cursor::new(Vec::new());
        img.write_to(&mut out, image::ImageFormat::Png).unwrap();
        out.into_inner()
    }
    for (name, data, reject) in [
        ("8-bit above 16 MiP", png(&image::GrayImage::new(4200, 4200)), true),
        ("16-bit above the byte budget", png(&image::ImageBuffer::<image::Rgba<u16>, Vec<u16>>::new(3000, 3000)), true),
        ("16-bit within the byte budget", png(&image::ImageBuffer::<image::Rgba<u16>, Vec<u16>>::new(2000, 2000)), false),
    ] {
        assert_eq!(validate_scan_image(&data).is_err(), reject, "validate {name}");
        assert_eq!(decode_scan_image(&data, &PrepareConfig::default()).is_err(), reject, "decode {name}");
    }
}

#[test]
fn fingerprint_tie_break_hashes_the_oriented_image() {
    use super::claude::DetectedCardInfo;
    use super::detect::{DetectionResult, Pipeline, ScanScope, Status, cards_for_scope};
    use super::fingerprint::Fingerprint;
    let fp = Fingerprint { high_conf: 5, potential: 10 };
    let upright = upright_test_card(600, 840);
    let upright_jpeg = exif_jpeg(&upright, 1);
    let decoded = decode_scan_image(&upright_jpeg, &PrepareConfig::default()).unwrap();
    let reference = prepare_scan_source(&upright_jpeg, decoded, &PrepareConfig::default(), 2400).unwrap();
    let stored = perception_hash(&reference);
    let upload = sensor_jpeg(&upright);
    let h = decode_config(&upload).unwrap();
    let raw = perception_hash(&decode(&upload, h.format).unwrap());
    let d = hamming_distance(raw as u64, stored as u64);
    assert!(d > fp.potential, "the sideways sensor image must hash far from the card (distance {d})");

    let info = DetectedCardInfo {
        game: "pokemon".into(),
        name: "Rayquaza".into(),
        collector_number: "16/110".into(),
        set: "EX Holon Phantoms".into(),
        set_code: "HP".into(),
        language: "deu".into(),
        confidence: 0.98,
        ..Default::default()
    };
    let cards = [crate::models::Card {
        id: "rayquaza-hp-16".into(),
        name: "Rayquaza".into(),
        collector_number: "16/110".into(),
        set: "EX Holon Phantoms".into(),
        set_code: "HP".into(),
        language: "deu".into(),
        game: "pokemon".into(),
        phash: Some(stored),
        ..Default::default()
    }];
    let s = ScanScope { tcg: "pokemon".into(), language: "de" };
    let (_, prepared) = claude_prepared_variants(&upload, &PrepareConfig::default()).unwrap();
    let mut r = DetectionResult::new(Status::Unknown);
    Pipeline { fingerprint: Some(fp), claude: None }.resolve(&mut r, &info, &cards_for_scope(&cards, &s), &s, &prepared);
    assert_eq!(r.best().map(|c| c.id.as_str()), Some("rayquaza-hp-16"));
    assert!(!r.best_needs_review(), "an EXIF-rotated photo of the stored card must match without review");
}
