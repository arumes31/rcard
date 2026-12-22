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

//! GamificationService: XP awards, rank updates and badges.
use crate::handlers::RANKS;
use rust_decimal::Decimal;
use sqlx::PgPool;

const NEED_USER: &str = "gamification: user ID and positive XP amount are required";

/// GetUserRank: the highest rank whose MinXP <= xp (the first rank below zero).
pub fn user_rank(xp: i64) -> &'static str {
    let i = RANKS.iter().position(|r| r.1 > xp).unwrap_or(RANKS.len());
    RANKS[i.saturating_sub(1)].0
}

pub async fn add_xp(db: Option<&PgPool>, uid: &str, amount: i32) -> Result<(i32, String), String> {
    if amount <= 0 {
        return Err(NEED_USER.into());
    }
    apply_xp(db, uid, amount).await
}

/// RevokeXP: takes back XP for an undone action; XP never drops below zero.
pub async fn revoke_xp(db: Option<&PgPool>, uid: &str, amount: i32) -> Result<(i32, String), String> {
    if amount <= 0 {
        return Err(NEED_USER.into());
    }
    apply_xp(db, uid, -amount).await
}

async fn set_rank(tx: &mut sqlx::PgConnection, uid: &str, xp: i32) -> Result<String, String> {
    let rank = user_rank(xp as i64).to_string();
    sqlx::query("UPDATE users SET rank_title = $1 WHERE id = $2::uuid AND xp = $3 AND rank_title IS DISTINCT FROM $1")
        .bind(&rank)
        .bind(uid)
        .bind(xp)
        .execute(tx)
        .await
        .map_err(|e| format!("gamification: update rank: {e}"))?;
    Ok(rank)
}

async fn apply_xp(db: Option<&PgPool>, uid: &str, delta: i32) -> Result<(i32, String), String> {
    let db = db.ok_or("gamification: database is unavailable")?;
    if uid.is_empty() {
        return Err(NEED_USER.into());
    }
    let mut tx = db.begin().await.map_err(|e| format!("gamification: begin XP transaction: {e}"))?;
    let xp: i32 = sqlx::query_scalar("UPDATE users SET xp = GREATEST(COALESCE(xp, 0) + $1, 0) WHERE id = $2::uuid RETURNING xp")
        .bind(delta)
        .bind(uid)
        .fetch_one(&mut *tx)
        .await
        .map_err(|e| format!("gamification: increment XP: {e}"))?;
    let rank = set_rank(&mut tx, uid, xp).await?;
    tx.commit().await.map_err(|e| format!("gamification: commit XP transaction: {e}"))?;
    Ok((xp, rank))
}

/// RecordHeartbeat: 1 XP at most every 15 minutes; otherwise the current XP and rank.
pub async fn record_heartbeat(db: Option<&PgPool>, uid: &str) -> Result<(i32, String), String> {
    let db = db.ok_or("gamification: database is unavailable")?;
    if uid.is_empty() {
        return Err("gamification: user ID is required".into());
    }
    let mut tx = db.begin().await.map_err(|e| format!("gamification: begin heartbeat transaction: {e}"))?;
    let awarded: Option<i32> = sqlx::query_scalar(
        "UPDATE users
		 SET xp = COALESCE(xp, 0) + $1, last_heartbeat_at = CURRENT_TIMESTAMP
		 WHERE id = $2::uuid AND (last_heartbeat_at IS NULL OR last_heartbeat_at <= CURRENT_TIMESTAMP - INTERVAL '15 minutes')
		 RETURNING xp",
    )
    .bind(1i32)
    .bind(uid)
    .fetch_optional(&mut *tx)
    .await
    .map_err(|e| format!("gamification: heartbeat award: {e}"))?;
    let Some(xp) = awarded else {
        let cur: i32 = sqlx::query_scalar("SELECT COALESCE(xp, 0) FROM users WHERE id = $1::uuid")
            .bind(uid)
            .fetch_one(&mut *tx)
            .await
            .map_err(|e| format!("gamification: fetch current xp: {e}"))?;
        return Ok((cur, user_rank(cur as i64).to_string()));
    };
    let rank = set_rank(&mut tx, uid, xp).await?;
    tx.commit().await.map_err(|e| format!("gamification: commit heartbeat transaction: {e}"))?;
    Ok((xp, rank))
}

