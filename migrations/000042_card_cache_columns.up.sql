-- The card cache reads two source_metadata fields for every card; detoasting the
-- JSON per row made the startup load take ~90 s on 900k cards. Stored generated
-- columns are computed once on write and keep the cache query at plain column reads.
ALTER TABLE cards
    ADD COLUMN IF NOT EXISTS cache_printed_name TEXT
        GENERATED ALWAYS AS (COALESCE(NULLIF(source_metadata->>'printed_name', ''), '')) STORED,
    ADD COLUMN IF NOT EXISTS cache_set_total INTEGER
        GENERATED ALWAYS AS (COALESCE(substring(source_metadata->>'set_total' from '^[0-9]{1,5}$')::int, 0)) STORED;
