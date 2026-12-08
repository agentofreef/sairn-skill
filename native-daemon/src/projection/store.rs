use rusqlite::{Connection, TransactionBehavior, params};

pub(super) const RECOVERABLE_DENIAL: i64 = 1;
pub(super) const PERMANENT_DENIAL: i64 = 2;

const V1: &str = "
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
        UNIQUE (profile, kind, room, id), FOREIGN KEY (profile,kind,room) REFERENCES history(profile,kind,id) ON DELETE CASCADE) STRICT;";

const V2: &str = "
    CREATE TABLE cache_session (active INTEGER PRIMARY KEY CHECK(active=1)) STRICT;
    ALTER TABLE profiles ADD COLUMN projection_generation TEXT NOT NULL DEFAULT '';";

const V3: &str = "
    CREATE TABLE roster_tombstones (api_base TEXT NOT NULL, owner_id TEXT NOT NULL,
        connection_id TEXT NOT NULL, revoked_at TEXT NOT NULL, detached INTEGER NOT NULL DEFAULT 0 CHECK(detached IN (0,1)),
        PRIMARY KEY (api_base, owner_id, connection_id)) STRICT;";

pub(super) fn open(db: &mut Connection) -> rusqlite::Result<()> {
    db.pragma_update(None, "foreign_keys", true)?;
    db.pragma_update(None, "secure_delete", true)?;
    let tx = db.transaction_with_behavior(TransactionBehavior::Immediate)?;
    let version: i64 = tx.pragma_query_value(None, "user_version", |row| row.get(0))?;
    if !(0..=3).contains(&version) {
        return Err(rusqlite::Error::InvalidQuery);
    }
    if version == 0 {
        let occupied: bool = tx.query_row(
            "SELECT EXISTS(SELECT 1 FROM sqlite_schema WHERE name NOT GLOB 'sqlite_*')",
            [],
            |row| row.get(0),
        )?;
        if occupied {
            return Err(rusqlite::Error::InvalidQuery);
        }
        tx.execute_batch(V1)?;
    }
    if version < 2 {
        tx.execute_batch(V2)?;
    }
    if version < 3 {
        tx.execute_batch(V3)?;
        tx.pragma_update(None, "user_version", 3)?;
    }
    for statement in [
        "SELECT key,credential_grant,identity,denied,bootstrapped,preparations,projection_generation FROM profiles",
        "SELECT profile,kind,cursor FROM collections",
        "SELECT revision,profile,kind,id,rank,body FROM catalog",
        "SELECT profile,kind,id,revision,cursor,previous_cursor FROM history",
        "SELECT profile,kind,room,sequence,id,body FROM messages",
        "SELECT api_base,owner_id,connection_id,revoked_at,detached FROM roster_tombstones",
    ] {
        tx.prepare(statement)?;
    }
    tx.execute(
        "UPDATE profiles SET credential_grant=X'',identity=X'',denied=?,preparations=NULL
         WHERE denied=0 AND (? OR EXISTS (SELECT 1 FROM cache_session))",
        params![RECOVERABLE_DENIAL, version == 1],
    )?;
    tx.execute("INSERT OR IGNORE INTO cache_session(active) VALUES (1)", [])?;
    tx.commit()
}

pub(super) fn persist_credential_denial(db: &Connection, key: &str) -> rusqlite::Result<()> {
    db.execute(
        "INSERT INTO profiles(key,credential_grant,identity,denied) VALUES (?,X'',X'',?)
         ON CONFLICT(key) DO UPDATE SET credential_grant=X'',identity=X'',denied=excluded.denied,preparations=NULL",
        params![key, PERMANENT_DENIAL],
    )?;
    Ok(())
}