pub async fn check_for_badges(db: &PgPool, uid: &str) {
    let owned: Vec<String> = match sqlx::query_scalar(
        "SELECT b.name FROM user_badges ub JOIN badges b ON b.id = ub.badge_id WHERE ub.user_id = $1::uuid AND b.name IN ('First Pull', 'High Roller')",
    )
    .bind(uid)
    .fetch_all(db)
    .await
    {
        Ok(list) => list,
        Err(e) => return crate::log::warn("Failed to check existing badges", &[("user_id", uid), ("error", &e.to_string())]),
    };
    let need_first = !owned.iter().any(|n| n == "First Pull");
    let need_high = !owned.iter().any(|n| n == "High Roller");
    if !need_first && !need_high {
        return;
    }
    if need_first {
        let count: i64 = match sqlx::query_scalar("SELECT COUNT(*) FROM portfolio WHERE user_id = $1::uuid").bind(uid).fetch_one(db).await {
            Ok(c) => c,
            Err(e) => return crate::log::warn("Failed to check portfolio count for badges", &[("user_id", uid), ("error", &e.to_string())]),
        };
        if count >= 1 {
            award_badge(db, uid, "First Pull").await;
        }
    }
    if need_high {
        let total: Decimal = match sqlx::query_scalar(
            "
			SELECT COALESCE(SUM(COALESCE(c.price_usd, 0)), 0)
			FROM portfolio p
			JOIN cards c ON p.card_id = c.id
			WHERE p.user_id = $1::uuid",
        )
        .bind(uid)
        .fetch_one(db)
        .await
        {
            Ok(v) => v,
            Err(e) => return crate::log::warn("Failed to check portfolio value for badges", &[("user_id", uid), ("error", &e.to_string())]),
        };
        if total >= Decimal::from(10000) {
            award_badge(db, uid, "High Roller").await;
        }
    }
}

pub async fn award_badge(db: &PgPool, uid: &str, badge: &str) {
    // A NULL xp_reward fails the decode, like Go's Scan into int.
    let Ok((badge_id, reward)) = sqlx::query_as::<_, (String, i32)>("SELECT id::text, xp_reward FROM badges WHERE name = $1").bind(badge).fetch_one(db).await else {
        return;
    };
    let mut tx = match db.begin().await {
        Ok(t) => t,
        Err(e) => return crate::log::error("Failed to begin badge transaction", &[("badge", badge), ("user_id", uid), ("error", &e.to_string())]),
    };
    let inserted = match sqlx::query("INSERT INTO user_badges (user_id, badge_id) VALUES ($1::uuid, $2::uuid) ON CONFLICT DO NOTHING")
        .bind(uid)
        .bind(&badge_id)
        .execute(&mut *tx)
        .await
    {
        Ok(r) => r.rows_affected() > 0,
        Err(e) => return crate::log::error("Failed to award badge", &[("badge", badge), ("user_id", uid), ("error", &e.to_string())]),
    };
    if inserted && reward > 0 {
        let xp: i32 = match sqlx::query_scalar("UPDATE users SET xp = GREATEST(COALESCE(xp, 0) + $1, 0) WHERE id = $2::uuid RETURNING xp")
            .bind(reward)
            .bind(uid)
            .fetch_one(&mut *tx)
            .await
        {
            Ok(x) => x,
            Err(e) => return crate::log::error("Failed to award badge XP", &[("badge", badge), ("user_id", uid), ("error", &e.to_string())]),
        };
        if let Err(e) = set_rank(&mut tx, uid, xp).await {
            return crate::log::error("Failed to update rank after badge", &[("badge", badge), ("user_id", uid), ("error", &e)]);
        }
    }
    if let Err(e) = tx.commit().await {
        crate::log::error("Failed to commit badge award", &[("badge", badge), ("user_id", uid), ("error", &e.to_string())]);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ranks_follow_min_xp() {
        let t = [(-5, "Novice Collector"), (0, "Novice Collector"), (499, "Novice Collector"), (500, "Card Scout"), (1499, "Card Scout"), (1500, "Hobbyist"), (7500, "Elite Collector"), (249_999, "Prestige Collector"), (250_000, "Apex Collector"), (9_999_999, "Apex Collector")];
        for (xp, want) in t {
            assert_eq!(user_rank(xp), want, "{xp}");
        }
    }

    #[test]
    fn progress_matches_go() {
        use crate::handlers::progress_to_next_rank as p;
        assert_eq!(p(0), (0, 500, 0.0));
        assert_eq!(p(750), (250, 1000, 25.0));
        assert_eq!(p(300_000), (300_000, 300_000, 100.0));
    }

    #[tokio::test]
    async fn rejects_bad_input_without_db() {
        assert!(add_xp(None, "u", 0).await.is_err());
        assert!(revoke_xp(None, "u", -1).await.is_err());
        assert_eq!(add_xp(None, "u", 5).await.unwrap_err(), "gamification: database is unavailable");
        assert_eq!(record_heartbeat(None, "u").await.unwrap_err(), "gamification: database is unavailable");
    }
}
