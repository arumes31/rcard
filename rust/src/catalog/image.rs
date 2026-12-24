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

//! Go: internal/catalog/image_processor.go (download, validate, hash, content-addressed store).
use super::phash;
use crate::scan::goimg::Img;
use super::*;
use crate::log::{self as slog, Level};
use std::collections::{HashMap, HashSet};
use std::io::Write as _;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::{Duration, Instant};

pub const DEFAULT_IMAGE_MAX_BYTES: i64 = 12 << 20;
pub const DEFAULT_IMAGE_MAX_PIXELS: u64 = 40_000_000;
const DEFAULT_IMAGE_TIMEOUT: Duration = Duration::from_secs(30);
const DEFAULT_REDIRECT_LIMIT: usize = 10;

pub type Hasher = fn(&Img) -> Result<i64>;

#[derive(Default)]
pub struct ImageProcessorConfig {
    pub store_dir: String,
    /// Must not follow redirects itself (the processor checks every hop); None builds one.
    pub client: Option<reqwest::Client>,
    pub allowed_hosts: HashMap<String, Vec<String>>,
    pub hasher: Option<Hasher>,
    pub max_bytes: i64,
    pub max_pixels: u64,
}

pub struct ImageProcessor {
    store_dir: PathBuf,
    client: reqwest::Client,
    allowed_hosts: HashMap<String, HashSet<String>>,
    hasher: Hasher,
    max_bytes: i64,
    max_pixels: u64,
    store_mu: Arc<std::sync::Mutex<()>>,
    /// Tests run plain-HTTP servers; production always requires HTTPS.
    #[cfg(test)]
    pub allow_http: bool,
}

fn default_hasher(img: &Img) -> Result<i64> {
    Ok(crate::scan::fingerprint::perception_hash(img))
}

impl ImageProcessor {
    pub fn new(config: ImageProcessorConfig) -> Result<ImageProcessor> {
        if config.store_dir.trim().is_empty() {
            return Err(Error::new("catalog: image store directory is required"));
        }
        let store_dir = abs_path(&config.store_dir).map_err(|e| Error::new(format!("catalog: resolving image store directory: {e}")))?;
        create_dir_all(&store_dir, 0o700).map_err(|e| Error::new(format!("catalog: creating image store directory: {}", go_path_err("mkdir", &store_dir, &e))))?;
        let allowed_hosts = normalize_allowed_hosts(&config.allowed_hosts)?;
        let client = config.client.unwrap_or_else(|| {
            reqwest::Client::builder()
                .timeout(DEFAULT_IMAGE_TIMEOUT)
                .redirect(reqwest::redirect::Policy::none())
                .dns_resolver(Arc::new(SafeDnsResolver))
                .build()
                .expect("http client")
        });
        Ok(ImageProcessor {
            store_dir,
            client,
            allowed_hosts,
            hasher: config.hasher.unwrap_or(default_hasher),
            max_bytes: if config.max_bytes <= 0 { DEFAULT_IMAGE_MAX_BYTES } else { config.max_bytes },
            max_pixels: if config.max_pixels == 0 { DEFAULT_IMAGE_MAX_PIXELS } else { config.max_pixels },
            store_mu: Arc::new(std::sync::Mutex::new(())),
            #[cfg(test)]
            allow_http: false,
        })
    }

    pub async fn process(&self, ctx: &Ctx, job: &ImageJob) -> Result<ReadyImage> {
        ctx.check()?;
        if job.id <= 0 {
            return Err(image_error(ImageFailureKind::Permanent, Error::new("catalog: image id must be positive")));
        }
        let remote = url::Url::parse(&job.remote_url).map_err(|e| image_error(ImageFailureKind::Permanent, Error::new(format!("catalog: parsing image URL: {e}"))))?;
        self.validate_url(&job.source_id, &remote).map_err(|e| image_error(ImageFailureKind::Permanent, e))?;

        let id = job.id.to_string();
        let started = Instant::now();
        let mut timings: HashMap<&'static str, u128> = HashMap::new();
        let mut stage = "download";
        let mut stage_started = Instant::now();
        let debug = |msg: &str, extra: &[(&str, &str)]| {
            let mut attrs: Vec<(&str, &str)> = vec![("image_id", &id), ("source", &job.source_id)];
            attrs.extend_from_slice(extra);
            slog::log(Level::Debug, msg, &attrs);
        };
        debug("Catalog image stage started", &[("stage", stage)]);
        let next_stage = |next: &'static str, stage: &mut &'static str, stage_started: &mut Instant, timings: &mut HashMap<&'static str, u128>| {
            timings.insert(*stage, stage_started.elapsed().as_millis());
            *stage = next;
            *stage_started = Instant::now();
            debug("Catalog image stage started", &[("stage", next)]);
        };

