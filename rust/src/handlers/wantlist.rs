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

//! internal/handlers/wantlist.go, plus the validation.go helpers it shares with errors.rs.
use super::{parse, render, sharing::set_card_market_prices, user_id};
use crate::{app::App, gotmpl::V, models::WantlistItem, web::http_error};
use axum::{
    extract::{Request, State},
    http::{HeaderValue, Method, StatusCode, request::Parts},
    response::Response,
};
use rust_decimal::Decimal;

const FORM_LIMIT: usize = 1 << 20;
/// PostgreSQL DECIMAL(12,2) can store at most ten integer digits.
pub const MAX_STORED_PRICE: f64 = 9_999_999_999.99;
pub const MAX_NOTES_RUNES: usize = 2000;
pub const MAX_ERROR_TYPE_RUNES: usize = 64;
pub const MAX_ERROR_DESCRIPTION_RUNES: usize = 2000;

/// textTooLong: a message for the first (name, value, limit) over its rune limit.
pub fn text_too_long(fields: &[(&str, &str, usize)]) -> Option<String> {
    fields.iter().find(|(_, v, limit)| v.chars().count() > *limit).map(|(n, _, limit)| format!("{n} must be at most {limit} characters"))
}

/// parseFiniteFloat. shortcut: Go's hex float syntax ("0x1p3") is rejected here; no form sends it.
pub fn parse_finite_float(raw: &str, min: f64, max: f64) -> Option<f64> {
    raw.parse::<f64>().ok().filter(|v| v.is_finite() && *v >= min && *v <= max)
}

/// parseOptionalPrice: "" is NULL.
pub fn parse_optional_price(raw: &str) -> Result<Option<f64>, ()> {
    if raw.is_empty() {
        return Ok(None);
    }
    parse_finite_float(raw, 0.0, MAX_STORED_PRICE).map(Some).ok_or(())
}

/// isMissingRow: a malformed UUID (22P02) can never match, so it answers 404.
pub fn is_missing_row(e: &sqlx::Error) -> bool {
    matches!(e, sqlx::Error::RowNotFound) || e.as_database_error().and_then(|d| d.code()).as_deref() == Some("22P02")
}

/// shopspring Float64 of a NUMERIC: the nearest f64, like parsing its text.
fn dec_f64(d: Decimal) -> f64 {
    d.to_string().parse().unwrap_or(0.0)
}

fn internal() -> Response {
    http_error(StatusCode::INTERNAL_SERVER_ERROR, "Internal error")
}

type Row = (String, String, Decimal, String, String, String, Option<Decimal>, Option<Decimal>, String);

pub async fn wantlist(State(app): State<App>, req: Request) -> Response {
    let (parts, _) = req.into_parts();
    render_wantlist(&app, &parts, None).await
}

async fn render_wantlist(app: &App, parts: &Parts, trigger: Option<&'static str>) -> Response {
    let Some(uid) = user_id(parts) else { return http_error(StatusCode::UNAUTHORIZED, "Unauthorized") };
    let Some(db) = &app.db else { return internal() };
    let rows: Result<Vec<Row>, _> = sqlx::query_as(
        "
		SELECT w.id::text, w.card_id, COALESCE(w.target_price, 0), COALESCE(w.notes, ''), c.name, c.set_name,
		       c.price_usd, c.price_eur, COALESCE(c.image_url, '')
		FROM wantlist w
		JOIN cards c ON w.card_id = c.id
		WHERE w.user_id = $1::uuid",
    )
    .bind(&uid)
    .fetch_all(db)
    .await;
    let rows = match rows {
        Ok(r) => r,
        Err(e) => {
            crate::log::error("Failed to fetch wantlist", &[("error", &e.to_string())]);
            return internal();
        }
    };
    let items: Vec<V> = rows
        .into_iter()
        .map(|(id, card_id, target, notes, name, set, usd, eur, image_url)| {
            let mut item = WantlistItem { id, card_id, target_price: dec_f64(target), notes, ..Default::default() };
            (item.card.name, item.card.set, item.card.image_url) = (name, set, image_url);
            set_card_market_prices(&mut item.card, usd, eur);
            let (pu, pe) = (dec_f64(item.card.price_usd), dec_f64(item.card.price_eur));
            let (mut gu, mut ge) = (0.0, 0.0);
            if item.target_price > 0.0 {
                gu = pu / item.target_price * 100.0;
                ge = pe / item.target_price * 100.0;
            }
            item.to_v().set("PriceUSD", pu).set("PriceEUR", pe).set("ProgressUSD", gu).set("ProgressEUR", ge)
        })
        .collect();
    let mut res = render(app, parts, "wantlist.html", V::map().set("Items", items)).await;
    if let Some(t) = trigger {
        res.headers_mut().insert("hx-trigger", HeaderValue::from_static(t));
    }
    res
}

