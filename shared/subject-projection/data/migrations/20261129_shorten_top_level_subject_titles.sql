-- Apply the 20 approved title changes in the first two hierarchy levels.
-- Preserve concept identities, parent relationships and classification selectors.
PRAGMA foreign_keys=ON;
BEGIN IMMEDIATE;
CREATE TEMP TABLE reviewed_title_change(
    concept_id INTEGER PRIMARY KEY,
    old_label TEXT NOT NULL,
    new_label TEXT NOT NULL
);
INSERT INTO reviewed_title_change VALUES
    (54988,'Industrial & Materials Technology','Industry & Materials'),
    (55017,'Science Education & Popular Works','Education & Popular Works'),
    (55018,'Scientific Reference & Publishing','Reference & Publishing'),
    (1,'Applied Sciences & Technology','Technology'),
    (5423,'New Thought & Mental Training','New Thought & Mind Training'),
    (55050,'Outdoor & Physical Recreation','Sports & Outdoors'),
    (5696,'Public Policy & Civil Society','Policy & Civil Society'),
    (54978,'Care Delivery & Professions','Care & Professions'),
    (54975,'Education & Social Sciences','Education & Social Science'),
    (54992,'Governance & Administration','Administration'),
    (54983,'Reproductive & Child Health','Reproduction & Children'),
    (54989,'Safety & Defense Technology','Safety & Defense'),
    (54974,'Government, Law & Military','Politics, Law & Military'),
    (55007,'Institutions & Collections','Institutions'),
    (54981,'Emergency & Surgical Care','Emergency & Surgery'),
    (4751,'Library & Archive Studies','Libraries & Archives'),
    (55005,'Philosophy of Disciplines','Disciplines'),
    (55000,'Communication & Rhetoric','Communication'),
    (54979,'Diagnostics & Technology','Diagnosis & Technology'),
    (54987,'Life & Health Technology','Life & Health');
CREATE TEMP TABLE reviewed_title_guard(valid INTEGER NOT NULL CHECK(valid=1));
INSERT INTO reviewed_title_guard
SELECT count(*)=20 FROM reviewed_title_change r
JOIN concept c ON c.concept_id=r.concept_id AND c.preferred_label=r.old_label;
UPDATE concept AS c SET
    preferred_label=(SELECT r.new_label FROM reviewed_title_change r WHERE r.concept_id=c.concept_id),
    normalized_label=(SELECT lower(r.new_label) FROM reviewed_title_change r WHERE r.concept_id=c.concept_id)
WHERE c.concept_id IN (SELECT concept_id FROM reviewed_title_change);
INSERT INTO reviewed_title_guard SELECT changes()=20;
DROP TABLE reviewed_title_guard;
DROP TABLE reviewed_title_change;
COMMIT;
