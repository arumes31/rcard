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

//! internal/handlers/sharing.go: PublicVault (UpdatePublicProfile lives in settings.rs),
//! plus the collection_views.go page helpers it needs.
use super::{currency_symbol, pages::{path_escape, requested_page}, render};
use crate::{
    app::App,
    gotmpl::V,
    models::PortfolioItem,
    web::http_error,
};
use axum::{
    extract::{Path, Request, State},
    http::StatusCode,
    response::Response,
};
use rust_decimal::Decimal;

pub const COLLECTION_PAGE_SIZE: i64 = 24;

/// boundedCollectionPage.
pub fn bounded_collection_page(requested: i64, total: i64) -> i64 {
    let last = if total > 0 { (total - 1) / COLLECTION_PAGE_SIZE + 1 } else { 1 };
    requested.min(last)
}

/// url.QueryEscape.
pub fn query_escape(s: &str) -> String {
    let mut out = String::new();
    for b in s.bytes() {
        match b {
            b' ' => out.push('+'),
            b if b.is_ascii_alphanumeric() || b"-_.~".contains(&b) => out.push(b as char),
            _ => out.push_str(&format!("%{b:02X}")),
        }
    }
    out
}

/// url.Values.Encode: keys sorted, values in insertion order.
pub fn encode_values(values: &[(&str, String)]) -> String {
    let mut v: Vec<_> = values.iter().collect();
    v.sort_by_key(|(k, _)| *k);
    v.iter().map(|(k, x)| format!("{}={}", query_escape(k), query_escape(x))).collect::<Vec<_>>().join("&")
}

/// collectionPageLinks as the template value collectionPagination.
pub fn collection_page_links(page: i64, has_next: bool, path: &str, fragment: &str, query: &[(&str, String)]) -> V {
    let urls = |n: i64| {
        let mut q: Vec<(&str, String)> = query.iter().filter(|(k, _)| *k != "page").cloned().collect();
        q.push(("page", n.to_string()));
        let frag = if fragment.is_empty() { String::new() } else { format!("{fragment}?page={n}") };
        (format!("{path}?{}", encode_values(&q)), frag)
    };
    let (mut prev, mut prev_f, mut next, mut next_f) = Default::default();
    if page > 1 {
        (prev, prev_f) = urls(page - 1);
    }
    if has_next {
        (next, next_f) = urls(page + 1);
    }
    V::map().set("Page", page).set("PreviousURL", prev).set("NextURL", next).set("PreviousFragmentURL", prev_f).set("NextFragmentURL", next_f)
}

/// setCardMarketPrices.
pub fn set_card_market_prices(card: &mut crate::models::Card, usd: Option<Decimal>, eur: Option<Decimal>) {
    (card.price_usd, card.price_usd_valid) = (usd.unwrap_or_default(), usd.is_some());
    (card.price_eur, card.price_eur_valid) = (eur.unwrap_or_default(), eur.is_some());
}

fn internal() -> Response {
    http_error(StatusCode::INTERNAL_SERVER_ERROR, "Internal error")
}

type VaultRow = (String, String, String, Option<String>, Option<String>, String, String, Option<Decimal>, Option<Decimal>, String, String);

