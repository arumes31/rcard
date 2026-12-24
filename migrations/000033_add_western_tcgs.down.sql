-- Migration Down: Remove Altered TCG (altered) and Sorcery: Contested Realm (sorcery)

DELETE FROM catalog_source_state WHERE source_id IN ('altered', 'sorcery')
    AND NOT EXISTS (SELECT 1 FROM cards WHERE cards.source_id = catalog_source_state.source_id);
DELETE FROM catalog_sources WHERE id IN ('altered', 'sorcery')
    AND NOT EXISTS (SELECT 1 FROM cards WHERE cards.source_id = catalog_sources.id);
