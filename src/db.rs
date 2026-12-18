//! Accounts and sharing, in one SQLite file (`<data>/daw.sqlite`): users, sessions, projects,
//! contributors, invitations and each user's sample library. Songs themselves stay folders
//! (`<data>/projects/<id>/`), exactly as before.

use rusqlite::{params, Connection, OptionalExtension};
use sha2::{Digest, Sha256};
use std::path::Path;
use std::sync::Mutex;

pub const SESSION_DAYS: i64 = 30;

#[derive(Debug, Clone, PartialEq)]
pub struct User {
    pub id: String,
    pub email: String,
    pub name: String,
    pub picture: Option<String>,
}

#[derive(Debug, Clone, PartialEq)]
pub struct ProjectRow {
    pub id: String,
    pub name: String,
    pub owner: User,
    pub created: i64,
    /// The caller's role, when listed for a user.
    pub role: String,
    pub members: i64,
}

#[derive(Debug, Clone, PartialEq)]
pub struct MemberRow {
    /// The user id, or the invitation id while pending.
    pub id: String,
    pub email: String,
    pub name: Option<String>,
    pub picture: Option<String>,
    pub role: String,
    pub pending: bool,
}

#[derive(Debug, Clone, PartialEq)]
pub struct SampleRow {
    pub id: String,
    pub user_id: String,
    pub name: String,
    pub seconds: f64,
    pub channels: i64,
    pub sample_rate: i64,
    pub bytes: i64,
    pub created: i64,
}

/// A user as the admin API sees them: the account, what they have, and whether it is banned.
#[derive(Debug, Clone, PartialEq)]
pub struct AdminUserRow {
    pub user: User,
    pub created: i64,
    pub last_seen: Option<i64>,
    pub projects_owned: i64,
    pub projects_shared: i64,
    pub samples: i64,
    pub samples_bytes: i64,
    pub banned_at: Option<i64>,
    pub ban_reason: Option<String>,
    pub banned_by: Option<String>,
}

/// A project as the admin API sees it.
#[derive(Debug, Clone, PartialEq)]
pub struct AdminProjectRow {
    pub id: String,
    pub name: String,
    pub owner: User,
    pub owner_banned: bool,
    pub members: i64,
    pub created: i64,
}

/// Totals across the server.
#[derive(Debug, Clone, PartialEq, Default)]
pub struct AdminTotals {
    pub users: i64,
    pub banned_users: i64,
    pub active_users_7d: i64,
    pub active_users_30d: i64,
    pub new_users_30d: i64,
    pub projects: i64,
    pub new_projects_30d: i64,
    pub samples_bytes: i64,
}

pub fn now() -> i64 {
    std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_secs() as i64).unwrap_or(0)
}

/// `n` random bytes from the system's generator.
pub fn random_bytes(n: usize) -> Vec<u8> {
    use std::io::Read;
    let mut bytes = vec![0u8; n];
    if std::fs::File::open("/dev/urandom").and_then(|mut f| f.read_exact(&mut bytes)).is_err() {
        // no random device: the hasher's per-process random seed, stirred with the clock
        use std::hash::{BuildHasher, Hasher};
        for chunk in bytes.chunks_mut(8) {
            let mut h = std::collections::hash_map::RandomState::new().build_hasher();
            h.write_u128(std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_nanos()).unwrap_or(0));
            let v = h.finish().to_le_bytes();
            chunk.copy_from_slice(&v[..chunk.len()]);
        }
    }
    bytes
}

/// A random identifier for URLs: lowercase letters and digits.
pub fn new_id(len: usize) -> String {
    const ALPHABET: &[u8] = b"abcdefghijkmnpqrstuvwxyz23456789";
    random_bytes(len).iter().map(|b| ALPHABET[(*b as usize) % ALPHABET.len()] as char).collect()
}

/// A secret (session or agent token): 256 random bits as hex.
pub fn new_secret() -> String {
    random_bytes(32).iter().map(|b| format!("{b:02x}")).collect()
}

pub fn sha256_hex(s: &str) -> String {
    Sha256::digest(s.as_bytes()).iter().map(|b| format!("{b:02x}")).collect()
}

pub fn normalize_email(e: &str) -> Option<String> {
    let e = e.trim().to_lowercase();
    let (local, domain) = e.split_once('@')?;
    if local.is_empty() || !domain.contains('.') || domain.starts_with('.') || domain.ends_with('.') || e.len() > 254 || e.chars().any(|c| c.is_whitespace() || c.is_control()) {
        return None;
    }
    Some(e)
}

pub struct Db {
    conn: Mutex<Connection>,
}

