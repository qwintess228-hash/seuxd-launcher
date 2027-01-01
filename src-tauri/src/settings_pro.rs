use std::{
    collections::{HashMap, HashSet},
    fs::{self, File},
    io::Read,
    os::windows::fs::MetadataExt,
    path::Path,
    process::Command,
    time::Duration,
};

use base64::{engine::general_purpose::STANDARD as B64, Engine};
use reqwest::Client;
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use sha1::{Digest, Sha1};
use tauri::AppHandle;

use crate::xmcl::{app_data_root, ensure_instance_dirs, is_valid_id};
use crate::xmcl_pro::{download_cached_file, store_in_sha1_cache};

const MODRINTH_API: &str = "https://api.modrinth.com/v2";

#[derive(Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct LauncherConfig {
    pub width: u32,
    pub height: u32,
    pub fullscreen: bool,
    pub jvm_preset: String,
    pub custom_jvm_args: String,
    pub on_launch: String,
}

impl Default for LauncherConfig {
    fn default() -> Self {
        Self {
            width: 1280,
            height: 720,
            fullscreen: false,
            jvm_preset: "g1gc".into(),
            custom_jvm_args: String::new(),
            on_launch: "keep".into(),
        }
    }
}

#[derive(Clone, Serialize)]
pub struct ModUpdateEntry {
    pub old_file: String,
    pub old_sha1: String,
    pub new_file: String,
    pub new_version: String,
    pub download_url: String,
    pub new_sha1: Option<String>,
}

#[derive(Clone, Serialize)]
pub struct CacheStats {
    pub bytes: u64,
    pub files: usize,
}

#[derive(Clone, Serialize, Deserialize)]
struct SharedModItem {
    file: String,
    sha1: String,
    url: Option<String>,
}

#[derive(Clone, Serialize, Deserialize)]
struct SharedPackCode {
    name: String,
    mc_version: String,
    loader: String,
    mods: Vec<SharedModItem>,
}

#[derive(Clone, Serialize)]
pub struct SharedImportResult {
    pub name: String,
    pub mc_version: String,
    pub loader: String,
    pub restored: usize,
    pub total: usize,
}

fn http_client() -> Result<Client, String> {
    Client::builder()
        .user_agent("seuuxd-launcher/0.8.0")
        .timeout(Duration::from_secs(60))
        .build()
        .map_err(|e| format!("Ошибка HTTP-клиента: {e}"))
}

fn sha1_of_file(path: &Path) -> Result<String, String> {
    let mut f = File::open(path).map_err(|e| e.to_string())?;
    let mut hasher = Sha1::new();
    let mut buf = [0u8; 16384];
    loop {
        match f.read(&mut buf) {
            Ok(0) => break,
            Ok(n) => hasher.update(&buf[..n]),
            Err(e) => return Err(e.to_string()),
        }
    }
    Ok(hex::encode(hasher.finalize()))
}

pub fn load_config_inner(root: &Path) -> LauncherConfig {
    let path = root.join("config.json");
    if let Ok(text) = fs::read_to_string(&path) {
        if let Ok(cfg) = serde_json::from_str::<LauncherConfig>(&text) {
            return cfg;
        }
    }
    LauncherConfig::default()
}

pub fn jvm_flags_for_preset(cfg: &LauncherConfig) -> Vec<String> {
    let mut flags: Vec<String> = match cfg.jvm_preset.as_str() {
        "g1gc" => [
            "-XX:+UseG1GC",
            "-XX:+ParallelRefProcEnabled",
            "-XX:MaxGCPauseMillis=200",
            "-XX:+UnlockExperimentalVMOptions",
            "-XX:+DisableExplicitGC",
            "-XX:G1NewSizePercent=30",
            "-XX:G1MaxNewSizePercent=40",
            "-XX:G1HeapRegionSize=8M",
            "-XX:G1ReservePercent=20",
            "-XX:InitiatingHeapOccupancyPercent=15",
        ]
        .iter()
        .map(|s| s.to_string())
        .collect(),
        "zgc" => [
            "-XX:+UseZGC",
            "-XX:+ZGenerational",
            "-XX:+AlwaysPreTouch",
            "-XX:+DisableExplicitGC",
        ]
        .iter()
        .map(|s| s.to_string())
        .collect(),
        _ => Vec::new(),
    };
    for token in cfg.custom_jvm_args.split_whitespace() {
        flags.push(token.to_string());
    }
    flags
}

#[tauri::command]
pub fn load_launcher_config(app: AppHandle) -> Result<LauncherConfig, String> {
    let root = app_data_root(&app)?;
    Ok(load_config_inner(&root))
}

