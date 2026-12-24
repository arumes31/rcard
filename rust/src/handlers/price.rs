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

//! internal/handlers/price_handler.go: GET /api/cards/price.
use super::{query_get, user_id};
use crate::{
    app::App,
    log,
    models::Card,
    prices::{go_json_float, go_json_str, service::{Quote, SERVICE}},
    web::http_error,
};
use axum::{
    extract::{Request, State},
    http::{HeaderValue, StatusCode, header},
    response::{IntoResponse, Response},
};
use rust_decimal::{Decimal, prelude::ToPrimitive};
use sqlx::PgPool;

type Row = (String, String, String, String, String, String, String, String, String, String, String, Decimal, Decimal);

/// APICardPrice.
pub async fn api_card_price(State(app): State<App>, req: Request) -> Response {
    let (parts, _) = req.into_parts();
    let card_id = query_get(&parts, "id").trim().to_string();
    if card_id.is_empty() {
        return http_error(StatusCode::BAD_REQUEST, "Missing card id");
    }
    let Some(db) = &app.db else {
        return http_error(StatusCode::SERVICE_UNAVAILABLE, "Price lookup unavailable");
    };
    let card = match load_priced_card(db, &card_id).await {
        Ok(c) => c,
        Err(sqlx::Error::RowNotFound) => return http_error(StatusCode::NOT_FOUND, "Card not found"),
        Err(e) => {
            log::warn("Price lookup: failed to load card", &[("card_id", &card_id), ("error", &e.to_string())]);
            return http_error(StatusCode::INTERNAL_SERVER_ERROR, "Price lookup failed");
        }
    };
    let stored = Quote { usd: card.price_usd.to_f64().unwrap_or(0.0), eur: card.price_eur.to_f64().unwrap_or(0.0), ..Default::default() };
    let quote = match SERVICE.resolve(&card).await {
        Err(e) => {
            log::info("Price lookup: no market price", &[("card_id", &card_id), ("card", &card.name), ("error", &e)]);
            stored
        }
        Ok(mut q) => {
            if !q.cached {
                persist_resolved_price(db, &card.id, &q).await;
            }
            if q.usd <= 0.0 && stored.usd > 0.0 {
                q.usd = stored.usd;
            }
            if q.eur <= 0.0 && stored.eur > 0.0 {
                q.eur = stored.eur;
            }
            q
        }
    };
    let currency = user_currency(db, user_id(&parts)).await;
    write_price_response(&card_id, &currency, &quote)
}

/// persistResolvedPrice.
pub(crate) async fn persist_resolved_price(db: &PgPool, card_id: &str, q: &Quote) {
    if q.usd <= 0.0 && q.eur <= 0.0 {
        return;
    }
    let res = sqlx::query(
        "
		WITH quote AS (SELECT ROUND($1::numeric, 2) AS usd, ROUND($2::numeric, 2) AS eur)
		UPDATE cards
		SET price_usd = CASE WHEN quote.usd > 0 THEN quote.usd ELSE price_usd END,
		    price_eur = CASE WHEN quote.eur > 0 THEN quote.eur ELSE price_eur END,
		    price_eur_estimated = CASE WHEN quote.eur > 0 THEN FALSE ELSE price_eur_estimated END,
		    last_updated = CASE
		        WHEN (quote.usd > 0 AND price_usd IS DISTINCT FROM quote.usd)
		          OR (quote.eur > 0 AND price_eur IS DISTINCT FROM quote.eur)
		        THEN NOW() ELSE last_updated END,
		    price_checked_at = NOW()
		FROM quote
		WHERE id = $3",
    )
    .bind(crate::prices::dec(q.usd))
    .bind(crate::prices::dec(q.eur))
    .bind(card_id)
    .execute(db)
    .await;
    if let Err(e) = res {
        log::warn("Price lookup: failed to persist resolved price", &[("card_id", card_id), ("error", &e.to_string())]);
    }
}

