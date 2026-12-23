//! Local SQLite store (`laab.sqlite`), encrypted with SQLCipher. The key
//! comes from the keychain (`keychain.rs`); demo data stays unencrypted.

use std::collections::HashMap;
use std::path::Path;

use anyhow::Result;
use rusqlite::{Connection, OptionalExtension, params};
use serde::{Deserialize, Serialize};

use crate::model::{
    Chat, ChatMember, Friend, MentionSpan, Message, Reaction, SearchHit, SearchKind, Workspace,
};

pub struct Store {
    db: Connection,
}

const PLACEHOLDER_FILE_NAMES: [&str; 3] = ["[File]", "[Image]", "[Video]"];

fn is_placeholder_file_name(name: Option<&str>) -> bool {
    match name {
        None => true,
        Some(n) => n.is_empty() || PLACEHOLDER_FILE_NAMES.contains(&n),
    }
}

#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq)]
pub struct Draft {
    pub text: String,
    #[serde(default)]
    pub mentions: Vec<DraftMention>,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq)]
pub struct DraftMention {
    pub mid: String,
    #[serde(default)]
    pub all: bool,
    pub label: String,
}

/// A private bookmark of a text message. `text` is a snapshot so the list
/// still shows something if the message has left the local cache.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct Bookmark {
    pub chat_id: String,
    pub message_id: String,
    pub text: String,
    pub created_at: f64,
}

impl Store {
    /// `key` is 64 hex characters (a raw SQLCipher key). A database written
    /// before encryption is encrypted in place first.
    pub fn open(path: &Path, key: Option<&str>) -> Result<Self> {
        if let Some(dir) = path.parent() {
            crate::paths::private_dir(dir)?;
        }
        if let Some(key) = key
            && is_plaintext(path)
        {
            encrypt_in_place(path, key)?;
        }
        let db = Connection::open(path)?;
        if let Some(key) = key {
            db.execute_batch(&format!("PRAGMA key = \"x'{key}'\";"))?;
        }
        // Fails with SQLITE_NOTADB if the key does not match.
        db.query_row("SELECT count(*) FROM sqlite_master", [], |_| Ok(()))?;
        let store = Self { db };
        store.migrate()?;
        Ok(store)
    }

    #[cfg(test)]
    pub fn memory() -> Result<Self> {
        let store = Self {
            db: Connection::open_in_memory()?,
        };
        store.migrate()?;
        Ok(store)
    }

    fn migrate(&self) -> Result<()> {
        let db = &self.db;
        db.pragma_update(None, "journal_mode", "WAL")?;
        db.pragma_update(None, "foreign_keys", "ON")?;
        db.execute_batch(
            "CREATE TABLE IF NOT EXISTS chats (id TEXT PRIMARY KEY, name TEXT NOT NULL, kind TEXT NOT NULL, preview TEXT NOT NULL, activity REAL NOT NULL, unread INTEGER NOT NULL, avatar TEXT, muted INTEGER NOT NULL DEFAULT 0);
             CREATE TABLE IF NOT EXISTS messages (id TEXT PRIMARY KEY, chat_id TEXT NOT NULL, body TEXT NOT NULL, file_name TEXT, file_path TEXT, image_path TEXT, content_type TEXT NOT NULL, created REAL NOT NULL, mine INTEGER NOT NULL, sender_id TEXT, sticker_id TEXT, mentions TEXT);",
        )?;
        for (table, column, definition) in [
            ("chats", "picture", "TEXT"),
            ("chats", "member_count", "INTEGER"),
            ("messages", "sticker_package", "TEXT"),
            ("messages", "sticker_version", "TEXT"),
            ("messages", "metadata", "TEXT"),
            ("messages", "raw", "TEXT"),
            ("messages", "reply_to", "TEXT"),
            ("messages", "unsent", "INTEGER NOT NULL DEFAULT 0"),
            ("messages", "edited", "INTEGER NOT NULL DEFAULT 0"),
            ("messages", "file_size", "INTEGER"),
            ("messages", "duration_ms", "INTEGER"),
            // The chat's last activity at its last successful history sync.
            ("chats", "synced", "REAL"),
            // A hidden chat stays out of the list until it gets a newer message.
            ("chats", "hidden_at", "REAL"),
            // The newest message id deleted from the chat's history (here or
            // on another device); older messages never come back.
            ("chats", "removed_through", "INTEGER"),
            // 1 for a group we are invited to and have not joined.
            ("chats", "invited", "INTEGER NOT NULL DEFAULT 0"),
            // 1 for a chat in LINE's message request box.
            ("chats", "request", "INTEGER NOT NULL DEFAULT 0"),
            // 1 for an E2EE message not decrypted yet (its raw is kept).
            ("messages", "undecrypted", "INTEGER NOT NULL DEFAULT 0"),
            // LAAB's own "mark as unread", display only (see `Chat::marked_unread`).
            ("chats", "marked_unread", "INTEGER NOT NULL DEFAULT 0"),
            // Discord-style unread-from-message (local only; see `Chat::unread_from`).
            ("chats", "unread_from", "TEXT"),
            // OpenChat (Square) identifiers: parent square mid and our member mid in this chat.
            ("chats", "square_mid", "TEXT"),
            ("chats", "my_member_mid", "TEXT"),
            // OpenChat (Square) thread metadata on root/reply messages.
            ("messages", "thread_mid", "TEXT"),
            ("messages", "thread_count", "INTEGER NOT NULL DEFAULT 0"),
        ] {
            self.add_column_if_missing(table, column, definition)?;
        }
        db.execute_batch(
            "CREATE INDEX IF NOT EXISTS message_chat_time ON messages(chat_id, created);
             CREATE VIRTUAL TABLE IF NOT EXISTS message_search USING fts5(id UNINDEXED, body, file_name, tokenize='trigram');
             CREATE TABLE IF NOT EXISTS reads (chat_id TEXT NOT NULL, user_id TEXT NOT NULL, message_id TEXT NOT NULL, PRIMARY KEY(chat_id, user_id));
             CREATE TABLE IF NOT EXISTS workspaces (id TEXT PRIMARY KEY, name TEXT NOT NULL, position INTEGER NOT NULL);
             CREATE TABLE IF NOT EXISTS pins (workspace_id TEXT NOT NULL, chat_id TEXT NOT NULL, position INTEGER NOT NULL, PRIMARY KEY(workspace_id, chat_id));
             CREATE TABLE IF NOT EXISTS members (chat_id TEXT NOT NULL, mid TEXT NOT NULL, name TEXT NOT NULL, picture TEXT, PRIMARY KEY(chat_id, mid));
             CREATE TABLE IF NOT EXISTS users (mid TEXT PRIMARY KEY, name TEXT NOT NULL, picture TEXT, kind TEXT);
             CREATE TABLE IF NOT EXISTS reactions (message_id TEXT NOT NULL, user_mid TEXT NOT NULL, type TEXT NOT NULL, mine INTEGER NOT NULL DEFAULT 0, PRIMARY KEY(message_id, user_mid));
             CREATE TABLE IF NOT EXISTS drafts (chat_id TEXT PRIMARY KEY, body TEXT NOT NULL, mentions TEXT);
             -- Personal message bookmarks: LAAB-local, only this user sees them.
             CREATE TABLE IF NOT EXISTS bookmarks (
                 chat_id TEXT NOT NULL,
                 message_id TEXT NOT NULL,
                 text TEXT NOT NULL,
                 created_at REAL NOT NULL,
                 PRIMARY KEY(chat_id, message_id)
             );
             CREATE TABLE IF NOT EXISTS threads (
                 thread_mid TEXT PRIMARY KEY,
                 chat_id TEXT NOT NULL,
                 root_message_id TEXT NOT NULL,
                 total_count INTEGER NOT NULL DEFAULT 0
             );
             CREATE TABLE IF NOT EXISTS kv (key TEXT PRIMARY KEY, value TEXT NOT NULL);
             -- line-rs storage: E2EE keys, refresh token, counters (JSON values).
             CREATE TABLE IF NOT EXISTS session (key TEXT PRIMARY KEY, value TEXT NOT NULL);
             -- The Raycast extension reads sender names from `people`.
             CREATE VIEW IF NOT EXISTS people AS SELECT mid AS id, name FROM users;",
        )?;
        // 1 for a friend (not blocked), 0 for anyone else we know.
        self.add_column_if_missing("users", "friend", "INTEGER")?;
        self.add_column_if_missing("members", "invited", "INTEGER NOT NULL DEFAULT 0")?;
        let count: i64 = db.query_row("SELECT COUNT(*) FROM workspaces", [], |r| r.get(0))?;
        if count == 0 {
            db.execute("INSERT INTO workspaces (id,name,position) VALUES ('main', 'หลัก', 0)", [])?;
        }
        Ok(())
    }

    fn has_column(&self, table: &str, column: &str) -> Result<bool> {
        let mut stmt = self.db.prepare(&format!("PRAGMA table_info({table})"))?;
        let found = stmt
            .query_map([], |r| r.get::<_, String>(1))?
            .filter_map(|r| r.ok())
            .any(|name| name == column);
        Ok(found)
    }

    fn add_column_if_missing(&self, table: &str, column: &str, definition: &str) -> Result<()> {
        if !self.has_column(table, column)? {
            self.db.execute(
                &format!("ALTER TABLE {table} ADD COLUMN {column} {definition}"),
                [],
            )?;
        }
        Ok(())
    }

    // ---------------------------------------------------------------- kv

    pub fn get_kv(&self, key: &str) -> Result<Option<String>> {
        Ok(self
            .db
            .query_row("SELECT value FROM kv WHERE key=?", [key], |r| r.get(0))
            .optional()?)
    }

    pub fn set_kv(&self, key: &str, value: &str) -> Result<()> {
        self.db.execute(
            "INSERT INTO kv(key,value) VALUES (?,?) ON CONFLICT(key) DO UPDATE SET value=excluded.value",
            [key, value],
        )?;
        Ok(())
    }

    pub fn delete_kv(&self, key: &str) -> Result<()> {
        self.db.execute("DELETE FROM kv WHERE key=?", [key])?;
        Ok(())
    }

    /// Drop the database's references to a cache file that was deleted.
    pub fn forget_file(&self, path: &str) -> Result<()> {
        self.db.execute("UPDATE messages SET image_path=NULL WHERE image_path=?1", [path])?;
        self.db.execute("UPDATE messages SET file_path=NULL WHERE file_path=?1", [path])?;
        self.db.execute("UPDATE chats SET avatar=NULL WHERE avatar=?1", [path])?;
        Ok(())
    }

    /// The whole cache was cleared.
    pub fn forget_all_files(&self) -> Result<()> {
        self.db.execute_batch(
            "UPDATE messages SET image_path=NULL, file_path=NULL WHERE image_path IS NOT NULL OR file_path IS NOT NULL;
             UPDATE chats SET avatar=NULL WHERE avatar IS NOT NULL;",
        )?;
        Ok(())
    }

    // ---------------------------------------------------------------- session

    pub fn session_get(&self, key: &str) -> Result<Option<String>> {
        Ok(self
            .db
            .query_row("SELECT value FROM session WHERE key=?", [key], |r| r.get(0))
            .optional()?)
    }

