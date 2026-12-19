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

//! State-changing collection handlers: binders, portfolio items, heartbeat, cache refresh.
use super::{
    parse, render,
    synthetic_card::{MAX_SYNTHETIC_CARD_ID_RUNES, generate_synthetic_card_id, persist_synthetic_card, validate_synthetic_card_fields},
    user_id,
    validation::*,
};
use crate::{
    app::App,
    gotmpl::V,
    log,
    models::Card,
    service::{audit, gamification as game, llm, photos},
    web::http_error,
};
use axum::{
    extract::{Request, State},
    http::{HeaderValue, StatusCode, header, request::Parts},
    response::{IntoResponse, Response},
};
use serde_json::json;
use sqlx::PgPool;

const FORM_LIMIT: usize = 1 << 20;
/// Granted per added card and taken back when it is deleted.
const PORTFOLIO_ADD_XP: i32 = 100;

fn bad(msg: &str) -> Response {
    http_error(StatusCode::BAD_REQUEST, msg)
}
fn internal() -> Response {
    http_error(StatusCode::INTERNAL_SERVER_ERROR, "Internal error")
}
fn unauthorized() -> Response {
    http_error(StatusCode::UNAUTHORIZED, "Unauthorized")
}
fn item_not_found() -> Response {
    http_error(StatusCode::NOT_FOUND, "Portfolio item not found")
}

/// A response with an optional HX-Trigger, Content-Type and body.
fn reply(status: StatusCode, trigger: Option<&'static str>, ctype: Option<&'static str>, body: String) -> Response {
    let mut res = (status, body).into_response();
    let h = res.headers_mut();
    h.remove(header::CONTENT_TYPE);
    if let Some(c) = ctype {
        h.insert(header::CONTENT_TYPE, HeaderValue::from_static(c));
    }
    if let Some(t) = trigger {
        h.insert("hx-trigger", HeaderValue::from_static(t));
    }
    res
}

const TEXT: Option<&str> = Some("text/plain; charset=utf-8");
const JSON: Option<&str> = Some("application/json");

/// The authenticated request: parts, form and user id (401 without one).
async fn begin(_app: &App, req: Request) -> Result<(Parts, super::Form, String), Response> {
    let (parts, form) = parse(req, FORM_LIMIT).await;
    let uid = user_id(&parts).filter(|u| !u.is_empty()).ok_or_else(unauthorized)?;
    Ok((parts, form, uid))
}

fn pool(app: &App) -> Result<&PgPool, Response> {
    app.db.as_ref().ok_or_else(internal)
}

/// Binders: the binder list fragment (CreateBinder renders it after inserting).
pub async fn binders_page(app: &App, parts: &Parts, uid: &str) -> Response {
    let db = match pool(app) {
        Ok(d) => d,
        Err(r) => return r,
    };
    let rows: Result<Vec<(String, String, String, chrono::DateTime<chrono::Utc>, i64)>, _> = sqlx::query_as(
        "
		SELECT b.id::text, b.name, COALESCE(b.description, ''), b.created_at, COUNT(p.id) as card_count
		FROM binders b
		LEFT JOIN portfolio p ON b.id = p.binder_id
		WHERE b.user_id = $1::uuid
		GROUP BY b.id, b.name, b.description, b.created_at
		ORDER BY b.created_at DESC",
    )
    .bind(uid)
    .fetch_all(db)
    .await;
    let rows = match rows {
        Ok(r) => r,
        Err(e) => {
            log::error("Failed to load binders", &[("error", &e.to_string())]);
            return internal();
        }
    };
    let binders: Vec<V> = rows
        .into_iter()
        .map(|(id, name, desc, created, count)| {
            V::map()
                .set("ID", id)
                .set("Name", name)
                .set("Description", desc)
                .set("CardCount", count)
                .set("UpdatedAt", created.to_rfc3339_opts(chrono::SecondsFormat::AutoSi, true))
        })
        .collect();
    render(app, parts, "binders.html", V::map().set("Binders", V::List(binders))).await
}

pub async fn create_binder(State(app): State<App>, req: Request) -> Response {
    let (parts, form, uid) = match begin(&app, req).await {
        Ok(v) => v,
        Err(r) => return r,
    };
    let (name, description) = (form.get("name"), form.get("description"));
    if name.is_empty() {
        return bad("Name is required");
    }
    if let Some(m) = text_too_long(&[("name", &name, MAX_BINDER_NAME_RUNES), ("description", &description, MAX_BINDER_DESCRIPTION_RUNES)]) {
        return bad(&m);
    }
    let db = match pool(&app) {
        Ok(d) => d,
        Err(r) => return r,
    };
    if let Err(e) = sqlx::query("INSERT INTO binders (user_id, name, description) VALUES ($1::uuid, $2, $3)").bind(&uid).bind(&name).bind(&description).execute(db).await {
        log::error("Failed to create binder", &[("error", &e.to_string())]);
        return internal();
    }
    binders_page(&app, &parts, &uid).await
}

