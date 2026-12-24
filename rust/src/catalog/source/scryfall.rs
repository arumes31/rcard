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

//! Go: source/scryfall.go
use super::*;
use crate::catalog::{BoxFut, Game, ImageRecord, PrintingRecord, Provider, sync::Emit};
use std::io::{BufRead, Read, Seek, Write};

#[derive(Clone, Default)]
pub struct ScryfallProvider {
    pub http: HttpOptions,
    pub manifest_url: String,
    pub bulk_type: String,
}

/// A Go struct field kind, for re-marshalling decoded JSON like json.Marshal(struct).
pub(super) enum F {
    S,
    I,
    /// []string (nil -> null)
    Strs,
    /// []struct (nil -> null)
    List(&'static [(&'static str, F)]),
    Obj(&'static [(&'static str, F)]),
}

/// json.Marshal of a Go struct decoded from `v`: every field present with its zero value.
pub(super) fn go_struct(v: J, fields: &[(&str, F)]) -> Value {
    let mut m = serde_json::Map::new();
    for (key, kind) in fields {
        let f = v.get(key);
        let out = match kind {
            F::S => Value::String(f.str()),
            F::I => Value::from(f.int()),
            F::Strs => match f.0 {
                Value::Array(_) => Value::Array(f.items().into_iter().map(|x| Value::String(x.str())).collect()),
                _ => Value::Null,
            },
            F::List(sub) => match f.0 {
                Value::Array(_) => Value::Array(f.items().into_iter().map(|x| go_struct(x, sub)).collect()),
                _ => Value::Null,
            },
            F::Obj(sub) => go_struct(f, sub),
        };
        m.insert(key.to_string(), out);
    }
    Value::Object(m)
}

fn preferred_image(images: J) -> String {
    for key in ["normal", "large", "png", "small"] {
        let v = images.s(key);
        if !v.trim().is_empty() {
            return v;
        }
    }
    String::new()
}

impl Provider for ScryfallProvider {
    fn id(&self) -> String {
        "scryfall".into()
    }
    fn game(&self) -> Game {
        Game::Magic
    }
    fn fetch<'a>(&'a self, ctx: &'a Ctx, request: FetchRequest, emit: &'a Emit) -> BoxFut<'a, Result<FetchResult>> {
        Box::pin(self.run(ctx, request, emit))
    }
}

impl ScryfallProvider {
    async fn run(&self, ctx: &Ctx, request: FetchRequest, emit: &Emit) -> Result<FetchResult> {
        let manifest_url = if self.manifest_url.is_empty() { "https://api.scryfall.com/bulk-data" } else { &self.manifest_url };
        let bulk_type = if self.bulk_type.is_empty() { "all_cards" } else { &self.bulk_type };
        let (list, meta) = get_json(ctx, &self.http, manifest_url, &request).await?;
        let mut result = FetchResult { etag: meta.etag, last_modified: meta.last_modified, complete_snapshot: true, not_modified: meta.not_modified, ..Default::default() };
        if meta.not_modified {
            return Ok(result);
        }
        let selected = J(&list).arr("data").into_iter().find(|b| b.s("type") == bulk_type);
        let uri = selected.map(|b| b.s("jsonl_download_uri")).unwrap_or_default();
        let Some(selected) = selected.filter(|_| !uri.is_empty()) else {
            return Err(Error::new(format!("scryfall: bulk type {} has no JSONL download", q(bulk_type))));
        };
        result.upstream_version = selected.s("updated_at");
        if !request.upstream_version.is_empty() && request.upstream_version == result.upstream_version {
            result.not_modified = true;
            return Ok(result);
        }

        let mut resp = ctx
            .run(self.http.request(&uri, &FetchRequest::default()).send())
            .await?
            .map_err(|e| Error::new(format!("scryfall: download bulk data: {}", transport_error(&e))))?;
        if !resp.status().is_success() {
            return Err(Error::new(format!("scryfall: bulk download returned {}", status_text(resp.status()))));
        }
        // Database writes may outlast the download timeout: finish and close the
        // bounded download before emitting any records.
        let path = std::env::temp_dir().join(format!("rcard-scryfall-{}.jsonl.gz", rand::random::<u64>()));
        let cleanup = Cleanup(path.clone());
        let mut file = std::fs::OpenOptions::new()
            .read(true)
            .write(true)
            .create_new(true)
            .open(&path)
            .map_err(|e| Error::new(format!("scryfall: create bulk download: {e}")))?;
        let max = self.http.max_body_bytes();
        let mut size: i64 = 0;
        loop {
            match ctx.run(resp.chunk()).await? {
                Ok(Some(chunk)) => {
                    let room = (max + 1 - size).max(0) as usize;
                    let part = &chunk[..chunk.len().min(room)];
                    file.write_all(part).map_err(|e| Error::new(format!("scryfall: download bulk data: {e}")))?;
                    size += part.len() as i64;
                    if size > max {
                        break;
                    }
                }
                Ok(None) => break,
                Err(e) => return Err(Error::new(format!("scryfall: download bulk data: {}", transport_error(&e)))),
            }
        }
        drop(resp);
        if size > max {
            return Err(Error::new(format!("scryfall: bulk download exceeds {max} bytes")));
        }
        file.rewind().map_err(|e| Error::new(format!("scryfall: rewind bulk download: {e}")))?;
        let (tx, mut rx) = tokio::sync::mpsc::channel::<CardRecord>(64);
        let parse_ctx = ctx.clone();
        let reader_task = tokio::task::spawn_blocking(move || -> Result<()> {
            let _cleanup = cleanup;
            const MAX_UNCOMPRESSED_BYTES: u64 = 4 << 30;
            read_bulk_jsonl(&parse_ctx, file, &tx, MAX_UNCOMPRESSED_BYTES)
        });
        let mut emit_err: Option<Error> = None;
        while let Some(record) = rx.recv().await {
            if let Err(e) = emit_record(emit, record, &mut result).await {
                emit_err = Some(e);
                break;
            }
        }
        drop(rx);
        let parse_res = reader_task.await.map_err(|e| Error::new(format!("scryfall: reader task failed: {e}")))?;
        if let Some(e) = emit_err {
            return Err(e);
        }
        parse_res?;
        ctx.check()?;
        Ok(result)
    }
}