    pub fn session_set(&self, key: &str, value: &str) -> Result<()> {
        self.db.execute(
            "INSERT INTO session(key,value) VALUES (?,?) ON CONFLICT(key) DO UPDATE SET value=excluded.value",
            [key, value],
        )?;
        Ok(())
    }

    pub fn session_delete(&self, key: &str) -> Result<()> {
        self.db.execute("DELETE FROM session WHERE key=?", [key])?;
        Ok(())
    }

    pub fn session_clear(&self) -> Result<()> {
        self.db.execute("DELETE FROM session", [])?;
        Ok(())
    }

    pub fn session_all(&self) -> Result<Vec<(String, String)>> {
        let mut stmt = self.db.prepare("SELECT key, value FROM session")?;
        let rows = stmt
            .query_map([], |r| Ok((r.get(0)?, r.get(1)?)))?
            .collect::<rusqlite::Result<_>>()?;
        Ok(rows)
    }

    // ---------------------------------------------------------------- chats

    pub fn upsert_chats(&mut self, chats: &[Chat]) -> Result<()> {
        let tx = self.db.transaction()?;
        for c in chats {
            tx.execute(
                "INSERT INTO chats (id,name,kind,preview,activity,unread,avatar,muted,picture,member_count,invited,request) VALUES (?,?,?,?,?,?,?,?,?,?,?,?)
                 ON CONFLICT(id) DO UPDATE SET name=excluded.name, kind=excluded.kind, preview=excluded.preview, activity=excluded.activity,
                 unread=excluded.unread, avatar=COALESCE(excluded.avatar, chats.avatar), muted=excluded.muted,
                 picture=COALESCE(excluded.picture, chats.picture), member_count=COALESCE(excluded.member_count, chats.member_count),
                 invited=excluded.invited, request=excluded.request",
                params![
                    c.id, c.name, c.kind, c.preview, c.last_activity, c.unread, c.avatar, c.muted as i64, c.picture, c.member_count,
                    c.invited as i64, c.request as i64
                ],
            )?;
        }
        tx.commit()?;
        Ok(())
    }

    /// The chat list, without hidden chats.
    pub fn chats(&self) -> Result<Vec<Chat>> {
        self.chats_where("WHERE hidden_at IS NULL OR activity > hidden_at", [])
    }

    /// Every chat's id, hidden or not.
    pub fn all_chat_ids(&self) -> Result<Vec<String>> {
        let mut stmt = self.db.prepare("SELECT id FROM chats")?;
        let rows = stmt.query_map([], |r| r.get(0))?;
        Ok(rows.collect::<rusqlite::Result<_>>()?)
    }

    /// One chat, hidden or not.
    pub fn chat(&self, id: &str) -> Result<Option<Chat>> {
        Ok(self.chats_where("WHERE id=?", [id])?.pop())
    }

    fn chats_where<P: rusqlite::Params>(&self, filter: &str, params: P) -> Result<Vec<Chat>> {
        // `unread_from` is LAAB-local and left out of upsert_chats so sync cannot
        // wipe it. The count is messages from others at/after that anchor.
        let mut stmt = self.db.prepare(&format!(
            "SELECT id,name,kind,preview,activity,unread,avatar,muted,picture,member_count,invited,request,marked_unread,unread_from,
                CASE WHEN unread_from IS NULL THEN 0 ELSE (
                    SELECT COUNT(*) FROM messages m
                    WHERE m.chat_id = chats.id AND m.mine = 0 AND m.unsent = 0
                      AND m.created >= (SELECT created FROM messages WHERE id = chats.unread_from)
                ) END,
                my_member_mid
             FROM chats {filter} ORDER BY activity DESC"
        ))?;
        let rows = stmt.query_map(params, |r| {
            Ok(Chat {
                id: r.get(0)?,
                name: r.get(1)?,
                kind: r.get(2)?,
                preview: r.get(3)?,
                last_activity: r.get(4)?,
                unread: r.get(5)?,
                avatar: r.get(6)?,
                muted: r.get::<_, i64>(7)? != 0,
                picture: r.get(8)?,
                member_count: r.get(9)?,
                invited: r.get::<_, i64>(10)? != 0,
                request: r.get::<_, i64>(11)? != 0,
                marked_unread: r.get::<_, i64>(12)? != 0,
                unread_from: r.get(13)?,
                unread_from_count: r.get(14)?,
                my_member_mid: r.get(15)?,
            })
        })?;
        Ok(rows.collect::<rusqlite::Result<_>>()?)
    }

    pub fn hide_chat(&self, chat_id: &str) -> Result<()> {
        self.db
            .execute("UPDATE chats SET hidden_at=activity WHERE id=?", [chat_id])?;
        Ok(())
    }

    /// Undo [`hide_chat`](Self::hide_chat).
    pub fn unhide_chat(&self, chat_id: &str) -> Result<()> {
        self.db
            .execute("UPDATE chats SET hidden_at=NULL WHERE id=?", [chat_id])?;
        Ok(())
    }

    pub fn set_square_meta(
        &self,
        chat_id: &str,
        square_mid: Option<&str>,
        my_member_mid: Option<&str>,
    ) -> Result<()> {
        self.db.execute(
            "UPDATE chats SET square_mid=COALESCE(?, square_mid), my_member_mid=COALESCE(?, my_member_mid) WHERE id=?",
            params![square_mid, my_member_mid, chat_id],
        )?;
        Ok(())
    }

    pub fn my_member_mid(&self, chat_id: &str) -> Result<Option<String>> {
        Ok(self
            .db
            .query_row(
                "SELECT my_member_mid FROM chats WHERE id=?",
                [chat_id],
                |r| r.get::<_, Option<String>>(0),
            )
            .optional()?
            .flatten()
            .filter(|s| !s.is_empty()))
    }

    pub fn square_mid(&self, chat_id: &str) -> Result<Option<String>> {
        Ok(self
            .db
            .query_row(
                "SELECT square_mid FROM chats WHERE id=?",
                [chat_id],
                |r| r.get::<_, Option<String>>(0),
            )
            .optional()?
            .flatten()
            .filter(|s| !s.is_empty()))
    }

    pub fn upsert_thread(
        &self,
        thread_mid: &str,
        chat_id: &str,
        root_message_id: &str,
        total_count: Option<i64>,
    ) -> Result<()> {
        let count = total_count.unwrap_or(0).max(0);
        self.db.execute(
            "INSERT INTO threads (thread_mid, chat_id, root_message_id, total_count) VALUES (?,?,?,?)
             ON CONFLICT(thread_mid) DO UPDATE SET
               chat_id=CASE WHEN excluded.chat_id='' THEN threads.chat_id ELSE excluded.chat_id END,
               root_message_id=CASE WHEN excluded.root_message_id='' THEN threads.root_message_id ELSE excluded.root_message_id END,
               total_count=MAX(threads.total_count, excluded.total_count)",
            params![thread_mid, chat_id, root_message_id, count],
        )?;
        let effective_root: String = if !root_message_id.is_empty() {
            root_message_id.to_string()
        } else {
            self.db
                .query_row(
                    "SELECT root_message_id FROM threads WHERE thread_mid=?",
                    [thread_mid],
                    |r| r.get::<_, String>(0),
                )
                .optional()?
                .unwrap_or_default()
        };
        if !effective_root.is_empty() {
            self.db.execute(
                "UPDATE messages SET thread_mid=?, thread_count=MAX(thread_count, ?) WHERE id=?",
                params![thread_mid, count, effective_root],
            )?;
        }
        Ok(())
    }

    pub fn thread_message_count(&self, thread_mid: &str) -> Result<i64> {
        Ok(self.db.query_row(
            "SELECT COUNT(*) FROM messages WHERE chat_id=? AND unsent=0",
            [thread_mid],
            |r| r.get(0),
        )?)
    }

    pub fn thread_parent(&self, thread_mid: &str) -> Result<Option<(String, String)>> {
        Ok(self
            .db
            .query_row(
                "SELECT chat_id, root_message_id FROM threads WHERE thread_mid=?",
                [thread_mid],
                |r| Ok((r.get(0)?, r.get(1)?)),
            )
            .optional()?)
    }

    pub fn bump_thread_count(&self, thread_mid: &str, total: Option<i64>) -> Result<Option<String>> {
        let row: Option<(String, String, i64)> = self
            .db
            .query_row(
                "SELECT chat_id, root_message_id, total_count FROM threads WHERE thread_mid=?",
                [thread_mid],
                |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
            )
            .optional()?;
        let Some((chat_id, root_id, current)) = row else {
            return Ok(None);
        };
        let next = match total {
            Some(t) => current.max(t),
            None => current + 1,
        };
        self.db.execute(
            "UPDATE threads SET total_count=? WHERE thread_mid=?",
            params![next, thread_mid],
        )?;
        if !root_id.is_empty() {
            self.db.execute(
                "UPDATE messages SET thread_mid=?, thread_count=MAX(thread_count, ?) WHERE id=?",
                params![thread_mid, next, root_id],
            )?;
        }
        Ok(Some(chat_id))
    }

    /// Remove one message from this device only (LINE's "ลบ").
    pub fn delete_message(&self, message_id: &str) -> Result<Option<String>> {
        let chat: Option<String> = self
            .db
            .query_row(
                "SELECT chat_id FROM messages WHERE id=?",
                [message_id],
                |r| r.get(0),
            )
            .optional()?;
        self.db
            .execute("DELETE FROM message_search WHERE id=?", [message_id])?;
        self.db
            .execute("DELETE FROM reactions WHERE message_id=?", [message_id])?;
        self.db
            .execute("DELETE FROM bookmarks WHERE message_id=?", [message_id])?;
        // A Discord-style anchor at this message would leave a stuck unread chat.
        self.db
            .execute("UPDATE chats SET unread_from=NULL WHERE unread_from=?", [message_id])?;
        self.db
            .execute("DELETE FROM messages WHERE id=?", [message_id])?;
        Ok(chat)
    }

    /// Photos and videos, files, or messages with links, newest first.
    pub fn chat_media(&self, chat_id: &str, kind: &str) -> Result<Vec<Message>> {
        let filter = match kind {
            "media" => "content_type IN ('IMAGE','VIDEO')",
            "files" => "content_type='FILE'",
            _ => {
                "content_type='NONE' AND (body LIKE '%http://%' OR body LIKE '%https://%' OR body LIKE '%www.%')"
            }
        };
        let sql = format!(
            "SELECT {} FROM messages WHERE chat_id=? AND unsent=0 AND {filter} ORDER BY created DESC LIMIT 500",
            Self::MESSAGE_COLUMNS
        );
        let mut stmt = self.db.prepare(&sql)?;
        let rows = stmt.query_map([chat_id], Self::message_row)?;
        Ok(rows.collect::<rusqlite::Result<_>>()?)
    }

