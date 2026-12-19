//! The open projects. A project is opened (its song loaded, its playback thread started) the
//! first time someone uses it, and closed again after a while with no request and no client.

use crate::app::App;
use crate::store::Store;
use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::atomic::Ordering;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

pub struct Hub {
    projects_dir: PathBuf,
    public_url: String,
    open: Mutex<HashMap<String, (Arc<App>, Instant)>>,
}

const TOKEN_FILE: &str = ".token";

impl Hub {
    pub fn new(data: &Path, public_url: &str) -> Hub {
        Hub { projects_dir: data.join("projects"), public_url: public_url.to_string(), open: Mutex::new(HashMap::new()) }
    }

    pub fn dir(&self, id: &str) -> PathBuf {
        self.projects_dir.join(id)
    }

    /// The open project, opening it if needed.
    pub fn get(&self, id: &str) -> anyhow::Result<Arc<App>> {
        let mut open = self.open.lock().unwrap();
        if let Some((app, used)) = open.get_mut(id) {
            *used = Instant::now();
            return Ok(app.clone());
        }
        let dir = self.dir(id);
        if !dir.join("project.json").exists() {
            anyhow::bail!("the folder of project {id} is missing");
        }
        let app = App::new(id, Store::open(&dir)?, &self.public_url);
        open.insert(id.to_string(), (app.clone(), Instant::now()));
        Ok(app)
    }

    /// The project if it is open now (without opening it).
    pub fn peek(&self, id: &str) -> Option<Arc<App>> {
        self.open.lock().unwrap().get(id).map(|(a, _)| a.clone())
    }

    pub fn is_open(&self, id: &str) -> bool {
        self.open.lock().unwrap().contains_key(id)
    }

    /// Close a project (it is freed once the last request using it is done).
    pub fn close(&self, id: &str) {
        self.open.lock().unwrap().remove(id);
    }

    /// Close the projects nobody has used for `idle` and that have no client connected.
    pub fn close_idle(&self, idle: Duration) -> Vec<String> {
        let mut open = self.open.lock().unwrap();
        let stale: Vec<String> = open.iter().filter(|(_, (app, used))| used.elapsed() >= idle && app.clients.load(Ordering::Relaxed) == 0).map(|(id, _)| id.clone()).collect();
        for id in &stale {
            open.remove(id);
        }
        stale
    }

    /// The token agents use for a project (its folder's `.token`).
    pub fn agent_token(&self, id: &str) -> Option<String> {
        std::fs::read_to_string(self.dir(id).join(TOKEN_FILE)).ok().map(|t| t.trim().to_string()).filter(|t| !t.is_empty())
    }

    /// Give a project a new agent token; the old one stops working at once.
    pub fn new_agent_token(&self, id: &str) -> std::io::Result<String> {
        let token = crate::db::new_secret();
        write_private(&self.dir(id).join(TOKEN_FILE), &token)?;
        Ok(token)
    }
}

/// Write a file only its owner can read (tokens).
pub fn write_private(path: &Path, content: &str) -> std::io::Result<()> {
    std::fs::write(path, content)?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o600))?;
    }
    Ok(())
}
