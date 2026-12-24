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

//! AuditService: fire-and-forget inserts into audit_logs.
use crate::app::Inner;

pub fn log(app: &Inner, user_id: &str, action: &str, metadata: Option<serde_json::Value>) {
    let Some(db) = app.db.clone() else { return };
    let (uid, action) = (user_id.to_string(), action.to_string());
    // json.Marshal(nil map) is "null".
    let meta = metadata.map(|m| m.to_string()).unwrap_or_else(|| "null".into());
    super::spawn_tracked(async move {
        if let Err(e) = sqlx::query("INSERT INTO audit_logs (user_id, action, metadata, created_at) VALUES ($1, $2, $3::jsonb, NOW())").bind(&uid).bind(&action).bind(&meta).execute(&db).await {
            crate::log::error("Failed to write audit log", &[("user_id", &uid), ("action", &action), ("error", &e.to_string())]);
        }
    });
}