    pub fn delete_history(&self, chat_id: &str) -> Result<()> {
        // Remember how far it went, so a history sync can't bring it back.
        self.db.execute(
            "UPDATE chats SET removed_through=MAX(COALESCE(removed_through,0),
                COALESCE((SELECT MAX(CAST(id AS INTEGER)) FROM messages WHERE chat_id=?1 AND id GLOB '[0-9]*'),0))
             WHERE id=?1",
            [chat_id],
        )?;
        self.db.execute(
            "DELETE FROM message_search WHERE id IN (SELECT id FROM messages WHERE chat_id=?)",
            [chat_id],
        )?;
        self.db.execute(
            "DELETE FROM reactions WHERE message_id IN (SELECT id FROM messages WHERE chat_id=?)",
            [chat_id],
        )?;
        self.db
            .execute("DELETE FROM bookmarks WHERE chat_id=?", [chat_id])?;
        self.db.execute(
            "UPDATE chats SET unread_from=NULL, preview='' WHERE id=?",
            [chat_id],
        )?;
        self.db
            .execute("DELETE FROM messages WHERE chat_id=?", [chat_id])?;
        Ok(())
    }

    /// Delete a chat's messages up to and including `message_id`, as LINE's
    /// `lastRemovedMessageId` says another device did, and keep them out of
    /// later syncs. Returns whether anything was deleted.
    pub fn remove_history_through(&self, chat_id: &str, message_id: i64) -> Result<bool> {
        let current: Option<i64> = self
            .db
            .query_row("SELECT removed_through FROM chats WHERE id=?", [chat_id], |r| r.get(0))
            .optional()?
            .flatten();
        if current.is_some_and(|c| c >= message_id) {
            return Ok(false);
        }
        let older = "SELECT id FROM messages WHERE chat_id=?1 AND id GLOB '[0-9]*' AND CAST(id AS INTEGER)<=?2";
        let p = params![chat_id, message_id];
        self.db
            .execute(&format!("DELETE FROM message_search WHERE id IN ({older})"), p)?;
        self.db
            .execute(&format!("DELETE FROM reactions WHERE message_id IN ({older})"), p)?;
        self.db.execute(
            &format!("DELETE FROM bookmarks WHERE chat_id=?1 AND message_id IN ({older})"),
            p,
        )?;
        self.db.execute(
            &format!(
                "UPDATE chats SET unread_from=NULL WHERE id=?1 AND unread_from IN ({older})"
            ),
            p,
        )?;
        let gone = self.db.execute(
            "DELETE FROM messages WHERE chat_id=?1 AND id GLOB '[0-9]*' AND CAST(id AS INTEGER)<=?2",
            p,
        )?;
        self.db.execute(
            "UPDATE chats SET removed_through=?2 WHERE id=?1",
            p,
        )?;
        Ok(gone > 0)
    }

    pub fn set_request(&self, chat_id: &str, request: bool) -> Result<()> {
        self.db.execute(
            "UPDATE chats SET request=? WHERE id=?",
            params![request as i64, chat_id],
        )?;
        Ok(())
    }

    pub fn clear_preview(&self, chat_id: &str) -> Result<()> {
        self.db
            .execute("UPDATE chats SET preview='' WHERE id=?", [chat_id])?;
        Ok(())
    }

    pub fn set_unread(&self, chat_id: &str, unread: i64) -> Result<()> {
        self.db.execute(
            "UPDATE chats SET unread=? WHERE id=?",
            params![unread, chat_id],
        )?;
        Ok(())
    }

    /// LAAB's "mark as unread": a flag for the chat list only. Returns
    /// whether it changed.
    pub fn set_marked_unread(&self, chat_id: &str, marked: bool) -> Result<bool> {
        Ok(self.db.execute(
            "UPDATE chats SET marked_unread=? WHERE id=? AND marked_unread<>?",
            params![marked as i64, chat_id, marked as i64],
        )? > 0)
    }

    /// Discord-style unread from a message. `None` clears it. Returns whether
    /// it changed. Not sent to LINE.
    pub fn set_unread_from(&self, chat_id: &str, message_id: Option<&str>) -> Result<bool> {
        let current: Option<Option<String>> = self
            .db
            .query_row(
                "SELECT unread_from FROM chats WHERE id=?",
                [chat_id],
                |r| r.get(0),
            )
            .optional()?;
        let Some(current) = current else {
            return Ok(false);
        };
        if current.as_deref() == message_id {
            return Ok(false);
        }
        self.db.execute(
            "UPDATE chats SET unread_from=? WHERE id=?",
            params![message_id, chat_id],
        )?;
        Ok(true)
    }

    pub fn set_muted(&self, chat_id: &str, muted: bool) -> Result<()> {
        self.db.execute(
            "UPDATE chats SET muted=? WHERE id=?",
            params![muted as i64, chat_id],
        )?;
        Ok(())
    }

    pub fn set_avatar(&self, chat_id: &str, path: &str) -> Result<()> {
        self.db.execute(
            "UPDATE chats SET avatar=? WHERE id=?",
            params![path, chat_id],
        )?;
        Ok(())
    }

    // ---------------------------------------------------------------- people

    pub fn upsert_members(&mut self, chat_id: &str, members: &[ChatMember]) -> Result<()> {
        let tx = self.db.transaction()?;
        tx.execute("DELETE FROM members WHERE chat_id=?", [chat_id])?;
        for m in members.iter().filter(|m| !m.all) {
            tx.execute(
                "INSERT OR REPLACE INTO members(chat_id,mid,name,picture,invited) VALUES (?,?,?,?,?)",
                params![chat_id, m.mid, m.name, m.picture, m.invited as i64],
            )?;
        }
        tx.commit()?;
        Ok(())
    }

    /// A group's members, without the people only invited.
    pub fn members(&self, chat_id: &str) -> Result<Vec<ChatMember>> {
        self.members_where(chat_id, false)
    }

    /// The people invited to a group who have not joined yet.
    pub fn invitees(&self, chat_id: &str) -> Result<Vec<ChatMember>> {
        self.members_where(chat_id, true)
    }

    fn members_where(&self, chat_id: &str, invited: bool) -> Result<Vec<ChatMember>> {
        let mut stmt = self.db.prepare(
            "SELECT m.mid, COALESCE(NULLIF(m.name,''), u.name, m.mid), COALESCE(m.picture, u.picture), m.invited
             FROM members m LEFT JOIN users u ON u.mid=m.mid WHERE m.chat_id=? AND m.invited=?",
        )?;
        let rows = stmt.query_map(params![chat_id, invited as i64], |r| {
            Ok(ChatMember {
                mid: r.get(0)?,
                name: r.get(1)?,
                picture: r.get(2)?,
                all: false,
                invited: r.get::<_, i64>(3)? != 0,
            })
        })?;
        Ok(rows.collect::<rusqlite::Result<_>>()?)
    }

    pub fn upsert_users(
        &mut self,
        users: &[(String, String, Option<String>, Option<String>)],
    ) -> Result<()> {
        let tx = self.db.transaction()?;
        for (mid, name, picture, kind) in users {
            tx.execute(
                "INSERT INTO users(mid,name,picture,kind) VALUES (?,?,?,?) ON CONFLICT(mid) DO UPDATE SET
                 name=CASE WHEN excluded.name='' THEN users.name ELSE excluded.name END,
                 picture=COALESCE(excluded.picture, users.picture), kind=COALESCE(excluded.kind, users.kind)",
                params![mid, name, picture, kind],
            )?;
        }
        tx.commit()?;
        Ok(())
    }

    /// Mark exactly these mids as the account's friends.
    pub fn set_friends(&mut self, mids: &[String]) -> Result<()> {
        let tx = self.db.transaction()?;
        tx.execute("UPDATE users SET friend=0 WHERE friend IS NOT NULL", [])?;
        for mid in mids {
            tx.execute("UPDATE users SET friend=1 WHERE mid=?", [mid])?;
        }
        tx.commit()?;
        Ok(())
    }

    /// Looks up a single user/friend by `mid`.
    pub fn user(&self, mid: &str) -> Result<Option<Friend>> {
        self.db
            .query_row(
                "SELECT mid,name,picture,COALESCE(kind,'dm') FROM users WHERE mid=?",
                [mid],
                |r| {
                    Ok(Friend {
                        mid: r.get(0)?,
                        name: r.get(1)?,
                        picture: r.get(2)?,
                        kind: r.get(3)?,
                    })
                },
            )
            .optional()
            .map_err(Into::into)
    }

    /// Friends and official accounts the user added, by name.
    pub fn friends(&self) -> Result<Vec<Friend>> {
        let mut stmt = self.db.prepare(
            "SELECT mid,name,picture,COALESCE(kind,'dm') FROM users WHERE friend=1 AND name<>'' ORDER BY name",
        )?;
        let rows = stmt.query_map([], |r| {
            Ok(Friend {
                mid: r.get(0)?,
                name: r.get(1)?,
                picture: r.get(2)?,
                kind: r.get(3)?,
            })
        })?;
        Ok(rows.collect::<rusqlite::Result<_>>()?)
    }

    /// mid → (display name, avatar path) for everyone we know.
    pub fn people(&self) -> Result<HashMap<String, (String, Option<String>)>> {
        let mut out = HashMap::new();
        let mut stmt = self.db.prepare("SELECT mid,name,picture FROM users")?;
        for row in stmt.query_map([], |r| {
            Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)?, r.get(2)?))
        })? {
            let (mid, name, pic) = row?;
            out.insert(mid, (name, pic));
        }
        // 1:1 chat rows hold the friend's name and avatar too.
        let mut stmt = self
            .db
            .prepare("SELECT id,name,avatar FROM chats WHERE id LIKE 'u%'")?;
        for row in stmt.query_map([], |r| {
            Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)?, r.get(2)?))
        })? {
            let (mid, name, pic) = row?;
            out.entry(mid.clone()).or_insert((name, pic));
        }
        Ok(out)
    }

    // ---------------------------------------------------------------- messages

    fn preferred_file_name(
        &self,
        incoming: Option<&str>,
        message_id: &str,
    ) -> Result<Option<String>> {
        if !is_placeholder_file_name(incoming) {
            return Ok(incoming.map(str::to_string));
        }
        let stored: Option<String> = self
            .db
            .query_row(
                "SELECT file_name FROM messages WHERE id=?",
                [message_id],
                |r| r.get(0),
            )
            .optional()?
            .flatten();
        Ok(if is_placeholder_file_name(stored.as_deref()) {
            incoming.map(str::to_string)
        } else {
            stored
        })
    }

    pub fn upsert_messages(&mut self, messages: &[Message]) -> Result<()> {
        // Messages deleted from the chat's history stay deleted.
        let mut removed: HashMap<&str, Option<i64>> = HashMap::new();
        for m in messages {
            if !removed.contains_key(m.chat_id.as_str()) {
                let through: Option<i64> = self
                    .db
                    .query_row(
                        "SELECT removed_through FROM chats WHERE id=?",
                        [&m.chat_id],
                        |r| r.get(0),
                    )
                    .optional()?
                    .flatten();
                removed.insert(&m.chat_id, through);
            }
        }
        let kept: Vec<Message> = messages
            .iter()
            .filter(|m| {
                let through = removed.get(m.chat_id.as_str()).copied().flatten();
                !matches!((through, m.id.parse::<i64>()), (Some(t), Ok(id)) if id <= t)
            })
            .cloned()
            .collect();
        let messages = kept.as_slice();
        let names: Vec<Option<String>> = messages
            .iter()
            .map(|m| self.preferred_file_name(m.file_name.as_deref(), &m.id))
            .collect::<Result<_>>()?;
        let tx = self.db.transaction()?;
        for (m, file_name) in messages.iter().zip(names) {
            let mentions = if m.mentions.is_empty() {
                None
            } else {
                Some(serde_json::to_string(&m.mentions)?)
            };
            let metadata = if m.metadata.is_empty() {
                None
            } else {
                Some(serde_json::to_string(&m.metadata)?)
            };
            tx.execute(
                "INSERT INTO messages(id,chat_id,body,file_name,file_path,image_path,content_type,created,mine,sender_id,sticker_id,mentions,
                    sticker_package,sticker_version,metadata,raw,reply_to,unsent,edited,file_size,duration_ms,undecrypted,thread_mid,thread_count)
                 VALUES (?,?,?,?,?,?,?,?,?,?,?,?,?,?,?,?,?,?,?,?,?,?,?,?)
                 ON CONFLICT(id) DO UPDATE SET chat_id=excluded.chat_id,
                    -- A copy that failed to decrypt never blanks text decrypted before.
                    body=CASE WHEN excluded.undecrypted=1 AND messages.undecrypted=0 THEN messages.body ELSE excluded.body END,
                    undecrypted=CASE WHEN excluded.undecrypted=1 AND messages.undecrypted=0 THEN 0 ELSE excluded.undecrypted END,
                    file_name=COALESCE(excluded.file_name,messages.file_name), file_path=COALESCE(excluded.file_path,messages.file_path),
                    image_path=COALESCE(excluded.image_path,messages.image_path), content_type=excluded.content_type, created=excluded.created,
                    mine=excluded.mine, sender_id=COALESCE(excluded.sender_id,messages.sender_id), sticker_id=COALESCE(excluded.sticker_id,messages.sticker_id),
                    mentions=COALESCE(excluded.mentions,messages.mentions), sticker_package=COALESCE(excluded.sticker_package,messages.sticker_package),
                    sticker_version=COALESCE(excluded.sticker_version,messages.sticker_version), metadata=COALESCE(excluded.metadata,messages.metadata),
                    raw=COALESCE(excluded.raw,messages.raw), reply_to=COALESCE(excluded.reply_to,messages.reply_to),
                    unsent=MAX(excluded.unsent,messages.unsent), edited=MAX(excluded.edited,messages.edited),
                    file_size=COALESCE(excluded.file_size,messages.file_size), duration_ms=COALESCE(excluded.duration_ms,messages.duration_ms),
                    thread_mid=COALESCE(excluded.thread_mid,messages.thread_mid),
                    thread_count=MAX(messages.thread_count,excluded.thread_count)",
                params![
                    m.id, m.chat_id, m.text, file_name, m.file_path, m.image_path, m.content_type, m.created_time, m.mine as i64,
                    m.sender_id, m.sticker_id, mentions, m.sticker_package, m.sticker_version, metadata, m.raw, m.reply_to,
                    m.unsent, m.edited as i64, m.file_size, m.duration_ms, m.undecrypted as i64, m.thread_mid, m.thread_count
                ],
            )?;
            // Once unsent, a stale history copy must never bring the text back.
            tx.execute(
                "UPDATE messages SET body='', file_name=NULL, file_path=NULL, image_path=NULL, mentions=NULL WHERE id=? AND unsent>0",
                [&m.id],
            )?;
            tx.execute("DELETE FROM message_search WHERE id=?", [&m.id])?;
            // Personal bookmarks keep a copy of the text — drop it with the message.
            if m.unsent > 0 {
                tx.execute("DELETE FROM bookmarks WHERE message_id=?", [&m.id])?;
                tx.execute("UPDATE chats SET unread_from=NULL WHERE unread_from=?", [&m.id])?;
            } else {
                // The stored body: an undecrypted copy keeps the text read before.
                tx.execute(
                    "INSERT INTO message_search(id, body, file_name) SELECT id, body, ? FROM messages WHERE id=?",
                    params![file_name.clone().unwrap_or_default(), m.id],
                )?;
                // Bookmark text is a snapshot; refresh it when the message is edited.
                if m.edited {
                    tx.execute(
                        "UPDATE bookmarks SET text=? WHERE message_id=?",
                        params![m.text, m.id],
                    )?;
                }
            }
        }
        tx.commit()?;
        Ok(())
    }

    pub fn contains_message(&self, id: &str) -> Result<bool> {
        Ok(self
            .db
            .query_row(
                "SELECT 1 FROM messages WHERE id=? LIMIT 1",
                [id],
                |_| Ok(()),
            )
            .optional()?
            .is_some())
    }

    const MESSAGE_COLUMNS: &'static str = "id,chat_id,body,file_name,file_path,image_path,content_type,created,mine,sender_id,sticker_id,mentions,
        sticker_package,sticker_version,metadata,reply_to,unsent,edited,file_size,duration_ms,undecrypted,thread_mid,thread_count";

    fn message_row(r: &rusqlite::Row<'_>) -> rusqlite::Result<Message> {
        let mentions: Option<String> = r.get(11)?;
        let metadata: Option<String> = r.get(14)?;
        Ok(Message {
            id: r.get(0)?,
            chat_id: r.get(1)?,
            text: r.get(2)?,
            file_name: r.get(3)?,
            file_path: r.get(4)?,
            image_path: r.get(5)?,
            content_type: r.get(6)?,
            created_time: r.get(7)?,
            mine: r.get::<_, i64>(8)? != 0,
            sender_id: r.get(9)?,
            sticker_id: r.get(10)?,
            mentions: mentions
                .and_then(|s| serde_json::from_str::<Vec<MentionSpan>>(&s).ok())
                .unwrap_or_default()
                .into_iter()
                .filter(|m| m.start >= 0 && m.end > m.start)
                .collect(),
            sticker_package: r.get(12)?,
            sticker_version: r.get(13)?,
            metadata: metadata
                .and_then(|s| serde_json::from_str(&s).ok())
                .unwrap_or_default(),
            reply_to: r.get(15)?,
            unsent: r.get(16)?,
            edited: r.get::<_, i64>(17)? != 0,
            file_size: r.get(18)?,
            duration_ms: r.get(19)?,
            undecrypted: r.get::<_, i64>(20)? != 0,
            thread_mid: r.get(21)?,
            thread_count: r.get(22)?,
            ..Default::default()
        })
    }

    /// The `(deliveredTime, messageId)` of a chat's oldest stored LINE message:
    /// where the next page of older history starts. Local ids are skipped.
    pub fn oldest_cursor(&self, chat_id: &str) -> Result<Option<(i64, i64)>> {
        let mut stmt = self.db.prepare(
            "SELECT id, created, raw FROM messages WHERE chat_id=? ORDER BY created LIMIT 20",
        )?;
        let rows = stmt.query_map([chat_id], |r| {
            Ok((
                r.get::<_, String>(0)?,
                r.get::<_, f64>(1)?,
                r.get::<_, Option<String>>(2)?,
            ))
        })?;
        for row in rows {
            let (id, created, raw) = row?;
            let Ok(id) = id.parse::<i64>() else { continue };
            let delivered = raw
                .and_then(|r| serde_json::from_str::<serde_json::Value>(&r).ok())
                .and_then(|v| {
                    let d = &v["deliveredTime"];
                    d.as_i64()
                        .or_else(|| d.as_str().and_then(|s| s.parse().ok()))
                })
                .unwrap_or(created as i64);
            return Ok(Some((delivered, id)));
        }
        Ok(None)
    }

    /// The first of a chat's `unread` newest messages from others, where LINE
    /// opens an unread chat and draws its unread mark (`lq1/x.java`). When
    /// fewer are stored, the oldest of those.
    pub fn first_unread(&self, chat_id: &str, unread: i64) -> Result<Option<String>> {
        if unread <= 0 {
            return Ok(None);
        }
        Ok(self.db.query_row(
            "SELECT id FROM (SELECT id, created FROM messages WHERE chat_id=? AND mine=0 AND unsent=0
                 ORDER BY created DESC LIMIT ?) ORDER BY created ASC LIMIT 1",
            params![chat_id, unread],
            |r| r.get(0),
        ).optional()?)
    }

    /// The newest `limit` messages of a chat, oldest first.
    pub fn messages(&self, chat_id: &str, limit: usize) -> Result<Vec<Message>> {
        let sql = format!(
            "SELECT * FROM (SELECT {} FROM messages WHERE chat_id=? ORDER BY created DESC LIMIT ?) ORDER BY created",
            Self::MESSAGE_COLUMNS
        );
        let mut stmt = self.db.prepare(&sql)?;
        let mut list: Vec<Message> = stmt
            .query_map(params![chat_id, limit as i64], Self::message_row)?
            .collect::<rusqlite::Result<_>>()?;
        self.attach_reactions(&mut list)?;
        Ok(list)
    }

    /// The `limit` messages of a chat sent before `before` (ms), oldest first.
    pub fn messages_before(&self, chat_id: &str, before: f64, limit: usize) -> Result<Vec<Message>> {
        let sql = format!(
            "SELECT * FROM (SELECT {} FROM messages WHERE chat_id=? AND created<? ORDER BY created DESC LIMIT ?) ORDER BY created",
            Self::MESSAGE_COLUMNS
        );
        let mut stmt = self.db.prepare(&sql)?;
        let mut list: Vec<Message> = stmt
            .query_map(params![chat_id, before, limit as i64], Self::message_row)?
            .collect::<rusqlite::Result<_>>()?;
        self.attach_reactions(&mut list)?;
        Ok(list)
    }

    pub fn message(&self, id: &str) -> Result<Option<Message>> {
        let sql = format!("SELECT {} FROM messages WHERE id=?", Self::MESSAGE_COLUMNS);
        let mut list: Vec<Message> = self
            .db
            .prepare(&sql)?
            .query_map([id], Self::message_row)?
            .collect::<rusqlite::Result<_>>()?;
        self.attach_reactions(&mut list)?;
        Ok(list.pop())
    }

    /// How many stored messages LAAB could not decrypt.
    pub fn undecrypted_count(&self) -> Result<i64> {
        Ok(self.db.query_row(
            "SELECT count(*) FROM messages WHERE undecrypted=1 AND unsent=0",
            [],
            |r| r.get(0),
        )?)
    }

    /// `(id, chat_id, raw)` of messages that could not be decrypted, newest
    /// first: in `chat_id`, or in every chat.
    pub fn undecrypted_messages(
        &self,
        chat_id: Option<&str>,
        limit: usize,
    ) -> Result<Vec<(String, String, String)>> {
        let mut stmt = self.db.prepare(
            "SELECT id, chat_id, raw FROM messages
             WHERE undecrypted=1 AND raw IS NOT NULL AND unsent=0 AND (?1 IS NULL OR chat_id=?1)
             ORDER BY created DESC LIMIT ?2",
        )?;
        let rows = stmt.query_map(params![chat_id, limit as i64], |r| {
            Ok((r.get(0)?, r.get(1)?, r.get(2)?))
        })?;
        Ok(rows.collect::<rusqlite::Result<_>>()?)
    }

    pub fn raw_message(&self, id: &str) -> Result<Option<String>> {
        Ok(self
            .db
            .query_row("SELECT raw FROM messages WHERE id=?", [id], |r| r.get(0))
            .optional()?
            .flatten())
    }

    fn attach_reactions(&self, list: &mut [Message]) -> Result<()> {
        if list.is_empty() {
            return Ok(());
        }
        let mut stmt = self
            .db
            .prepare("SELECT user_mid, type FROM reactions WHERE message_id=? ORDER BY user_mid")?;
        for m in list.iter_mut() {
            m.reactions = stmt
                .query_map([&m.id], |r| {
                    Ok(Reaction {
                        user_id: r.get(0)?,
                        reaction: r.get(1)?,
                    })
                })?
                .collect::<rusqlite::Result<_>>()?;
        }
        Ok(())
    }

    /// Returns the chat id and any cached media paths, or `None` for an
    /// unknown message.
    pub fn mark_unsent(&self, message_id: &str) -> Result<Option<(String, Vec<String>)>> {
        let row: Option<(String, Option<String>, Option<String>)> = self
            .db
            .query_row(
                "SELECT chat_id, file_path, image_path FROM messages WHERE id=?",
                [message_id],
                |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
            )
            .optional()?;
        let Some((chat, file, image)) = row else {
            return Ok(None);
        };
        self.db.execute(
            "UPDATE messages SET unsent=MAX(unsent,1), body='', file_name=NULL, file_path=NULL, image_path=NULL, mentions=NULL WHERE id=?",
            [message_id],
        )?;
        self.db
            .execute("DELETE FROM message_search WHERE id=?", [message_id])?;
        self.db
            .execute("DELETE FROM reactions WHERE message_id=?", [message_id])?;
        self.db
            .execute("DELETE FROM bookmarks WHERE message_id=?", [message_id])?;
        self.db
            .execute("UPDATE chats SET unread_from=NULL WHERE unread_from=?", [message_id])?;
        Ok(Some((chat, [file, image].into_iter().flatten().collect())))
    }

    pub fn synced(&self) -> Result<HashMap<String, f64>> {
        let mut stmt = self
            .db
            .prepare("SELECT id, synced FROM chats WHERE synced IS NOT NULL")?;
        let rows = stmt.query_map([], |r| Ok((r.get::<_, String>(0)?, r.get::<_, f64>(1)?)))?;
        Ok(rows.collect::<rusqlite::Result<_>>()?)
    }

    pub fn mark_synced(&self, chat_id: &str, activity: f64) -> Result<()> {
        self.db.execute(
            "UPDATE chats SET synced=? WHERE id=?",
            params![activity, chat_id],
        )?;
        Ok(())
    }

    pub fn set_reaction(
        &self,
        message_id: &str,
        user_id: &str,
        reaction: Option<&str>,
    ) -> Result<Option<String>> {
        match reaction {
            Some(r) => self.db.execute(
                "INSERT INTO reactions(message_id,user_mid,type) VALUES (?,?,?) ON CONFLICT(message_id,user_mid) DO UPDATE SET type=excluded.type",
                params![message_id, user_id, r],
            )?,
            None => self.db.execute("DELETE FROM reactions WHERE message_id=? AND user_mid=?", params![message_id, user_id])?,
        };
        Ok(self
            .db
            .query_row(
                "SELECT chat_id FROM messages WHERE id=?",
                [message_id],
                |r| r.get(0),
            )
            .optional()?)
    }

    pub fn replace_reactions(&mut self, message_id: &str, reactions: &[Reaction]) -> Result<()> {
        let tx = self.db.transaction()?;
        tx.execute("DELETE FROM reactions WHERE message_id=?", [message_id])?;
        for r in reactions {
            tx.execute(
                "INSERT OR REPLACE INTO reactions(message_id,user_mid,type) VALUES (?,?,?)",
                params![message_id, r.user_id, r.reaction],
            )?;
        }
        tx.commit()?;
        Ok(())
    }

    /// Files stored without a name, with their raw message: E2EE files
    /// synced before LAAB read names from the encrypted payload.
    pub fn unnamed_files(&self) -> Result<Vec<(String, String, String)>> {
        let mut stmt = self.db.prepare(
            "SELECT id, chat_id, raw FROM messages WHERE content_type='FILE' AND file_name IS NULL AND unsent=0 AND raw IS NOT NULL",
        )?;
        let rows = stmt
            .query_map([], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)))?
            .collect::<rusqlite::Result<_>>()?;
        Ok(rows)
    }

    pub fn set_file_name(&self, message_id: &str, name: &str) -> Result<()> {
        self.db.execute(
            "UPDATE messages SET file_name=? WHERE id=? AND file_name IS NULL",
            params![name, message_id],
        )?;
        Ok(())
    }

    pub fn update_media(
        &self,
        message_id: &str,
        image_path: Option<&str>,
        file_path: Option<&str>,
    ) -> Result<()> {
        self.db.execute(
            "UPDATE messages SET image_path=COALESCE(?,image_path), file_path=COALESCE(?,file_path) WHERE id=?",
            params![image_path, file_path, message_id],
        )?;
        Ok(())
    }

    /// Records a completed file download. Placeholder names such as "[File]"
    /// do not replace a real filename.
    pub fn remember_download(
        &self,
        message_id: &str,
        path: &str,
        file_name: Option<&str>,
    ) -> Result<()> {
        let name = self.preferred_file_name(file_name, message_id)?;
        self.db.execute(
            "UPDATE messages SET file_path=?, file_name=COALESCE(?, file_name) WHERE id=?",
            params![path, name, message_id],
        )?;
        let body: String = self
            .db
            .query_row("SELECT body FROM messages WHERE id=?", [message_id], |r| {
                r.get(0)
            })
            .optional()?
            .unwrap_or_default();
        self.db
            .execute("DELETE FROM message_search WHERE id=?", [message_id])?;
        self.db.execute(
            "INSERT INTO message_search(id, body, file_name) VALUES (?,?,?)",
            params![message_id, body, name.unwrap_or_default()],
        )?;
        Ok(())
    }

    // ---------------------------------------------------------------- reads

    pub fn reads(&self, chat_id: &str) -> Result<HashMap<String, String>> {
        let mut stmt = self
            .db
            .prepare("SELECT user_id, message_id FROM reads WHERE chat_id=?")?;
        let rows = stmt.query_map([chat_id], |r| {
            Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)?))
        })?;
        Ok(rows.collect::<rusqlite::Result<_>>()?)
    }

    pub fn set_read(&self, chat_id: &str, user_id: &str, message_id: &str) -> Result<()> {
        self.db.execute(
            "INSERT INTO reads (chat_id, user_id, message_id) VALUES (?,?,?) ON CONFLICT(chat_id, user_id) DO UPDATE SET message_id=excluded.message_id",
            [chat_id, user_id, message_id],
        )?;
        Ok(())
    }

    // ---------------------------------------------------------------- drafts

    pub fn draft(&self, chat_id: &str) -> Result<Option<Draft>> {
        let row: Option<(String, Option<String>)> = self
            .db
            .query_row(
                "SELECT body, mentions FROM drafts WHERE chat_id=?",
                [chat_id],
                |r| Ok((r.get(0)?, r.get(1)?)),
            )
            .optional()?;
        Ok(row.map(|(text, mentions)| Draft {
            text,
            mentions: mentions
                .and_then(|m| serde_json::from_str(&m).ok())
                .unwrap_or_default(),
        }))
    }

    pub fn set_draft(&self, chat_id: &str, draft: &Draft) -> Result<()> {
        if draft.text.is_empty() {
            self.db
                .execute("DELETE FROM drafts WHERE chat_id=?", [chat_id])?;
        } else {
            self.db.execute(
                "INSERT INTO drafts(chat_id,body,mentions) VALUES (?,?,?) ON CONFLICT(chat_id) DO UPDATE SET body=excluded.body, mentions=excluded.mentions",
                params![chat_id, draft.text, serde_json::to_string(&draft.mentions)?],
            )?;
        }
        Ok(())
    }

    // ---------------------------------------------------------------- bookmarks

    /// Newest first. `chat_id` None lists every bookmark.
    pub fn bookmarks(&self, chat_id: Option<&str>) -> Result<Vec<Bookmark>> {
        let map = |r: &rusqlite::Row<'_>| {
            Ok(Bookmark {
                chat_id: r.get(0)?,
                message_id: r.get(1)?,
                text: r.get(2)?,
                created_at: r.get(3)?,
            })
        };
        Ok(match chat_id {
            Some(chat) => {
                let mut stmt = self.db.prepare(
                    "SELECT chat_id, message_id, text, created_at FROM bookmarks WHERE chat_id=? ORDER BY created_at DESC",
                )?;
                stmt.query_map([chat], map)?.filter_map(|r| r.ok()).collect()
            }
            None => {
                let mut stmt = self.db.prepare(
                    "SELECT chat_id, message_id, text, created_at FROM bookmarks ORDER BY created_at DESC",
                )?;
                stmt.query_map([], map)?.filter_map(|r| r.ok()).collect()
            }
        })
    }

    /// Add or remove a personal bookmark. Returns whether the row exists after.
    pub fn set_bookmark(&self, chat_id: &str, message_id: &str, text: &str, bookmarked: bool) -> Result<bool> {
        if bookmarked {
            self.db.execute(
                "INSERT INTO bookmarks(chat_id, message_id, text, created_at) VALUES (?,?,?,?)
                 ON CONFLICT(chat_id, message_id) DO UPDATE SET text=excluded.text",
                params![chat_id, message_id, text, crate::now_ms()],
            )?;
            Ok(true)
        } else {
            self.db.execute(
                "DELETE FROM bookmarks WHERE chat_id=? AND message_id=?",
                params![chat_id, message_id],
            )?;
            Ok(false)
        }
    }

    // ---------------------------------------------------------------- folders

    pub fn workspaces(&self) -> Result<Vec<Workspace>> {
        let mut stmt = self
            .db
            .prepare("SELECT id,name,position FROM workspaces ORDER BY position")?;
        let rows = stmt.query_map([], |r| {
            Ok(Workspace {
                id: r.get(0)?,
                name: r.get(1)?,
                position: r.get(2)?,
            })
        })?;
        Ok(rows.collect::<rusqlite::Result<_>>()?)
    }

    pub fn add_workspace(&self, name: &str) -> Result<Workspace> {
        let position: i64 = self
            .db
            .query_row("SELECT COUNT(*) FROM workspaces", [], |r| r.get(0))?;
        let id = format!(
            "ws-{:x}",
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)?
                .as_nanos()
        );
        self.db.execute(
            "INSERT INTO workspaces (id,name,position) VALUES (?,?,?)",
            params![id, name, position],
        )?;
        Ok(Workspace {
            id,
            name: name.to_string(),
            position,
        })
    }

    pub fn pins(&self) -> Result<HashMap<String, Vec<String>>> {
        let mut out: HashMap<String, Vec<String>> = HashMap::new();
        let mut stmt = self
            .db
            .prepare("SELECT workspace_id, chat_id FROM pins ORDER BY position")?;
        for row in stmt.query_map([], |r| Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)?)))? {
            let (ws, chat) = row?;
            out.entry(ws).or_default().push(chat);
        }
        Ok(out)
    }

    pub fn set_pinned(&self, pinned: bool, chat_id: &str, workspace_id: &str) -> Result<()> {
        if pinned {
            self.db.execute(
                "INSERT OR IGNORE INTO pins VALUES (?,?,(SELECT COALESCE(MAX(position)+1,0) FROM pins WHERE workspace_id=?))",
                params![workspace_id, chat_id, workspace_id],
            )?;
        } else {
            self.db.execute(
                "DELETE FROM pins WHERE workspace_id=? AND chat_id=?",
                params![workspace_id, chat_id],
            )?;
        }
        Ok(())
    }

    /// A folder holding `chats`, the first of which leaves `from` (a drag
    /// out of another folder). Named later; the list shows the chats' names
    /// until then.
    pub fn create_folder(&mut self, name: &str, chats: &[String], from: Option<&str>) -> Result<Workspace> {
        let w = self.add_workspace(name)?;
        if let (Some(from), Some(first)) = (from, chats.first()) {
            self.move_to_folder(first, Some(from), None)?;
        }
        for chat in chats {
            self.set_pinned(true, chat, &w.id)?;
        }
        Ok(w)
    }

    /// Move a chat between folders; `None` is the plain list. A folder the
    /// move empties goes away, as in Discord.
    pub fn move_to_folder(&mut self, chat_id: &str, from: Option<&str>, to: Option<&str>) -> Result<()> {
        let tx = self.db.transaction()?;
        if let Some(from) = from.filter(|f| *f != "main") {
            tx.execute("DELETE FROM pins WHERE workspace_id=? AND chat_id=?", params![from, chat_id])?;
            let left: i64 = tx.query_row("SELECT COUNT(*) FROM pins WHERE workspace_id=?", [from], |r| r.get(0))?;
            if left == 0 && to != Some(from) {
                tx.execute("DELETE FROM workspaces WHERE id=?", [from])?;
            }
        }
        if let Some(to) = to {
            tx.execute(
                "INSERT OR IGNORE INTO pins VALUES (?,?,(SELECT COALESCE(MAX(position)+1,0) FROM pins WHERE workspace_id=?))",
                params![to, chat_id, to],
            )?;
        }
        tx.commit()?;
        Ok(())
    }

    pub fn rename_workspace(&self, id: &str, name: &str) -> Result<()> {
        self.db.execute("UPDATE workspaces SET name=? WHERE id=?", params![name, id])?;
        Ok(())
    }

    /// Delete a folder; its chats go back to the plain list. Pins stay.
    pub fn delete_workspace(&mut self, id: &str) -> Result<()> {
        if id == "main" {
            anyhow::bail!("pins are not a folder");
        }
        let tx = self.db.transaction()?;
        tx.execute("DELETE FROM pins WHERE workspace_id=?", [id])?;
        tx.execute("DELETE FROM workspaces WHERE id=?", [id])?;
        tx.commit()?;
        Ok(())
    }

    // ---------------------------------------------------------------- search

    pub fn search(&self, query: &str, kinds: &[SearchKind]) -> Result<Vec<SearchHit>> {
        let term = query.trim();
        let has = |k: SearchKind| kinds.contains(&k);
        let mut results = Vec::new();
        if term.is_empty() {
            // ⌘K with an empty field lists recent chats so a conversation can
            // be opened without typing.
            if has(SearchKind::Chat) {
                let mut stmt = self
                    .db
                    .prepare("SELECT id,name,preview FROM chats ORDER BY activity DESC LIMIT 30")?;
                for row in stmt.query_map([], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)))? {
                    let (chat_id, title, detail) = row?;
                    results.push(SearchHit {
                        kind: SearchKind::Chat,
                        chat_id,
                        message_id: None,
                        title,
                        detail,
                    });
                }
            }
            return Ok(results);
        }
        let like = format!(
            "%{}%",
            term.replace('\\', "\\\\")
                .replace('%', "\\%")
                .replace('_', "\\_")
        );
        if has(SearchKind::Chat) {
            let mut stmt = self.db.prepare(
                "SELECT id,name,preview FROM chats WHERE name LIKE ? ESCAPE '\\' ORDER BY activity DESC LIMIT 30",
            )?;
            for row in stmt.query_map([&like], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)))? {
                let (chat_id, title, detail) = row?;
                results.push(SearchHit {
                    kind: SearchKind::Chat,
                    chat_id,
                    message_id: None,
                    title,
                    detail,
                });
            }
        }
        if has(SearchKind::Chat) {
            // Friends we have no chat with yet, to start one.
            let mut stmt = self.db.prepare(
                "SELECT mid,name FROM users WHERE friend=1 AND name LIKE ? ESCAPE '\\'
                 AND mid NOT IN (SELECT id FROM chats) ORDER BY name LIMIT 30",
            )?;
            for row in stmt.query_map([&like], |r| Ok((r.get(0)?, r.get(1)?)))? {
                let (chat_id, title) = row?;
                results.push(SearchHit {
                    kind: SearchKind::Chat,
                    chat_id,
                    message_id: None,
                    title,
                    detail: String::new(),
                });
            }
        }
        if has(SearchKind::Message) || has(SearchKind::File) {
            // The trigram tokenizer needs at least three characters.
            let use_fts = term.chars().count() >= 3;
            let base = "SELECT m.id,m.chat_id,c.name,m.body,m.file_name,m.content_type";
            let (sql, values): (String, Vec<String>) = if use_fts {
                (
                    format!(
                        "{base} FROM message_search s JOIN messages m ON m.id=s.id LEFT JOIN chats c ON c.id=m.chat_id WHERE message_search MATCH ? AND m.unsent=0 ORDER BY m.created DESC LIMIT 80"
                    ),
                    vec![format!("\"{}\"", term.replace('"', "\"\""))],
                )
            } else {
                (
                    format!(
                        "{base} FROM messages m LEFT JOIN chats c ON c.id=m.chat_id WHERE (m.body LIKE ?1 ESCAPE '\\' OR m.file_name LIKE ?1 ESCAPE '\\') AND m.unsent=0 ORDER BY m.created DESC LIMIT 80"
                    ),
                    vec![like.clone()],
                )
            };
            let mut stmt = self.db.prepare(&sql)?;
            let rows = stmt.query_map(rusqlite::params_from_iter(values.iter()), |r| {
                Ok((
                    r.get::<_, String>(0)?,
                    r.get::<_, String>(1)?,
                    r.get::<_, Option<String>>(2)?,
                    r.get::<_, String>(3)?,
                    r.get::<_, Option<String>>(4)?,
                    r.get::<_, String>(5)?,
                ))
            })?;
            for row in rows {
                let (id, chat_id, name, body, file, ct) = row?;
                let kind = if ct == "FILE" {
                    SearchKind::File
                } else {
                    SearchKind::Message
                };
                if !has(kind) {
                    continue;
                }
                let name = name.unwrap_or_else(|| "แชท".into());
                let (title, detail) = match file {
                    Some(f) if kind == SearchKind::File => (f, name),
                    _ => (name, body),
                };
                results.push(SearchHit {
                    kind,
                    chat_id,
                    message_id: Some(id),
                    title,
                    detail,
                });
            }
        }
        Ok(results)
    }
}

