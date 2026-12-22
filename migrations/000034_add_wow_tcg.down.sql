-- Migration Down: Remove World of Warcraft TCG (wowtcg)

DELETE FROM catalog_source_state WHERE source_id = 'wowtcg'
    AND NOT EXISTS (SELECT 1 FROM cards WHERE cards.source_id = catalog_source_state.source_id);
DELETE FROM catalog_sources WHERE id = 'wowtcg'
    AND NOT EXISTS (SELECT 1 FROM cards WHERE cards.source_id = catalog_sources.id);