fn read_bulk_jsonl(parse_ctx: &Ctx, file: std::fs::File, tx: &tokio::sync::mpsc::Sender<CardRecord>, max_uncompressed: u64) -> Result<()> {
    const MAX_LINE_BYTES: usize = 16 << 20;
    // Read one byte past max_uncompressed so a stream ending at the limit is distinct from truncation.
    let gz = flate2::read::MultiGzDecoder::new(file).take(max_uncompressed.saturating_add(1));
    let mut reader = std::io::BufReader::new(gz);
    let mut line = Vec::new();
    let mut emitted: i64 = 0;
    let mut total_bytes: u64 = 0;
    loop {
        parse_ctx.check()?;
        line.clear();
        let n = (&mut reader)
            .take((MAX_LINE_BYTES as u64) + 2)
            .read_until(b'\n', &mut line)
            .map_err(|e| Error::new(format!("scryfall: read JSONL bulk data: {e}")))?;
        total_bytes = total_bytes.saturating_add(n as u64);
        if total_bytes > max_uncompressed {
            return Err(Error::new(format!("scryfall: decompressed bulk data exceeds {max_uncompressed} bytes")));
        }
        if n == 0 {
            break;
        }
        let text = line.strip_suffix(b"\n").unwrap_or(&line);
        let text = text.strip_suffix(b"\r").unwrap_or(text);
        if text.len() > MAX_LINE_BYTES {
            return Err(Error::new("scryfall: read JSONL bulk data: bufio.Scanner: token too long"));
        }
        let card = decode_json(text).map_err(|e| Error::new(format!("scryfall: decode JSONL record {}: {e}", emitted + 1)))?;
        let c = J(&card);
        if !c.strings("games").iter().any(|g| g == "paper") {
            continue;
        }
        let id = c.s("id");
        let mut record = CardRecord {
            source_card_id: id.clone(),
            name: c.s("name"),
            set_code: c.s("set"),
            set_name: c.s("set_name"),
            collector_number: c.s("collector_number"),
            language: c.s("lang"),
            rarity: c.s("rarity"),
            released_at: parse_date(&c.s("released_at")),
            metadata: Some(card.clone()),
            ..Default::default()
        };
        let url = preferred_image(c.get("image_uris"));
        if !url.is_empty() {
            record.images.push(ImageRecord { source_image_id: format!("{id}:front"), kind: "front".into(), url });
        }
        for (i, face) in c.arr("card_faces").into_iter().enumerate() {
            let url = preferred_image(face.get("image_uris"));
            if !url.is_empty() {
                record.images.push(ImageRecord { source_image_id: format!("{id}:face:{i}"), kind: format!("face_{i}"), url });
            }
        }
        record.printings = vec![PrintingRecord {
            source_printing_id: id,
            set_code: record.set_code.clone(),
            set_name: record.set_name.clone(),
            collector_number: record.collector_number.clone(),
            rarity: record.rarity.clone(),
            language: record.language.clone(),
            released_at: record.released_at,
            source_image_ids: image_ids(&record.images),
            ..Default::default()
        }];
        if tx.blocking_send(record).is_err() {
            return Ok(());
        }
        emitted += 1;
    }
    Ok(())
}

struct Cleanup(std::path::PathBuf);
impl Drop for Cleanup {
    fn drop(&mut self) {
        let _ = std::fs::remove_file(&self.0);
    }
}