        let out = self.process_stages(ctx, job, remote, &mut |next| next_stage(next, &mut stage, &mut stage_started, &mut timings)).await;

        timings.insert(stage, stage_started.elapsed().as_millis());
        let outcome = match &out {
            Ok(_) => "ready",
            Err(_) if ctx.err().is_some() => "cancelled",
            Err(e) => classify_image_error(e).as_str(),
        };
        let t = |k: &str| timings.get(k).copied().unwrap_or(0).to_string();
        debug(
            "Catalog image processing finished",
            &[
                ("outcome", outcome),
                ("last_stage", stage),
                ("duration_ms", &started.elapsed().as_millis().to_string()),
                ("download_ms", &t("download")),
                ("decode_ms", &t("decode")),
                ("hash_ms", &t("hash")),
                ("store_ms", &t("store")),
            ],
        );
        out
    }

    async fn process_stages(&self, ctx: &Ctx, job: &ImageJob, remote: url::Url, next_stage: &mut (dyn FnMut(&'static str) + Send)) -> Result<ReadyImage> {
        let perm = |msg: String| image_error(ImageFailureKind::Permanent, Error::new(msg));
        let retry = |msg: String| image_error(ImageFailureKind::Retryable, Error::new(msg));

        // Redirects are followed here so every hop passes the per-source allowlist.
        let mut target = remote;
        let mut via = 0usize;
        let mut response = loop {
            let req = self.client.get(target.clone()).header("Accept", "image/jpeg, image/png, image/webp").header("User-Agent", "rcard-catalog-image-worker/1");
            let resp = match ctx.run(req.send()).await? {
                Ok(r) => r,
                Err(e) => return Err(retry(format!("catalog: downloading image: {}", source::transport_error(&e)))),
            };
            let status = resp.status().as_u16();
            let location = resp.headers().get("Location").and_then(|v| v.to_str().ok()).map(str::to_string);
            match (status, location) {
                (301 | 302 | 303 | 307 | 308, Some(loc)) => {
                    via += 1;
                    if via >= DEFAULT_REDIRECT_LIMIT {
                        return Err(perm("catalog: too many image redirects".into()));
                    }
                    let next = target.join(&loc).map_err(|e| retry(format!("catalog: downloading image: {e}")))?;
                    if let Err(e) = self.validate_url(&job.source_id, &next) {
                        return Err(perm(format!("catalog: rejecting image redirect: {e}")));
                    }
                    target = next;
                }
                _ => break resp,
            }
        };

        let status = response.status();
        let code = status.as_u16();
        let status_text = source::status_text(status);
        if code == 404 {
            return Err(image_error(ImageFailureKind::Unavailable, Error::new(format!("catalog: image returned {status_text}"))));
        }
        if code == 408 || code == 425 || code == 429 || code >= 500 {
            return Err(retry(format!("catalog: image returned {status_text}")));
        }
        if !(200..300).contains(&code) {
            return Err(perm(format!("catalog: image returned {status_text}")));
        }
        if let Some(len) = response.content_length()
            && len as i64 > self.max_bytes
        {
            return Err(perm(format!("catalog: image content length {len} exceeds {} bytes", self.max_bytes)));
        }
        let header = |name: &str| response.headers().get(name).and_then(|v| v.to_str().ok()).unwrap_or("").to_string();
        let (etag, last_modified) = (header("ETag"), header("Last-Modified"));
        let data = match source::read_limited(ctx, &mut response, self.max_bytes + 1).await? {
            Ok(d) => d,
            Err(e) => {
                ctx.check()?;
                return Err(retry(format!("catalog: reading image body: {e}")));
            }
        };
        if data.len() as i64 > self.max_bytes {
            return Err(perm(format!("catalog: image exceeds {} bytes", self.max_bytes)));
        }
        ctx.check()?;

        next_stage("decode");
        let (mime, extension) = sniff_image_type(&data).map_err(|e| image_error(ImageFailureKind::Permanent, e))?;
        let hasher = self.hasher;
        let max_pixels = self.max_pixels;
        let data = Arc::new(data);
        let decode_data = data.clone();
        let (width, height, decoded) = tokio::task::spawn_blocking(move || -> Result<(u32, u32, Img)> {
            let (width, height) = ::image::ImageReader::new(std::io::Cursor::new(decode_data.as_slice()))
                .with_guessed_format()
                .map_err(|e| Error::new(format!("catalog: decoding image dimensions: {e}")))?
                .into_dimensions()
                .map_err(|e| Error::new(format!("catalog: decoding image dimensions: {e}")))?;
            if width == 0 || height == 0 || width as u64 * height as u64 > max_pixels {
                return Err(Error::new(format!("catalog: decoded image dimensions {width}x{height} exceed {max_pixels} pixels")));
            }
            let decoded = crate::scan::goimg::decode(&decode_data, &mime["image/".len()..]).map_err(|e| Error::new(format!("catalog: decoding image: {e}")))?;
            Ok((width, height, decoded))
        })
        .await
        .map_err(|e| perm(format!("catalog: decoding image: {e}")))?
        .map_err(|e| image_error(ImageFailureKind::Permanent, e))?;
        ctx.check()?;

        next_stage("hash");
        let (phash, fingerprints) = tokio::task::spawn_blocking(move || -> Result<(i64, Vec<ImageFingerprint>)> {
            let full = hasher(&decoded)?;
            let mut out = vec![ImageFingerprint { algorithm: FINGERPRINT_ALGORITHM.into(), algorithm_version: FINGERPRINT_ALGORITHM_VERSION, transform: FINGERPRINT_TRANSFORM.into(), hash: full }];
            for angle in [-3, 3] {
                if let Ok(hash) = hasher(&phash::rotate(&decoded, angle)) {
                    out.push(ImageFingerprint {
                        algorithm: FINGERPRINT_ALGORITHM.into(),
                        algorithm_version: FINGERPRINT_ALGORITHM_VERSION,
                        transform: format!("rotate_{angle:+}"),
                        hash,
                    });
                }
            }
            Ok((full, out))
        })
        .await
        .map_err(|e| perm(e.to_string()))?
        .map_err(|e| image_error(ImageFailureKind::Permanent, e))?;
        ctx.check()?;

        next_stage("store");
        let content_sha256 = hex::encode(Sha256::digest(data.as_slice()));
        let store_dir = self.store_dir.clone();
        let mu = self.store_mu.clone();
        let hash = content_sha256.clone();
        let store_data = data.clone();
        let local_path = tokio::task::spawn_blocking(move || store(&store_dir, &mu, &hash, extension, &store_data))
            .await
            .map_err(|e| retry(e.to_string()))?
            .map_err(|e| image_error(ImageFailureKind::Retryable, e))?;

        Ok(ReadyImage {
            image_id: job.id,
            local_path,
            content_sha256,
            remote_etag: etag,
            remote_last_modified: last_modified,
            mime_type: mime.into(),
            width: width as i32,
            height: height as i32,
            byte_size: data.len() as i64,
            phash,
            fingerprints,
            ..Default::default()
        })
    }

    pub fn validate_url(&self, source_id: &str, target: &url::Url) -> Result<()> {
        #[cfg(test)]
        let allow_http = self.allow_http;
        #[cfg(not(test))]
        let allow_http = false;
        let scheme_ok = target.scheme().eq_ignore_ascii_case("https") || (allow_http && target.scheme() == "http");
        if !scheme_ok {
            return Err(Error::new("catalog: image URL must use HTTPS"));
        }
        if !allow_http && target.port_or_known_default() != Some(443) {
            return Err(Error::new("catalog: image URL must use port 443"));
        }
        if !target.username().is_empty() || target.password().is_some() {
            return Err(Error::new("catalog: image URL cannot contain user information"));
        }
        let host = normalize_hostname(target.host_str().unwrap_or("").trim_start_matches('[').trim_end_matches(']'));
        if host.is_empty() {
            return Err(Error::new("catalog: image URL hostname is required"));
        }
        if !allow_http && let Ok(ip) = host.parse::<std::net::IpAddr>() && is_blocked_ip(ip) {
            return Err(Error::new(format!("catalog: image IP address {} is not allowed", q(&host))));
        }
        let Some(hosts) = self.allowed_hosts.get(source_id) else {
            return Err(Error::new(format!("catalog: no image host allowlist configured for source {}", q(source_id))));
        };
        if !hosts.contains(&host) {
            return Err(Error::new(format!("catalog: image hostname {} is not allowed for source {}", q(&host), q(source_id))));
        }
        Ok(())
    }
}

fn is_blocked_ip(ip: std::net::IpAddr) -> bool {
    match ip {
        std::net::IpAddr::V4(v4) => {
            let o = v4.octets();
            v4.is_loopback()
                || v4.is_private()
                || v4.is_link_local()
                || v4.is_unspecified()
                || v4.is_multicast()
                || v4.is_broadcast()
                || o[0] == 0
                || (o[0] == 100 && (o[1] & 0xc0) == 64)
        }
        std::net::IpAddr::V6(v6) => {
            if let Some(v4) = v6.to_ipv4_mapped() {
                return is_blocked_ip(std::net::IpAddr::V4(v4));
            }
            let s = v6.segments();
            v6.is_loopback() || v6.is_unspecified() || v6.is_multicast() || (s[0] & 0xfe00) == 0xfc00 || (s[0] & 0xffc0) == 0xfe80
        }
    }
}

struct SafeDnsResolver;

impl reqwest::dns::Resolve for SafeDnsResolver {
    fn resolve(&self, name: reqwest::dns::Name) -> reqwest::dns::Resolving {
        let host = name.as_str().to_string();
        Box::pin(async move {
            let addrs: Vec<std::net::SocketAddr> = tokio::net::lookup_host((host.as_str(), 0)).await?.collect();
            if addrs.is_empty() {
                return Err(Box::new(std::io::Error::new(std::io::ErrorKind::NotFound, "no addresses found")) as Box<dyn std::error::Error + Send + Sync>);
            }
            for addr in &addrs {
                if is_blocked_ip(addr.ip()) {
                    return Err(Box::new(std::io::Error::new(std::io::ErrorKind::PermissionDenied, format!("blocked non-public IP {}", addr.ip()))) as Box<dyn std::error::Error + Send + Sync>);
                }
            }
            Ok(Box::new(addrs.into_iter()) as reqwest::dns::Addrs)
        })
    }
}

/// Go: filepath.Abs (join with the working directory, then Clean).
pub fn abs_path(p: &str) -> std::io::Result<PathBuf> {
    let joined = if Path::new(p).is_absolute() { PathBuf::from(p) } else { std::env::current_dir()?.join(p) };
    Ok(PathBuf::from(clean(&joined.to_string_lossy())))
}

/// Go: filepath.Clean for '/'-separated paths (the server runs on Linux).
pub fn clean(path: &str) -> String {
    if path.is_empty() {
        return ".".into();
    }
    let rooted = path.starts_with('/');
    let mut parts: Vec<&str> = Vec::new();
    for part in path.split('/') {
        match part {
            "" | "." => {}
            ".." => {
                if parts.last().is_some_and(|p| *p != "..") {
                    parts.pop();
                } else if !rooted {
                    parts.push("..");
                }
            }
            p => parts.push(p),
        }
    }
    let body = parts.join("/");
    match (rooted, body.is_empty()) {
        (true, _) => format!("/{body}"),
        (false, true) => ".".into(),
        (false, false) => body,
    }
}

fn go_path_err(op: &str, path: &Path, e: &std::io::Error) -> String {
    format!("{op} {}: {}", path.display(), e)
}

fn create_dir_all(path: &Path, mode: u32) -> std::io::Result<()> {
    let mut b = std::fs::DirBuilder::new();
    b.recursive(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::DirBuilderExt;
        b.mode(mode);
    }
    let _ = mode;
    b.create(path)
}

fn store(store_dir: &Path, mu: &std::sync::Mutex<()>, content_hash: &str, extension: &str, data: &[u8]) -> Result<String> {
    let directory = store_dir.join(&content_hash[..2]);
    let local_path = directory.join(format!("{content_hash}{extension}"));
    let check = |p: &Path| -> Result<bool> {
        match std::fs::metadata(p) {
            Ok(info) if info.is_file() => Ok(true),
            Ok(_) => Err(Error::new("catalog: content-addressed image path is not a regular file")),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(false),
            Err(e) => Err(Error::new(format!("catalog: checking content-addressed image: {}", go_path_err("stat", p, &e)))),
        }
    };
    let path_str = local_path.to_string_lossy().into_owned();
    if check(&local_path)? {
        return Ok(path_str);
    }
    let _guard = mu.lock().unwrap_or_else(|p| p.into_inner());
    if check(&local_path)? {
        return Ok(path_str);
    }
    create_dir_all(&directory, 0o700).map_err(|e| Error::new(format!("catalog: creating content-addressed image directory: {}", go_path_err("mkdir", &directory, &e))))?;
    let temporary = directory.join(format!(".image-{}", rand::random::<u32>()));
    let result = (|| -> Result<()> {
        let mut opts = std::fs::OpenOptions::new();
        opts.write(true).create_new(true);
        #[cfg(unix)]
        {
            use std::os::unix::fs::OpenOptionsExt;
            opts.mode(0o600);
        }
        let mut file = opts.open(&temporary).map_err(|e| Error::new(format!("catalog: creating temporary image: {e}")))?;
        file.write_all(data).map_err(|e| Error::new(format!("catalog: writing temporary image: {e}")))?;
        file.sync_all().map_err(|e| Error::new(format!("catalog: syncing temporary image: {e}")))?;
        drop(file);
        if let Err(e) = std::fs::rename(&temporary, &local_path) {
            if std::fs::metadata(&local_path).is_ok_and(|m| m.is_file()) {
                return Ok(());
            }
            return Err(Error::new(format!("catalog: publishing content-addressed image: {e}")));
        }
        Ok(())
    })();
    if result.is_err() || temporary.exists() {
        let _ = std::fs::remove_file(&temporary);
    }
    result.map(|()| path_str)
}

fn normalize_allowed_hosts(configured: &HashMap<String, Vec<String>>) -> Result<HashMap<String, HashSet<String>>> {
    if configured.is_empty() {
        return Err(Error::new("catalog: per-source image host allowlist is required"));
    }
    let mut result = HashMap::new();
    for (source_id, hosts) in configured {
        if source_id.trim().is_empty() || hosts.is_empty() {
            return Err(Error::new("catalog: image host allowlist contains an empty source or host list"));
        }
        let mut set = HashSet::new();
        for host in hosts {
            let n = normalize_hostname(host);
            if n.is_empty() || n.contains(':') || n.contains(['/', '?', '#', '@']) {
                return Err(Error::new(format!("catalog: invalid image hostname {} for source {}", q(host), q(source_id))));
            }
            set.insert(n);
        }
        result.insert(source_id.clone(), set);
    }
    Ok(result)
}

fn normalize_hostname(host: &str) -> String {
    let h = host.trim().to_lowercase();
    h.strip_suffix('.').map(str::to_string).unwrap_or(h)
}

/// http.DetectContentType restricted to the three accepted image types.
pub fn sniff_image_type(data: &[u8]) -> Result<(&'static str, &'static str)> {
    if data.is_empty() {
        return Err(Error::new("catalog: image body is empty"));
    }
    if data.starts_with(b"\xFF\xD8\xFF") {
        return Ok(("image/jpeg", ".jpg"));
    }
    if data.starts_with(b"\x89PNG\x0D\x0A\x1A\x0A") {
        return Ok(("image/png", ".png"));
    }
    if data.len() >= 14 && &data[..4] == b"RIFF" && &data[8..14] == b"WEBPVP" {
        return Ok(("image/webp", ".webp"));
    }
    Err(Error::new(format!("catalog: unsupported image MIME type {}", q(&detect_other(data)))))
}

/// The Go MIME name for the common non-image bodies an upstream returns instead.
fn detect_other(data: &[u8]) -> String {
    let sample = &data[..data.len().min(512)];
    let trimmed: &[u8] = {
        let start = sample.iter().position(|b| !matches!(b, b'\t' | b'\n' | b'\x0c' | b'\r' | b' ')).unwrap_or(sample.len());
        &sample[start..]
    };
    let lower = String::from_utf8_lossy(&trimmed[..trimmed.len().min(14)]).to_lowercase();
    if lower.starts_with("<!doctype html") || lower.starts_with("<html") || lower.starts_with("<head") || lower.starts_with("<body") {
        return "text/html; charset=utf-8".into();
    }
    if data.starts_with(b"GIF87a") || data.starts_with(b"GIF89a") {
        return "image/gif".into();
    }
    if data.starts_with(b"%PDF-") {
        return "application/pdf".into();
    }
    if sample.iter().any(|b| matches!(b, 0x00..=0x08 | 0x0B | 0x0E..=0x1A | 0x1C..=0x1F)) {
        return "application/octet-stream".into();
    }
    "text/plain; charset=utf-8".into()
}

#[cfg(test)]
mod tests {
    use super::super::source::testutil::{Resp, serve};
    use super::*;

    fn png(w: u32, h: u32) -> Vec<u8> {
        let mut img = ::image::RgbaImage::new(w, h);
        img.put_pixel(0, 0, ::image::Rgba([255, 0, 0, 255]));
        let mut out = std::io::Cursor::new(Vec::new());
        img.write_to(&mut out, ::image::ImageFormat::Png).unwrap();
        out.into_inner()
    }

    fn jpeg(w: u32, h: u32) -> Vec<u8> {
        let mut img = ::image::RgbImage::new(w, h);
        img.put_pixel(0, 0, ::image::Rgb([0, 255, 0]));
        let mut out = std::io::Cursor::new(Vec::new());
        img.write_to(&mut out, ::image::ImageFormat::Jpeg).unwrap();
        out.into_inner()
    }

    fn webp(w: u32, h: u32) -> Vec<u8> {
        // Go's fixture (an ICCP chunk with a wrong length) is rejected by image-webp, so
        // this test encodes a well-formed lossless WebP instead.
        let img = ::image::RgbaImage::new(w, h);
        let mut out = std::io::Cursor::new(Vec::new());
        img.write_to(&mut out, ::image::ImageFormat::WebP).unwrap();
        out.into_inner()
    }

    fn processor(dir: &Path, max_bytes: i64, max_pixels: u64) -> ImageProcessor {
        let mut p = ImageProcessor::new(ImageProcessorConfig {
            store_dir: dir.to_string_lossy().into(),
            allowed_hosts: HashMap::from([("source".to_string(), vec!["127.0.0.1".to_string()])]),
            hasher: Some(|_| Ok(42)),
            max_bytes,
            max_pixels,
            ..Default::default()
        })
        .unwrap();
        p.allow_http = true;
        p
    }

    fn tempdir(name: &str) -> PathBuf {
        let d = std::env::temp_dir().join(format!("rcard-img-{name}-{}", rand::random::<u32>()));
        std::fs::create_dir_all(&d).unwrap();
        d
    }

    fn job(url: String) -> ImageJob {
        ImageJob { id: 1, source_id: "source".into(), remote_url: url, ..Default::default() }
    }

    #[tokio::test]
    async fn supported_formats() {
        for (data, mime, ext) in [(jpeg(3, 2), "image/jpeg", ".jpg"), (png(3, 2), "image/png", ".png"), (webp(3, 2), "image/webp", ".webp")] {
            let body = data.clone();
            let base = serve(move |_| Resp::ok(body.clone()).header("Content-Type", "text/plain").header("ETag", "\"image-v1\"").header("Last-Modified", "Tue, 04 Aug 2026 00:00:00 GMT")).await;
            let dir = tempdir("fmt");
            let ready = processor(&dir, 0, 0).process(&Ctx::background(), &job(format!("{base}/card"))).await.unwrap();
            assert_eq!(ready.mime_type, mime);
            assert!(ready.local_path.ends_with(ext));
            assert_eq!((ready.phash, ready.byte_size), (42, data.len() as i64));
            assert_eq!(ready.remote_etag, "\"image-v1\"");
            let transforms: Vec<_> = ready.fingerprints.iter().map(|f| f.transform.as_str()).collect();
            assert_eq!(transforms, ["full", "rotate_-3", "rotate_+3"]);
            assert_eq!(std::fs::read(&ready.local_path).unwrap(), data);
            let _ = std::fs::remove_dir_all(dir);
        }
    }

    #[tokio::test]
    async fn classifies_404_redirect_and_limits() {
        let base = serve(|_| Resp::not_found()).await;
        let dir = tempdir("cls");
        let err = processor(&dir, 0, 0).process(&Ctx::background(), &job(base)).await.unwrap_err();
        assert_eq!(classify_image_error(&err), ImageFailureKind::Unavailable);
        assert_eq!(err.msg, "catalog: image returned 404 Not Found");

        let base = serve(|_| Resp::status(302, "").header("Location", "https://blocked.invalid/card.png")).await;
        let err = processor(&dir, 0, 0).process(&Ctx::background(), &job(base)).await.unwrap_err();
        assert_eq!(classify_image_error(&err), ImageFailureKind::Permanent);
        assert_eq!(err.msg, "catalog: rejecting image redirect: catalog: image hostname \"blocked.invalid\" is not allowed for source \"source\"");

        for (data, max_bytes, max_pixels) in [(png(2, 2), 8, 100), (png(11, 11), 1 << 20, 100)] {
            let base = serve(move |_| Resp::ok(data.clone())).await;
            let err = processor(&dir, max_bytes, max_pixels).process(&Ctx::background(), &job(base)).await.unwrap_err();
            assert_eq!(classify_image_error(&err), ImageFailureKind::Permanent, "{err}");
        }
        let _ = std::fs::remove_dir_all(dir);
    }

    #[tokio::test]
    async fn honors_cancellation_and_https() {
        let dir = tempdir("cancel");
        let p = ImageProcessor::new(ImageProcessorConfig {
            store_dir: dir.to_string_lossy().into(),
            allowed_hosts: HashMap::from([("source".to_string(), vec!["images.example".to_string()])]),
            ..Default::default()
        })
        .unwrap();
        let ctx = Ctx::background().with_cancel();
        ctx.cancel(None);
        let err = p.process(&ctx, &job("https://images.example/card.png".into())).await.unwrap_err();
        assert!(err.is(Kind::Canceled));
        let err = p.process(&Ctx::background(), &job("http://images.example/card.png".into())).await.unwrap_err();
        assert_eq!(err.msg, "catalog: image URL must use HTTPS");
        let err = p.process(&Ctx::background(), &job("https://user@images.example/x".into())).await.unwrap_err();
        assert_eq!(err.msg, "catalog: image URL cannot contain user information");
        let err = p.process(&Ctx::background(), &job("https://images.example:8443/x".into())).await.unwrap_err();
        assert_eq!(err.msg, "catalog: image URL must use port 443");
        let err = p.process(&Ctx::background(), &job("https://127.0.0.1/x".into())).await.unwrap_err();
        assert!(err.msg.contains("is not allowed"), "{err}");
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn clean_matches_go() {
        for (input, want) in [("/a/b/../c/./d/", "/a/c/d"), ("a//b", "a/b"), ("../x", "../x"), ("/..", "/"), ("", ".")] {
            assert_eq!(clean(input), want);
        }
    }
}