pub async fn add_card(State(app): State<App>, req: Request) -> Response {
    let (_, form, uid) = match begin(&app, req).await {
        Ok(v) => v,
        Err(r) => return r,
    };
    let notes = form.get("notes");
    if let Some(m) = text_too_long(&[("notes", &notes, MAX_NOTES_RUNES)]) {
        return bad(&m);
    }
    let field = |k: &str| form.get(k).trim().to_string();
    let typed_card = |set: String| Card { name: field("card_name"), set, collector_number: field("collector_number"), language: field("language"), game: field("game"), ..Default::default() };
    let mut card_id = form.get("card_id");
    if card_id.is_empty() && !field("card_name").is_empty() {
        let set = field("set_name");
        let mut c = typed_card(if set.is_empty() { "Uncataloged Set".into() } else { set });
        if let Some(m) = validate_synthetic_card_fields(&c) {
            return bad(&m);
        }
        card_id = generate_synthetic_card_id(&c);
        c.id = card_id.clone();
        if let Some(db) = &app.db {
            persist_synthetic_card(db, &c).await;
        }
    }
    if card_id.is_empty() {
        return bad("card_id is required");
    }
    let db = match pool(&app) {
        Ok(d) => d,
        Err(r) => return r,
    };
    let exists: Result<bool, _> = sqlx::query_scalar("SELECT EXISTS(SELECT 1 FROM cards WHERE id = $1)").bind(&card_id).fetch_one(db).await;
    if !matches!(exists, Ok(true)) {
        if field("card_name").is_empty() {
            return bad("Invalid card_id: card not found");
        }
        let mut c = typed_card(field("set_name"));
        if let Some(m) = validate_synthetic_card_fields(&c) {
            return bad(&m);
        }
        // The server derives the id of a card it mints; a submitted (missing) catalog
        // id only feeds the hash, so printings sharing name/set/number stay distinct.
        let mut id_card = c.clone();
        let submitted = form.get("card_id");
        if !submitted.is_empty() {
            if submitted.chars().count() > MAX_SYNTHETIC_CARD_ID_RUNES {
                return bad("card_id is too long");
            }
            id_card.name = format!("{}\0{submitted}", id_card.name);
        }
        card_id = generate_synthetic_card_id(&id_card);
        c.id = card_id.clone();
        persist_synthetic_card(db, &c).await;
    }
    let custom_price = match parse_optional_price(&form.get("custom_price")) {
        Ok(p) => p,
        Err(_) => return bad("Invalid custom price"),
    };
    let mut binder_id = form.get("binder_id");
    if !binder_id.is_empty() {
        let owns: Result<bool, _> = sqlx::query_scalar("SELECT EXISTS(SELECT 1 FROM binders WHERE id = $1::uuid AND user_id = $2::uuid)").bind(&binder_id).bind(&uid).fetch_one(db).await;
        match owns {
            Ok(true) => {}
            Ok(false) => return http_error(StatusCode::NOT_FOUND, "Binder not found"),
            Err(e) if is_missing_row(&e) => return http_error(StatusCode::NOT_FOUND, "Binder not found"),
            Err(e) => {
                log::error("Failed to validate portfolio binder", &[("error", &e.to_string())]);
                return internal();
            }
        }
    } else {
        match sqlx::query_scalar::<_, String>("SELECT id::text FROM binders WHERE user_id = $1::uuid AND is_default = TRUE").bind(&uid).fetch_optional(db).await {
            Ok(Some(id)) => binder_id = id,
            // NULL binder_id in the DB.
            Ok(None) => log::warn("No default binder found for user, using NULL", &[("user_id", &uid)]),
            Err(e) => {
                log::error("Failed to load default binder", &[("user_id", &uid), ("error", &e.to_string())]);
                return internal();
            }
        }
    }
    let item_id: Result<String, _> = sqlx::query_scalar(
        "
		INSERT INTO portfolio (user_id, card_id, binder_id, notes, custom_price, condition, format)
		VALUES ($1::uuid, $2, NULLIF($3, '')::UUID, $4, $5, $6, $7)
		RETURNING id::text",
    )
    .bind(&uid)
    .bind(&card_id)
    .bind(&binder_id)
    .bind(&notes)
    .bind(custom_price)
    .bind("Near Mint")
    .bind("Raw")
    .fetch_one(db)
    .await;
    let item_id = match item_id {
        Ok(id) => id,
        Err(e) => {
            log::error("Failed to add card to portfolio", &[("error", &e.to_string())]);
            return http_error(StatusCode::INTERNAL_SERVER_ERROR, "Failed to add card");
        }
    };
    // The scanner staged the photo it uploaded for detection; attach it to the new item.
    attach_scan_photo(db, &uid, &item_id, form.get("scan_id").trim()).await;
    if let Err(e) = game::add_xp(Some(db), &uid, PORTFOLIO_ADD_XP).await {
        log::warn("Failed to award portfolio XP", &[("user_id", &uid), ("error", &e)]);
    }
    game::check_for_badges(db, &uid).await;
    reply(StatusCode::OK, Some(r#"{"notify": {"msg": "Asset Secured: Card added to Vault (+100 XP)", "type": "success"}}"#), None, String::new())
}

/// attachScanPhoto (portfolio_photo.go): moves a staged scan photo onto the saved item.
async fn attach_scan_photo(db: &PgPool, uid: &str, item_id: &str, token: &str) {
    let store = photos::global();
    if token.is_empty() || !store.enabled() {
        return;
    }
    let relative = match store.promote(uid, token, item_id) {
        Ok(r) => r,
        Err(e) => {
            log::warn("Portfolio photo: cannot store the scan photo", &[("item_id", item_id), ("error", &e)]);
            return;
        }
    };
    let r = sqlx::query("\n\t\tUPDATE portfolio SET photo_path = $1, photo_updated_at = NOW()\n\t\tWHERE id = $2::uuid AND user_id = $3::uuid")
        .bind(&relative)
        .bind(item_id)
        .bind(uid)
        .execute(db)
        .await;
    if let Err(e) = r {
        log::warn("Portfolio photo: cannot link the scan photo", &[("item_id", item_id), ("error", &e.to_string())]);
        let _ = store.remove(&relative);
    }
}

pub async fn heartbeat(State(app): State<App>, req: Request) -> Response {
    let (_, _, uid) = match begin(&app, req).await {
        Ok(v) => v,
        Err(r) => return r,
    };
    match game::record_heartbeat(app.db.as_ref(), &uid).await {
        Ok((xp, rank)) => reply(StatusCode::OK, None, JSON, format!("{{\"rank\":{},\"xp\":{xp}}}\n", go_json_str(&rank))),
        Err(e) => {
            log::error("Failed to award heartbeat XP", &[("error", &e)]);
            internal()
        }
    }
}

/// The 404/500 answer of an UPDATE/DELETE by id that may match no row.
fn affected(r: Result<sqlx::postgres::PgQueryResult, sqlx::Error>, msg: &str, not_found: fn() -> Response, failed: Response) -> Result<(), Response> {
    match r {
        Err(e) if is_missing_row(&e) => Err(not_found()),
        Err(e) => {
            if !msg.is_empty() {
                log::error(msg, &[("error", &e.to_string())]);
            }
            Err(failed)
        }
        Ok(r) if r.rows_affected() == 0 => Err(not_found()),
        Ok(_) => Ok(()),
    }
}

pub async fn edit_item(State(app): State<App>, req: Request) -> Response {
    let (_, form, uid) = match begin(&app, req).await {
        Ok(v) => v,
        Err(r) => return r,
    };
    let item_id = form.get("item_id");
    if item_id.is_empty() {
        return bad("item_id is required");
    }
    let (notes, grade) = (form.get("notes"), form.get("grade"));
    if let Some(m) = text_too_long(&[("notes", &notes, MAX_NOTES_RUNES), ("grade", &grade, MAX_GRADE_RUNES)]) {
        return bad(&m);
    }
    let Ok(custom_price) = parse_optional_price(&form.get("custom_price")) else { return bad("Invalid custom price") };
    let is_public = form.get("is_public") == "true";
    let db = match pool(&app) {
        Ok(d) => d,
        Err(r) => return r,
    };
    let r = sqlx::query(
        "
		UPDATE portfolio
		SET notes = $1, grade = $2, custom_price = $3, is_public = $4
		WHERE id = $5::uuid AND user_id = $6::uuid",
    )
    .bind(&notes)
    .bind(&grade)
    .bind(custom_price)
    .bind(is_public)
    .bind(&item_id)
    .bind(&uid)
    .execute(db)
    .await;
    if let Err(res) = affected(r, "Failed to edit portfolio item", item_not_found, internal()) {
        return res;
    }
    let meta = json!({"item_id": item_id, "notes": notes, "grade": grade, "custom_price": custom_price.map(go_json_f64), "is_public": is_public});
    audit::log(&app, &uid, "edit_portfolio_item", Some(meta));
    reply(StatusCode::OK, Some(r#"{"notify":{"msg":"Card details saved","type":"success"}}"#), TEXT, "Item updated successfully!".into())
}

pub async fn delete_item(State(app): State<App>, req: Request) -> Response {
    let (_, form, uid) = match begin(&app, req).await {
        Ok(v) => v,
        Err(r) => return r,
    };
    let item_id = form.get("item_id");
    if item_id.is_empty() {
        return bad("item_id is required");
    }
    let db = match pool(&app) {
        Ok(d) => d,
        Err(r) => return r,
    };
    // Remember the stored photo so deleting the card also removes the file.
    let stored_photo: String = sqlx::query_scalar("SELECT COALESCE(photo_path, '') FROM portfolio WHERE id = $1::uuid AND user_id = $2::uuid")
        .bind(&item_id)
        .bind(&uid)
        .fetch_one(db)
        .await
        .unwrap_or_default();
    let r = sqlx::query("DELETE FROM portfolio WHERE id = $1::uuid AND user_id = $2::uuid").bind(&item_id).bind(&uid).execute(db).await;
    if let Err(res) = affected(r, "Failed to delete portfolio item", item_not_found, internal()) {
        return res;
    }
    // Take back the XP the add granted, so add/delete loops cannot farm rank.
    if let Err(e) = game::revoke_xp(Some(db), &uid, PORTFOLIO_ADD_XP).await {
        log::warn("Failed to revoke portfolio XP", &[("user_id", &uid), ("error", &e)]);
    }
    if !stored_photo.is_empty()
        && let Err(e) = photos::global().remove(&stored_photo) {
            log::warn("Failed to remove the card photo", &[("item_id", &item_id), ("error", &e)]);
        }
    audit::log(&app, &uid, "delete_portfolio_item", Some(json!({"item_id": item_id})));
    reply(StatusCode::OK, Some(r#"{"notify":{"msg":"Card removed from vault","type":"success"}}"#), TEXT, "Item deleted successfully!".into())
}

pub async fn update_binder(State(app): State<App>, req: Request) -> Response {
    let (_, form, uid) = match begin(&app, req).await {
        Ok(v) => v,
        Err(r) => return r,
    };
    let item_id = form.get("item_id").trim().to_string();
    if item_id.is_empty() {
        return bad("item_id is required");
    }
    let db = match pool(&app) {
        Ok(d) => d,
        Err(r) => return r,
    };
    let binder_id = form.get("binder_id").trim().to_string();
    if !binder_id.is_empty() {
        match sqlx::query_scalar::<_, bool>("SELECT EXISTS(SELECT 1 FROM binders WHERE id::text = $1 AND user_id = $2::uuid)").bind(&binder_id).bind(&uid).fetch_one(db).await {
            Ok(true) => {}
            Ok(false) => return http_error(StatusCode::NOT_FOUND, "Binder not found"),
            Err(e) => {
                log::error("Failed to validate binder ownership", &[("error", &e.to_string())]);
                return internal();
            }
        }
    }
    let r = sqlx::query("UPDATE portfolio SET binder_id = NULLIF($1, '')::UUID WHERE id = $2::uuid AND user_id = $3::uuid").bind(&binder_id).bind(&item_id).bind(&uid).execute(db).await;
    if let Err(res) = affected(r, "Failed to update portfolio binder", item_not_found, internal()) {
        return res;
    }
    audit::log(&app, &uid, "update_portfolio_binder", Some(json!({"item_id": item_id, "binder_id": binder_id})));
    reply(StatusCode::NO_CONTENT, Some(r#"{"notify":{"msg":"Card moved to selected archive","type":"success"}}"#), None, String::new())
}

pub async fn toggle_visibility(State(app): State<App>, req: Request) -> Response {
    let (_, form, uid) = match begin(&app, req).await {
        Ok(v) => v,
        Err(r) => return r,
    };
    let item_id = form.get("item_id");
    if item_id.is_empty() {
        return bad("item_id is required");
    }
    let is_public = form.get("is_public") == "true";
    let db = match pool(&app) {
        Ok(d) => d,
        Err(r) => return r,
    };
    let r = sqlx::query("UPDATE portfolio SET is_public = $1 WHERE id = $2::uuid AND user_id = $3::uuid").bind(is_public).bind(&item_id).bind(&uid).execute(db).await;
    if let Err(res) = affected(r, "", item_not_found, http_error(StatusCode::INTERNAL_SERVER_ERROR, "Failed to update visibility")) {
        return res;
    }
    reply(StatusCode::OK, None, TEXT, String::new())
}

/// Model output is untrusted text: one line within the manual name limit.
pub fn clean_binder_name(raw: &str) -> String {
    let mut s = raw.trim();
    if let Some(end) = s.find(['\r', '\n', '\u{2028}', '\u{2029}']) {
        s = &s[..end];
    }
    s.chars().take(MAX_BINDER_NAME_RUNES).collect::<String>().trim().to_string()
}

pub async fn auto_name_binder(State(app): State<App>, req: Request) -> Response {
    let (_, form, uid) = match begin(&app, req).await {
        Ok(v) => v,
        Err(r) => return r,
    };
    let binder_id = form.get("binder_id");
    if binder_id.is_empty() {
        return bad("binder_id is required");
    }
    let db = match pool(&app) {
        Ok(d) => d,
        Err(r) => return r,
    };
    match sqlx::query_scalar::<_, String>("SELECT user_id::text FROM binders WHERE id = $1::uuid").bind(&binder_id).fetch_one(db).await {
        Ok(owner) if owner == uid => {}
        Ok(_) => return http_error(StatusCode::FORBIDDEN, "Forbidden: you do not own this binder"),
        Err(sqlx::Error::RowNotFound) => return http_error(StatusCode::NOT_FOUND, "Binder not found"),
        Err(e) => {
            log::error("Failed to verify binder ownership", &[("error", &e.to_string())]);
            return internal();
        }
    }
    let names: Vec<String> = match sqlx::query_scalar(
        "
		SELECT c.name
		FROM portfolio p
		JOIN cards c ON p.card_id = c.id
		WHERE p.binder_id = $1::uuid AND p.user_id = $2::uuid",
    )
    .bind(&binder_id)
    .bind(&uid)
    .fetch_all(db)
    .await
    {
        Ok(n) => n,
        Err(_) => return internal(),
    };
    if names.is_empty() {
        return bad("Add cards before generating a binder name");
    }
    let name = match llm::shared().generate_binder_name(&names).await {
        Ok(n) => clean_binder_name(&n),
        Err(e) => {
            log::error("LLM: Failed to generate binder name", &[("error", &e)]);
            return http_error(StatusCode::INTERNAL_SERVER_ERROR, "AI generation failed");
        }
    };
    if name.is_empty() {
        return http_error(StatusCode::INTERNAL_SERVER_ERROR, "AI generation failed");
    }
    match sqlx::query("UPDATE binders SET name = $1 WHERE id = $2::uuid AND user_id = $3::uuid").bind(&name).bind(&binder_id).bind(&uid).execute(db).await {
        Err(_) => http_error(StatusCode::INTERNAL_SERVER_ERROR, "Failed to update binder"),
        Ok(r) if r.rows_affected() == 0 => http_error(StatusCode::NOT_FOUND, "Binder not found"),
        Ok(_) => reply(StatusCode::OK, None, JSON, format!("{{\"name\":{}}}\n", go_json_str(&name))),
    }
}

/// RefreshCache (admin): reloads the scan card cache and reports its size.
pub async fn refresh_cache(State(app): State<App>, req: Request) -> Response {
    let uid = req.extensions().get::<crate::auth::UserId>().map(|u| u.0.clone()).unwrap_or_default();
    log::info("Action: RefreshCache", &[("user", &uid)]);
    match reload_cards_only(&app).await {
        Ok(n) => reply(StatusCode::OK, None, TEXT, format!("Successfully reloaded {n} cards")),
        Err(e) => {
            log::error("Failed to refresh cache", &[("error", &e.to_string())]);
            http_error(StatusCode::INTERNAL_SERVER_ERROR, "Failed to refresh cache")
        }
    }
}

/// ReloadCardsOnly: refreshes the scan card cache.
pub async fn reload_cards_only(app: &App) -> Result<usize, sqlx::Error> {
    let db = app.db.as_ref().ok_or(sqlx::Error::PoolClosed)?;
    let n = crate::scan::cards::reload(db).await?;
    Ok(n)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn binder_names_are_one_bounded_line() {
        assert_eq!(clean_binder_name("  Vault of Legends \nsecond line"), "Vault of Legends");
        assert_eq!(clean_binder_name("a\u{2028}b"), "a");
        assert_eq!(clean_binder_name(&"é".repeat(150)).chars().count(), 100);
        assert_eq!(clean_binder_name(" \n x"), "x");
        assert_eq!(clean_binder_name("   "), "");
    }
}
