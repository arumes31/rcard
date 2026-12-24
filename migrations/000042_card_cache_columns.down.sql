ALTER TABLE cards
    DROP COLUMN IF EXISTS cache_printed_name,
    DROP COLUMN IF EXISTS cache_set_total;