const SCHEMA: &str = r#"
PRAGMA foreign_keys = ON;
CREATE TABLE IF NOT EXISTS users (
    id TEXT PRIMARY KEY,
    google_sub TEXT UNIQUE,
    email TEXT NOT NULL UNIQUE,
    name TEXT NOT NULL,
    picture TEXT,
    created INTEGER NOT NULL
);
CREATE TABLE IF NOT EXISTS sessions (
    token_hash TEXT PRIMARY KEY,
    user_id TEXT NOT NULL REFERENCES users(id) ON DELETE CASCADE,
    created INTEGER NOT NULL,
    expires INTEGER NOT NULL
);
CREATE TABLE IF NOT EXISTS projects (
    id TEXT PRIMARY KEY,
    name TEXT NOT NULL,
    owner_id TEXT NOT NULL REFERENCES users(id),
    created INTEGER NOT NULL,
    updated INTEGER NOT NULL
);
CREATE TABLE IF NOT EXISTS members (
    project_id TEXT NOT NULL REFERENCES projects(id) ON DELETE CASCADE,
    user_id TEXT NOT NULL REFERENCES users(id) ON DELETE CASCADE,
    role TEXT NOT NULL CHECK (role IN ('owner', 'editor')),
    PRIMARY KEY (project_id, user_id)
);
CREATE TABLE IF NOT EXISTS invites (
    id TEXT PRIMARY KEY,
    project_id TEXT NOT NULL REFERENCES projects(id) ON DELETE CASCADE,
    email TEXT NOT NULL,
    role TEXT NOT NULL CHECK (role IN ('owner', 'editor')),
    created INTEGER NOT NULL,
    UNIQUE (project_id, email)
);
CREATE TABLE IF NOT EXISTS samples (
    id TEXT PRIMARY KEY,
    user_id TEXT NOT NULL REFERENCES users(id) ON DELETE CASCADE,
    name TEXT NOT NULL,
    file TEXT NOT NULL,
    seconds REAL NOT NULL,
    channels INTEGER NOT NULL,
    sample_rate INTEGER NOT NULL,
    bytes INTEGER NOT NULL,
    created INTEGER NOT NULL
);
CREATE INDEX IF NOT EXISTS members_user ON members(user_id);
CREATE INDEX IF NOT EXISTS invites_email ON invites(email);
CREATE INDEX IF NOT EXISTS samples_user ON samples(user_id);
"#;

/// Columns added after the first release: added to an existing file when missing.
const ADDED_COLUMNS: &[(&str, &str, &str)] = &[
    // the last sign-in or use of the app, to the day
    ("users", "last_seen", "INTEGER"),
    // a banned user's sessions end, and they cannot sign in again
    ("users", "banned_at", "INTEGER"),
    ("users", "ban_reason", "TEXT"),
    ("users", "banned_by", "TEXT"),
];

fn migrate(conn: &Connection) -> rusqlite::Result<()> {
    for (table, column, ty) in ADDED_COLUMNS {
        let mut st = conn.prepare(&format!("PRAGMA table_info({table})"))?;
        let have = st.query_map([], |r| r.get::<_, String>(1))?.collect::<rusqlite::Result<Vec<_>>>()?;
        if !have.iter().any(|c| c == column) {
            conn.execute_batch(&format!("ALTER TABLE {table} ADD COLUMN {column} {ty}"))?;
        }
    }
    Ok(())
}

fn user_from(r: &rusqlite::Row, at: usize) -> rusqlite::Result<User> {
    Ok(User { id: r.get(at)?, email: r.get(at + 1)?, name: r.get(at + 2)?, picture: r.get(at + 3)? })
}

type R<T> = rusqlite::Result<T>;

impl Db {
    pub fn open(path: &Path) -> anyhow::Result<Db> {
        let conn = Connection::open(path)?;
        conn.busy_timeout(std::time::Duration::from_secs(5))?;
        conn.execute_batch("PRAGMA journal_mode = WAL;")?;
        conn.execute_batch(SCHEMA)?;
        migrate(&conn)?;
        Ok(Db { conn: Mutex::new(conn) })
    }

