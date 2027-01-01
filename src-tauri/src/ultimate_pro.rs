use std::{
    collections::{HashMap, HashSet},
    fs::{self, File},
    io::Read,
    path::{Path, PathBuf},
    time::{Duration, SystemTime, UNIX_EPOCH},
};

use flate2::read::GzDecoder;
use reqwest::Client;
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use sha1::{Digest, Sha1};
use sysinfo::System;
use tauri::AppHandle;
use zip::ZipArchive;

use crate::xmcl::{app_data_root, ensure_instance_dirs, is_valid_id};
use crate::xmcl_pro::download_cached_file;

const MODRINTH_API: &str = "https://api.modrinth.com";

#[derive(Clone, Serialize)]
pub struct ModGraphNode {
    pub file_name: String,
    pub mod_id: String,
    pub name: String,
    pub requires: Vec<String>,
    pub required_by: Vec<String>,
}

#[derive(Clone, Serialize)]
pub struct UpgradeReport {
    pub target_version: String,
    pub upgraded: Vec<String>,
    pub skipped: Vec<String>,
}

#[derive(Clone, Serialize)]
pub struct WorldNbtInfo {
    pub world_name: String,
    pub seed: String,
    pub game_mode: String,
    pub difficulty: String,
    pub size_bytes: u64,
    pub datapacks: Vec<String>,
}

#[derive(Clone, Serialize)]
pub struct DatapackHit {
    pub project_id: String,
    pub title: String,
    pub description: String,
}

#[derive(Clone, Default, Serialize, Deserialize)]
pub struct PlaytimeStats {
    pub total_seconds: u64,
    pub per_instance: HashMap<String, u64>,
}

#[derive(Clone, Serialize)]
pub struct GameProcessMetrics {
    pub running: bool,
    pub memory_mb: u64,
    pub cpu_percent: f32,
}

#[derive(Clone, Serialize)]
pub struct ExternalImportResult {
    pub name: String,
    pub mc_version: String,
    pub loader: String,
    pub copied_files: usize,
}

fn http_client() -> Result<Client, String> {
    Client::builder()
        .user_agent("seuuxd-launcher/1.0.0")
        .timeout(Duration::from_secs(60))
        .build()
        .map_err(|e| format!("Ошибка HTTP-клиента: {e}"))
}

fn sha1_hex(path: &Path) -> Option<String> {
    let mut f = File::open(path).ok()?;
    let mut hasher = Sha1::new();
    let mut buf = [0u8; 16384];
    loop {
        match f.read(&mut buf) {
            Ok(0) => break,
            Ok(n) => hasher.update(&buf[..n]),
            Err(_) => return None,
        }
    }
    Some(hex::encode(hasher.finalize()))
}

fn parse_jar_manifest(path: &Path, file_name: &str) -> (String, String, Vec<String>) {
    let fallback_id = file_name
        .trim_end_matches(".disabled")
        .trim_end_matches(".jar")
        .to_lowercase();
    let Ok(f) = File::open(path) else {
        return (fallback_id.clone(), fallback_id, Vec::new());
    };
    let Ok(mut zip) = ZipArchive::new(f) else {
        return (fallback_id.clone(), fallback_id, Vec::new());
    };

    if let Ok(mut entry) = zip.by_name("fabric.mod.json") {
        let mut raw = String::new();
        if entry.read_to_string(&mut raw).is_ok() {
            if let Ok(val) = serde_json::from_str::<Value>(&raw) {
                let id = val
                    .get("id")
                    .and_then(|v| v.as_str())
                    .unwrap_or(&fallback_id)
                    .to_lowercase();
                let name = val
                    .get("name")
                    .and_then(|v| v.as_str())
                    .unwrap_or(&id)
                    .to_string();
                let mut reqs = Vec::new();
                if let Some(obj) = val.get("depends").and_then(|v| v.as_object()) {
                    for k in obj.keys() {
                        let low = k.to_lowercase();
                        if !matches!(low.as_str(), "minecraft" | "java" | "fabricloader" | "quilt_loader") {
                            reqs.push(low);
                        }
                    }
                }
                reqs.sort();
                return (id, name, reqs);
            }
        }
    }

    for toml_name in ["META-INF/mods.toml", "META-INF/neoforge.mods.toml"] {
        if let Ok(mut entry) = zip.by_name(toml_name) {
            let mut raw = String::new();
            if entry.read_to_string(&mut raw).is_ok() {
                let mut mod_id = fallback_id.clone();
                let mut display = String::new();
                let mut reqs = Vec::new();
                let mut in_dep = false;
                for line in raw.lines() {
                    let t = line.trim();
                    if t.starts_with("[[dependencies") {
                        in_dep = true;
                        continue;
                    }
                    if let Some((_, rhs)) = t.split_once('=') {
                        let key = t.split('=').next().unwrap_or("").trim();
                        let val = rhs.trim().trim_matches('"').trim_matches('\'');
                        if !in_dep && key == "modId" && !val.is_empty() {
                            mod_id = val.to_lowercase();
                        } else if !in_dep && key == "displayName" && !val.is_empty() {
                            display = val.to_string();
                        } else if in_dep && key == "modId" {
                            let low = val.to_lowercase();
                            if !matches!(low.as_str(), "minecraft" | "forge" | "neoforge") {
                                reqs.push(low);
                            }
                        }
                    }
                }
                reqs.sort();
                reqs.dedup();
                return (
                    mod_id.clone(),
                    if display.is_empty() { mod_id } else { display },
                    reqs,
                );
            }
        }
    }

    (fallback_id.clone(), fallback_id, Vec::new())
}

