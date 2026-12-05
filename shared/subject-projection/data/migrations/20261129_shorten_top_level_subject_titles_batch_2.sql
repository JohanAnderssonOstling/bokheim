-- Apply 11 approved title changes from the second review batch.
-- Keep Environmental sciences: Environmental Science is already a sibling.
-- Preserve concept identities, parent relationships and classification selectors.
PRAGMA foreign_keys=ON;
BEGIN IMMEDIATE;
CREATE TEMP TABLE reviewed_title_change(
    concept_id INTEGER PRIMARY KEY,
    old_label TEXT NOT NULL,
    new_label TEXT NOT NULL
);
INSERT INTO reviewed_title_change VALUES
    (4507,'Philosophical Traditions','Traditions'),
    (5844,'Professional Exam Guides','Professional Exams'),
    (10520,'Comic & satirical works','Humor & Satire'),
    (54977,'Health Systems & Policy','Systems & Policy'),
    (5197,'Nonprofits & Charities','Nonprofits'),
    (3620,'Political & Diplomatic','Politics & Diplomacy'),
    (1950,'Young Adult Nonfiction','YA Nonfiction'),
    (54973,'Formats & Collections','Forms & Collections'),
    (53272,'History of Recreation','History'),
    (54980,'Medicines & Therapies','Drugs & Therapies'),
    (4670,'Recreation Facilities','Facilities');
CREATE TEMP TABLE reviewed_title_guard(valid INTEGER NOT NULL CHECK(valid=1));
INSERT INTO reviewed_title_guard
SELECT count(*)=11 FROM reviewed_title_change r
JOIN concept c ON c.concept_id=r.concept_id AND c.preferred_label=r.old_label;
UPDATE concept AS c SET
    preferred_label=(SELECT r.new_label FROM reviewed_title_change r WHERE r.concept_id=c.concept_id),
    normalized_label=(SELECT lower(r.new_label) FROM reviewed_title_change r WHERE r.concept_id=c.concept_id)
WHERE c.concept_id IN (SELECT concept_id FROM reviewed_title_change);
INSERT INTO reviewed_title_guard SELECT changes()=11;
DROP TABLE reviewed_title_guard;
DROP TABLE reviewed_title_change;
COMMIT;
