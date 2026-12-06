//! Incremental-export state: remembers the last exported timestamp per chat, so
//! "增量导出" can start where the previous export ended.

use std::collections::BTreeMap;
use std::path::PathBuf;

#[derive(Default, serde::Serialize, serde::Deserialize)]
pub struct State {
    /// `group:<id>` / `friend:<id>` -> last exported message timestamp.
    pub chats: BTreeMap<String, i64>,
    /// Last used database directory (for convenience across launches).
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub db_dir: String,
    /// Last used work directory.
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub work_dir: String,
    /// `group:<id>` / `friend:<id>` of the chat selected in the GUI.
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub last_chat: String,
    /// 0 = follow system, 1 = light, 2 = dark.
    #[serde(default)]
    pub theme: u8,
    /// UI zoom factor (0.85–1.35), 0 in old files means default 1.0.
    #[serde(default)]
    pub font_scale: f32,
}

pub fn path() -> PathBuf {
    dirs::config_dir()
        .unwrap_or_else(|| PathBuf::from("."))
        .join("qqnt-export/state.json")
}

pub fn key(kind: &str, id: i64) -> String {
    format!("{}:{}", kind, id)
}

pub fn load() -> State {
    let p = path();
    std::fs::read_to_string(&p)
        .ok()
        .and_then(|s| serde_json::from_str(&s).ok())
        .unwrap_or_default()
}

pub fn save(st: &State) -> Result<(), String> {
    let p = path();
    if let Some(dir) = p.parent() {
        std::fs::create_dir_all(dir).map_err(|e| e.to_string())?;
    }
    let data = serde_json::to_string_pretty(st).map_err(|e| e.to_string())?;
    std::fs::write(&p, data).map_err(|e| e.to_string())
}

pub fn mark(kind: &str, id: i64, last_ts: i64) {
    let mut st = load();
    let k = key(kind, id);
    let cur = st.chats.get(&k).copied().unwrap_or(0);
    st.chats.insert(k, cur.max(last_ts));
    let _ = save(&st);
}

/// Persist the directories used by the GUI so the next launch starts in the
/// same place (they are plain paths, never message content).
pub fn save_prefs(db_dir: &str, work_dir: &str) {
    let mut st = load();
    st.db_dir = db_dir.to_string();
    st.work_dir = work_dir.to_string();
    let _ = save(&st);
}

pub fn remember_chat(kind: &str, id: i64) {
    let mut st = load();
    st.last_chat = key(kind, id);
    let _ = save(&st);
}