#[tauri::command]
pub fn get_mod_dependency_graph(
    app: AppHandle,
    instance_id: String,
) -> Result<Vec<ModGraphNode>, String> {
    if !is_valid_id(&instance_id) {
        return Err("Некорректный ID сборки".into());
    }
    let mods_dir = app_data_root(&app)?
        .join("instances")
        .join(instance_id)
        .join("mods");
    if !mods_dir.exists() {
        return Ok(Vec::new());
    }
    let mut raw_nodes: Vec<(String, String, String, Vec<String>)> = Vec::new();
    for entry in fs::read_dir(&mods_dir).map_err(|e| e.to_string())?.flatten() {
        let p = entry.path();
        if !p.is_file() {
            continue;
        }
        let fname = entry.file_name().to_string_lossy().to_string();
        if !fname.ends_with(".jar") && !fname.ends_with(".jar.disabled") {
            continue;
        }
        let (id, name, reqs) = parse_jar_manifest(&p, &fname);
        raw_nodes.push((fname, id, name, reqs));
    }

    let mut rev: HashMap<String, Vec<String>> = HashMap::new();
    for (_, id, _, reqs) in &raw_nodes {
        for r in reqs {
            rev.entry(r.clone()).or_default().push(id.clone());
        }
    }

    let mut nodes: Vec<ModGraphNode> = raw_nodes
        .into_iter()
        .map(|(file_name, mod_id, name, requires)| {
            let mut required_by = rev.remove(&mod_id).unwrap_or_default();
            required_by.sort();
            required_by.dedup();
            ModGraphNode {
                file_name,
                mod_id,
                name,
                requires,
                required_by,
            }
        })
        .collect();
    nodes.sort_by(|a, b| a.file_name.to_lowercase().cmp(&b.file_name.to_lowercase()));
    Ok(nodes)
}

#[tauri::command]
pub async fn upgrade_instance_version(
    app: AppHandle,
    instance_id: String,
    target_version: String,
    loader: String,
) -> Result<UpgradeReport, String> {
    if !is_valid_id(&instance_id) {
        return Err("Некорректный ID сборки".into());
    }
    let root = app_data_root(&app)?;
    let mods_dir = root.join("instances").join(&instance_id).join("mods");
    if !mods_dir.exists() {
        return Ok(UpgradeReport {
            target_version,
            upgraded: Vec::new(),
            skipped: Vec::new(),
        });
    }

    let mut hash_map: HashMap<String, String> = HashMap::new();
    for entry in fs::read_dir(&mods_dir).map_err(|e| e.to_string())?.flatten() {
        let p = entry.path();
        if p.is_file() {
            let fname = entry.file_name().to_string_lossy().to_string();
            if fname.ends_with(".jar") {
                if let Some(h) = sha1_hex(&p) {
                    hash_map.insert(h, fname);
                }
            }
        }
    }
    if hash_map.is_empty() {
        return Ok(UpgradeReport {
            target_version,
            upgraded: Vec::new(),
            skipped: Vec::new(),
        });
    }

    let client = http_client()?;
    let hashes: Vec<String> = hash_map.keys().cloned().collect();
    let loaders = if loader == "vanilla" {
        vec!["fabric".to_string()]
    } else {
        vec![loader]
    };
    let resp: Value = client
        .post(format!("{MODRINTH_API}/version_files/update"))
        .json(&json!({
            "hashes": hashes,
            "algorithm": "sha1",
            "loaders": loaders,
            "game_versions": [target_version]
        }))
        .send()
        .await
        .map_err(|e| e.to_string())?
        .json()
        .await
        .map_err(|e| e.to_string())?;

    let mut upgraded = Vec::new();
    let mut matched_old = HashSet::new();
    if let Some(obj) = resp.as_object() {
        for (old_hash, ver_obj) in obj {
            let Some(old_name) = hash_map.get(old_hash) else { continue };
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
            let (Some(url), Some(new_name)) = (
                file_obj.get("url").and_then(|v| v.as_str()),
                file_obj.get("filename").and_then(|v| v.as_str()),
            ) else {
                continue;
            };
            let sha1 = file_obj.pointer("/hashes/sha1").and_then(|v| v.as_str());
            let dest = mods_dir.join(new_name);
            if download_cached_file(&client, &root, url, sha1, &dest).await.is_ok() {
                if old_name != new_name {
                    let _ = fs::remove_file(mods_dir.join(old_name));
                }
                matched_old.insert(old_hash.clone());
                upgraded.push(new_name.to_string());
            }
        }
    }

    let skipped: Vec<String> = hash_map
        .into_iter()
        .filter(|(h, _)| !matched_old.contains(h))
        .map(|(_, f)| f)
        .collect();

    Ok(UpgradeReport {
        target_version,
        upgraded,
        skipped,
    })
}