/// A database file SQLite can read without a key.
fn is_plaintext(path: &Path) -> bool {
    use std::io::Read;
    let mut head = [0u8; 16];
    std::fs::File::open(path)
        .and_then(|mut f| f.read_exact(&mut head))
        .is_ok()
        && &head == b"SQLite format 3\0"
}

/// Rewrite an unencrypted database with `key`, then delete the plain copy.
fn encrypt_in_place(path: &Path, key: &str) -> Result<()> {
    let tmp = path.with_extension("sqlite.encrypting");
    let _ = std::fs::remove_file(&tmp);
    {
        let db = Connection::open(path)?;
        db.query_row("PRAGMA wal_checkpoint(TRUNCATE)", [], |_| Ok(()))?;
        db.execute(
            &format!("ATTACH DATABASE ?1 AS encrypted KEY \"x'{key}'\""),
            [tmp.to_string_lossy()],
        )?;
        db.query_row("SELECT sqlcipher_export('encrypted')", [], |_| Ok(()))?;
        db.execute("DETACH DATABASE encrypted", [])?;
    }
    crate::paths::replace_file(&tmp, path)?;
    for suffix in ["-wal", "-shm"] {
        let mut side = path.as_os_str().to_owned();
        side.push(suffix);
        let _ = std::fs::remove_file(side);
    }
    tracing::info!("encrypted {}", path.display());
    Ok(())
}