pub async fn add_to_wantlist(State(app): State<App>, req: Request) -> Response {
    let (parts, form) = parse(req, FORM_LIMIT).await;
    let Some(uid) = user_id(&parts) else { return http_error(StatusCode::UNAUTHORIZED, "Unauthorized") };
    let card_id = form.get("card_id");
    if card_id.is_empty() {
        return http_error(StatusCode::BAD_REQUEST, "card_id is required");
    }
    let notes = form.get("notes");
    if let Some(msg) = text_too_long(&[("notes", &notes, MAX_NOTES_RUNES)]) {
        return http_error(StatusCode::BAD_REQUEST, &msg);
    }
    let Some(db) = &app.db else { return internal() };
    match sqlx::query_scalar::<_, bool>("SELECT EXISTS(SELECT 1 FROM cards WHERE id = $1)").bind(&card_id).fetch_one(db).await {
        Ok(true) => {}
        Ok(false) => return http_error(StatusCode::NOT_FOUND, "Card not found"),
        Err(e) => {
            crate::log::error("Failed to validate wantlist card", &[("error", &e.to_string())]);
            return internal();
        }
    }
    let Ok(target) = parse_optional_price(&form.get("target_price")) else { return http_error(StatusCode::BAD_REQUEST, "Invalid target price") };
    if let Err(e) = sqlx::query(
        "
		INSERT INTO wantlist (user_id, card_id, target_price, notes)
		VALUES ($1::uuid, $2, $3, $4)",
    )
    .bind(&uid)
    .bind(&card_id)
    .bind(target)
    .bind(&notes)
    .execute(db)
    .await
    {
        crate::log::error("Failed to add to wantlist", &[("error", &e.to_string())]);
        return internal();
    }
    render_wantlist(&app, &parts, Some(r#"{"notify": {"msg": "Identify Success: Grail added to Hunt", "type": "success"}}"#)).await
}

pub async fn update_wantlist_item(State(app): State<App>, req: Request) -> Response {
    let (parts, form) = parse(req, FORM_LIMIT).await;
    let Some(uid) = user_id(&parts).filter(|u| !u.is_empty()) else { return http_error(StatusCode::UNAUTHORIZED, "Unauthorized") };
    let item_id = form.get("item_id");
    if item_id.is_empty() {
        return http_error(StatusCode::BAD_REQUEST, "item_id is required");
    }
    let Some(target) = parse_finite_float(&form.get("target_price"), 0.0, MAX_STORED_PRICE) else { return http_error(StatusCode::BAD_REQUEST, "Invalid target price") };
    let notes = form.get("notes");
    if let Some(msg) = text_too_long(&[("notes", &notes, MAX_NOTES_RUNES)]) {
        return http_error(StatusCode::BAD_REQUEST, &msg);
    }
    let Some(db) = &app.db else { return internal() };
    let result = sqlx::query(
        "
		UPDATE wantlist SET target_price = $1, notes = $2
		WHERE id = $3::uuid AND user_id = $4::uuid",
    )
    .bind(target)
    .bind(&notes)
    .bind(&item_id)
    .bind(&uid)
    .execute(db)
    .await;
    match result {
        Err(e) if is_missing_row(&e) => http_error(StatusCode::NOT_FOUND, "Wantlist item not found"),
        Err(e) => {
            crate::log::error("Failed to update wantlist item", &[("error", &e.to_string())]);
            internal()
        }
        Ok(r) if r.rows_affected() == 0 => http_error(StatusCode::NOT_FOUND, "Wantlist item not found"),
        Ok(_) => render_wantlist(&app, &parts, Some(r#"{"notify": {"msg": "Wantlist item updated", "type": "success"}}"#)).await,
    }
}

pub async fn delete_wantlist_item(State(app): State<App>, req: Request) -> Response {
    let (parts, form) = parse(req, FORM_LIMIT).await;
    if parts.method != Method::POST && parts.method != Method::DELETE {
        return http_error(StatusCode::METHOD_NOT_ALLOWED, "Method not allowed");
    }
    let Some(uid) = user_id(&parts).filter(|u| !u.is_empty()) else { return http_error(StatusCode::UNAUTHORIZED, "Unauthorized") };
    // r.FormValue on DELETE reads the query only (Go parses bodies of POST, PUT and PATCH).
    let item_id = form.get("item_id");
    if item_id.is_empty() {
        return http_error(StatusCode::BAD_REQUEST, "item_id is required");
    }
    let Some(db) = &app.db else { return internal() };
    let result = sqlx::query("DELETE FROM wantlist WHERE id = $1::uuid AND user_id = $2::uuid").bind(&item_id).bind(&uid).execute(db).await;
    match result {
        Err(e) if is_missing_row(&e) => http_error(StatusCode::NOT_FOUND, "Wantlist item not found"),
        Err(e) => {
            crate::log::error("Failed to delete wantlist item", &[("error", &e.to_string())]);
            internal()
        }
        Ok(r) if r.rows_affected() == 0 => http_error(StatusCode::NOT_FOUND, "Wantlist item not found"),
        Ok(_) => render_wantlist(&app, &parts, Some(r#"{"notify": {"msg": "Wantlist item removed", "type": "success"}}"#)).await,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::handlers::settings::call;

    #[test]
    fn parse_finite_float_matches_go_table() {
        for (v, ok) in [("12.34", true), ("-1", false), ("10000000000", false), ("NaN", false), ("+Inf", false), ("-Inf", false), ("", false), ("1e400", false)] {
            assert_eq!(parse_finite_float(v, 0.0, MAX_STORED_PRICE).is_some(), ok, "{v}");
        }
        assert_eq!(parse_optional_price(""), Ok(None));
        assert_eq!(parse_optional_price("2.5"), Ok(Some(2.5)));
        assert!(parse_optional_price("x").is_err());
        assert_eq!(text_too_long(&[("a", "ok", 2), ("notes", &"界".repeat(3), 2)]).as_deref(), Some("notes must be at most 2 characters"));
        assert_eq!(text_too_long(&[("notes", &"界".repeat(2), 2)]), None);
    }

    #[tokio::test]
    async fn validation_answers_before_the_database() {
        let u = Some("00000000-0000-0000-0000-000000000001");
        let long = format!("card_id=x&notes={}", "a".repeat(2001));
        for (h, body, status, msg) in [
            ("add", "", StatusCode::BAD_REQUEST, "card_id is required\n"),
            ("add", long.as_str(), StatusCode::BAD_REQUEST, "notes must be at most 2000 characters\n"),
            ("edit", "target_price=1", StatusCode::BAD_REQUEST, "item_id is required\n"),
            ("edit", "item_id=x&target_price=-1", StatusCode::BAD_REQUEST, "Invalid target price\n"),
            ("delete", "", StatusCode::BAD_REQUEST, "item_id is required\n"),
        ] {
            let (s, _, b) = match h {
                "add" => call(add_to_wantlist, "POST", "/wantlist/add", body, u).await,
                "edit" => call(update_wantlist_item, "POST", "/wantlist/edit", body, u).await,
                _ => call(delete_wantlist_item, "POST", "/wantlist/delete", body, u).await,
            };
            assert_eq!((s, b.as_str()), (status, msg), "{h} {body}");
        }
        assert_eq!(call(wantlist, "GET", "/wantlist", "", None).await.0, StatusCode::UNAUTHORIZED);
        assert_eq!(call(delete_wantlist_item, "DELETE", "/wantlist/delete?item_id=", "", u).await.2, "item_id is required\n");
    }
}
