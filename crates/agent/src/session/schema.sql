CREATE TABLE IF NOT EXISTS workspaces (
    root TEXT PRIMARY KEY,
    root_key TEXT NOT NULL UNIQUE,
    created_at TEXT NOT NULL
);

CREATE TABLE IF NOT EXISTS sessions (
    id TEXT PRIMARY KEY,
    cwd TEXT NOT NULL,
    root_key TEXT NOT NULL,
    created_at TEXT NOT NULL,
    updated_at TEXT NOT NULL,
    title TEXT,
    model_json TEXT NOT NULL,
    disabled_modules_json TEXT NOT NULL,
    status TEXT,
    active_leaf_id TEXT
);

CREATE INDEX IF NOT EXISTS sessions_updated_at ON sessions(updated_at DESC, id);

CREATE TABLE IF NOT EXISTS entries (
    seq INTEGER PRIMARY KEY AUTOINCREMENT,
    id TEXT NOT NULL UNIQUE,
    session_id TEXT NOT NULL REFERENCES sessions(id) ON DELETE CASCADE,
    parent_id TEXT,
    edit_origin_id TEXT,
    timestamp TEXT NOT NULL,
    kind TEXT NOT NULL,
    payload_json TEXT NOT NULL
);

CREATE INDEX IF NOT EXISTS session_entries ON entries(session_id, seq);
CREATE INDEX IF NOT EXISTS entry_children ON entries(session_id, parent_id);
CREATE INDEX IF NOT EXISTS entry_edits ON entries(session_id, edit_origin_id)
    WHERE edit_origin_id IS NOT NULL;

CREATE TABLE IF NOT EXISTS entry_images (
    session_id TEXT NOT NULL REFERENCES sessions(id) ON DELETE CASCADE,
    image_id TEXT NOT NULL,
    entry_id TEXT NOT NULL REFERENCES entries(id) ON DELETE CASCADE,
    attachment_json TEXT NOT NULL,
    PRIMARY KEY (session_id, image_id, entry_id)
);
CREATE INDEX IF NOT EXISTS entry_images_entry ON entry_images(entry_id);

CREATE TABLE IF NOT EXISTS search_docs (
    entry_id TEXT PRIMARY KEY,
    session_id TEXT NOT NULL REFERENCES sessions(id) ON DELETE CASCADE,
    content TEXT NOT NULL,
    content_folded TEXT NOT NULL,
    cjk_bigrams TEXT NOT NULL
);

CREATE INDEX IF NOT EXISTS search_docs_session ON search_docs(session_id);

CREATE VIRTUAL TABLE IF NOT EXISTS entries_fts USING fts5(
    content_folded,
    tokenize='trigram case_sensitive 1',
    content=''
);

CREATE VIRTUAL TABLE IF NOT EXISTS entries_cjk_fts USING fts5(
    cjk_bigrams,
    tokenize='ascii',
    content=''
);

CREATE TRIGGER IF NOT EXISTS search_docs_insert AFTER INSERT ON search_docs BEGIN
    INSERT INTO entries_fts(rowid, content_folded) VALUES (new.rowid, new.content_folded);
    INSERT INTO entries_cjk_fts(rowid, cjk_bigrams)
    SELECT new.rowid, new.cjk_bigrams WHERE new.cjk_bigrams != '';
END;

CREATE TRIGGER IF NOT EXISTS search_docs_delete AFTER DELETE ON search_docs BEGIN
    INSERT INTO entries_fts(entries_fts, rowid, content_folded)
    VALUES ('delete', old.rowid, old.content_folded);
    INSERT INTO entries_cjk_fts(entries_cjk_fts, rowid, cjk_bigrams)
    SELECT 'delete', old.rowid, old.cjk_bigrams WHERE old.cjk_bigrams != '';
END;

CREATE TABLE IF NOT EXISTS drafts (
    session_key TEXT PRIMARY KEY,
    payload_json TEXT NOT NULL,
    updated_at TEXT NOT NULL
);

CREATE TABLE IF NOT EXISTS ui_prefs (
    key TEXT PRIMARY KEY,
    value_json TEXT NOT NULL
);

CREATE TABLE IF NOT EXISTS subagents (
    session_id TEXT NOT NULL REFERENCES sessions(id) ON DELETE CASCADE,
    agent_id TEXT NOT NULL,
    anchor TEXT NOT NULL,
    leaf TEXT,
    visible_json TEXT NOT NULL,
    disabled_modules_json TEXT NOT NULL,
    allowed_mcp_json TEXT,
    status TEXT NOT NULL CHECK (status IN ('running', 'finalizing', 'undelivered', 'delivered', 'suppressed')),
    result_json TEXT,
    updated_at TEXT NOT NULL,
    PRIMARY KEY (session_id, agent_id, anchor)
);

CREATE INDEX IF NOT EXISTS subagents_session_anchor ON subagents(session_id, anchor);