fn dir_size(path: &Path) -> u64 {
    let Ok(entries) = fs::read_dir(path) else { return 0 };
    let mut total = 0u64;
    for entry in entries.flatten() {
        let p = entry.path();
        if p.is_dir() {
            total += dir_size(&p);
        } else if let Ok(m) = p.metadata() {
            total += m.len();
        }
    }
    total
}

fn find_nbt_i64(bytes: &[u8], key: &str) -> Option<i64> {
    let kb = key.as_bytes();
    let len_be = (kb.len() as u16).to_be_bytes();
    let mut needle = Vec::with_capacity(3 + kb.len());
    needle.push(0x04);
    needle.extend_from_slice(&len_be);
    needle.extend_from_slice(kb);
    let pos = bytes.windows(needle.len()).position(|w| w == needle.as_slice())?;
    let val_start = pos + needle.len();
    if val_start + 8 > bytes.len() {
        return None;
    }
    Some(i64::from_be_bytes(bytes[val_start..val_start + 8].try_into().ok()?))
}

fn find_nbt_i32(bytes: &[u8], key: &str) -> Option<i32> {
    let kb = key.as_bytes();
    let len_be = (kb.len() as u16).to_be_bytes();
    let mut needle = Vec::with_capacity(3 + kb.len());
    needle.push(0x03);
    needle.extend_from_slice(&len_be);
    needle.extend_from_slice(kb);
    let pos = bytes.windows(needle.len()).position(|w| w == needle.as_slice())?;
    let val_start = pos + needle.len();
    if val_start + 4 > bytes.len() {
        return None;
    }
    Some(i32::from_be_bytes(bytes[val_start..val_start + 4].try_into().ok()?))
}

fn find_nbt_byte(bytes: &[u8], key: &str) -> Option<u8> {
    let kb = key.as_bytes();
    let len_be = (kb.len() as u16).to_be_bytes();
    let mut needle = Vec::with_capacity(3 + kb.len());
    needle.push(0x01);
    needle.extend_from_slice(&len_be);
    needle.extend_from_slice(kb);
    let pos = bytes.windows(needle.len()).position(|w| w == needle.as_slice())?;
    bytes.get(pos + needle.len()).copied()
}

#[tauri::command]
pub fn inspect_world_nbt(
    app: AppHandle,
    instance_id: String,
    world_name: String,
) -> Result<WorldNbtInfo, String> {
    if !is_valid_id(&instance_id) || world_name.contains('/') || world_name.contains('\\') {
        return Err("Некорректные параметры мира".into());
    }
    let world_dir = app_data_root(&app)?
        .join("instances")
        .join(instance_id)
        .join("saves")
        .join(&world_name);
    let level_dat = world_dir.join("level.dat");
    let mut raw_nbt = Vec::new();
    if let Ok(f) = File::open(&level_dat) {
        let mut gz = GzDecoder::new(f);
        let _ = gz.read_to_end(&mut raw_nbt);
    }
    let seed = find_nbt_i64(&raw_nbt, "seed")
        .or_else(|| find_nbt_i64(&raw_nbt, "RandomSeed"))
        .map(|s| s.to_string())
        .unwrap_or_else(|| "—".into());
    let game_mode = match find_nbt_i32(&raw_nbt, "GameType").unwrap_or(-1) {
        0 => "Выживание",
        1 => "Творческий",
        2 => "Приключение",
        3 => "Наблюдатель",
        _ => "Неизвестно",
    }
    .to_string();
    let difficulty = match find_nbt_byte(&raw_nbt, "Difficulty").unwrap_or(99) {
        0 => "Мирная",
        1 => "Лёгкая",
        2 => "Нормальная",
        3 => "Сложная",
        _ => "Неизвестно",
    }
    .to_string();

    let dp_dir = world_dir.join("datapacks");
    let _ = fs::create_dir_all(&dp_dir);
    let mut datapacks = Vec::new();
    if let Ok(entries) = fs::read_dir(&dp_dir) {
        for e in entries.flatten() {
            if e.path().is_file() {
                datapacks.push(e.file_name().to_string_lossy().to_string());
            }
        }
    }
    datapacks.sort();

    Ok(WorldNbtInfo {
        world_name,
        seed,
        game_mode,
        difficulty,
        size_bytes: dir_size(&world_dir),
        datapacks,
    })
}

