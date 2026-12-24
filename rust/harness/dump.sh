#!/bin/sh
# Database state after each request, minus columns that change on every run.
psql -At <<'SQL'
SELECT 'users', email, is_verified, xp, rank_title, public_slug, is_public_profile, currency, session_version FROM users ORDER BY email;
SELECT 'binders', name, description, is_private, is_default FROM binders ORDER BY name;
SELECT 'portfolio', card_id, condition, format, purchase_price, purchase_currency, variant, is_public, language, notes, (binder_id IS NOT NULL) FROM portfolio ORDER BY card_id;
SELECT 'wantlist', card_id, target_price, notes FROM wantlist ORDER BY card_id;
SELECT 'error_cards', count(*) FROM error_cards;
SQL