#[tauri::command]
pub fn save_launcher_config(app: AppHandle, config: LauncherConfig) -> Result<LauncherConfig, String> {
    let root = app_data_root(&app)?;
    let clean = LauncherConfig {
        width: config.width.clamp(640, 7680),
        height: config.height.clamp(480, 4320),
        fullscreen: config.fullscreen,
        jvm_preset: match config.jvm_preset.as_str() {
            "g1gc" | "zgc" | "standard" => config.jvm_preset,
            _ => "standard".into(),
        },
        custom_jvm_args: config.custom_jvm_args.trim().to_string(),
        on_launch: match config.on_launch.as_str() {
            "minimize" | "close" | "keep" => config.on_launch,
            _ => "keep".into(),
        },
    };
    let text = serde_json::to_string_pretty(&clean).map_err(|e| e.to_string())?;
    fs::write(root.join("config.json"), text).map_err(|e| e.to_string())?;
    Ok(clean)
}

#[tauri::command]
pub fn get_cache_stats(app: AppHandle) -> Result<CacheStats, String> {
    let cache_dir = app_data_root(&app)?.join("cache");
    if !cache_dir.exists() {
        return Ok(CacheStats { bytes: 0, files: 0 });
    }
    let mut bytes = 0u64;
    let mut files = 0usize;
    for entry in fs::read_dir(&cache_dir).map_err(|e| e.to_string())?.flatten() {
        if let Ok(meta) = entry.metadata() {
            if meta.is_file() {
                bytes += meta.len();
                files += 1;
            }
        }
    }
    Ok(CacheStats { bytes, files })
}

#[tauri::command]
pub fn cleanup_unused_cache(app: AppHandle) -> Result<CacheStats, String> {
    let root = app_data_root(&app)?;
    let cache_dir = root.join("cache");
    if !cache_dir.exists() {
        return Ok(CacheStats { bytes: 0, files: 0 });
    }
    let mut used_hashes: HashSet<String> = HashSet::new();
    let instances_dir = root.join("instances");
    if let Ok(insts) = fs::read_dir(&instances_dir) {
        for inst in insts.flatten() {
            for sub in ["mods", "resourcepacks", "shaderpacks"] {
                if let Ok(entries) = fs::read_dir(inst.path().join(sub)) {
                    for e in entries.flatten() {
                        if e.path().is_file() {
                            if let Ok(h) = sha1_of_file(&e.path()) {
                                used_hashes.insert(h.to_lowercase());
                            }
                        }
                    }
                }
            }
        }
    }
    let mut removed_bytes = 0u64;
    let mut removed_files = 0usize;
    for entry in fs::read_dir(&cache_dir).map_err(|e| e.to_string())?.flatten() {
        let path = entry.path();
        if !path.is_file() {
            continue;
        }
        let name = entry.file_name().to_string_lossy().to_lowercase();
        let meta = entry.metadata().map_err(|e| e.to_string())?;
        let has_links = meta.number_of_links() > 1;
        if !used_hashes.contains(&name) && !has_links {
            removed_bytes += meta.len();
            if fs::remove_file(&path).is_ok() {
                removed_files += 1;
            }
        }
    }
    Ok(CacheStats {
        bytes: removed_bytes,
        files: removed_files,
    })
}

#[tauri::command]
pub fn open_launcher_root(app: AppHandle) -> Result<(), String> {
    let root = app_data_root(&app)?;
    Command::new("explorer")
        .arg(&root)
        .spawn()
        .map_err(|e| format!("Не удалось открыть Проводник: {e}"))?;
    Ok(())
}

