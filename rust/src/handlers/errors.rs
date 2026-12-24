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

//! internal/handlers/errors.go: the misprint database.
use super::{
    is_htmx, parse, query_get, render,
    sharing::encode_values,
    user_id,
    validation::{MAX_ERROR_DESCRIPTION_RUNES, MAX_ERROR_TYPE_RUNES, parse_finite_float, text_too_long},
};
use crate::{app::App, auth, gotmpl::V, web::http_error};
use axum::{
    extract::{Request, State},
    http::{HeaderValue, StatusCode},
    response::{IntoResponse, Response},
};
use rust_decimal::Decimal;

const PAGE_SIZE: i64 = 24;

fn internal() -> Response {
    http_error(StatusCode::INTERNAL_SERVER_ERROR, "Internal error")
}

/// The search pattern for ILIKE ... ESCAPE '!'.
fn search_pattern(q: &str) -> String {
    if q.is_empty() {
        return String::new();
    }
    format!("%{}%", q.replace('!', "!!").replace('%', "!%").replace('_', "!_"))
}

/// The misprint page number: Atoi, at least 1, and small enough to multiply by the page size.
fn misprint_page(raw: &str) -> i64 {
    raw.parse::<i64>().ok().filter(|p| *p >= 1 && *p <= i64::MAX / PAGE_SIZE).unwrap_or(1)
}

pub fn misprint_page_url(query: &str, kind: &str, page: i64) -> String {
    let mut v = vec![("page", page.to_string())];
    if !query.is_empty() {
        v.push(("q", query.to_string()));
    }
    if kind != "all" {
        v.push(("type", kind.to_string()));
    }
    format!("/errors?{}", encode_values(&v))
}

type Row = (String, String, String, String, Decimal, String, String, String, String);

pub async fn error_database(State(app): State<App>, req: Request) -> Response {
    let (parts, _) = req.into_parts();
    let query = query_get(&parts, "q").trim().to_string();
    if query.chars().count() > 200 {
        return http_error(StatusCode::BAD_REQUEST, "Search must be 200 characters or fewer");
    }
    let mut kind = query_get(&parts, "type").trim().to_lowercase();
    if !matches!(kind.as_str(), "miscut" | "ink" | "holo") {
        kind = "all".into();
    }
    let page = misprint_page(&query_get(&parts, "page"));
    let type_pattern = if kind == "all" { String::new() } else { format!("%{kind}%") };
    let Some(db) = &app.db else { return internal() };
    let rows: Result<Vec<Row>, _> = sqlx::query_as(
        "
		SELECT e.id::text, e.card_id, e.error_type, COALESCE(e.description, ''), COALESCE(e.estimated_value_multiplier, 1.0),
		       c.name, c.set_name, COALESCE(c.image_url, ''), COALESCE(c.game, '')
		FROM error_cards e
		JOIN cards c ON e.card_id = c.id
		WHERE ($1 = '' OR CONCAT_WS(' ', c.name, c.set_name, e.error_type, e.description) ILIKE $1 ESCAPE '!')
		  AND ($2 = '' OR e.error_type ILIKE $2)
		  AND c.source_id IS DISTINCT FROM 'claude'
		ORDER BY e.created_at DESC, e.id DESC
		LIMIT $3 OFFSET $4",
    )
    .bind(search_pattern(&query))
    .bind(&type_pattern)
    .bind(PAGE_SIZE + 1)
    .bind((page - 1) * PAGE_SIZE)
    .fetch_all(db)
    .await;
    let mut rows = match rows {
        Ok(r) => r,
        Err(e) => {
            crate::log::error("Failed to fetch error database", &[("error", &e.to_string())]);
            return internal();
        }
    };
    let previous = if page > 1 { misprint_page_url(&query, &kind, page - 1) } else { String::new() };
    let mut next = String::new();
    if rows.len() as i64 > PAGE_SIZE {
        rows.truncate(PAGE_SIZE as usize);
        next = misprint_page_url(&query, &kind, page + 1);
    }
    let errors: Vec<V> = rows
        .into_iter()
        .map(|(id, card_id, error_type, description, mult, name, set, image_url, game)| {
            V::map()
                .set("ID", id)
                .set("CardID", card_id)
                .set("ErrorType", error_type)
                .set("Description", description)
                .set("EstimatedValueMultiplier", mult.to_string().parse::<f64>().unwrap_or(0.0))
                .set("CardName", name)
                .set("SetName", set)
                .set("ImageURL", image_url)
                .set("Game", game)
        })
        .collect();
    // Store.Get: any decodable cookie with a user id (no session-version check).
    let can_submit = matches!(auth::read_session(&app, &parts.headers), Ok(Some(s)) if !s.user_id.is_empty());
    let name = if is_htmx(&parts.headers) { "error_database.html" } else { "error_database_page.html" };
    let filtered = !query.is_empty() || kind != "all";
    let data = V::map()
        .set("Errors", errors)
        .set("CanSubmit", can_submit)
        .set("MisprintQuery", query)
        .set("MisprintType", kind)
        .set("MisprintPage", page)
        .set("MisprintPreviousURL", previous)
        .set("MisprintNextURL", next)
        .set("MisprintFiltered", filtered);
    render(&app, &parts, name, data).await
}

