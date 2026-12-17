INSERT INTO libraries(id, user_id, name)
VALUES ($1, $2, $3)
ON CONFLICT (id) DO NOTHING
RETURNING id, name, TRUE AS changed;