#[tauri::command]
pub async fn install_smart_presets(
    app: AppHandle,
    instance_id: String,
    mc_version: String,
    loader: String,
    presets: Vec<String>,
) -> Result<Vec<String>, String> {
    if !is_valid_id(&instance_id) {
        return Err("Некорректный идентификатор сборки".into());
    }
    let root = app_data_root(&app)?;
    let game_dir = root.join("instances").join(&instance_id);
    ensure_instance_dirs(&game_dir)?;
    let http = http_client()?;

    let mut slugs: Vec<&str> = Vec::new();
    let is_fabric = loader == "fabric" || loader == "quilt";
    for p in &presets {
        match p.as_str() {
            "fps" => {
                if is_fabric {
                    slugs.extend(["fabric-api", "sodium", "lithium"]);
                } else {
                    slugs.push("embeddium");
                }
            }
            "shaders" => {
                slugs.push(if is_fabric { "iris" } else { "oculus" });
            }
            "voice" => slugs.push("simple-voice-chat"),
            "minimap" => slugs.push("xaeros-minimap"),
            _ => {}
        }
    }

    let mut installed = Vec::new();
    let mut seen = HashSet::new();
    for slug in slugs {
        if !seen.insert(slug) {
            continue;
        }
        let mut params = vec![("game_versions", json!([mc_version]).to_string())];
        if loader != "vanilla" {
            params.push(("loaders", json!([loader]).to_string()));
        }
        let Ok(resp) = http
            .get(format!("{MODRINTH_API}/project/{slug}/version"))
            .query(&params)
            .send()
            .await
        else {
            continue;
        };
        let Ok(versions) = resp.json::<Value>().await else { continue };
        let Some(first) = versions.as_array().and_then(|a| a.first()) else { continue };
        let Some(file_obj) = first
            .get("files")
            .and_then(|v| v.as_array())
            .and_then(|arr| {
                arr.iter()
                    .find(|f| f.get("primary").and_then(|b| b.as_bool()) == Some(true))
                    .or_else(|| arr.first())
            })
        else {
            continue;
        };
        let (Some(url), Some(fname)) = (
            file_obj.get("url").and_then(|v| v.as_str()),
            file_obj.get("filename").and_then(|v| v.as_str()),
        ) else {
            continue;
        };
        let sha1 = file_obj.pointer("/hashes/sha1").and_then(|v| v.as_str());
        let dest = game_dir.join("mods").join(fname);
        if download_cached_file(&http, &root, url, sha1, &dest).await.is_ok() {
            installed.push(fname.to_string());
        }
    }
    Ok(installed)
}

#[tauri::command]
pub async fn check_mod_updates(
    app: AppHandle,
    instance_id: String,
    mc_version: String,
    loader: String,
) -> Result<Vec<ModUpdateEntry>, String> {
    if !is_valid_id(&instance_id) {
        return Err("Некорректный идентификатор сборки".into());
    }
    let mods_dir = app_data_root(&app)?
        .join("instances")
        .join(&instance_id)
        .join("mods");
    if !mods_dir.exists() {
        return Ok(Vec::new());
    }

    let mut hash_to_file: HashMap<String, String> = HashMap::new();
    for entry in fs::read_dir(&mods_dir).map_err(|e| e.to_string())?.flatten() {
        let path = entry.path();
        if !path.is_file() {
            continue;
        }
        let name = entry.file_name().to_string_lossy().to_string();
        if !name.ends_with(".jar") {
            continue;
        }
        if let Ok(h) = sha1_of_file(&path) {
            hash_to_file.insert(h, name);
        }
    }
    if hash_to_file.is_empty() {
        return Ok(Vec::new());
    }

    let hashes: Vec<String> = hash_to_file.keys().cloned().collect();
    let loaders = if loader == "vanilla" {
        vec!["fabric".to_string()]
    } else {
        vec![loader]
    };

    let http = http_client()?;
    let resp = http
        .post(format!("{MODRINTH_API}/version_files/update"))
        .json(&json!({
            "hashes": hashes,
            "algorithm": "sha1",
            "loaders": loaders,
            "game_versions": [mc_version]
        }))
        .send()
        .await
        .map_err(|e| format!("Ошибка запроса обновлений Modrinth: {e}"))?;
    if !resp.status().is_success() {
        return Err(format!("Modrinth API ответил кодом {}", resp.status()));
    }
    let map: Value = resp.json().await.map_err(|e| e.to_string())?;
    let mut updates = Vec::new();
    if let Some(obj) = map.as_object() {
        for (old_hash, ver_obj) in obj {
            let Some(old_file) = hash_to_file.get(old_hash) else { continue };
            let Some(file_obj) = ver_obj
                .get("files")
                .and_then(|v| v.as_array())
                .and_then(|arr| {
                    arr.iter()
                        .find(|f| f.get("primary").and_then(|b| b.as_bool()) == Some(true))
                        .or_else(|| arr.first())
                })
            else {
                continue;
            };
            let new_sha1 = file_obj
                .pointer("/hashes/sha1")
                .and_then(|v| v.as_str())
                .map(String::from);
            if new_sha1.as_deref().map(|h| h.eq_ignore_ascii_case(old_hash)) == Some(true) {
                continue;
            }
            let (Some(url), Some(new_file)) = (
                file_obj.get("url").and_then(|v| v.as_str()),
                file_obj.get("filename").and_then(|v| v.as_str()),
            ) else {
                continue;
            };
            updates.push(ModUpdateEntry {
                old_file: old_file.clone(),
                old_sha1: old_hash.clone(),
                new_file: new_file.to_string(),
                new_version: ver_obj
                    .get("version_number")
                    .and_then(|v| v.as_str())
                    .unwrap_or("")
                    .to_string(),
                download_url: url.to_string(),
                new_sha1,
            });
        }
    }
    Ok(updates)
}

