-- Apply the seven approved title changes from the third review batch.
-- Preserve concept identities, parent relationships and classification selectors.
PRAGMA foreign_keys=ON;
BEGIN IMMEDIATE;
CREATE TEMP TABLE reviewed_title_change(
    concept_id INTEGER PRIMARY KEY,
    old_label TEXT NOT NULL,
    new_label TEXT NOT NULL
);
INSERT INTO reviewed_title_change VALUES
    (4669,'Recreation Management','Management'),
    (54993,'Research & Evaluation','Research & Assessment'),
    (54986,'Wellness & Prevention','Fitness & Prevention'),
    (2203,'History of education','History'),
    (54991,'Paranormal Phenomena','Paranormal'),
    (55011,'Religious Traditions','Traditions'),
    (5843,'Advanced Admissions','Graduate Admissions');
CREATE TEMP TABLE reviewed_title_guard(valid INTEGER NOT NULL CHECK(valid=1));
INSERT INTO reviewed_title_guard
SELECT count(*)=7 FROM reviewed_title_change r
JOIN concept c ON c.concept_id=r.concept_id AND c.preferred_label=r.old_label;
UPDATE concept AS c SET
    preferred_label=(SELECT r.new_label FROM reviewed_title_change r WHERE r.concept_id=c.concept_id),
    normalized_label=(SELECT lower(r.new_label) FROM reviewed_title_change r WHERE r.concept_id=c.concept_id)
WHERE c.concept_id IN (SELECT concept_id FROM reviewed_title_change);
INSERT INTO reviewed_title_guard SELECT changes()=7;
DROP TABLE reviewed_title_guard;
DROP TABLE reviewed_title_change;
COMMIT;