pub async fn public_vault(State(app): State<App>, Path(slug): Path<String>, req: Request) -> Response {
    let (parts, _) = req.into_parts();
    let Some(db) = &app.db else { return http_error(StatusCode::INTERNAL_SERVER_ERROR, "Internal server error") };
    let owner: Result<Option<(String, String, i32, String)>, _> = sqlx::query_as(
        "
		SELECT id::text, COALESCE(rank_title, ''), COALESCE(xp, 0), COALESCE(currency, 'EUR')
		FROM users
		WHERE public_slug = $1 AND is_public_profile = TRUE",
    )
    .bind(&slug)
    .fetch_optional(db)
    .await;
    let (uid, rank, xp, currency) = match owner {
        Ok(Some(r)) => r,
        Ok(None) => {
            crate::log::warn("PublicVault: Vault not found", &[("slug", &slug)]);
            return http_error(StatusCode::NOT_FOUND, "Vault not found");
        }
        Err(e) => {
            crate::log::error("PublicVault: Database error", &[("slug", &slug), ("error", &e.to_string())]);
            return http_error(StatusCode::INTERNAL_SERVER_ERROR, "Internal server error");
        }
    };
    let total: i64 = match sqlx::query_scalar(
        "
		SELECT COUNT(*) FROM portfolio p
		JOIN cards c ON p.card_id = c.id
		WHERE p.user_id = $1::uuid AND p.is_public = TRUE",
    )
    .bind(&uid)
    .fetch_one(db)
    .await
    {
        Ok(n) => n,
        Err(e) => {
            crate::log::error("Failed to count public vault cards", &[("error", &e.to_string())]);
            return internal();
        }
    };
    let page = bounded_collection_page(requested_page(&parts), total);
    // One extra row tells whether a next page exists. Notes stay private.
    let rows: Result<Vec<VaultRow>, _> = sqlx::query_as(
        "
		SELECT p.id::text, p.condition, p.format, p.grade, p.grading_company,
		       c.name, c.set_name, c.price_usd, c.price_eur,
		       COALESCE(c.image_url, ''), COALESCE(c.game, '')
		FROM portfolio p
		JOIN cards c ON p.card_id = c.id
		WHERE p.user_id = $1::uuid AND p.is_public = TRUE
		ORDER BY p.added_at DESC, p.id DESC LIMIT $2 OFFSET $3",
    )
    .bind(&uid)
    .bind(COLLECTION_PAGE_SIZE + 1)
    .bind((page - 1) * COLLECTION_PAGE_SIZE)
    .fetch_all(db)
    .await;
    let rows = match rows {
        Ok(r) => r,
        Err(e) => {
            crate::log::error("Failed to fetch public vault", &[("error", &e.to_string())]);
            return internal();
        }
    };
    let has_next = rows.len() as i64 > COLLECTION_PAGE_SIZE;
    let portfolio: Vec<V> = rows
        .into_iter()
        .take(COLLECTION_PAGE_SIZE as usize)
        .map(|(id, condition, format, grade, company, name, set, usd, eur, image_url, game)| {
            let mut p = PortfolioItem { id, condition, format, grade: grade.unwrap_or_default(), grading_company: company.unwrap_or_default(), ..Default::default() };
            (p.card.name, p.card.set, p.card.image_url, p.card.game) = (name, set, image_url, game);
            set_card_market_prices(&mut p.card, usd, eur);
            p.to_v()
        })
        .collect();
    let pagination = collection_page_links(page, has_next, &format!("/vault/{}", path_escape(&slug)), "", &[]);
    // The slug is already public in the URL; the email address is never shown.
    let data = V::map()
        .set("Username", slug.as_str())
        .set("Portfolio", portfolio)
        .set("TotalCards", total)
        .set("Pagination", pagination)
        .set("Rank", rank)
        .set("XP", xp)
        .set("IsPublic", true)
        .set("CurrencySymbol", currency_symbol(&currency))
        .set("UserCurrency", currency);
    render(&app, &parts, "public_vault.html", data).await
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn page_bounds_and_links_match_go() {
        assert_eq!(bounded_collection_page(5, 0), 1);
        assert_eq!(bounded_collection_page(5, 25), 2);
        assert_eq!(bounded_collection_page(2, 48), 2);
        let links = collection_page_links(2, true, "/vault/a%20b", "", &[]);
        let V::Map(m) = links else { panic!() };
        assert!(matches!(&m["PreviousURL"], V::Str(s) if s == "/vault/a%20b?page=1"));
        assert!(matches!(&m["NextURL"], V::Str(s) if s == "/vault/a%20b?page=3"));
        assert!(matches!(&m["NextFragmentURL"], V::Str(s) if s.is_empty()));
        assert_eq!(query_escape("a b*~/é"), "a+b%2A~%2F%C3%A9");
    }
}
