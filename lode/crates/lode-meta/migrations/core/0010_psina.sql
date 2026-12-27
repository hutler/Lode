-- One installation per Lode database. Never reinterpret the existing SSO column.
CREATE TABLE psina_state (
    id           INTEGER PRIMARY KEY CHECK (id = 1),
    installation TEXT COLLATE BINARY UNIQUE CHECK (installation <> ''),
    mode         TEXT COLLATE BINARY NOT NULL CHECK (mode IN ('standalone', 'pilot', 'managed')),
    CHECK (mode = 'standalone' OR installation IS NOT NULL)
);
INSERT INTO psina_state (id, mode) VALUES (1, 'standalone');

CREATE TABLE psina_link (
    principal_id INTEGER PRIMARY KEY REFERENCES principal (id),
    installation TEXT COLLATE BINARY NOT NULL REFERENCES psina_state (installation),
    subject      TEXT COLLATE BINARY NOT NULL CHECK (subject <> ''),
    UNIQUE (installation, subject)
);

CREATE TABLE psina_pilot (
    principal_id INTEGER PRIMARY KEY REFERENCES psina_link (principal_id)
);

-- A token may only be marked for its own principal. Deleting the token must
-- always discard its origin, including when SQLite reuses the integer id.
CREATE UNIQUE INDEX token_id_principal ON token (id, principal_id);
CREATE TABLE psina_token (
    token_id     INTEGER PRIMARY KEY,
    principal_id INTEGER NOT NULL REFERENCES psina_link (principal_id),
    session_id   TEXT COLLATE BINARY NOT NULL CHECK (session_id <> ''),
    FOREIGN KEY (token_id, principal_id) REFERENCES token (id, principal_id) ON DELETE CASCADE
);
CREATE INDEX psina_token_session ON psina_token (session_id);

-- A logout may arrive before the first exchange for that session commits.
CREATE TABLE psina_revoked_session (
    installation TEXT COLLATE BINARY NOT NULL REFERENCES psina_state (installation),
    session_id   TEXT COLLATE BINARY NOT NULL CHECK (session_id <> ''),
    PRIMARY KEY (installation, session_id)
);