#[tauri::command]
pub async fn apply_mod_updates(
    app: AppHandle,
    instance_id: String,
    updates: Vec<ModUpdateEntry>,
) -> Result<usize, String> {
    if !is_valid_id(&instance_id) {
        return Err("Некорректный идентификатор сборки".into());
    }
    let root = app_data_root(&app)?;
    let mods_dir = root.join("instances").join(&instance_id).join("mods");
    let http = http_client()?;
    let mut done = 0usize;
    for item in updates {
        let dest = mods_dir.join(&item.new_file);
        download_cached_file(&http, &root, &item.download_url, item.new_sha1.as_deref(), &dest)
            .await?;
        store_in_sha1_cache(&root, item.new_sha1.as_deref(), &dest);
        if item.old_file != item.new_file {
            let _ = fs::remove_file(mods_dir.join(&item.old_file));
        }
        done += 1;
    }
    Ok(done)
}

#[tauri::command]
pub async fn export_coop_pack_code(
    app: AppHandle,
    instance_id: String,
    name: String,
    mc_version: String,
    loader: String,
) -> Result<String, String> {
    if !is_valid_id(&instance_id) {
        return Err("Некорректный идентификатор сборки".into());
    }
    let mods_dir = app_data_root(&app)?
        .join("instances")
        .join(&instance_id)
        .join("mods");
    let mut local_files: Vec<(String, String)> = Vec::new();
    if let Ok(entries) = fs::read_dir(&mods_dir) {
        for entry in entries.flatten() {
            let p = entry.path();
            if p.is_file() {
                let fname = entry.file_name().to_string_lossy().to_string();
                if fname.ends_with(".jar") {
                    if let Ok(h) = sha1_of_file(&p) {
                        local_files.push((fname, h));
                    }
                }
            }
        }
    }

    let mut url_by_hash: HashMap<String, String> = HashMap::new();
    if !local_files.is_empty() {
        if let Ok(http) = http_client() {
            let hashes: Vec<String> = local_files.iter().map(|(_, h)| h.clone()).collect();
            if let Ok(resp) = http
                .post(format!("{MODRINTH_API}/version_files"))
                .json(&json!({ "hashes": hashes, "algorithm": "sha1" }))
                .send()
                .await
            {
                if let Ok(map) = resp.json::<Value>().await {
                    if let Some(obj) = map.as_object() {
                        for (h, v) in obj {
                            if let Some(u) = v
                                .pointer("/files/0/url")
                                .and_then(|s| s.as_str())
                            {
                                url_by_hash.insert(h.to_lowercase(), u.to_string());
                            }
                        }
                    }
                }
            }
        }
    }

    let mods = local_files
        .into_iter()
        .map(|(file, sha1)| SharedModItem {
            url: url_by_hash.get(&sha1.to_lowercase()).cloned(),
            file,
            sha1,
        })
        .collect();

    let payload = SharedPackCode {
        name,
        mc_version,
        loader,
        mods,
    };
    let raw = serde_json::to_vec(&payload).map_err(|e| e.to_string())?;
    Ok(format!("SEUUXD1:{}", B64.encode(raw)))
}

#[tauri::command]
pub async fn import_coop_pack_code(
    app: AppHandle,
    instance_id: String,
    code: String,
) -> Result<SharedImportResult, String> {
    if !is_valid_id(&instance_id) {
        return Err("Некорректный идентификатор сборки".into());
    }
    let clean = code.trim();
    let json_bytes = if let Some(b64) = clean.strip_prefix("SEUUXD1:") {
        B64.decode(b64.as_bytes())
            .map_err(|_| "Некорректный код сборки".to_string())?
    } else {
        clean.as_bytes().to_vec()
    };
    let pack: SharedPackCode =
        serde_json::from_slice(&json_bytes).map_err(|e| format!("Ошибка разбора манифеста: {e}"))?;

    let root = app_data_root(&app)?;
    let game_dir = root.join("instances").join(&instance_id);
    ensure_instance_dirs(&game_dir)?;
    let http = http_client()?;
    let total = pack.mods.len();
    let mut restored = 0usize;

    for m in pack.mods {
        let dest = game_dir.join("mods").join(&m.file);
        if let Some(url) = m.url {
            if download_cached_file(&http, &root, &url, Some(&m.sha1), &dest)
                .await
                .is_ok()
            {
                restored += 1;
            }
        }
    }

    Ok(SharedImportResult {
        name: pack.name,
        mc_version: pack.mc_version,
        loader: pack.loader,
        restored,
        total,
    })
}