pub async fn submit_error(State(app): State<App>, req: Request) -> Response {
    let (parts, form) = match parse(req, 1 << 20).await {
        Ok(v) => v,
        Err(r) => return r,
    };
    let Some(uid) = user_id(&parts) else { return http_error(StatusCode::UNAUTHORIZED, "Unauthorized") };
    let (card_id, error_type, description) = (form.get("card_id").trim().to_string(), form.get("error_type").trim().to_string(), form.get("description").trim().to_string());
    if card_id.is_empty() || error_type.is_empty() || description.is_empty() {
        return http_error(StatusCode::BAD_REQUEST, "card_id, error_type and description are required");
    }
    // Reports are public, so their text is bounded like any shared field.
    if let Some(msg) = text_too_long(&[("error_type", &error_type, MAX_ERROR_TYPE_RUNES), ("description", &description, MAX_ERROR_DESCRIPTION_RUNES)]) {
        return http_error(StatusCode::BAD_REQUEST, &msg);
    }
    let Ok(multiplier) = parse_finite_float(&form.get("multiplier"), 0.0, 100.0).and_then(|m| if m > 0.0 { Ok(m) } else { Err("<=0".into()) }) else {
        return http_error(StatusCode::BAD_REQUEST, "multiplier must be a number between 0 and 100");
    };
    let Some(db) = &app.db else { return internal() };
    match sqlx::query_scalar::<_, bool>("SELECT EXISTS(SELECT 1 FROM cards WHERE id = $1 AND source_id IS DISTINCT FROM 'claude')").bind(&card_id).fetch_one(db).await {
        Ok(true) => {}
        Ok(false) => return http_error(StatusCode::NOT_FOUND, "Card not found"),
        Err(e) => {
            crate::log::error("Failed to validate error card", &[("error", &e.to_string())]);
            return internal();
        }
    }
    if let Err(e) = sqlx::query(
        "
		INSERT INTO error_cards (card_id, error_type, description, estimated_value_multiplier, submitted_by)
		VALUES ($1, $2, $3, $4, $5::uuid)",
    )
    .bind(&card_id)
    .bind(&error_type)
    .bind(&description)
    .bind(multiplier)
    .bind(&uid)
    .execute(db)
    .await
    {
        crate::log::error("Failed to submit error card", &[("error", &e.to_string())]);
        return internal();
    }
    let mut res = StatusCode::OK.into_response();
    res.headers_mut().insert("hx-trigger", HeaderValue::from_static(r#"{"notify":{"msg":"Misprint published","type":"success"}}"#));
    res
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::handlers::settings::call;

    #[test]
    fn patterns_pages_and_urls_match_go() {
        // TestErrorDatabasePaginatesAndFilters: q=100%_! -> %100!%!_!!%
        assert_eq!(search_pattern("100%_!"), "%100!%!_!!%");
        assert_eq!(search_pattern(""), "");
        assert_eq!(misprint_page("-2"), 1);
        assert_eq!(misprint_page("9223372036854775807"), 1);
        assert_eq!(misprint_page("+3"), 3);
        assert_eq!(misprint_page("x"), 1);
        assert_eq!(misprint_page_url("100%_!", "ink", 3), "/errors?page=3&q=100%25_%21&type=ink");
        assert_eq!(misprint_page_url("", "all", 2), "/errors?page=2");
    }

    #[tokio::test]
    async fn rejects_excessive_search_and_bad_reports() {
        let q: String = url::form_urlencoded::byte_serialize("界".repeat(201).as_bytes()).collect();
        assert_eq!(call(error_database, "GET", &format!("/errors?q={q}"), "", None).await.0, StatusCode::BAD_REQUEST);
        let u = Some("00000000-0000-0000-0000-000000000001");
        for (body, msg) in [
            ("card_id=c&error_type=ink", "card_id, error_type and description are required\n"),
            ("card_id=c&error_type=ink&description=d&multiplier=0", "multiplier must be a number between 0 and 100\n"),
            ("card_id=c&error_type=ink&description=d&multiplier=101", "multiplier must be a number between 0 and 100\n"),
        ] {
            let (s, _, b) = call(submit_error, "POST", "/errors/submit", body, u).await;
            assert_eq!((s, b.as_str()), (StatusCode::BAD_REQUEST, msg), "{body}");
        }
        let long = format!("card_id=c&error_type={}&description=d&multiplier=2", "a".repeat(65));
        assert_eq!(call(submit_error, "POST", "/errors/submit", &long, u).await.2, "error_type must be at most 64 characters\n");
    }
}