#[cfg(test)]
mod tests {
    use super::super::testutil::*;
    use super::*;

    fn gz(lines: &[&str]) -> Vec<u8> {
        let mut w = flate2::write::GzEncoder::new(Vec::new(), flate2::Compression::default());
        for l in lines {
            w.write_all(l.as_bytes()).unwrap();
        }
        w.finish().unwrap()
    }

    #[tokio::test]
    async fn streams_gzip_jsonl_and_filters_digital() {
        let base = std::sync::Arc::new(std::sync::OnceLock::<String>::new());
        let b2 = base.clone();
        let url = serve(move |r| match r.path.as_str() {
            "/bulk-data" => Resp::ok(format!(r#"{{"data":[{{"type":"all_cards","updated_at":"v1","jsonl_download_uri":"{}/cards.jsonl.gz"}}]}}"#, b2.get().unwrap())),
            "/cards.jsonl.gz" => Resp::ok(gz(&[
                "{\"id\":\"paper\",\"name\":\"Lotus\",\"lang\":\"en\",\"set\":\"vma\",\"set_name\":\"Vintage\",\"collector_number\":\"4\",\"rarity\":\"rare\",\"released_at\":\"2020-01-01\",\"games\":[\"paper\"],\"image_uris\":{\"normal\":\"https://images.example/lotus.jpg\"}}\n",
                "{\"id\":\"digital\",\"name\":\"Digital\",\"lang\":\"en\",\"set\":\"x\",\"set_name\":\"Digital\",\"collector_number\":\"1\",\"games\":[\"arena\"]}\n",
            ])),
            _ => Resp::not_found(),
        })
        .await;
        base.set(url.clone()).unwrap();
        let p = ScryfallProvider { http: test_http(), manifest_url: format!("{url}/bulk-data"), ..Default::default() };
        let (records, result) = fetch_records(&p).await;
        assert_eq!((result.count, result.upstream_version.as_str(), records[0].source_card_id.as_str()), (1, "v1", "paper"));
        assert_golden("TestScryfallProviderStreamsGzipJSONLAndFiltersDigital", &p, &records, &result, &url);
    }

    #[tokio::test]
    async fn download_finishes_before_import() {
        let line = "{\"id\":\"paper\",\"name\":\"Lotus\",\"lang\":\"en\",\"set\":\"base\",\"set_name\":\"Base\",\"collector_number\":\"1\",\"games\":[\"paper\"]}\n";
        for mode in ["complete", "oversized", "truncated"] {
            let mut payload = gz(&[line, line]);
            if mode == "truncated" {
                payload.truncate(payload.len() - 8);
            }
            let len = payload.len();
            let base = std::sync::Arc::new(std::sync::OnceLock::<String>::new());
            let b2 = base.clone();
            let url = serve(move |r| {
                if r.path == "/manifest" {
                    Resp::ok(format!(r#"{{"data":[{{"type":"all_cards","updated_at":"v1","jsonl_download_uri":"{}/cards"}}]}}"#, b2.get().unwrap()))
                } else {
                    Resp::ok(payload.clone())
                }
            })
            .await;
            base.set(url.clone()).unwrap();
            let mut http = HttpOptions { client: Some(reqwest::Client::new()), ..Default::default() };
            if mode == "oversized" {
                http.max_body_bytes = len as i64 - 1;
            }
            let p = ScryfallProvider { http, manifest_url: format!("{url}/manifest"), ..Default::default() };
            let (result, records) = fetch_with(&p, FetchRequest::default()).await;
            match mode {
                "complete" => assert_eq!((result.is_ok(), records.len()), (true, 2), "{result:?}"),
                "oversized" => assert!(result.is_err() && records.is_empty()),
                _ => assert!(result.is_err(), "{mode}"),
            }
        }
    }

    #[test]
    fn uncompressed_limit_allows_exact_eof_and_rejects_overflow() {
        let line = "{\"id\":\"a\",\"games\":[\"paper\"]}\n";
        let one_len = line.len() as u64;
        let path = std::env::temp_dir().join(format!("rcard-scryfall-limit-{}.gz", std::process::id()));
        let _cleanup = Cleanup(path.clone());
        std::fs::write(&path, gz(&[line])).unwrap();
        let (tx, mut rx) = tokio::sync::mpsc::channel(4);
        assert!(read_bulk_jsonl(&Ctx::background(), std::fs::File::open(&path).unwrap(), &tx, one_len).is_ok());
        assert!(rx.try_recv().is_ok());

        std::fs::write(&path, gz(&[line, line])).unwrap();
        let (tx, _rx) = tokio::sync::mpsc::channel(4);
        let err = read_bulk_jsonl(&Ctx::background(), std::fs::File::open(&path).unwrap(), &tx, one_len).unwrap_err();
        assert!(err.msg.contains("exceeds"), "{err}");
    }
}
