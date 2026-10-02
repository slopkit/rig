use serde::{Deserialize, Serialize};

use crate::core::paths::Paths;

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct RuntimeConnectFile {
    pub url: String,
    pub token: String,
    #[serde(default, rename = "insecureTls")]
    pub insecure_tls: Option<bool>,
    #[serde(default)]
    pub port: Option<u16>,
}

pub fn read(paths: &Paths) -> Option<RuntimeConnectFile> {
    let text = std::fs::read_to_string(paths.runtime_connect_path()).ok()?;
    serde_json::from_str(&text).ok()
}

pub fn write(paths: &Paths, connect: &RuntimeConnectFile) -> std::io::Result<()> {
    let path = paths.runtime_connect_path();
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent)?;
    }
    let text = serde_json::to_string_pretty(connect).expect("serialize connect file");
    std::fs::write(path, format!("{text}\n"))
}
