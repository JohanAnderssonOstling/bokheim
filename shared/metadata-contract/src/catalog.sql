 external INTEGER NOT NULL CHECK(external IN(0,1)),source_priority INTEGER NOT NULL DEFAULT 6,
 description_id INTEGER NOT NULL REFERENCES description(row_id),source_id INTEGER REFERENCES source(id),entry_url TEXT,download_url TEXT,
 CHECK(title IS NOT NULL),CHECK(format IN(1,2,4,8,16) AND format IS NOT NULL)
) STRICT;
-- Publication shares byte-identical descriptions and stores the client codec.
CREATE TABLE description(row_id INTEGER PRIMARY KEY,text ANY NOT NULL CHECK(typeof(text) IN('text','blob'))) STRICT;
CREATE TABLE snapshot(singleton INTEGER PRIMARY KEY CHECK(singleton=1),format_version INTEGER NOT NULL,release_id INTEGER NOT NULL) STRICT;
CREATE TABLE source(id INTEGER PRIMARY KEY,name TEXT NOT NULL UNIQUE) STRICT;
CREATE VIEW external_book AS SELECT book.row_id,content_hash AS entry_key,source_id,entry_url,title,subtitle,description.text AS description,year,download_url,format
 FROM book JOIN description ON description.row_id=book.description_id WHERE external=1;
CREATE TABLE subject_projection(singleton INTEGER PRIMARY KEY CHECK(singleton=1),taxonomy_revision TEXT NOT NULL) STRICT;
CREATE TABLE taxonomy_requirement(singleton INTEGER PRIMARY KEY CHECK(singleton=1),minimum_release INTEGER NOT NULL CHECK(minimum_release>0)) STRICT;
CREATE TABLE book_concept(book_row_id INTEGER NOT NULL REFERENCES book(row_id),concept_id INTEGER NOT NULL CHECK(concept_id>0),PRIMARY KEY(book_row_id,concept_id)) STRICT, WITHOUT ROWID;
CREATE TABLE book_source(book_row_id INTEGER NOT NULL REFERENCES book(row_id),source_id INTEGER NOT NULL REFERENCES source(id),PRIMARY KEY(book_row_id,source_id)) STRICT, WITHOUT ROWID;
CREATE TABLE source_entry(
 source_id INTEGER NOT NULL REFERENCES source(id),entry_id INTEGER NOT NULL CHECK(entry_id>0),
 hosted_row_id INTEGER REFERENCES book(row_id),external_row_id INTEGER REFERENCES book(row_id),
 PRIMARY KEY(source_id,entry_id)
) STRICT, WITHOUT ROWID;
CREATE TABLE source_entry_source(source_id INTEGER NOT NULL,entry_id INTEGER NOT NULL,original_source_id INTEGER NOT NULL REFERENCES source(id),PRIMARY KEY(source_id,entry_id,original_source_id),FOREIGN KEY(source_id,entry_id) REFERENCES source_entry(source_id,entry_id)) STRICT, WITHOUT ROWID;
CREATE INDEX catalog_author_books ON book_contributor(author_identity_id,role,book_row_id,name);
CREATE INDEX catalog_source_hosted ON source_entry(hosted_row_id) WHERE hosted_row_id IS NOT NULL;
CREATE INDEX catalog_source_external ON source_entry(external_row_id) WHERE external_row_id IS NOT NULL;
