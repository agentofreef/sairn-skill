PRAGMA foreign_keys=ON;
PRAGMA user_version=1;

CREATE TABLE profiles (key TEXT PRIMARY KEY, credential_grant BLOB NOT NULL, identity BLOB NOT NULL,
    denied INTEGER NOT NULL DEFAULT 0, bootstrapped INTEGER NOT NULL DEFAULT 0, preparations BLOB) STRICT;
CREATE TABLE collections (profile TEXT NOT NULL REFERENCES profiles(key) ON DELETE CASCADE,
    kind TEXT NOT NULL, cursor TEXT NOT NULL, PRIMARY KEY (profile, kind)) STRICT;
CREATE TABLE catalog (revision INTEGER PRIMARY KEY AUTOINCREMENT, profile TEXT NOT NULL REFERENCES profiles(key) ON DELETE CASCADE,
    kind TEXT NOT NULL, id TEXT NOT NULL, rank INTEGER NOT NULL, body BLOB, UNIQUE (profile, kind, id)) STRICT;
CREATE INDEX catalog_changes ON catalog(profile, kind, revision);
CREATE INDEX catalog_list ON catalog(profile, kind, rank DESC, id DESC) WHERE body IS NOT NULL;
CREATE TABLE history (profile TEXT NOT NULL REFERENCES profiles(key) ON DELETE CASCADE,
    kind TEXT NOT NULL, id TEXT NOT NULL, revision INTEGER NOT NULL, cursor TEXT NOT NULL, previous_cursor TEXT NOT NULL,
    PRIMARY KEY (profile, kind, id)) STRICT;
CREATE TABLE messages (profile TEXT NOT NULL, kind TEXT NOT NULL, room TEXT NOT NULL,
    sequence INTEGER NOT NULL, id TEXT NOT NULL, body BLOB NOT NULL, PRIMARY KEY (profile, kind, room, sequence),
    UNIQUE (profile, kind, room, id), FOREIGN KEY (profile,kind,room) REFERENCES history(profile,kind,id) ON DELETE CASCADE) STRICT;
