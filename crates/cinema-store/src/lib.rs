//! Local SQLite storage (bundled SQLite, no server): preferences, watch history / resume,
//! playlists, favorites, bookmarks and session history. WAL mode, migrations via
//! `PRAGMA user_version`, single connection behind a mutex (all operations are short).

use std::path::Path;
use std::sync::Mutex;

use rusqlite::{params, Connection, OptionalExtension};
use serde::{Deserialize, Serialize};
use thiserror::Error;

#[derive(Debug, Error)]
pub enum StoreError {
    #[error("sqlite error: {0}")]
    Sqlite(#[from] rusqlite::Error),
    #[error("io error: {0}")]
    Io(#[from] std::io::Error),
    #[error("json error: {0}")]
    Json(#[from] serde_json::Error),
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct HistoryEntry {
    /// Local absolute path or URL (kept locally only, never sent over the network).
    pub source: String,
    pub title: String,
    pub source_kind: String,
    pub duration_ms: Option<f64>,
    pub position_ms: f64,
    pub playback_rate: f64,
    pub updated_at_ms: f64,
    pub finished: bool,
    pub resolution: Option<String>,
    pub codec: Option<String>,
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct Playlist {
    pub id: i64,
    pub name: String,
    pub created_at_ms: f64,
    pub updated_at_ms: f64,
    pub item_count: i64,
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct PlaylistItem {
    pub id: i64,
    pub playlist_id: i64,
    pub position: i64,
    pub source: String,
    pub title: String,
    pub source_kind: String,
    pub duration_ms: Option<f64>,
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct Bookmark {
    pub id: i64,
    pub source: String,
    pub title: String,
    pub position_ms: f64,
    pub note: Option<String>,
    pub created_at_ms: f64,
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct SessionRecord {
    pub id: Option<i64>,
    pub session_id: String,
    pub role: String,
    pub peer_name: Option<String>,
    pub media_title: Option<String>,
    pub started_at_ms: f64,
    pub ended_at_ms: Option<f64>,
    pub mode: String,
    pub summary: Option<String>,
}

const SCHEMA_VERSION: i64 = 1;

pub struct Store {
    conn: Mutex<Connection>,
}

impl Store {
    pub fn open(path: &Path) -> Result<Self, StoreError> {
        if let Some(parent) = path.parent() {
            std::fs::create_dir_all(parent)?;
        }
        let conn = Connection::open(path)?;
        let _ = conn.pragma_update(None, "journal_mode", "WAL");
        let _ = conn.busy_timeout(std::time::Duration::from_millis(2_000));
        let store = Self { conn: Mutex::new(conn) };
        store.migrate()?;
        Ok(store)
    }

    pub fn open_in_memory() -> Result<Self, StoreError> {
        let conn = Connection::open_in_memory()?;
        let store = Self { conn: Mutex::new(conn) };
        store.migrate()?;
        Ok(store)
    }

    fn migrate(&self) -> Result<(), StoreError> {
        let conn = self.conn.lock().unwrap();
        let version: i64 = conn.query_row("PRAGMA user_version", [], |r| r.get(0))?;
        if version < 1 {
            conn.execute_batch(
                r#"
                BEGIN;
                CREATE TABLE IF NOT EXISTS settings (
                    key TEXT PRIMARY KEY,
                    value TEXT NOT NULL
                );
                CREATE TABLE IF NOT EXISTS history (
                    source TEXT PRIMARY KEY,
                    title TEXT NOT NULL,
                    source_kind TEXT NOT NULL,
                    duration_ms REAL,
                    position_ms REAL NOT NULL DEFAULT 0,
                    playback_rate REAL NOT NULL DEFAULT 1.0,
                    updated_at_ms REAL NOT NULL,
                    finished INTEGER NOT NULL DEFAULT 0,
                    resolution TEXT,
                    codec TEXT
                );
                CREATE INDEX IF NOT EXISTS idx_history_updated ON history(updated_at_ms DESC);
                CREATE TABLE IF NOT EXISTS playlists (
                    id INTEGER PRIMARY KEY AUTOINCREMENT,
                    name TEXT NOT NULL,
                    created_at_ms REAL NOT NULL,
                    updated_at_ms REAL NOT NULL
                );
                CREATE TABLE IF NOT EXISTS playlist_items (
                    id INTEGER PRIMARY KEY AUTOINCREMENT,
                    playlist_id INTEGER NOT NULL REFERENCES playlists(id) ON DELETE CASCADE,
                    position INTEGER NOT NULL DEFAULT 0,
                    source TEXT NOT NULL,
                    title TEXT NOT NULL,
                    source_kind TEXT NOT NULL,
                    duration_ms REAL
                );
                CREATE INDEX IF NOT EXISTS idx_playlist_items ON playlist_items(playlist_id, position);
                CREATE TABLE IF NOT EXISTS favorites (
                    source TEXT PRIMARY KEY,
                    added_at_ms REAL NOT NULL
                );
                CREATE TABLE IF NOT EXISTS bookmarks (
                    id INTEGER PRIMARY KEY AUTOINCREMENT,
                    source TEXT NOT NULL,
                    title TEXT NOT NULL,
                    position_ms REAL NOT NULL,
                    note TEXT,
                    created_at_ms REAL NOT NULL
                );
                CREATE INDEX IF NOT EXISTS idx_bookmarks_source ON bookmarks(source, position_ms);
                CREATE TABLE IF NOT EXISTS sessions (
                    id INTEGER PRIMARY KEY AUTOINCREMENT,
                    session_id TEXT NOT NULL,
                    role TEXT NOT NULL,
                    peer_name TEXT,
                    media_title TEXT,
                    started_at_ms REAL NOT NULL,
                    ended_at_ms REAL,
                    mode TEXT NOT NULL,
                    summary TEXT
                );
                PRAGMA user_version = 1;
                COMMIT;
                "#,
            )?;
        }
        let _ = SCHEMA_VERSION;
        Ok(())
    }

    // ---- settings -------------------------------------------------------------------------

    pub fn get_setting(&self, key: &str) -> Option<serde_json::Value> {
        let conn = self.conn.lock().unwrap();
        let raw: Option<String> = conn.query_row("SELECT value FROM settings WHERE key = ?1", params![key], |r| r.get(0)).optional().ok().flatten();
        raw.and_then(|s| serde_json::from_str(&s).ok())
    }

    pub fn set_setting(&self, key: &str, value: &serde_json::Value) -> Result<(), StoreError> {
        let conn = self.conn.lock().unwrap();
        conn.execute(
            "INSERT INTO settings(key, value) VALUES(?1, ?2) ON CONFLICT(key) DO UPDATE SET value = excluded.value",
            params![key, serde_json::to_string(value)?],
        )?;
        Ok(())
    }

    pub fn delete_setting(&self, key: &str) -> bool {
        let conn = self.conn.lock().unwrap();
        conn.execute("DELETE FROM settings WHERE key = ?1", params![key]).map(|n| n > 0).unwrap_or(false)
    }

    // ---- history --------------------------------------------------------------------------

    /// Insert or update a history entry (resume position is updated in place).
    pub fn upsert_history(&self, e: &HistoryEntry) -> Result<(), StoreError> {
        let conn = self.conn.lock().unwrap();
        conn.execute(
            r#"INSERT INTO history(source, title, source_kind, duration_ms, position_ms, playback_rate, updated_at_ms, finished, resolution, codec)
               VALUES(?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10)
               ON CONFLICT(source) DO UPDATE SET
                 title = excluded.title, source_kind = excluded.source_kind, duration_ms = excluded.duration_ms,
                 position_ms = excluded.position_ms, playback_rate = excluded.playback_rate,
                 updated_at_ms = excluded.updated_at_ms, finished = excluded.finished,
                 resolution = excluded.resolution, codec = excluded.codec"#,
            params![e.source, e.title, e.source_kind, e.duration_ms, e.position_ms, e.playback_rate, e.updated_at_ms, e.finished as i64, e.resolution, e.codec],
        )?;
        Ok(())
    }

    pub fn history(&self, limit: usize) -> Vec<HistoryEntry> {
        let conn = self.conn.lock().unwrap();
        let mut stmt = match conn.prepare(
            "SELECT source, title, source_kind, duration_ms, position_ms, playback_rate, updated_at_ms, finished, resolution, codec FROM history ORDER BY updated_at_ms DESC LIMIT ?1",
        ) {
            Ok(s) => s,
            Err(_) => return vec![],
        };
        let rows = stmt.query_map(params![limit as i64], |r| {
            Ok(HistoryEntry {
                source: r.get(0)?,
                title: r.get(1)?,
                source_kind: r.get(2)?,
                duration_ms: r.get(3)?,
                position_ms: r.get(4)?,
                playback_rate: r.get(5)?,
                updated_at_ms: r.get(6)?,
                finished: r.get::<_, i64>(7)? != 0,
                resolution: r.get(8)?,
                codec: r.get(9)?,
            })
        });
        match rows {
            Ok(it) => it.filter_map(|r| r.ok()).collect(),
            Err(_) => vec![],
        }
    }

    pub fn get_history(&self, source: &str) -> Option<HistoryEntry> {
        self.history(10_000).into_iter().find(|h| h.source == source)
    }

    pub fn remove_history(&self, source: &str) -> bool {
        let conn = self.conn.lock().unwrap();
        conn.execute("DELETE FROM history WHERE source = ?1", params![source]).map(|n| n > 0).unwrap_or(false)
    }

    pub fn history_count(&self) -> usize {
        let conn = self.conn.lock().unwrap();
        conn.query_row("SELECT COUNT(*) FROM history", [], |r| r.get::<_, i64>(0)).map(|n| n as usize).unwrap_or(0)
    }

    pub fn bookmark_count(&self) -> usize {
        let conn = self.conn.lock().unwrap();
        conn.query_row("SELECT COUNT(*) FROM bookmarks", [], |r| r.get::<_, i64>(0)).map(|n| n as usize).unwrap_or(0)
    }

    pub fn clear_history(&self) {
        let conn = self.conn.lock().unwrap();
        let _ = conn.execute("DELETE FROM history", []);
    }

    // ---- favorites ------------------------------------------------------------------------

    pub fn set_favorite(&self, source: &str, favorite: bool, now_ms: f64) {
        let conn = self.conn.lock().unwrap();
        if favorite {
            let _ = conn.execute("INSERT OR REPLACE INTO favorites(source, added_at_ms) VALUES(?1, ?2)", params![source, now_ms]);
        } else {
            let _ = conn.execute("DELETE FROM favorites WHERE source = ?1", params![source]);
        }
    }

    pub fn favorites(&self) -> Vec<String> {
        let conn = self.conn.lock().unwrap();
        let Ok(mut stmt) = conn.prepare("SELECT source FROM favorites ORDER BY added_at_ms DESC") else { return vec![] };
        let rows = stmt.query_map([], |r| r.get::<_, String>(0));
        match rows {
            Ok(it) => it.filter_map(|r| r.ok()).collect(),
            Err(_) => vec![],
        }
    }

    pub fn is_favorite(&self, source: &str) -> bool {
        let conn = self.conn.lock().unwrap();
        conn.query_row("SELECT 1 FROM favorites WHERE source = ?1", params![source], |_| Ok(())).optional().ok().flatten().is_some()
    }

    // ---- playlists ------------------------------------------------------------------------

    pub fn create_playlist(&self, name: &str, now_ms: f64) -> Result<i64, StoreError> {
        let conn = self.conn.lock().unwrap();
        conn.execute("INSERT INTO playlists(name, created_at_ms, updated_at_ms) VALUES(?1, ?2, ?2)", params![name, now_ms])?;
        Ok(conn.last_insert_rowid())
    }

    pub fn rename_playlist(&self, id: i64, name: &str, now_ms: f64) -> bool {
        let conn = self.conn.lock().unwrap();
        conn.execute("UPDATE playlists SET name = ?1, updated_at_ms = ?2 WHERE id = ?3", params![name, now_ms, id]).map(|n| n > 0).unwrap_or(false)
    }

    pub fn delete_playlist(&self, id: i64) -> bool {
        let conn = self.conn.lock().unwrap();
        let _ = conn.execute("DELETE FROM playlist_items WHERE playlist_id = ?1", params![id]);
        conn.execute("DELETE FROM playlists WHERE id = ?1", params![id]).map(|n| n > 0).unwrap_or(false)
    }

    pub fn playlists(&self) -> Vec<Playlist> {
        let conn = self.conn.lock().unwrap();
        let Ok(mut stmt) = conn.prepare(
            "SELECT p.id, p.name, p.created_at_ms, p.updated_at_ms, (SELECT COUNT(*) FROM playlist_items i WHERE i.playlist_id = p.id) FROM playlists p ORDER BY p.updated_at_ms DESC",
        ) else {
            return vec![];
        };
        let rows = stmt.query_map([], |r| Ok(Playlist { id: r.get(0)?, name: r.get(1)?, created_at_ms: r.get(2)?, updated_at_ms: r.get(3)?, item_count: r.get(4)? }));
        match rows {
            Ok(it) => it.filter_map(|r| r.ok()).collect(),
            Err(_) => vec![],
        }
    }

    pub fn add_playlist_item(&self, playlist_id: i64, source: &str, title: &str, source_kind: &str, duration_ms: Option<f64>, now_ms: f64) -> Result<i64, StoreError> {
        let conn = self.conn.lock().unwrap();
        let next: i64 = conn.query_row("SELECT COALESCE(MAX(position), -1) + 1 FROM playlist_items WHERE playlist_id = ?1", params![playlist_id], |r| r.get(0))?;
        conn.execute(
            "INSERT INTO playlist_items(playlist_id, position, source, title, source_kind, duration_ms) VALUES(?1, ?2, ?3, ?4, ?5, ?6)",
            params![playlist_id, next, source, title, source_kind, duration_ms],
        )?;
        let _ = conn.execute("UPDATE playlists SET updated_at_ms = ?1 WHERE id = ?2", params![now_ms, playlist_id]);
        Ok(conn.last_insert_rowid())
    }

    pub fn playlist_items(&self, playlist_id: i64) -> Vec<PlaylistItem> {
        let conn = self.conn.lock().unwrap();
        let Ok(mut stmt) = conn.prepare("SELECT id, playlist_id, position, source, title, source_kind, duration_ms FROM playlist_items WHERE playlist_id = ?1 ORDER BY position ASC, id ASC") else {
            return vec![];
        };
        let rows = stmt.query_map(params![playlist_id], |r| {
            Ok(PlaylistItem { id: r.get(0)?, playlist_id: r.get(1)?, position: r.get(2)?, source: r.get(3)?, title: r.get(4)?, source_kind: r.get(5)?, duration_ms: r.get(6)? })
        });
        match rows {
            Ok(it) => it.filter_map(|r| r.ok()).collect(),
            Err(_) => vec![],
        }
    }

    pub fn remove_playlist_item(&self, item_id: i64) -> bool {
        let conn = self.conn.lock().unwrap();
        conn.execute("DELETE FROM playlist_items WHERE id = ?1", params![item_id]).map(|n| n > 0).unwrap_or(false)
    }

    // ---- bookmarks ------------------------------------------------------------------------

    pub fn add_bookmark(&self, source: &str, title: &str, position_ms: f64, note: Option<&str>, now_ms: f64) -> Result<i64, StoreError> {
        let conn = self.conn.lock().unwrap();
        conn.execute("INSERT INTO bookmarks(source, title, position_ms, note, created_at_ms) VALUES(?1, ?2, ?3, ?4, ?5)", params![source, title, position_ms, note, now_ms])?;
        Ok(conn.last_insert_rowid())
    }

    pub fn bookmarks(&self, source: Option<&str>) -> Vec<Bookmark> {
        let conn = self.conn.lock().unwrap();
        let (sql, args): (&str, Vec<Box<dyn rusqlite::ToSql>>) = match source {
            Some(s) => ("SELECT id, source, title, position_ms, note, created_at_ms FROM bookmarks WHERE source = ?1 ORDER BY position_ms ASC", vec![Box::new(s.to_string())]),
            None => ("SELECT id, source, title, position_ms, note, created_at_ms FROM bookmarks ORDER BY created_at_ms DESC", vec![]),
        };
        let Ok(mut stmt) = conn.prepare(sql) else { return vec![] };
        let rows = stmt.query_map(rusqlite::params_from_iter(args.iter().map(|b| b.as_ref())), |r| {
            Ok(Bookmark { id: r.get(0)?, source: r.get(1)?, title: r.get(2)?, position_ms: r.get(3)?, note: r.get(4)?, created_at_ms: r.get(5)? })
        });
        match rows {
            Ok(it) => it.filter_map(|r| r.ok()).collect(),
            Err(_) => vec![],
        }
    }

    pub fn remove_bookmark(&self, id: i64) -> bool {
        let conn = self.conn.lock().unwrap();
        conn.execute("DELETE FROM bookmarks WHERE id = ?1", params![id]).map(|n| n > 0).unwrap_or(false)
    }

    // ---- session history ------------------------------------------------------------------

    pub fn record_session(&self, rec: &SessionRecord) -> Result<i64, StoreError> {
        let conn = self.conn.lock().unwrap();
        conn.execute(
            "INSERT INTO sessions(session_id, role, peer_name, media_title, started_at_ms, ended_at_ms, mode, summary) VALUES(?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8)",
            params![rec.session_id, rec.role, rec.peer_name, rec.media_title, rec.started_at_ms, rec.ended_at_ms, rec.mode, rec.summary],
        )?;
        Ok(conn.last_insert_rowid())
    }

    pub fn finish_session(&self, session_id: &str, ended_at_ms: f64, summary: Option<&str>) {
        let conn = self.conn.lock().unwrap();
        let _ = conn.execute("UPDATE sessions SET ended_at_ms = ?1, summary = COALESCE(?2, summary) WHERE session_id = ?3", params![ended_at_ms, summary, session_id]);
    }

    pub fn sessions(&self, limit: usize) -> Vec<SessionRecord> {
        let conn = self.conn.lock().unwrap();
        let Ok(mut stmt) = conn.prepare("SELECT id, session_id, role, peer_name, media_title, started_at_ms, ended_at_ms, mode, summary FROM sessions ORDER BY started_at_ms DESC LIMIT ?1") else {
            return vec![];
        };
        let rows = stmt.query_map(params![limit as i64], |r| {
            Ok(SessionRecord {
                id: Some(r.get(0)?),
                session_id: r.get(1)?,
                role: r.get(2)?,
                peer_name: r.get(3)?,
                media_title: r.get(4)?,
                started_at_ms: r.get(5)?,
                ended_at_ms: r.get(6)?,
                mode: r.get(7)?,
                summary: r.get(8)?,
            })
        });
        match rows {
            Ok(it) => it.filter_map(|r| r.ok()).collect(),
            Err(_) => vec![],
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn entry(source: &str, pos: f64, at: f64) -> HistoryEntry {
        HistoryEntry {
            source: source.into(),
            title: "Film".into(),
            source_kind: "local_file".into(),
            duration_ms: Some(600_000.0),
            position_ms: pos,
            playback_rate: 1.0,
            updated_at_ms: at,
            finished: false,
            resolution: Some("1920x1080".into()),
            codec: Some("h264".into()),
        }
    }

    #[test]
    fn settings_roundtrip_and_delete() {
        let s = Store::open_in_memory().unwrap();
        assert!(s.get_setting("volume").is_none());
        s.set_setting("volume", &serde_json::json!(75)).unwrap();
        assert_eq!(s.get_setting("volume"), Some(serde_json::json!(75)));
        s.set_setting("volume", &serde_json::json!(40)).unwrap();
        assert_eq!(s.get_setting("volume"), Some(serde_json::json!(40)));
        assert!(s.delete_setting("volume"));
        assert!(s.get_setting("volume").is_none());
    }

    #[test]
    fn history_upsert_updates_resume_position() {
        let s = Store::open_in_memory().unwrap();
        s.upsert_history(&entry("/movies/a.mkv", 1_000.0, 100.0)).unwrap();
        s.upsert_history(&entry("/movies/b.mkv", 2_000.0, 200.0)).unwrap();
        s.upsert_history(&entry("/movies/a.mkv", 5_000.0, 300.0)).unwrap();
        let h = s.history(10);
        assert_eq!(h.len(), 2);
        assert_eq!(h[0].source, "/movies/a.mkv");
        assert_eq!(h[0].position_ms, 5_000.0);
        assert_eq!(h[1].source, "/movies/b.mkv");
        assert_eq!(s.get_history("/movies/b.mkv").unwrap().position_ms, 2_000.0);
        assert!(s.remove_history("/movies/b.mkv"));
        assert_eq!(s.history(10).len(), 1);
        s.clear_history();
        assert!(s.history(10).is_empty());
    }

    #[test]
    fn favorites_playlists_and_bookmarks() {
        let s = Store::open_in_memory().unwrap();
        s.set_favorite("/a.mkv", true, 10.0);
        s.set_favorite("/b.mkv", true, 20.0);
        assert!(s.is_favorite("/a.mkv"));
        let favs = s.favorites();
        assert_eq!(favs, vec!["/b.mkv".to_string(), "/a.mkv".to_string()]);
        s.set_favorite("/a.mkv", false, 30.0);
        assert!(!s.is_favorite("/a.mkv"));

        let p1 = s.create_playlist("Watchlist", 100.0).unwrap();
        let p2 = s.create_playlist("Classics", 200.0).unwrap();
        s.add_playlist_item(p1, "/a.mkv", "A", "local_file", Some(1000.0), 101.0).unwrap();
        s.add_playlist_item(p1, "/b.mkv", "B", "local_file", Some(2000.0), 102.0).unwrap();
        s.add_playlist_item(p1, "/c.mp4", "C", "direct_url", None, 103.0).unwrap();
        let items = s.playlist_items(p1);
        assert_eq!(items.len(), 3);
        assert_eq!(items[0].title, "A");
        assert_eq!(items[2].title, "C");
        let pls = s.playlists();
        assert_eq!(pls.len(), 2);
        let watch = pls.iter().find(|p| p.id == p1).unwrap();
        assert_eq!(watch.item_count, 3);
        assert!(s.remove_playlist_item(items[1].id));
        assert!(s.rename_playlist(p2, "Oldies", 300.0));
        assert!(s.delete_playlist(p1));
        assert!(s.playlist_items(p1).is_empty());
        assert_eq!(s.playlists().len(), 1);

        let b1 = s.add_bookmark("/a.mkv", "A", 12_000.0, Some("great scene"), 10.0).unwrap();
        let _b2 = s.add_bookmark("/a.mkv", "A", 5_000.0, None, 11.0).unwrap();
        let bm = s.bookmarks(Some("/a.mkv"));
        assert_eq!(bm.len(), 2);
        assert_eq!(bm[0].position_ms, 5_000.0);
        assert_eq!(bm[1].note.as_deref(), Some("great scene"));
        assert!(s.remove_bookmark(b1));
        assert_eq!(s.bookmarks(None).len(), 1);
    }

    #[test]
    fn session_history_records_and_finishes() {
        let s = Store::open_in_memory().unwrap();
        let id = s
            .record_session(&SessionRecord { id: None, session_id: "BB-1".into(), role: "host".into(), peer_name: Some("Sara".into()), media_title: Some("Film".into()), started_at_ms: 1000.0, ended_at_ms: None, mode: "host".into(), summary: None })
            .unwrap();
        assert!(id > 0);
        s.finish_session("BB-1", 5000.0, Some("{\"drift_p95\":42}"));
        let list = s.sessions(10);
        assert_eq!(list.len(), 1);
        assert_eq!(list[0].ended_at_ms, Some(5000.0));
        assert_eq!(list[0].summary.as_deref(), Some("{\"drift_p95\":42}"));
    }

    #[test]
    fn file_database_persists_across_reopen() {
        let dir = std::env::temp_dir().join(format!("cinema-store-test-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("nested").join("cinema.db");
        {
            let s = Store::open(&path).unwrap();
            s.set_setting("device_id", &serde_json::json!("dev-abc")).unwrap();
            s.upsert_history(&entry("/movies/x.mkv", 42.0, 1.0)).unwrap();
        }
        {
            let s = Store::open(&path).unwrap();
            assert_eq!(s.get_setting("device_id"), Some(serde_json::json!("dev-abc")));
            assert_eq!(s.history(5)[0].position_ms, 42.0);
        }
        std::fs::remove_dir_all(&dir).ok();
    }
}
