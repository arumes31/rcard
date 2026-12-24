-- Migration Down: Remove Flesh and Blood (fabcube), Digimon Card Game (digimoncardio), and Grand Archive TCG (gatcg)

DELETE FROM catalog_source_state WHERE source_id IN ('fabcube', 'digimoncardio', 'gatcg')
    AND NOT EXISTS (SELECT 1 FROM cards WHERE cards.source_id = catalog_source_state.source_id);
DELETE FROM catalog_sources WHERE id IN ('fabcube', 'digimoncardio', 'gatcg')
    AND NOT EXISTS (SELECT 1 FROM cards WHERE cards.source_id = catalog_sources.id);
