-- name: subject_projection_retained_manual_concepts ?
-- param: book_id: i64
-- param: subject_position: i64
-- param: source_code: &str
SELECT DISTINCT e.concept_id
FROM book_unified_concept_evidence e
WHERE e.book_row_id=:book_id AND e.subject_position=:subject_position
  AND e.source_system_id='unified' AND e.source_code=:source_code
  AND EXISTS(SELECT 1 FROM curated.unified_concept_route r WHERE r.concept_id=e.concept_id);
