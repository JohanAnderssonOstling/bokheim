-- Retain the coded Administration identity and absorb its uncoded grouping.
DELETE FROM concept_parent WHERE concept_id = 2170 AND parent_concept_id = 54992;
UPDATE concept_parent SET parent_concept_id = 2170 WHERE parent_concept_id = 54992;
UPDATE concept_parent SET concept_id = 2170 WHERE concept_id = 54992;
DELETE FROM concept WHERE concept_id = 54992;

-- Keep general communication coverage on the broad Communication parent.
-- All three original ranges remain intact, with exactly one owner each.
UPDATE lcc_range SET concept_id = 55000 WHERE concept_id = 4408;
UPDATE concept SET preferred_label = 'Mass Communication', normalized_label = 'mass communication'
WHERE concept_id = 4408;
UPDATE concept_parent SET parent_concept_id = 3830
WHERE concept_id = 53391 AND parent_concept_id = 4408;
