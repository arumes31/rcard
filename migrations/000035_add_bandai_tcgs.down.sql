-- Migration Down: Remove Bandai TCGs
-- Created At: 2026-10-30

DELETE FROM catalog_source_state WHERE source_id IN ('dbs_official', 'dbs_fusion_world_official', 'unionarena_official', 'gundam_official', 'battlespirits_official')
    AND NOT EXISTS (SELECT 1 FROM cards WHERE cards.source_id = catalog_source_state.source_id);
DELETE FROM catalog_sources WHERE id IN ('dbs_official', 'dbs_fusion_world_official', 'unionarena_official', 'gundam_official', 'battlespirits_official')
    AND NOT EXISTS (SELECT 1 FROM cards WHERE cards.source_id = catalog_sources.id);