#[tauri::command]
pub fn toggle_world_datapack(
    app: AppHandle,
    instance_id: String,
    world_name: String,
    file_name: String,
) -> Result<String, String> {
    if !is_valid_id(&instance_id)
        || world_name.contains('/')
        || world_name.contains('\\')
        || file_name.contains('/')
        || file_name.contains('\\')
    {
        return Err("Некорректное имя файла".into());
    }
    let dir = app_data_root(&app)?
        .join("instances")
        .join(instance_id)
        .join("saves")
        .join(world_name)
        .join("datapacks");
    let src = dir.join(&file_name);
    let next = if let Some(s) = file_name.strip_suffix(".disabled") {
        s.to_string()
    } else {
        format!("{file_name}.disabled")
    };
    fs::rename(&src, dir.join(&next)).map_err(|e| e.to_string())?;
    Ok(next)
}

#[tauri::command]
pub async fn search_modrinth_datapacks(query: String) -> Result<Vec<DatapackHit>, String> {
    let client = http_client()?;
    let facets = json!([["project_type:datapack"]]).to_string();
    let resp: Value = client
        .get(format!("{MODRINTH_API}/search"))
        .query(&[
            ("query", query.trim().to_string()),
            ("facets", facets),
            ("limit", "10".to_string()),
        ])
        .send()
        .await
        .map_err(|e| e.to_string())?
        .json()
        .await
        .map_err(|e| e.to_string())?;
    Ok(resp
        .get("hits")
        .and_then(|v| v.as_array())
        .map(|arr| {
            arr.iter()
                .map(|h| DatapackHit {
                    project_id: h.get("project_id").and_then(|v| v.as_str()).unwrap_or("").to_string(),
                    title: h.get("title").and_then(|v| v.as_str()).unwrap_or("").to_string(),
                    description: h.get("description").and_then(|v| v.as_str()).unwrap_or("").to_string(),
                })
                .collect()
        })
        .unwrap_or_default())
}

#[tauri::command]
pub async fn install_world_datapack(
    app: AppHandle,
    instance_id: String,
    world_name: String,
    project_id: String,
) -> Result<String, String> {
    if !is_valid_id(&instance_id) || world_name.contains('/') || world_name.contains('\\') {
        return Err("Некорректные параметры мира".into());
    }
    let root = app_data_root(&app)?;
    let dp_dir = root
        .join("instances")
        .join(instance_id)
        .join("saves")
        .join(world_name)
        .join("datapacks");
    fs::create_dir_all(&dp_dir).map_err(|e| e.to_string())?;
    let client = http_client()?;
    let vers: Value = client
        .get(format!("{MODRINTH_API}/project/{project_id}/version"))
        .send()
        .await
        .map_err(|e| e.to_string())?
        .json()
        .await
        .map_err(|e| e.to_string())?;
    let f = vers
        .as_array()
        .and_then(|a| a.first())
        .and_then(|v| v.pointer("/files/0"))
        .ok_or("Файл датапака не найден")?;
    let url = f.get("url").and_then(|v| v.as_str()).ok_or("Нет URL датапака")?;
    let fname = f.get("filename").and_then(|v| v.as_str()).ok_or("Нет имени файла")?;
    let sha1 = f.pointer("/hashes/sha1").and_then(|v| v.as_str());
    download_cached_file(&client, &root, url, sha1, &dp_dir.join(fname)).await?;
    Ok(format!("Датапак {fname} установлен в мир"))
}