/// The database exists but the key does not open it.
pub fn is_wrong_key(e: &anyhow::Error) -> bool {
    e.downcast_ref::<rusqlite::Error>()
        .and_then(|e| e.sqlite_error_code())
        == Some(rusqlite::ErrorCode::NotADatabase)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn msg(id: &str, chat: &str, text: &str, created: f64) -> Message {
        Message {
            id: id.into(),
            chat_id: chat.into(),
            text: text.into(),
            content_type: "NONE".into(),
            created_time: created,
            ..Default::default()
        }
    }

    fn chat(id: &str, name: &str) -> Chat {
        Chat {
            id: id.into(),
            name: name.into(),
            kind: "dm".into(),
            ..Default::default()
        }
    }

    #[test]
    fn finds_thai_substrings_with_the_trigram_index() {
        let mut s = Store::memory().unwrap();
        s.upsert_chats(&[chat("u1", "กานดา")]).unwrap();
        s.upsert_messages(&[
            msg("1", "u1", "ส่งไฟล์สรุปประชุมให้แล้ว", 1.0),
            msg("2", "u1", "ok", 2.0),
        ])
        .unwrap();
        let hits = s.search("สรุปประชุม", &[SearchKind::Message]).unwrap();
        assert_eq!(hits.len(), 1);
        assert_eq!(hits[0].title, "กานดา");
        // Two characters fall back to LIKE.
        assert_eq!(s.search("ok", &[SearchKind::Message]).unwrap().len(), 1);
        // An empty query lists recent chats.
        assert_eq!(s.search("  ", &[SearchKind::Chat]).unwrap().len(), 1);
    }

    #[test]
    fn friends_come_from_the_friend_list_and_are_searchable() {
        let mut s = Store::memory().unwrap();
        let user = |mid: &str, name: &str| (mid.to_string(), name.to_string(), None, Some("dm".to_string()));
        s.upsert_users(&[user("u1", "Alice"), user("u2", "Bob"), user("u3", "Alina")])
            .unwrap();
        s.set_friends(&["u1".into(), "u3".into()]).unwrap();
        let names: Vec<String> = s.friends().unwrap().into_iter().map(|f| f.name).collect();
        assert_eq!(names, ["Alice", "Alina"]);
        // A friend with a chat row is found as that chat, once.
        s.upsert_chats(&[chat("u1", "Alice")]).unwrap();
        let hits = s.search("Ali", &[SearchKind::Chat]).unwrap();
        let ids: Vec<&str> = hits.iter().map(|h| h.chat_id.as_str()).collect();
        assert_eq!(ids, ["u1", "u3"]);
        // Unfriended (or blocked) people drop out.
        s.set_friends(&["u3".into()]).unwrap();
        assert_eq!(s.friends().unwrap().len(), 1);
    }

    #[test]
    fn invitations_are_kept_apart() {
        let mut s = Store::memory().unwrap();
        let mut c = chat("c1", "Team");
        c.kind = "group".into();
        c.invited = true;
        s.upsert_chats(&[c.clone()]).unwrap();
        assert!(s.chat("c1").unwrap().unwrap().invited);
        c.invited = false;
        s.upsert_chats(&[c]).unwrap();
        assert!(!s.chat("c1").unwrap().unwrap().invited);
        let m = |mid: &str, invited: bool| ChatMember {
            mid: mid.into(),
            name: mid.into(),
            invited,
            ..Default::default()
        };
        s.upsert_members("c1", &[m("u1", false), m("u2", true)]).unwrap();
        let mids = |v: Vec<ChatMember>| v.into_iter().map(|m| m.mid).collect::<Vec<_>>();
        assert_eq!(mids(s.members("c1").unwrap()), ["u1"]);
        assert_eq!(mids(s.invitees("c1").unwrap()), ["u2"]);
    }

    #[test]
    fn history_deleted_elsewhere_stays_deleted() {
        let mut s = Store::memory().unwrap();
        s.upsert_chats(&[chat("u1", "A")]).unwrap();
        s.upsert_messages(&[
            msg("100", "u1", "old", 1.0),
            msg("9007199254740993", "u1", "big", 2.0),
            msg("local-1", "u1", "pending", 3.0),
        ])
        .unwrap();
        assert!(s.remove_history_through("u1", 9007199254740993).unwrap());
        let left: Vec<String> = s.messages("u1", 10).unwrap().into_iter().map(|m| m.id).collect();
        assert_eq!(left, ["local-1"]);
        assert!(!s.remove_history_through("u1", 50).unwrap());
        // A history sync can't bring them back; newer ones still arrive.
        s.upsert_messages(&[msg("100", "u1", "old", 1.0), msg("9007199254740994", "u1", "new", 4.0)])
            .unwrap();
        assert_eq!(s.messages("u1", 10).unwrap().len(), 2);
        // Deleting the whole history here remembers how far it went.
        s.upsert_chats(&[chat("u2", "B")]).unwrap();
        s.upsert_messages(&[msg("7", "u2", "x", 1.0)]).unwrap();
        s.delete_history("u2").unwrap();
        s.upsert_messages(&[msg("7", "u2", "x", 1.0)]).unwrap();
        assert!(s.messages("u2", 10).unwrap().is_empty());
    }

    #[test]
    fn older_history_starts_at_the_oldest_line_message() {
        let mut s = Store::memory().unwrap();
        assert_eq!(s.oldest_cursor("u1").unwrap(), None);
        let mut old = msg("9007199254740993", "u1", "first", 5.0);
        old.raw = Some(r#"{"deliveredTime": 7}"#.into());
        s.upsert_messages(&[
            msg("local-1", "u1", "pending", 1.0),
            old,
            msg("200", "u1", "later", 9.0),
        ])
        .unwrap();
        // The local id is skipped; the 64-bit id stays exact.
        assert_eq!(
            s.oldest_cursor("u1").unwrap(),
            Some((7, 9_007_199_254_740_993))
        );
    }

    #[test]
    fn keeps_real_file_names_over_placeholders() {
        let mut s = Store::memory().unwrap();
        let mut m = msg("f", "u1", "", 1.0);
        m.content_type = "FILE".into();
        m.file_name = Some("report.pdf".into());
        s.upsert_messages(&[m.clone()]).unwrap();
        m.file_name = Some("[File]".into());
        s.upsert_messages(&[m]).unwrap();
        assert_eq!(
            s.message("f").unwrap().unwrap().file_name.as_deref(),
            Some("report.pdf")
        );
        assert_eq!(
            s.search("report", &[SearchKind::File]).unwrap()[0].title,
            "report.pdf"
        );
    }

    #[test]
    fn undecrypted_copies_are_kept_apart_and_never_blank_read_text() {
        let mut s = Store::memory().unwrap();
        let sealed = |id: &str| Message {
            undecrypted: true,
            raw: Some(r#"{"chunks":[]}"#.into()),
            ..msg(id, "u1", "", 1.0)
        };
        s.upsert_messages(&[sealed("1"), msg("2", "u1", "read before", 2.0)])
            .unwrap();
        let pending = s.undecrypted_messages(None, 10).unwrap();
        assert_eq!(pending.len(), 1);
        assert_eq!(pending[0].0, "1");
        assert!(s.undecrypted_messages(Some("u2"), 10).unwrap().is_empty());

        // A later copy that failed to decrypt keeps the text read before.
        s.upsert_messages(&[sealed("2")]).unwrap();
        assert_eq!(s.message("2").unwrap().unwrap().text, "read before");
        assert_eq!(s.undecrypted_messages(None, 10).unwrap().len(), 1);
        assert_eq!(s.search("read before", &[SearchKind::Message]).unwrap().len(), 1);

        // Decrypted at last: the text replaces the blank and it leaves the queue.
        s.upsert_messages(&[msg("1", "u1", "opened", 1.0)]).unwrap();
        assert_eq!(s.message("1").unwrap().unwrap().text, "opened");
        assert!(s.undecrypted_messages(None, 10).unwrap().is_empty());
    }

    #[test]
    fn marking_unread_is_a_flag_that_sync_leaves_alone() {
        let mut s = Store::memory().unwrap();
        let mut c = chat("u1", "a");
        c.unread = 1;
        s.upsert_chats(&[c.clone()]).unwrap();
        // Read on the phone: the next sync reports 0 and the count follows.
        c.unread = 0;
        s.upsert_chats(&[c.clone()]).unwrap();
        assert_eq!(s.chat("u1").unwrap().unwrap().unread, 0);
        // The mark changes no count, and survives sync and reads elsewhere.
        assert!(s.set_marked_unread("u1", true).unwrap());
        assert!(!s.set_marked_unread("u1", true).unwrap());
        c.unread = 3;
        s.upsert_chats(&[c.clone()]).unwrap();
        s.set_unread("u1", 0).unwrap();
        let row = s.chat("u1").unwrap().unwrap();
        assert_eq!((row.unread, row.marked_unread), (0, true));
        assert!(s.set_marked_unread("u1", false).unwrap());
        assert!(!s.chat("u1").unwrap().unwrap().marked_unread);
    }

    #[test]
    fn first_unread_counts_back_over_messages_from_others() {
        let mut s = Store::memory().unwrap();
        let mut mine = msg("3", "u1", "mine", 3.0);
        mine.mine = true;
        s.upsert_messages(&[
            msg("1", "u1", "old", 1.0),
            msg("2", "u1", "first unread", 2.0),
            mine,
            msg("4", "u1", "unsent", 4.0),
            msg("5", "u1", "second unread", 5.0),
            msg("6", "other", "another chat", 6.0),
        ])
        .unwrap();
        s.mark_unsent("4").unwrap();
        assert_eq!(s.first_unread("u1", 2).unwrap().as_deref(), Some("2"));
        assert_eq!(s.first_unread("u1", 1).unwrap().as_deref(), Some("5"));
        // More unread than stored: the oldest stored one from others.
        assert_eq!(s.first_unread("u1", 9).unwrap().as_deref(), Some("1"));
        assert_eq!(s.first_unread("u1", 0).unwrap(), None);
        assert_eq!(s.first_unread("empty", 3).unwrap(), None);
    }

    #[test]
    fn unread_from_survives_sync_and_counts_from_the_anchor() {
        let mut s = Store::memory().unwrap();
        let mut c = chat("u1", "a");
        c.unread = 0;
        s.upsert_chats(&[c.clone()]).unwrap();
        let mut mine = msg("2", "u1", "mine", 2.0);
        mine.mine = true;
        s.upsert_messages(&[
            msg("1", "u1", "first", 1.0),
            mine,
            msg("3", "u1", "second", 3.0),
            msg("4", "u1", "third", 4.0),
        ])
        .unwrap();
        assert!(s.set_unread_from("u1", Some("3")).unwrap());
        assert!(!s.set_unread_from("u1", Some("3")).unwrap());
        let row = s.chat("u1").unwrap().unwrap();
        assert_eq!(row.unread_from.as_deref(), Some("3"));
        assert_eq!(row.unread_from_count, 2);
        // Sync must not wipe the local anchor.
        c.unread = 5;
        s.upsert_chats(&[c]).unwrap();
        let row = s.chat("u1").unwrap().unwrap();
        assert_eq!(row.unread_from.as_deref(), Some("3"));
        assert_eq!(row.unread_from_count, 2);
        assert!(s.set_unread_from("u1", None).unwrap());
        let row = s.chat("u1").unwrap().unwrap();
        assert!(row.unread_from.is_none());
        assert_eq!(row.unread_from_count, 0);
    }

    #[test]
    fn unsent_messages_never_come_back() {
        let mut s = Store::memory().unwrap();
        s.upsert_messages(&[msg("1", "u1", "secret text", 1.0)])
            .unwrap();
        s.mark_unsent("1").unwrap();
        s.upsert_messages(&[msg("1", "u1", "secret text", 1.0)])
            .unwrap();
        let m = s.message("1").unwrap().unwrap();
        assert_eq!((m.unsent, m.text.as_str()), (1, ""));
        assert!(
            s.search("secret", &[SearchKind::Message])
                .unwrap()
                .is_empty()
        );
    }

    #[test]
    fn pins_folders_reads_and_reactions() {
        let mut s = Store::memory().unwrap();
        s.set_pinned(true, "c1", "main").unwrap();
        s.set_pinned(true, "c2", "main").unwrap();
        let w = s.add_workspace("Work").unwrap();
        s.set_pinned(true, "c2", &w.id).unwrap();
        let pins = s.pins().unwrap();
        assert_eq!(pins["main"], vec!["c1", "c2"]);
        assert_eq!(pins[&w.id], vec!["c2"]);
        s.set_read("c1", "u1", "5").unwrap();
        s.set_read("c1", "u1", "7").unwrap();
        assert_eq!(s.reads("c1").unwrap()["u1"], "7");
        s.upsert_messages(&[msg("9", "c1", "hi", 1.0)]).unwrap();
        assert_eq!(
            s.set_reaction("9", "u1", Some("LOVE")).unwrap().as_deref(),
            Some("c1")
        );
        s.set_reaction("9", "u2", Some("NICE")).unwrap();
        s.set_reaction("9", "u1", None).unwrap();
        assert_eq!(s.message("9").unwrap().unwrap().reactions.len(), 1);
    }

    #[test]
    fn folders_made_by_dragging() {
        let mut s = Store::memory().unwrap();
        let a = s.create_folder("", &["c1".into(), "c2".into()], None).unwrap();
        assert_eq!(s.pins().unwrap()[&a.id], vec!["c1", "c2"]);
        // c2 dragged out of `a` onto c3 makes a second folder.
        let b = s.create_folder("", &["c2".into(), "c3".into()], Some(&a.id)).unwrap();
        assert_eq!(s.pins().unwrap()[&a.id], vec!["c1"]);
        assert_eq!(s.pins().unwrap()[&b.id], vec!["c2", "c3"]);
        // Dragging the last chat out removes the folder.
        s.move_to_folder("c1", Some(&a.id), Some(&b.id)).unwrap();
        assert!(s.workspaces().unwrap().iter().all(|w| w.id != a.id));
        assert_eq!(s.pins().unwrap()[&b.id], vec!["c2", "c3", "c1"]);
        s.rename_workspace(&b.id, "งาน").unwrap();
        assert!(s.workspaces().unwrap().iter().any(|w| w.name == "งาน"));
        s.set_pinned(true, "c1", "main").unwrap();
        s.delete_workspace(&b.id).unwrap();
        let pins = s.pins().unwrap();
        assert!(!pins.contains_key(&b.id));
        assert_eq!(pins["main"], vec!["c1"]);
        assert!(s.delete_workspace("main").is_err());
    }

    const KEY: &str = "00112233445566778899aabbccddeeff00112233445566778899aabbccddeeff";

    #[test]
    fn encrypts_a_plain_database_in_place() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("laab.sqlite");
        {
            let mut s = Store::open(&path, None).unwrap();
            s.upsert_chats(&[chat("u1", "Arthit")]).unwrap();
            s.upsert_messages(&[msg("1", "u1", "สวัสดีครับ", 1.0)]).unwrap();
        }
        assert!(is_plaintext(&path));
        let s = Store::open(&path, Some(KEY)).unwrap();
        assert!(!is_plaintext(&path));
        assert_eq!(s.chats().unwrap()[0].name, "Arthit");
        let hits = s.search("สวัสดี", &[SearchKind::Message]).unwrap();
        assert_eq!(hits.len(), 1);
        drop(s);
        let bytes = std::fs::read(&path).unwrap();
        assert!(!bytes.windows(6).any(|w| w == b"Arthit"));
    }

    #[test]
    fn a_wrong_key_is_reported() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("laab.sqlite");
        Store::open(&path, Some(KEY)).unwrap();
        let other = KEY.replace('0', "f");
        let e = Store::open(&path, Some(&other)).err().unwrap();
        assert!(is_wrong_key(&e));
        assert!(is_wrong_key(&Store::open(&path, None).err().unwrap()));
    }

    #[test]
    fn session_round_trip() {
        let s = Store::memory().unwrap();
        s.session_set("a", "\"x\"").unwrap();
        s.session_set("b", "2").unwrap();
        assert_eq!(s.session_get("a").unwrap().as_deref(), Some("\"x\""));
        s.session_delete("a").unwrap();
        assert!(s.session_get("a").unwrap().is_none());
        assert_eq!(s.session_all().unwrap().len(), 1);
        s.session_clear().unwrap();
        assert!(s.session_all().unwrap().is_empty());
    }

    #[test]
    fn hidden_chats_return_with_new_messages() {
        let mut s = Store::memory().unwrap();
        let mut c = chat("u1", "Arthit");
        c.last_activity = 10.0;
        s.upsert_chats(&[c.clone()]).unwrap();
        s.hide_chat("u1").unwrap();
        assert!(s.chats().unwrap().is_empty());
        s.unhide_chat("u1").unwrap();
        assert_eq!(s.chats().unwrap().len(), 1);
        s.hide_chat("u1").unwrap();
        c.last_activity = 11.0;
        s.upsert_chats(&[c]).unwrap();
        assert_eq!(s.chats().unwrap().len(), 1);
    }

    #[test]
    fn drafts_round_trip() {
        let s = Store::memory().unwrap();
        let d = Draft {
            text: "@All hi".into(),
            mentions: vec![DraftMention {
                mid: "all".into(),
                all: true,
                label: "@All".into(),
            }],
        };
        s.set_draft("c1", &d).unwrap();
        assert_eq!(s.draft("c1").unwrap(), Some(d));
        s.set_draft("c1", &Draft::default()).unwrap();
        assert_eq!(s.draft("c1").unwrap(), None);
    }

    #[test]
    fn bookmarks_are_personal_and_listable() {
        let s = Store::memory().unwrap();
        assert!(s.set_bookmark("u1", "m1", "hello", true).unwrap());
        // `now_ms` is whole milliseconds; wait so newest-first order is stable.
        std::thread::sleep(std::time::Duration::from_millis(2));
        assert!(s.set_bookmark("u1", "m2", "later", true).unwrap());
        assert!(s.set_bookmark("c2", "m3", "other chat", true).unwrap());
        let in_chat = s.bookmarks(Some("u1")).unwrap();
        assert_eq!(in_chat.len(), 2);
        assert_eq!(in_chat[0].message_id, "m2");
        assert_eq!(in_chat[0].text, "later");
        assert_eq!(s.bookmarks(None).unwrap().len(), 3);
        assert!(!s.set_bookmark("u1", "m1", "hello", false).unwrap());
        assert_eq!(s.bookmarks(Some("u1")).unwrap().len(), 1);
        // Re-bookmark keeps the newer snapshot text.
        assert!(s.set_bookmark("u1", "m2", "later edited", true).unwrap());
        assert_eq!(s.bookmarks(Some("u1")).unwrap()[0].text, "later edited");
    }

    #[test]
    fn bookmarks_drop_when_message_is_unsent_or_deleted() {
        let mut s = Store::memory().unwrap();
        s.upsert_chats(&[chat("u1", "A")]).unwrap();
        s.upsert_messages(&[msg("1", "u1", "keep me", 1.0), msg("2", "u1", "gone", 2.0)])
            .unwrap();
        assert!(s.set_bookmark("u1", "1", "keep me", true).unwrap());
        assert!(s.set_bookmark("u1", "2", "gone", true).unwrap());
        s.mark_unsent("2").unwrap();
        assert_eq!(s.bookmarks(Some("u1")).unwrap().len(), 1);
        assert_eq!(s.bookmarks(Some("u1")).unwrap()[0].message_id, "1");
        s.delete_message("1").unwrap();
        assert!(s.bookmarks(Some("u1")).unwrap().is_empty());

        s.upsert_messages(&[msg("3", "u1", "history", 3.0)]).unwrap();
        assert!(s.set_bookmark("u1", "3", "history", true).unwrap());
        s.delete_history("u1").unwrap();
        assert!(s.bookmarks(Some("u1")).unwrap().is_empty());
    }

    #[test]
    fn unread_from_clears_when_its_message_goes() {
        let mut s = Store::memory().unwrap();
        s.upsert_chats(&[chat("u1", "A")]).unwrap();
        s.upsert_messages(&[msg("1", "u1", "a", 1.0), msg("2", "u1", "b", 2.0)])
            .unwrap();
        assert!(s.set_unread_from("u1", Some("2")).unwrap());
        s.mark_unsent("2").unwrap();
        assert!(s.chat("u1").unwrap().unwrap().unread_from.is_none());

        assert!(s.set_unread_from("u1", Some("1")).unwrap());
        s.delete_message("1").unwrap();
        assert!(s.chat("u1").unwrap().unwrap().unread_from.is_none());
    }

    #[test]
    fn bookmark_text_updates_when_the_message_is_edited() {
        let mut s = Store::memory().unwrap();
        s.upsert_chats(&[chat("u1", "A")]).unwrap();
        s.upsert_messages(&[msg("1", "u1", "old", 1.0)]).unwrap();
        assert!(s.set_bookmark("u1", "1", "old", true).unwrap());
        let mut edited = msg("1", "u1", "new text", 1.0);
        edited.edited = true;
        s.upsert_messages(&[edited]).unwrap();
        assert_eq!(s.bookmarks(Some("u1")).unwrap()[0].text, "new text");
    }

    #[test]
    fn user_lookup_returns_friend_or_none() {
        let mut s = Store::memory().unwrap();
        s.upsert_users(&[
            ("u_new".into(), "New Friend".into(), Some("/pic.jpg".into()), None),
            ("b_shop".into(), "Shop OA".into(), None, Some("bot".into())),
        ])
        .unwrap();
        let u = s.user("u_new").unwrap().unwrap();
        assert_eq!(u.mid, "u_new");
        assert_eq!(u.name, "New Friend");
        assert_eq!(u.picture.as_deref(), Some("/pic.jpg"));
        assert_eq!(u.kind, "dm");
        let b = s.user("b_shop").unwrap().unwrap();
        assert_eq!(b.kind, "bot");
        assert!(s.user("u_missing").unwrap().is_none());
    }

    #[test]
    fn square_meta_persists_across_chat_upserts() {
        let mut s = Store::memory().unwrap();
        let mut c = chat("m1", "OpenChat");
        c.kind = "square".into();
        s.upsert_chats(&[c.clone()]).unwrap();
        s.set_square_meta("m1", Some("s1"), Some("p-me")).unwrap();
        assert_eq!(s.square_mid("m1").unwrap().as_deref(), Some("s1"));
        assert_eq!(s.my_member_mid("m1").unwrap().as_deref(), Some("p-me"));
        assert_eq!(s.chat("m1").unwrap().unwrap().my_member_mid.as_deref(), Some("p-me"));

        c.name = "Renamed".into();
        s.upsert_chats(&[c]).unwrap();
        let after = s.chats().unwrap().into_iter().find(|x| x.id == "m1").unwrap();
        assert_eq!(after.name, "Renamed");
        assert_eq!(after.my_member_mid.as_deref(), Some("p-me"));
        assert_eq!(s.square_mid("m1").unwrap().as_deref(), Some("s1"));
    }

    #[test]
    fn threads_stay_isolated_and_update_root_count() {
        let mut s = Store::memory().unwrap();
        let mut c = chat("m1", "OpenChat");
        c.kind = "square".into();
        s.upsert_chats(&[c]).unwrap();
        s.upsert_messages(&[msg("root-1", "m1", "root text", 1.0)]).unwrap();

        s.upsert_thread("t1", "m1", "root-1", Some(1)).unwrap();
        assert_eq!(
            s.thread_parent("t1").unwrap(),
            Some(("m1".to_string(), "root-1".to_string()))
        );
        let mut reply = msg("rep-1", "t1", "first reply", 2.0);
        reply.thread_mid = Some("t1".into());
        s.upsert_messages(&[reply]).unwrap();

        assert_eq!(s.messages("m1", 10).unwrap().len(), 1);
        assert_eq!(s.messages("t1", 10).unwrap().len(), 1);
        assert_eq!(s.messages("t1", 10).unwrap()[0].thread_mid.as_deref(), Some("t1"));

        let root = s.message("root-1").unwrap().unwrap();
        assert_eq!(root.thread_mid.as_deref(), Some("t1"));
        assert_eq!(root.thread_count, 1);

        assert_eq!(s.bump_thread_count("t1", None).unwrap().as_deref(), Some("m1"));
        assert_eq!(s.message("root-1").unwrap().unwrap().thread_count, 2);
        assert_eq!(s.bump_thread_count("t1", Some(5)).unwrap().as_deref(), Some("m1"));
        assert_eq!(s.message("root-1").unwrap().unwrap().thread_count, 5);

        s.upsert_thread("t1", "m1", "", Some(7)).unwrap();
        assert_eq!(s.message("root-1").unwrap().unwrap().thread_count, 7);
        assert_eq!(s.thread_message_count("t1").unwrap(), 1);
    }

}
