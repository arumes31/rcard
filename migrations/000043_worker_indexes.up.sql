CREATE INDEX IF NOT EXISTS idx_price_history_recorded_at ON price_history (recorded_at);
CREATE INDEX IF NOT EXISTS idx_card_images_active_queue ON card_images (COALESCE(next_attempt_at, first_seen_at), id)
    WHERE status = 'pending' OR (status = 'failed' AND next_attempt_at IS NOT NULL) OR status = 'processing';