pub fn record_playtime_secs(root: &Path, instance_id: &str, secs: u64) {
    if secs == 0 {
        return;
    }
    let path = root.join("playtime.json");
    let mut stats: PlaytimeStats = fs::read_to_string(&path)
        .ok()
        .and_then(|t| serde_json::from_str(&t).ok())
        .unwrap_or_default();
    stats.total_seconds += secs;
    *stats.per_instance.entry(instance_id.to_string()).or_insert(0) += secs;
    if let Ok(raw) = serde_json::to_string_pretty(&stats) {
        let _ = fs::write(&path, raw);
    }
}

#[tauri::command]
pub fn get_playtime_stats(app: AppHandle) -> Result<PlaytimeStats, String> {
    let path = app_data_root(&app)?.join("playtime.json");
    Ok(fs::read_to_string(&path)
        .ok()
        .and_then(|t| serde_json::from_str(&t).ok())
        .unwrap_or_default())
}

#[tauri::command]
pub fn get_game_process_metrics() -> GameProcessMetrics {
    let mut sys = System::new();
    sys.refresh_processes(sysinfo::ProcessesToUpdate::All);
    let mut mem_bytes = 0u64;
    let mut cpu = 0f32;
    let mut found = false;
    for proc in sys.processes().values() {
    let name = proc.name().to_string_lossy().to_lowercase();
        if name == "javaw.exe" || name == "java.exe" {
            found = true;
            mem_bytes += proc.memory();
            cpu += proc.cpu_usage();
        }
    }
    GameProcessMetrics {
        running: found,
        memory_mb: mem_bytes / (1024 * 1024),
        cpu_percent: (cpu * 10.0).round() / 10.0,
    }
}

fn copy_dir_recursive(src: &Path, dst: &Path) -> usize {
    let Ok(entries) = fs::read_dir(src) else { return 0 };
    let _ = fs::create_dir_all(dst);
    let mut count = 0usize;
    for entry in entries.flatten() {
        let s = entry.path();
        let d = dst.join(entry.file_name());
        if s.is_dir() {
            count += copy_dir_recursive(&s, &d);
        } else if s.is_file() {
            if fs::hard_link(&s, &d).is_ok() || fs::copy(&s, &d).is_ok() {
                count += 1;
            }
        }
    }
    count
}

#[tauri::command]
pub fn import_external_launcher_instance(
    app: AppHandle,
    instance_id: String,
    source_path: String,
) -> Result<ExternalImportResult, String> {
    if !is_valid_id(&instance_id) {
        return Err("Некорректный ID сборки".into());
    }
    let raw = PathBuf::from(source_path.trim().trim_matches('"'));
    if !raw.exists() {
        return Err("Указанная папка не найдена".into());
    }
    let mc_root = if raw.join(".minecraft").is_dir() {
        raw.join(".minecraft")
    } else if raw.join("minecraft").is_dir() {
        raw.join("minecraft")
    } else {
        raw.clone()
    };

    let dst = app_data_root(&app)?.join("instances").join(&instance_id);
    ensure_instance_dirs(&dst)?;

    let mut copied = 0usize;
    for sub in ["mods", "resourcepacks", "shaderpacks", "config", "saves"] {
        let s = mc_root.join(sub);
        if s.is_dir() {
            copied += copy_dir_recursive(&s, &dst.join(sub));
        }
    }
    if mc_root.join("options.txt").is_file() {
        let _ = fs::copy(mc_root.join("options.txt"), dst.join("options.txt"));
        copied += 1;
    }

    let mut mc_version = "1.21.4".to_string();
    let mut loader = "fabric".to_string();
    let mmc_pack = raw.join("mmc-pack.json");
    if let Ok(text) = fs::read_to_string(&mmc_pack) {
        if let Ok(val) = serde_json::from_str::<Value>(&text) {
            if let Some(comps) = val.get("components").and_then(|v| v.as_array()) {
                for c in comps {
                    let uid = c.get("uid").and_then(|v| v.as_str()).unwrap_or("");
                    let ver = c.get("version").and_then(|v| v.as_str()).unwrap_or("");
                    if uid == "net.minecraft" && !ver.is_empty() {
                        mc_version = ver.to_string();
                    } else if uid.contains("neoforge") {
                        loader = "neoforge".into();
                    } else if uid.contains("forge") {
                        loader = "forge".into();
                    } else if uid.contains("quilt") {
                        loader = "quilt".into();
                    } else if uid.contains("fabric") {
                        loader = "fabric".into();
                    }
                }
            }
        }
    }

    let name = raw
        .file_name()
        .and_then(|s| s.to_str())
        .unwrap_or("Импорт из лаунчера")
        .to_string();
    let _ = SystemTime::now().duration_since(UNIX_EPOCH);

    Ok(ExternalImportResult {
        name,
        mc_version,
        loader,
        copied_files: copied,
    })
}
