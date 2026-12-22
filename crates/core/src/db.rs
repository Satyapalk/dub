//! SQLite database manager for run history, episode state persistence,
//! and activity logs.

use anyhow::Result;
use rusqlite::Connection;

pub struct DbStore {
    conn: Connection,
}

impl DbStore {
    pub fn open(db_path: &std::path::Path) -> Result<Self> {
        if let Some(parent) = db_path.parent() {
            let _ = std::fs::create_dir_all(parent);
        }
        let conn = Connection::open(db_path)?;
        conn.execute_batch(
            "
            CREATE TABLE IF NOT EXISTS runs (
                id INTEGER PRIMARY KEY AUTOINCREMENT,
                series_id TEXT NOT NULL,
                title TEXT,
                language TEXT NOT NULL,
                status TEXT NOT NULL,
                started_at TEXT NOT NULL,
                ended_at TEXT,
                elapsed_ms INTEGER DEFAULT 0,
                summary_json TEXT
            );

            CREATE TABLE IF NOT EXISTS episode_runs (
                id INTEGER PRIMARY KEY AUTOINCREMENT,
                run_id INTEGER,
                series_id TEXT NOT NULL,
                episode INTEGER NOT NULL,
                status TEXT NOT NULL,
                out_mp4 TEXT,
                error TEXT,
                updated_at TEXT NOT NULL,
                FOREIGN KEY(run_id) REFERENCES runs(id)
            );

            CREATE TABLE IF NOT EXISTS activity_logs (
                id INTEGER PRIMARY KEY AUTOINCREMENT,
                run_id INTEGER,
                episode INTEGER,
                level TEXT NOT NULL,
                message TEXT NOT NULL,
                ts TEXT NOT NULL
            );
            ",
        )?;
        Ok(Self { conn })
    }

    pub fn insert_run(&mut self, series_id: &str, title: &str, language: &str) -> Result<i64> {
        let ts = chrono::Local::now().to_rfc3339();
        self.conn.execute(
            "INSERT INTO runs (series_id, title, language, status, started_at) VALUES (?1, ?2, ?3, 'running', ?4)",
            rusqlite::params![series_id, title, language, ts],
        )?;
        Ok(self.conn.last_insert_rowid())
    }

    pub fn finish_run(&mut self, run_id: i64, status: &str, elapsed_ms: u64, summary_json: &str) -> Result<()> {
        let ts = chrono::Local::now().to_rfc3339();
        self.conn.execute(
            "UPDATE runs SET status = ?1, ended_at = ?2, elapsed_ms = ?3, summary_json = ?4 WHERE id = ?5",
            rusqlite::params![status, ts, elapsed_ms as i64, summary_json, run_id],
        )?;
        Ok(())
    }

    pub fn log_event(&mut self, run_id: Option<i64>, episode: Option<u32>, level: &str, message: &str) -> Result<()> {
        let ts = chrono::Local::now().format("%H:%M:%S").to_string();
        self.conn.execute(
            "INSERT INTO activity_logs (run_id, episode, level, message, ts) VALUES (?1, ?2, ?3, ?4, ?5)",
            rusqlite::params![run_id, episode.map(|e| e as i64), level, message, ts],
        )?;
        Ok(())
    }

    pub fn save_episode_state(&mut self, run_id: Option<i64>, series_id: &str, episode: u32, status: &str, out_mp4: Option<&str>, error: Option<&str>) -> Result<()> {
        let ts = chrono::Local::now().to_rfc3339();
        self.conn.execute(
            "INSERT INTO episode_runs (run_id, series_id, episode, status, out_mp4, error, updated_at) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7)",
            rusqlite::params![run_id, series_id, episode as i64, status, out_mp4, error, ts],
        )?;
        Ok(())
    }
}
