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

//! Runs every price statement once against a real, migrated Postgres. Ignored by
//! default; run with PRICES_TEST_DB=postgres://... cargo test -- --ignored dbtest
use super::{Config, Worker};
use crate::{
    prices::{
        PriceClient,
        bulk::{BulkSource, Tcgcsv, Update},
        service::Quote,
    },
};
use axum::{Router, routing::get};
use rust_decimal::Decimal;
use sqlx::PgPool;
use std::sync::Arc;
use tokio_util::sync::CancellationToken;

async fn price(db: &PgPool, id: &str) -> (Option<Decimal>, Option<Decimal>, bool, Option<String>) {
    sqlx::query_as("SELECT price_usd, price_eur, COALESCE(price_eur_estimated, FALSE), rarity FROM cards WHERE id = $1").bind(id).fetch_one(db).await.unwrap()
}

fn d(s: &str) -> Option<Decimal> {
    Some(s.parse().unwrap())
}

#[tokio::test]
#[ignore = "needs PRICES_TEST_DB (a migrated throwaway database)"]
async fn dbtest_every_statement_runs() {
    let db = PgPool::connect(&std::env::var("PRICES_TEST_DB").unwrap()).await.unwrap();
    sqlx::query("TRUNCATE cards, users, price_history CASCADE").execute(&db).await.unwrap();
    for (id, game, lang, source, scid, set, num) in [
        ("mtg-1", "magic", "en", "scryfall", "sf-1", "LEA", "1"),
        ("pk-ja", "pokemon", "ja", "tcgdex", "SV3-1", "SV3", "001"),
        ("pk-en", "pokemon", "en", "tcgdex", "sv3-1", "sv3", "001"),
        ("uvs-1", "universus", "en", "universus", "u1", "TMNT01", "045"),
    ] {
        sqlx::query("INSERT INTO cards (id, name, set_name, game, language, source_id, source_card_id, set_code, collector_number) VALUES ($1, $1, $5, $2, $3, $4, $6, $5, $7)")
            .bind(id)
            .bind(game)
            .bind(lang)
            .bind(source)
            .bind(set)
            .bind(scid)
            .bind(num)
            .execute(&db)
            .await
            .unwrap();
    }
    let mut cfg = Config::test_default();
    cfg.requests_per_second = 0.0;
    cfg.failure_path = std::env::temp_dir().join("rcard-price-failures.jsonl").display().to_string();
    let mut w = Worker::new(db.clone(), cfg, CancellationToken::new());
    w.eur_rate = None;

    // TCGCSV: generic Pokémon, Japanese Pokémon and a UniVersus alias set.
    let base = crate::prices::api::tests::serve(
        Router::new()
            .route("/3/groups", get(|| async { r#"{"results":[{"groupId":1,"abbreviation":"SV03","name":"SV03: Obsidian Flames"}]}"# }))
            .route("/3/1/products", get(|| async { r#"{"results":[{"productId":11,"name":"Oddish","extendedData":[{"name":"Number","value":"001/197"}]}]}"# }))
            .route("/3/1/prices", get(|| async { r#"{"results":[{"productId":11,"marketPrice":1.0,"subTypeName":"Normal"}]}"# }))
            .route("/85/groups", get(|| async { r#"{"results":[{"groupId":2,"abbreviation":"SV3","name":"SV3: Ruler of the Black Flame"}]}"# }))
            .route("/85/2/products", get(|| async { r#"{"results":[{"productId":21,"name":"Oddish","extendedData":[{"name":"Number","value":"001/108"},{"name":"Rarity","value":"Common"}]}]}"# }))
            .route("/85/2/prices", get(|| async { r#"{"results":[{"productId":21,"marketPrice":0.42}]}"# }))
            .route("/25/groups", get(|| async { r#"{"results":[{"groupId":3,"abbreviation":"TMNT","name":"Teenage Mutant Ninja Turtles"}]}"# }))
            .route("/25/3/products", get(|| async { r#"{"results":[{"productId":31,"name":"Leo","extendedData":[{"name":"Number","value":"045"}]}]}"# }))
            .route("/25/3/prices", get(|| async { r#"{"results":[{"productId":31,"marketPrice":4}]}"# })),
    )
    .await;
    let src = BulkSource::Tcgcsv(Tcgcsv {
        base_url: base,
        categories: Some(vec![("pokemon".into(), 3), ("universus".into(), 25)]),
        language_categories: vec![("pokemon".into(), vec!["ja".into(), "ko".into(), "zh-cn".into(), "zh-tw".into()], 85)],
        concurrency: 2,
    });
    w.apply_bulk_source(&src).await.unwrap();
    assert_eq!(price(&db, "pk-ja").await.0, d("0.42"));
    assert_eq!(price(&db, "pk-ja").await.3.as_deref(), Some("Common"));
    assert_eq!(price(&db, "pk-en").await.0, d("1.00"));
    assert_eq!(price(&db, "uvs-1").await.0, d("4.00"));

    // Exact source match; a source without EUR keeps the stored EUR.
    let u = |usd: f64, eur: f64| Update { source_id: "scryfall".into(), source_card_id: "sf-1".into(), usd, eur, variant: "normal".into(), ..Default::default() };
    w.retry_bulk_batch(&[u(1.5, 1.2)]).await.unwrap();
    w.retry_bulk_batch(&[u(1.6, 0.0)]).await.unwrap();
    assert_eq!(price(&db, "mtg-1").await, (d("1.60"), d("1.20"), false, None));

    // FX: every USD-only card gets an estimate.
    assert!(w.apply_eur_batch(0.9, 20000).await.unwrap() >= 3);
    assert_eq!(price(&db, "uvs-1").await.1, d("3.60"));
    assert!(price(&db, "uvs-1").await.2);

    // Tracked sync with a portfolio row.
    let uid: sqlx::types::Uuid = sqlx::query_scalar("INSERT INTO users (email, password_hash) VALUES ('a@b.c', 'x') RETURNING id").fetch_one(&db).await.unwrap();
    sqlx::query("INSERT INTO portfolio (user_id, card_id, condition, format) VALUES ($1, 'pk-en', 'NM', 'raw')").bind(uid).execute(&db).await.unwrap();
    w.clients.insert("pokemon".into(), vec![PriceClient::Mock(Arc::new(|_| Ok((1.1, 0.95))))]);
    w.sync_prices().await;
    assert_eq!(price(&db, "pk-en").await, (d("1.10"), d("0.95"), false, None));
    let history: i64 = sqlx::query_scalar("SELECT count(*) FROM price_history WHERE card_id = 'pk-en'").fetch_one(&db).await.unwrap();
    assert_eq!(history, 1);

    // Backfill: pk-ja only has an estimated EUR.
    w.clients.insert("pokemon".into(), vec![PriceClient::Mock(Arc::new(|_| Ok((0.0, 0.7))))]);
    w.backfill_prices().await;
    assert_eq!(price(&db, "pk-ja").await.1, d("0.70"));
    assert!(!price(&db, "pk-ja").await.2);

    // The handler's statements.
    let card = crate::handlers::price::load_priced_card(&db, "uvs-1").await.unwrap();
    assert_eq!((card.price_usd, card.game.as_str()), ("4.00".parse().unwrap(), "universus"));
    assert!(matches!(crate::handlers::price::load_priced_card(&db, "nope").await, Err(sqlx::Error::RowNotFound)));
    crate::handlers::price::persist_resolved_price(&db, "uvs-1", &Quote { usd: 4.256, eur: 3.9, ..Default::default() }).await;
    assert_eq!(price(&db, "uvs-1").await, (d("4.26"), d("3.90"), false, None));
    assert_eq!(crate::handlers::price::user_currency(&db, Some(uid.to_string())).await, "EUR");
    sqlx::query("UPDATE users SET currency = 'USD'").execute(&db).await.unwrap();
    assert_eq!(crate::handlers::price::user_currency(&db, Some(uid.to_string())).await, "USD");
    assert_eq!(crate::handlers::price::user_currency(&db, Some("not-a-uuid".into())).await, "EUR");

    // The fallback only fills: a price verified now stays, one verified 3 days ago is replaced.
    sqlx::query("UPDATE cards SET price_usd = 9.99, price_checked_at = NOW() WHERE id = 'pk-en'").execute(&db).await.unwrap();
    sqlx::query("UPDATE cards SET price_usd = 5, price_checked_at = NOW() - INTERVAL '3 days' WHERE id = 'pk-ja'").execute(&db).await.unwrap();
    let index: std::collections::HashMap<String, f64> = super::matching::price_match_keys("sv3", "001").into_iter().map(|k| (k, 2.5)).collect();
    let f = super::bulk::Fuzzy { prices: Some(&index), ..Default::default() };
    assert_eq!(w.apply_fuzzy_prices("pokemon", &[], &[], &f).await.unwrap(), 1);
    assert_eq!(price(&db, "pk-en").await.0, d("9.99"));
    assert_eq!(price(&db, "pk-ja").await.0, d("2.50"));

    // A real 55P03 is retried until the competing lock is gone.
    let mut locker = db.begin().await.unwrap();
    sqlx::query("SELECT 1 FROM cards WHERE id = 'pk-en' FOR UPDATE").execute(&mut *locker).await.unwrap();
    tokio::spawn(async move {
        tokio::time::sleep(std::time::Duration::from_millis(500)).await;
        locker.rollback().await.unwrap();
    });
    let first = std::sync::atomic::AtomicBool::new(true);
    let n = w
        .retry_on_conflict(|| async {
            let r = sqlx::query("SELECT 1 FROM cards WHERE id = 'pk-en' FOR UPDATE NOWAIT").execute(&db).await.map(|r| r.rows_affected() as i64);
            if first.swap(false, std::sync::atomic::Ordering::SeqCst) {
                assert!(r.as_ref().is_err_and(super::policy::retryable), "{r:?}");
            }
            r.map_err(|err| super::bulk::DbErr { ctx: "", err })
        })
        .await
        .unwrap();
    assert_eq!(n, 1);
}