/// userCurrency: "EUR" unless the user row says otherwise (a NULL keeps "EUR").
pub(crate) async fn user_currency(db: &PgPool, uid: Option<String>) -> String {
    let Some(uid) = uid else { return "EUR".into() };
    match sqlx::query_scalar::<_, Option<String>>("SELECT currency FROM users WHERE id = $1::uuid").bind(uid).fetch_one(db).await {
        Ok(Some(c)) => c,
        _ => "EUR".into(),
    }
}

/// writePriceResponse: encoding/json of the Go map (sorted keys, trailing newline).
pub fn write_price_response(id: &str, currency: &str, q: &Quote) -> Response {
    let mut currency = currency.to_string();
    let mut price = if currency == "USD" { q.usd } else { q.eur };
    if price <= 0.0 {
        if q.eur > 0.0 {
            (price, currency) = (q.eur, "EUR".into());
        } else if q.usd > 0.0 {
            (price, currency) = (q.usd, "USD".into());
        }
    }
    let source = if q.source.is_empty() { String::new() } else { format!(",\"source\":{}", go_json_str(&q.source)) };
    let body = format!(
        "{{\"cached\":{},\"currency\":{},\"eur\":{},\"id\":{},\"price\":{}{source},\"unavailable\":{},\"usd\":{}}}\n",
        q.cached,
        go_json_str(&currency),
        go_json_float(q.eur),
        go_json_str(id),
        go_json_float(price),
        price <= 0.0,
        go_json_float(q.usd),
    );
    let mut res = (StatusCode::OK, body).into_response();
    res.headers_mut().insert(header::CONTENT_TYPE, HeaderValue::from_static("application/json"));
    res.headers_mut().insert(header::CACHE_CONTROL, HeaderValue::from_static("no-store"));
    res
}

/// loadPricedCard.
pub(crate) async fn load_priced_card(db: &PgPool, card_id: &str) -> Result<Card, sqlx::Error> {
    let r: Row = sqlx::query_as(
        "
		SELECT id, name, COALESCE(set_name, ''), COALESCE(set_code, ''),
		       COALESCE(collector_number, ''), COALESCE(game, ''), COALESCE(language, ''),
		       COALESCE(rarity, ''), COALESCE(variant, ''),
		       COALESCE(source_id, ''), COALESCE(source_card_id, ''),
		       COALESCE(price_usd, 0), COALESCE(price_eur, 0)
		FROM cards
		WHERE id = $1 AND superseded_by_card_id IS NULL",
    )
    .bind(card_id)
    .fetch_one(db)
    .await?;
    Ok(Card {
        id: r.0,
        name: r.1,
        set: r.2,
        set_code: r.3,
        collector_number: r.4,
        game: r.5,
        language: r.6.trim().to_string(),
        rarity: r.7,
        variant: r.8,
        source_id: r.9,
        source_card_id: r.10,
        price_usd: r.11,
        price_eur: r.12,
        ..Default::default()
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use http_body_util::BodyExt;

    async fn body(r: Response) -> String {
        String::from_utf8(r.into_body().collect().await.unwrap().to_bytes().to_vec()).unwrap()
    }

    #[tokio::test]
    async fn response_matches_go_encoding() {
        let q = Quote { usd: 12.0, eur: 0.0, source: "tcgdex".into(), cached: false };
        let r = write_price_response("a<b", "EUR", &q);
        assert_eq!(r.headers()["content-type"], "application/json");
        assert_eq!(r.headers()["cache-control"], "no-store");
        assert_eq!(body(r).await, "{\"cached\":false,\"currency\":\"USD\",\"eur\":0,\"id\":\"a\\u003cb\",\"price\":12,\"source\":\"tcgdex\",\"unavailable\":false,\"usd\":12}\n");
        let none = write_price_response("x", "", &Quote::default());
        assert_eq!(body(none).await, "{\"cached\":false,\"currency\":\"\",\"eur\":0,\"id\":\"x\",\"price\":0,\"unavailable\":true,\"usd\":0}\n");
    }
}