    fn c(&self) -> std::sync::MutexGuard<'_, Connection> {
        self.conn.lock().unwrap_or_else(|e| e.into_inner())
    }

    // ------------------------------------------------------------------ users

    pub fn user(&self, id: &str) -> R<Option<User>> {
        self.c().query_row("SELECT id, email, name, picture FROM users WHERE id = ?1", [id], |r| user_from(r, 0)).optional()
    }

    pub fn user_by_email(&self, email: &str) -> R<Option<User>> {
        self.c().query_row("SELECT id, email, name, picture FROM users WHERE email = ?1", [email], |r| user_from(r, 0)).optional()
    }

    /// The user signing in with Google: found by their Google id, else by email (an account made
    /// by `daw import` or a development sign-in), else created. Pending invitations for the email
    /// become memberships.
    pub fn sign_in_google(&self, sub: &str, email: &str, name: &str, picture: Option<&str>) -> R<User> {
        let c = self.c();
        let by_sub: Option<String> = c.query_row("SELECT id FROM users WHERE google_sub = ?1", [sub], |r| r.get(0)).optional()?;
        let id = match by_sub {
            Some(id) => {
                c.execute("UPDATE users SET email = ?2, name = ?3, picture = ?4 WHERE id = ?1", params![id, email, name, picture])?;
                id
            }
            None => match c.query_row("SELECT id FROM users WHERE email = ?1", [email], |r| r.get::<_, String>(0)).optional()? {
                Some(id) => {
                    c.execute("UPDATE users SET google_sub = ?2, name = ?3, picture = ?4 WHERE id = ?1", params![id, sub, name, picture])?;
                    id
                }
                None => {
                    let id = new_id(12);
                    c.execute("INSERT INTO users (id, google_sub, email, name, picture, created) VALUES (?1, ?2, ?3, ?4, ?5, ?6)", params![id, sub, email, name, picture, now()])?;
                    id
                }
            },
        };
        drop(c);
        self.claim_invites(&id, email)?;
        Ok(self.user(&id)?.expect("user just written"))
    }

    /// A user known only by email (development sign-in, imported projects): found or created.
    pub fn user_for_email(&self, email: &str, name: Option<&str>) -> R<User> {
        if let Some(u) = self.user_by_email(email)? {
            if let Some(n) = name.filter(|n| !n.trim().is_empty() && *n != u.name) {
                self.c().execute("UPDATE users SET name = ?2 WHERE id = ?1", params![u.id, n.trim()])?;
                return Ok(self.user(&u.id)?.expect("user exists"));
            }
            return Ok(u);
        }
        let id = new_id(12);
        let name = name.map(|n| n.trim().to_string()).filter(|n| !n.is_empty()).unwrap_or_else(|| email.split('@').next().unwrap_or(email).to_string());
        self.c().execute("INSERT INTO users (id, google_sub, email, name, picture, created) VALUES (?1, NULL, ?2, ?3, NULL, ?4)", params![id, email, name, now()])?;
        self.claim_invites(&id, email)?;
        Ok(self.user(&id)?.expect("user just written"))
    }

    fn claim_invites(&self, user_id: &str, email: &str) -> R<()> {
        let c = self.c();
        c.execute("INSERT OR IGNORE INTO members (project_id, user_id, role) SELECT project_id, ?1, role FROM invites WHERE email = ?2", params![user_id, email])?;
        c.execute("DELETE FROM invites WHERE email = ?1", [email])?;
        Ok(())
    }

    // --------------------------------------------------------------- sessions

    /// Start a session; returns the token for the cookie (only its hash is stored).
    pub fn new_session(&self, user_id: &str) -> R<String> {
        let token = new_secret();
        let t = now();
        let c = self.c();
        c.execute("INSERT INTO sessions (token_hash, user_id, created, expires) VALUES (?1, ?2, ?3, ?4)", params![sha256_hex(&token), user_id, t, t + SESSION_DAYS * 86400])?;
        c.execute("UPDATE users SET last_seen = ?2 WHERE id = ?1", params![user_id, t])?;
        Ok(token)
    }

    /// The user behind a session token, if it is valid and the user is not banned; the session
    /// is extended (at most once a day), and so is the user's `last_seen`.
    pub fn session_user(&self, token: &str) -> R<Option<User>> {
        let hash = sha256_hex(token);
        let c = self.c();
        let found: Option<(String, i64, Option<i64>)> = c
            .query_row("SELECT s.user_id, s.expires, u.banned_at FROM sessions s JOIN users u ON u.id = s.user_id WHERE s.token_hash = ?1", [&hash], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)))
            .optional()?;
        let Some((uid, expires, banned)) = found else { return Ok(None) };
        let t = now();
        if expires <= t || banned.is_some() {
            c.execute("DELETE FROM sessions WHERE token_hash = ?1", [&hash])?;
            return Ok(None);
        }
        if expires - t < (SESSION_DAYS - 1) * 86400 {
            c.execute("UPDATE sessions SET expires = ?2 WHERE token_hash = ?1", params![hash, t + SESSION_DAYS * 86400])?;
            c.execute("UPDATE users SET last_seen = ?2 WHERE id = ?1", params![uid, t])?;
        }
        drop(c);
        self.user(&uid)
    }

    pub fn end_session(&self, token: &str) -> R<()> {
        self.c().execute("DELETE FROM sessions WHERE token_hash = ?1", [sha256_hex(token)])?;
        Ok(())
    }

    // --------------------------------------------------------------- projects

    pub fn create_project(&self, id: &str, name: &str, owner: &str) -> R<()> {
        let mut c = self.c();
        let tx = c.transaction()?;
        let t = now();
        tx.execute("INSERT INTO projects (id, name, owner_id, created, updated) VALUES (?1, ?2, ?3, ?4, ?4)", params![id, name, owner, t])?;
        tx.execute("INSERT INTO members (project_id, user_id, role) VALUES (?1, ?2, 'owner')", params![id, owner])?;
        tx.commit()
    }

    const PROJECT_SELECT: &'static str = "SELECT p.id, p.name, p.created, u.id, u.email, u.name, u.picture, m.role, (SELECT COUNT(*) FROM members WHERE project_id = p.id) FROM projects p JOIN users u ON u.id = p.owner_id JOIN members m ON m.project_id = p.id";

    fn project_from(r: &rusqlite::Row) -> R<ProjectRow> {
        Ok(ProjectRow { id: r.get(0)?, name: r.get(1)?, created: r.get(2)?, owner: user_from(r, 3)?, role: r.get(7)?, members: r.get(8)? })
    }

    /// The projects a user owns or contributes to.
    pub fn projects_of(&self, user_id: &str) -> R<Vec<ProjectRow>> {
        let c = self.c();
        let mut st = c.prepare(&format!("{} WHERE m.user_id = ?1", Self::PROJECT_SELECT))?;
        let rows = st.query_map([user_id], Self::project_from)?.collect::<R<Vec<_>>>()?;
        Ok(rows)
    }

    /// A project as one of its members sees it; None when the user is not a member (or it does not exist).
    pub fn project_for(&self, id: &str, user_id: &str) -> R<Option<ProjectRow>> {
        self.c().query_row(&format!("{} WHERE p.id = ?1 AND m.user_id = ?2", Self::PROJECT_SELECT), params![id, user_id], Self::project_from).optional()
    }

    /// A project as its agent sees it (with the owner's role).
    pub fn project_by_id(&self, id: &str) -> R<Option<ProjectRow>> {
        self.c().query_row(&format!("{} WHERE p.id = ?1 AND m.user_id = p.owner_id", Self::PROJECT_SELECT), [id], Self::project_from).optional()
    }

    pub fn rename_project(&self, id: &str, name: &str) -> R<()> {
        self.c().execute("UPDATE projects SET name = ?2, updated = ?3 WHERE id = ?1", params![id, name, now()])?;
        Ok(())
    }

    pub fn delete_project(&self, id: &str) -> R<()> {
        self.c().execute("DELETE FROM projects WHERE id = ?1", [id])?;
        Ok(())
    }

    // ---------------------------------------------------------------- members

    pub fn members(&self, project: &str) -> R<Vec<MemberRow>> {
        let c = self.c();
        let mut st = c.prepare("SELECT u.id, u.email, u.name, u.picture, m.role FROM members m JOIN users u ON u.id = m.user_id WHERE m.project_id = ?1 ORDER BY m.role DESC, u.name")?;
        let mut out = st.query_map([project], |r| Ok(MemberRow { id: r.get(0)?, email: r.get(1)?, name: r.get(2)?, picture: r.get(3)?, role: r.get(4)?, pending: false }))?.collect::<R<Vec<_>>>()?;
        let mut st = c.prepare("SELECT id, email, role FROM invites WHERE project_id = ?1 ORDER BY created")?;
        out.extend(st.query_map([project], |r| Ok(MemberRow { id: r.get(0)?, email: r.get(1)?, name: None, picture: None, role: r.get(2)?, pending: true }))?.collect::<R<Vec<_>>>()?);
        Ok(out)
    }

    pub fn member(&self, project: &str, id: &str) -> R<Option<MemberRow>> {
        Ok(self.members(project)?.into_iter().find(|m| m.id == id))
    }

    pub fn add_member(&self, project: &str, user_id: &str, role: &str) -> R<()> {
        self.c().execute("INSERT INTO members (project_id, user_id, role) VALUES (?1, ?2, ?3)", params![project, user_id, role])?;
        Ok(())
    }

    pub fn add_invite(&self, project: &str, email: &str, role: &str) -> R<String> {
        let id = format!("inv-{}", new_id(10));
        self.c().execute("INSERT INTO invites (id, project_id, email, role, created) VALUES (?1, ?2, ?3, ?4, ?5)", params![id, project, email, role, now()])?;
        Ok(id)
    }

    pub fn set_role(&self, project: &str, member: &str, role: &str) -> R<()> {
        let c = self.c();
        if c.execute("UPDATE members SET role = ?3 WHERE project_id = ?1 AND user_id = ?2", params![project, member, role])? == 0 {
            c.execute("UPDATE invites SET role = ?3 WHERE project_id = ?1 AND id = ?2", params![project, member, role])?;
        }
        Ok(())
    }

    /// Hand a project to another member: they become owner, the previous owner an editor.
    pub fn transfer(&self, project: &str, from: &str, to: &str) -> R<()> {
        let mut c = self.c();
        let tx = c.transaction()?;
        tx.execute("UPDATE members SET role = 'editor' WHERE project_id = ?1 AND user_id = ?2", params![project, from])?;
        tx.execute("UPDATE members SET role = 'owner' WHERE project_id = ?1 AND user_id = ?2", params![project, to])?;
        tx.execute("UPDATE projects SET owner_id = ?2 WHERE id = ?1", params![project, to])?;
        tx.commit()
    }

    pub fn remove_member(&self, project: &str, id: &str) -> R<()> {
        let c = self.c();
        c.execute("DELETE FROM members WHERE project_id = ?1 AND user_id = ?2", params![project, id])?;
        c.execute("DELETE FROM invites WHERE project_id = ?1 AND id = ?2", params![project, id])?;
        Ok(())
    }

    // ---------------------------------------------------------------- samples

    #[allow(clippy::too_many_arguments)]
    pub fn add_sample(&self, s: &SampleRow, file: &str) -> R<()> {
        self.c().execute(
            "INSERT INTO samples (id, user_id, name, file, seconds, channels, sample_rate, bytes, created) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9)",
            params![s.id, s.user_id, s.name, file, s.seconds, s.channels, s.sample_rate, s.bytes, s.created],
        )?;
        Ok(())
    }

    fn sample_from(r: &rusqlite::Row) -> R<SampleRow> {
        Ok(SampleRow { id: r.get(0)?, user_id: r.get(1)?, name: r.get(2)?, seconds: r.get(3)?, channels: r.get(4)?, sample_rate: r.get(5)?, bytes: r.get(6)?, created: r.get(7)? })
    }

    pub fn samples(&self, user_id: &str) -> R<Vec<SampleRow>> {
        let c = self.c();
        let mut st = c.prepare("SELECT id, user_id, name, seconds, channels, sample_rate, bytes, created FROM samples WHERE user_id = ?1 ORDER BY created DESC, rowid DESC")?;
        let rows = st.query_map([user_id], Self::sample_from)?.collect::<R<Vec<_>>>()?;
        Ok(rows)
    }

    /// A sample of this user's library (another user's sample is not found).
    pub fn sample(&self, user_id: &str, id: &str) -> R<Option<SampleRow>> {
        self.c().query_row("SELECT id, user_id, name, seconds, channels, sample_rate, bytes, created FROM samples WHERE user_id = ?1 AND id = ?2", params![user_id, id], Self::sample_from).optional()
    }

    pub fn rename_sample(&self, id: &str, name: &str) -> R<()> {
        self.c().execute("UPDATE samples SET name = ?2 WHERE id = ?1", params![id, name])?;
        Ok(())
    }

    pub fn delete_sample(&self, id: &str) -> R<()> {
        self.c().execute("DELETE FROM samples WHERE id = ?1", [id])?;
        Ok(())
    }

    // ------------------------------------------------------------------ admin

    /// Whether this user is banned.
    pub fn is_banned(&self, user_id: &str) -> R<bool> {
        Ok(self.c().query_row("SELECT banned_at FROM users WHERE id = ?1", [user_id], |r| r.get::<_, Option<i64>>(0)).optional()?.flatten().is_some())
    }

    /// Ban a user (or update the reason of a ban): their sessions end. False if there is no such user.
    pub fn ban(&self, user_id: &str, reason: Option<&str>, by: Option<&str>) -> R<bool> {
        let mut c = self.c();
        let tx = c.transaction()?;
        let n = tx.execute("UPDATE users SET banned_at = COALESCE(banned_at, ?2), ban_reason = ?3, banned_by = ?4 WHERE id = ?1", params![user_id, now(), reason, by])?;
        tx.execute("DELETE FROM sessions WHERE user_id = ?1", [user_id])?;
        tx.commit()?;
        Ok(n > 0)
    }

    /// Lift a ban. False if there is no such user.
    pub fn unban(&self, user_id: &str) -> R<bool> {
        Ok(self.c().execute("UPDATE users SET banned_at = NULL, ban_reason = NULL, banned_by = NULL WHERE id = ?1", [user_id])? > 0)
    }

    const ADMIN_USER_SELECT: &'static str = "SELECT u.id, u.email, u.name, u.picture, u.created, u.last_seen, \
        (SELECT COUNT(*) FROM projects p WHERE p.owner_id = u.id), \
        (SELECT COUNT(*) FROM members m WHERE m.user_id = u.id AND m.role <> 'owner'), \
        (SELECT COUNT(*) FROM samples s WHERE s.user_id = u.id), \
        (SELECT COALESCE(SUM(s.bytes), 0) FROM samples s WHERE s.user_id = u.id), \
        u.banned_at, u.ban_reason, u.banned_by FROM users u";

    fn admin_user_from(r: &rusqlite::Row) -> R<AdminUserRow> {
        Ok(AdminUserRow {
            user: user_from(r, 0)?,
            created: r.get(4)?,
            last_seen: r.get(5)?,
            projects_owned: r.get(6)?,
            projects_shared: r.get(7)?,
            samples: r.get(8)?,
            samples_bytes: r.get(9)?,
            banned_at: r.get(10)?,
            ban_reason: r.get(11)?,
            banned_by: r.get(12)?,
        })
    }

    /// Users whose name or email contain `search` (any case), optionally only banned or only
    /// not banned ones, newest first: one page, and how many match in all.
    pub fn admin_users(&self, search: &str, banned: Option<bool>, offset: i64, limit: i64) -> R<(i64, Vec<AdminUserRow>)> {
        let filter = "WHERE (?1 = '' OR instr(lower(u.email), lower(?1)) > 0 OR instr(lower(u.name), lower(?1)) > 0) \
            AND (?2 IS NULL OR (?2 = 1 AND u.banned_at IS NOT NULL) OR (?2 = 0 AND u.banned_at IS NULL))";
        let c = self.c();
        let total = c.query_row(&format!("SELECT COUNT(*) FROM users u {filter}"), params![search, banned], |r| r.get(0))?;
        let mut st = c.prepare(&format!("{} {filter} ORDER BY u.created DESC, u.rowid DESC LIMIT ?3 OFFSET ?4", Self::ADMIN_USER_SELECT))?;
        let rows = st.query_map(params![search, banned, limit, offset], Self::admin_user_from)?.collect::<R<Vec<_>>>()?;
        Ok((total, rows))
    }

    pub fn admin_user(&self, user_id: &str) -> R<Option<AdminUserRow>> {
        self.c().query_row(&format!("{} WHERE u.id = ?1", Self::ADMIN_USER_SELECT), [user_id], Self::admin_user_from).optional()
    }

    const ADMIN_PROJECT_SELECT: &'static str = "SELECT p.id, p.name, p.created, u.id, u.email, u.name, u.picture, u.banned_at IS NOT NULL, \
        (SELECT COUNT(*) FROM members WHERE project_id = p.id) FROM projects p JOIN users u ON u.id = p.owner_id";

    fn admin_project_from(r: &rusqlite::Row) -> R<AdminProjectRow> {
        Ok(AdminProjectRow { id: r.get(0)?, name: r.get(1)?, created: r.get(2)?, owner: user_from(r, 3)?, owner_banned: r.get(7)?, members: r.get(8)? })
    }

    /// Projects whose name or id, or whose owner's name or email, contain `search`, newest first.
    pub fn admin_projects(&self, search: &str, offset: i64, limit: i64) -> R<(i64, Vec<AdminProjectRow>)> {
        let filter = "WHERE (?1 = '' OR instr(lower(p.name), lower(?1)) > 0 OR instr(p.id, lower(?1)) > 0 \
            OR instr(lower(u.email), lower(?1)) > 0 OR instr(lower(u.name), lower(?1)) > 0)";
        let c = self.c();
        let total = c.query_row(&format!("SELECT COUNT(*) FROM projects p JOIN users u ON u.id = p.owner_id {filter}"), [search], |r| r.get(0))?;
        let mut st = c.prepare(&format!("{} {filter} ORDER BY p.created DESC, p.rowid DESC LIMIT ?2 OFFSET ?3", Self::ADMIN_PROJECT_SELECT))?;
        let rows = st.query_map(params![search, limit, offset], Self::admin_project_from)?.collect::<R<Vec<_>>>()?;
        Ok((total, rows))
    }

    pub fn admin_project(&self, id: &str) -> R<Option<AdminProjectRow>> {
        self.c().query_row(&format!("{} WHERE p.id = ?1", Self::ADMIN_PROJECT_SELECT), [id], Self::admin_project_from).optional()
    }

    /// The projects a user owns or edits, with their role, newest first.
    pub fn admin_projects_of(&self, user_id: &str) -> R<Vec<(AdminProjectRow, String)>> {
        let c = self.c();
        let mut st = c.prepare(&format!("{} JOIN members m ON m.project_id = p.id AND m.user_id = ?1 ORDER BY p.created DESC, p.rowid DESC", Self::ADMIN_PROJECT_SELECT.replace("SELECT p.id", "SELECT m.role, p.id")))?;
        let rows = st
            .query_map([user_id], |r| {
                let role: String = r.get(0)?;
                Ok((AdminProjectRow { id: r.get(1)?, name: r.get(2)?, created: r.get(3)?, owner: user_from(r, 4)?, owner_banned: r.get(8)?, members: r.get(9)? }, role))
            })?
            .collect::<R<Vec<_>>>()?;
        Ok(rows)
    }

    /// Totals across the server, at time `t`.
    pub fn admin_totals(&self, t: i64) -> R<AdminTotals> {
        let c = self.c();
        let day = 86400;
        c.query_row(
            "SELECT (SELECT COUNT(*) FROM users), (SELECT COUNT(*) FROM users WHERE banned_at IS NOT NULL), \
             (SELECT COUNT(*) FROM users WHERE last_seen >= ?1), (SELECT COUNT(*) FROM users WHERE last_seen >= ?2), \
             (SELECT COUNT(*) FROM users WHERE created >= ?2), (SELECT COUNT(*) FROM projects), \
             (SELECT COUNT(*) FROM projects WHERE created >= ?2), (SELECT COALESCE(SUM(bytes), 0) FROM samples)",
            params![t - 7 * day, t - 30 * day],
            |r| {
                Ok(AdminTotals {
                    users: r.get(0)?,
                    banned_users: r.get(1)?,
                    active_users_7d: r.get(2)?,
                    active_users_30d: r.get(3)?,
                    new_users_30d: r.get(4)?,
                    projects: r.get(5)?,
                    new_projects_30d: r.get(6)?,
                    samples_bytes: r.get(7)?,
                })
            },
        )
    }

    /// The role of a user in a project, if they are a member.
    pub fn role_in(&self, project: &str, user_id: &str) -> R<Option<String>> {
        self.c().query_row("SELECT role FROM members WHERE project_id = ?1 AND user_id = ?2", params![project, user_id], |r| r.get(0)).optional()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn db() -> Db {
        let dir = std::env::temp_dir().join(format!("daw-db-{}-{}", std::process::id(), new_id(6)));
        std::fs::create_dir_all(&dir).unwrap();
        Db::open(&dir.join("daw.sqlite")).unwrap()
    }

    #[test]
    fn invitations_become_memberships_on_sign_in() {
        let db = db();
        let owner = db.user_for_email("owner@example.com", None).unwrap();
        assert_eq!(owner.name, "owner");
        db.create_project("p1", "Song", &owner.id).unwrap();
        db.add_invite("p1", "friend@example.com", "editor").unwrap();
        assert!(db.members("p1").unwrap().iter().any(|m| m.pending && m.email == "friend@example.com"));
        let friend = db.sign_in_google("sub-1", "friend@example.com", "Friend", None).unwrap();
        let ms = db.members("p1").unwrap();
        assert!(ms.iter().any(|m| m.id == friend.id && !m.pending && m.role == "editor"));
        assert!(!ms.iter().any(|m| m.pending));
        // signing in again finds the same user by Google id even if the email changed
        let again = db.sign_in_google("sub-1", "friend@new.example.com", "Friend B", Some("pic")).unwrap();
        assert_eq!(again.id, friend.id);
        assert_eq!(again.picture.as_deref(), Some("pic"));
    }

    #[test]
    fn sessions_expire_and_extend() {
        let db = db();
        let u = db.user_for_email("a@example.com", Some("A")).unwrap();
        let t = db.new_session(&u.id).unwrap();
        assert_eq!(db.session_user(&t).unwrap().unwrap().id, u.id);
        assert!(db.session_user("nope").unwrap().is_none());
        // two days old: extended
        db.c().execute("UPDATE sessions SET expires = ?1", [now() + 28 * 86400]).unwrap();
        db.session_user(&t).unwrap();
        let e: i64 = db.c().query_row("SELECT expires FROM sessions", [], |r| r.get(0)).unwrap();
        assert!(e > now() + 29 * 86400);
        db.c().execute("UPDATE sessions SET expires = ?1", [now() - 1]).unwrap();
        assert!(db.session_user(&t).unwrap().is_none());
        let t2 = db.new_session(&u.id).unwrap();
        db.end_session(&t2).unwrap();
        assert!(db.session_user(&t2).unwrap().is_none());
    }

    #[test]
    fn emails_are_normalized() {
        assert_eq!(normalize_email("  Ann@Example.COM ").as_deref(), Some("ann@example.com"));
        for bad in ["", "ann", "@x.com", "ann@", "ann@x", "a b@x.com", "ann@.com"] {
            assert!(normalize_email(bad).is_none(), "{bad}");
        }
    }

    #[test]
    fn banned_users_lose_their_sessions() {
        let db = db();
        let u = db.user_for_email("a@example.com", Some("A")).unwrap();
        let other = db.user_for_email("b@example.com", Some("B")).unwrap();
        let t = db.new_session(&u.id).unwrap();
        let kept = db.new_session(&other.id).unwrap();
        assert!(!db.is_banned(&u.id).unwrap());
        assert!(db.ban(&u.id, Some("spam"), Some("admin@example.com")).unwrap());
        assert!(!db.ban("nobody", None, None).unwrap());
        assert!(db.is_banned(&u.id).unwrap());
        assert!(db.session_user(&t).unwrap().is_none());
        assert_eq!(db.session_user(&kept).unwrap().unwrap().id, other.id);
        // a session made anyway (a race with sign-in) is refused and removed
        let late = db.new_session(&u.id).unwrap();
        assert!(db.session_user(&late).unwrap().is_none());
        let n: i64 = db.c().query_row("SELECT COUNT(*) FROM sessions WHERE user_id = ?1", [&u.id], |r| r.get(0)).unwrap();
        assert_eq!(n, 0);
        // banning again keeps the date and updates the reason
        let first = db.admin_user(&u.id).unwrap().unwrap().banned_at.unwrap();
        db.c().execute("UPDATE users SET banned_at = ?2 WHERE id = ?1", params![u.id, first - 100]).unwrap();
        db.ban(&u.id, Some("still spam"), None).unwrap();
        let row = db.admin_user(&u.id).unwrap().unwrap();
        assert_eq!((row.banned_at, row.ban_reason.as_deref(), row.banned_by.as_deref()), (Some(first - 100), Some("still spam"), None));
        assert!(db.unban(&u.id).unwrap());
        let s = db.new_session(&u.id).unwrap();
        assert_eq!(db.session_user(&s).unwrap().unwrap().id, u.id);
        assert!(db.admin_user(&u.id).unwrap().unwrap().ban_reason.is_none());
    }

    #[test]
    fn admin_listings_and_totals() {
        let db = db();
        let a = db.user_for_email("ada@example.com", Some("Ada Lovelace")).unwrap();
        let b = db.user_for_email("bob@example.com", Some("Bob")).unwrap();
        db.create_project("p1", "First", &a.id).unwrap();
        db.create_project("p2", "Second", &a.id).unwrap();
        db.add_member("p2", &b.id, "editor").unwrap();
        db.add_sample(&SampleRow { id: "s1".into(), user_id: b.id.clone(), name: "kick".into(), seconds: 1.0, channels: 2, sample_rate: 48000, bytes: 1000, created: now() }, "s1.wav").unwrap();
        db.new_session(&a.id).unwrap();

        let (total, users) = db.admin_users("", None, 0, 50).unwrap();
        assert_eq!(total, 2);
        let ada = users.iter().find(|u| u.user.id == a.id).unwrap();
        assert_eq!((ada.projects_owned, ada.projects_shared, ada.samples), (2, 0, 0));
        assert!(ada.last_seen.is_some());
        let bob = users.iter().find(|u| u.user.id == b.id).unwrap();
        assert_eq!((bob.projects_owned, bob.projects_shared, bob.samples, bob.samples_bytes), (0, 1, 1, 1000));
        assert!(bob.last_seen.is_none());
        // search by name or email, any case; paging
        assert_eq!(db.admin_users("LOVELACE", None, 0, 50).unwrap().1[0].user.id, a.id);
        assert_eq!(db.admin_users("bob@", None, 0, 50).unwrap().0, 1);
        assert_eq!(db.admin_users("%", None, 0, 50).unwrap().0, 0, "no wildcards");
        let (total, page) = db.admin_users("", None, 1, 1).unwrap();
        assert_eq!((total, page.len()), (2, 1));
        // banned filter
        db.ban(&b.id, None, None).unwrap();
        assert_eq!(db.admin_users("", Some(true), 0, 50).unwrap().1[0].user.id, b.id);
        assert_eq!(db.admin_users("", Some(false), 0, 50).unwrap().1[0].user.id, a.id);

        let (total, projects) = db.admin_projects("", 0, 50).unwrap();
        assert_eq!(total, 2);
        let p2 = projects.iter().find(|p| p.id == "p2").unwrap();
        assert_eq!((p2.members, p2.owner.id.as_str(), p2.owner_banned), (2, a.id.as_str(), false));
        assert_eq!(db.admin_projects("ada@", 0, 50).unwrap().0, 2);
        assert_eq!(db.admin_projects("sec", 0, 50).unwrap().1[0].id, "p2");
        let of_bob = db.admin_projects_of(&b.id).unwrap();
        assert_eq!(of_bob.len(), 1);
        assert_eq!((of_bob[0].0.id.as_str(), of_bob[0].1.as_str()), ("p2", "editor"));
        assert_eq!(db.role_in("p2", &b.id).unwrap().as_deref(), Some("editor"));
        assert!(db.role_in("p1", &b.id).unwrap().is_none());

        let t = db.admin_totals(now()).unwrap();
        assert_eq!(t, AdminTotals { users: 2, banned_users: 1, active_users_7d: 1, active_users_30d: 1, new_users_30d: 2, projects: 2, new_projects_30d: 2, samples_bytes: 1000 });
    }

    #[test]
    fn an_older_file_gains_the_new_columns() {
        let dir = std::env::temp_dir().join(format!("daw-db-old-{}", new_id(6)));
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("daw.sqlite");
        {
            let c = Connection::open(&path).unwrap();
            c.execute_batch(SCHEMA).unwrap();
            c.execute("INSERT INTO users (id, google_sub, email, name, picture, created) VALUES ('u1', NULL, 'old@example.com', 'Old', NULL, 1)", []).unwrap();
        }
        let db = Db::open(&path).unwrap();
        let row = db.admin_user("u1").unwrap().unwrap();
        assert_eq!((row.user.email.as_str(), row.last_seen, row.banned_at), ("old@example.com", None, None));
        drop(db);
        Db::open(&path).unwrap(); // and again: nothing to add
    }
}
