//! Headless core library for LAAB on Windows.

pub mod actions;
pub mod analytics;
pub mod cache;
pub mod convert;
pub mod crash;
pub mod demo;
pub mod emoji;
pub mod events;
pub mod keychain;
pub mod liff;
pub mod line;
pub mod logfile;
pub mod mcp;
pub mod mcp_bridge;
pub mod mcp_tools;
pub mod media;
pub mod model;
pub mod notify;
pub mod paths;
pub mod preview;
pub mod probe;
pub mod reads;
pub mod report;
pub mod richmenu;
pub mod service;
pub mod session;
pub mod state;
pub mod stickers;
pub mod store;
pub mod updater;
pub mod usage;
pub mod vault;

use std::time::{SystemTime, UNIX_EPOCH};

use rusqlite::Connection;

/// Current Unix timestamp in milliseconds.
pub fn now_ms() -> f64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_millis() as f64)
        .unwrap_or(0.0)
}

/// Returns a short greeting string used by the Phase 0 bootstrap binary.
pub fn hello() -> &'static str {
    "laab-core ready"
}

/// Opens an encrypted in-memory SQLCipher connection using `key_hex`
/// (64 hexadecimal characters representing a 32-byte raw key).
pub fn open_in_memory_encrypted(key_hex: &str) -> rusqlite::Result<Connection> {
    let conn = Connection::open_in_memory()?;
    conn.pragma_update(None, "key", format!("x'{key_hex}'"))?;
    Ok(conn)
}

#[cfg(test)]
mod tests {
    use super::*;

    const TEST_KEY_HEX: &str = "0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef";

    #[test]
    fn hello_returns_ready_message() {
        assert_eq!(hello(), "laab-core ready");
    }

    #[test]
    fn sqlcipher_in_memory_round_trip() {
        let conn = open_in_memory_encrypted(TEST_KEY_HEX).expect("open encrypted in-memory db");

        let cipher_version: String = conn
            .query_row("PRAGMA cipher_version;", [], |row| row.get(0))
            .expect("query PRAGMA cipher_version");
        assert!(
            !cipher_version.trim().is_empty(),
            "expected SQLCipher cipher_version to be non-empty"
        );

        conn.execute_batch(
            "CREATE TABLE probe (id INTEGER PRIMARY KEY, body TEXT NOT NULL);
             INSERT INTO probe (id, body) VALUES (1, 'สวัสดี ลาบ');",
        )
        .expect("create table and insert row");

        let body: String = conn
            .query_row("SELECT body FROM probe WHERE id = 1", [], |row| row.get(0))
            .expect("query inserted row");
        assert_eq!(body, "สวัสดี ลาบ");
    }
}
