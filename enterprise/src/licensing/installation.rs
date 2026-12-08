//! The installation id: a random id created once per installation, for licences
//! bound to an installation instead of to hardware (`binding: installation`).
//!
//! In containers and Kubernetes pods the hardware fingerprint changes when a pod is
//! rescheduled, so a hardware-bound licence is refused. An installation-bound licence
//! is signed over this id instead, which lives in the database
//! (`enterprise_installation`) and so survives restarts, image upgrades and pod moves
//! for as long as the data volume does.
//!
//! The table is not `ha_` prefixed and not node-local, so hot standby replicates it:
//! a pair shares one id, and either node verifies (and may renew) the pair's
//! installation-bound licence. A standby's own id is replaced by its primary's on
//! the first full sync. [`announce`] logs the row as changed on the active node, so a
//! pair that existed before the table did converges on the active node's id too.
//!
//! The id is created on first use. Restoring a database backup restores the id with
//! it, so a restored installation keeps its licence. A new, empty database gets a new
//! id and needs a reactivation (see docs/enterprise/licensing.md, "Installation-bound
//! licences").

use anyhow::Result;
use rusqlite::{Connection, OptionalExtension};
use voltrus::storage::Storage;

pub const SCHEMA: &str = "CREATE TABLE IF NOT EXISTS enterprise_installation (
    id INTEGER PRIMARY KEY CHECK (id = 1),
    installation_id TEXT NOT NULL,
    created_at INTEGER NOT NULL
)";

/// A fresh random id, formatted as a version 4 UUID.
pub fn new_id() -> String {
    let mut b: [u8; 16] = rand::random();
    b[6] = (b[6] & 0x0f) | 0x40;
    b[8] = (b[8] & 0x3f) | 0x80;
    let h = hex::encode(b);
    format!(
        "{}-{}-{}-{}-{}",
        &h[0..8],
        &h[8..12],
        &h[12..16],
        &h[16..20],
        &h[20..32]
    )
}

/// True for an id this build creates (lower-case UUID). The activation worker
/// applies the same check before it signs one.
pub fn is_valid_id(id: &str) -> bool {
    let b = id.as_bytes();
    b.len() == 36
        && b.iter().enumerate().all(|(i, c)| match i {
            8 | 13 | 18 | 23 => *c == b'-',
            _ => c.is_ascii_digit() || (b'a'..=b'f').contains(c),
        })
}

fn now_secs() -> i64 {
    time::OffsetDateTime::now_utc().unix_timestamp()
}

/// The stored id, without creating one.
pub fn read(conn: &Connection) -> Result<Option<String>> {
    let exists: bool = conn.query_row(
        "SELECT EXISTS(SELECT 1 FROM sqlite_master WHERE type = 'table' AND name = 'enterprise_installation')",
        [],
        |r| r.get(0),
    )?;
    if !exists {
        return Ok(None);
    }
    Ok(conn
        .query_row(
            "SELECT installation_id FROM enterprise_installation WHERE id = 1",
            [],
            |r| r.get(0),
        )
        .optional()?)
}

/// The id of this installation, created on first use.
pub fn ensure(conn: &Connection) -> Result<String> {
    conn.execute_batch(SCHEMA)?;
    conn.execute(
        "INSERT OR IGNORE INTO enterprise_installation (id, installation_id, created_at) VALUES (1, ?1, ?2)",
        rusqlite::params![new_id(), now_secs()],
    )?;
    Ok(conn.query_row(
        "SELECT installation_id FROM enterprise_installation WHERE id = 1",
        [],
        |r| r.get(0),
    )?)
}

/// Replace the id with a new one. For a database copied to a second installation
/// (a test system made from a production backup): the copy then no longer carries
/// the original's installation-bound licence. Returns the new id.
pub fn reset(conn: &Connection) -> Result<String> {
    conn.execute_batch(SCHEMA)?;
    let id = new_id();
    conn.execute(
        "INSERT OR REPLACE INTO enterprise_installation (id, installation_id, created_at) VALUES (1, ?1, ?2)",
        rusqlite::params![id, now_secs()],
    )?;
    Ok(id)
}

/// Mark the row as changed so hot standby ships it to the standby. Call on the
/// active node after the capture triggers are installed. A no-op without a row.
pub fn announce(conn: &Connection) -> Result<()> {
    if read(conn)?.is_some() {
        conn.execute(
            "UPDATE enterprise_installation SET installation_id = installation_id WHERE id = 1",
            [],
        )?;
    }
    Ok(())
}

/// [`ensure`] on the storage's connection.
pub async fn installation_id(storage: &Storage) -> Result<String> {
    storage.with_conn(|c| ensure(c)).await
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_id_is_created_once_and_kept() {
        let conn = Connection::open_in_memory().unwrap();
        assert_eq!(read(&conn).unwrap(), None);
        let first = ensure(&conn).unwrap();
        assert!(is_valid_id(&first), "{first}");
        assert_eq!(ensure(&conn).unwrap(), first);
        assert_eq!(read(&conn).unwrap().as_deref(), Some(first.as_str()));
        announce(&conn).unwrap();
        assert_eq!(read(&conn).unwrap().as_deref(), Some(first.as_str()));
    }

    #[test]
    fn the_id_survives_reopening_the_database() {
        let dir = std::env::temp_dir().join(format!("voltrus-inst-{}", new_id()));
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("db.sqlite");
        let first = ensure(&Connection::open(&path).unwrap()).unwrap();
        assert_eq!(ensure(&Connection::open(&path).unwrap()).unwrap(), first);
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn reset_makes_a_new_id() {
        let conn = Connection::open_in_memory().unwrap();
        let first = ensure(&conn).unwrap();
        let second = reset(&conn).unwrap();
        assert_ne!(first, second);
        assert_eq!(ensure(&conn).unwrap(), second);
    }

    #[test]
    fn ids_are_random_v4_uuids() {
        let a = new_id();
        assert_ne!(a, new_id());
        assert_eq!(&a[14..15], "4");
        assert!(matches!(&a[19..20], "8" | "9" | "a" | "b"));
        assert!(!is_valid_id("not-an-id"));
        assert!(!is_valid_id(&a.to_uppercase()));
        assert!(!is_valid_id(&format!("{a}x")));
    }

    #[test]
    fn the_table_replicates_in_a_hot_standby_pair() {
        assert!(crate::ha::store::is_replicated("enterprise_installation"));
    }

    #[test]
    fn announce_logs_the_row_for_the_standby() {
        use crate::ha::store;
        let conn = Connection::open_in_memory().unwrap();
        store::init_schema(&conn).unwrap();
        // Created before the capture triggers existed: that insert was never logged.
        ensure(&conn).unwrap();
        store::install_triggers(&conn).unwrap();
        store::clear_log(&conn).unwrap();
        announce(&conn).unwrap();
        let log = store::read_log(&conn, 0, 10).unwrap();
        assert_eq!(log.len(), 1, "{log:?}");
        assert_eq!(log[0].tbl, "enterprise_installation");
        assert_eq!(log[0].pk, "[1]");
    }
}
