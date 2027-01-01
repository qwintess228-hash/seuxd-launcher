use std::{
    collections::HashSet,
    fs::{self, File},
    io::{self, Read, Write},
    path::{Component, Path, PathBuf},
    time::Duration,
};

use base64::{engine::general_purpose::STANDARD as B64, Engine};
use futures_util::{stream, StreamExt};
use reqwest::Client;
use serde::Serialize;
use serde_json::{json, Value};
use sha1::{Digest, Sha1};
use tauri::{ipc::Channel, AppHandle, Emitter};
use zip::ZipArchive;

use crate::xmcl::{app_data_root, ensure_instance_dirs, is_valid_id, LaunchProgress};

const ADOPTIUM_ASSETS: &str = "https://api.adoptium.net/v3/assets/latest";
const MODRINTH_API: &str = "https://api.modrinth.com";
const NEOFORGE_META: &str = "https://maven.neoforged.net/releases/net/neoforged/neoforge";
const FORGE_PROMOS: &str = "https://files.minecraftforge.net/net/minecraftforge/forge/promotions_slim.json";

#[derive(Clone, Serialize)]
pub struct ScreenshotItem {
    pub name: String,
    pub size: u64,
    pub data_url: String,
}

#[derive(Clone, Serialize)]
pub struct MrpackImportResult {
    pub title: String,
    pub mc_version: String,
    pub loader: String,
    pub files_downloaded: usize,
}

fn client() -> Result<Client, String> {
    Client::builder()
        .user_agent("seuuxd-launcher/0.7.0")
        .timeout(Duration::from_secs(90))
        .build()
        .map_err(|e| format!("Ошибка HTTP-клиента: {e}"))
}

fn safe_join(base: &Path, rel: &str) -> Result<PathBuf, String> {
    let mut out = base.to_path_buf();
    for comp in Path::new(rel).components() {
        match comp {
            Component::Normal(p) => out.push(p),
            Component::CurDir => {}
            _ => return Err("Небезопасный путь в архиве".into()),
        }
    }
    Ok(out)
}

pub fn required_java_for_mc(mc_version: &str) -> u32 {
    let clean = mc_version.split('-').next().unwrap_or(mc_version);
    let mut nums = clean.split('.').filter_map(|s| s.parse::<u32>().ok());
    let major = nums.next().unwrap_or(1);
    let minor = nums.next().unwrap_or(21);
    let patch = nums.next().unwrap_or(0);
    if major > 1 {
        return 21;
    }
    if minor <= 16 {
        8
    } else if minor <= 19 || (minor == 20 && patch <= 4) {
        17
    } else {
        21
    }
}

fn find_javaw_recursive(dir: &Path, depth: u8) -> Option<PathBuf> {
    let exact = dir.join("bin").join("javaw.exe");
    if exact.exists() {
        return Some(exact);
    }
    if depth == 0 {
        return None;
    }
    for entry in fs::read_dir(dir).ok()?.flatten() {
        let p = entry.path();
        if p.is_dir() {
            if let Some(found) = find_javaw_recursive(&p, depth - 1) {
                return Some(found);
            }
        }
    }
    None
}

fn normalize_runtime_root(runtime_dir: &Path) {
    if runtime_dir.join("bin").join("javaw.exe").exists() {
        return;
    }
    let Some(found) = find_javaw_recursive(runtime_dir, 3) else {
        return;
    };
    let Some(jdk_root) = found.parent().and_then(|b| b.parent()).map(PathBuf::from) else {
        return;
    };
    if jdk_root == runtime_dir {
        return;
    }
    if let Ok(entries) = fs::read_dir(&jdk_root) {
        for entry in entries.flatten() {
            let src = entry.path();
            let dst = runtime_dir.join(entry.file_name());
            if !dst.exists() {
                let _ = fs::rename(&src, &dst);
            }
        }
    }
    let _ = fs::remove_dir_all(&jdk_root);
}

pub async fn ensure_portable_java(
    app: &AppHandle,
    channel: Option<&Channel<LaunchProgress>>,
    root: &Path,
    mc_version: &str,
) -> Result<PathBuf, String> {
    let ver = required_java_for_mc(mc_version);
    let runtime_dir = root.join("runtime").join(format!("java-{ver}"));
    let direct = runtime_dir.join("bin").join("javaw.exe");
    if direct.exists() {
        return Ok(direct);
    }
    if let Some(existing) = find_javaw_recursive(&runtime_dir, 2) {
        return Ok(existing);
    }

    let emit = |stage: &str, percent: u32| {
        let payload = LaunchProgress {
            stage: stage.to_string(),
            percent: percent.min(100),
        };
        let _ = app.emit("launch-progress", payload.clone());
        if let Some(ch) = channel {
            let _ = ch.send(payload);
        }
    };

    emit(&format!("Поиск портативной Java {ver} (Adoptium)"), 4);
    let http = client()?;
    let meta_url = format!(
        "{ADOPTIUM_ASSETS}/{ver}/hotspot?architecture=x64&image_type=jre&os=windows"
    );
    let assets: Value = http
        .get(&meta_url)
        .send()
        .await
        .map_err(|e| format!("Ошибка запроса Adoptium API: {e}"))?
        .json()
        .await
        .map_err(|e| format!("Ошибка ответа Adoptium API: {e}"))?;

    let zip_url = assets
        .as_array()
        .and_then(|arr| arr.first())
        .and_then(|item| item.pointer("/binary/package/link"))
        .and_then(|v| v.as_str())
        .ok_or_else(|| format!("Adoptium не вернул ссылку на Windows x64 JRE {ver}"))?
        .to_string();

    fs::create_dir_all(&runtime_dir).map_err(|e| e.to_string())?;
    let zip_path = root.join("runtime").join(format!("java-{ver}.zip"));

    let mut resp = http
        .get(&zip_url)
        .send()
        .await
        .map_err(|e| format!("Не удалось скачать Java {ver}: {e}"))?;
    if !resp.status().is_success() {
        return Err(format!("Adoptium вернул код {}", resp.status()));
    }
    let total = resp.content_length().unwrap_or(0);
    let mut downloaded: u64 = 0;
    let mut out = File::create(&zip_path).map_err(|e| e.to_string())?;
    let mut last_pct = 4u32;
    while let Some(chunk) = resp.chunk().await.map_err(|e| e.to_string())? {
        out.write_all(&chunk).map_err(|e| e.to_string())?;
        downloaded += chunk.len() as u64;
        if total > 0 {
            let pct = 4 + ((downloaded * 6) / total) as u32;
            if pct != last_pct {
                last_pct = pct;
                emit(&format!("Скачивание Java {ver} ({} МБ)", downloaded / 1_048_576), pct);
            }
        }
    }
    drop(out);

    emit(&format!("Распаковка Java {ver} в runtime/java-{ver}"), 11);
    let target = runtime_dir.clone();
    let archive = zip_path.clone();
    tauri::async_runtime::spawn_blocking(move || -> Result<(), String> {
        let f = File::open(&archive).map_err(|e| e.to_string())?;
        let mut zip = ZipArchive::new(f).map_err(|e| e.to_string())?;
        for i in 0..zip.len() {
            let mut entry = zip.by_index(i).map_err(|e| e.to_string())?;
            let dest = safe_join(&target, entry.name())?;
            if entry.is_dir() {
                fs::create_dir_all(&dest).map_err(|e| e.to_string())?;
            } else {
                if let Some(parent) = dest.parent() {
                    fs::create_dir_all(parent).map_err(|e| e.to_string())?;
                }
                let mut f_out = File::create(&dest).map_err(|e| e.to_string())?;
                io::copy(&mut entry, &mut f_out).map_err(|e| e.to_string())?;
            }
        }
        let _ = fs::remove_file(&archive);
        normalize_runtime_root(&target);
        Ok(())
    })
    .await
    .map_err(|e| e.to_string())??;

    let javaw = runtime_dir.join("bin").join("javaw.exe");
    if javaw.exists() {
        Ok(javaw)
    } else {
        find_javaw_recursive(&runtime_dir, 2)
            .ok_or_else(|| format!("Не найден bin/javaw.exe после распаковки Java {ver}"))
    }
}

pub fn link_from_sha1_cache(root: &Path, sha1: Option<&str>, dest: &Path) -> bool {
    let Some(hash) = sha1.map(str::trim).filter(|s| s.len() == 40) else {
        return false;
    };
    let cached = root.join("cache").join(hash.to_lowercase());
    if !cached.exists() {
        return false;
    }
    if let Some(parent) = dest.parent() {
        let _ = fs::create_dir_all(parent);
    }
    if dest.exists() {
        let _ = fs::remove_file(dest);
    }
    fs::hard_link(&cached, dest).is_ok() || fs::copy(&cached, dest).is_ok()
}

pub fn store_in_sha1_cache(root: &Path, sha1: Option<&str>, src: &Path) {
    let hash = match sha1.map(str::trim).filter(|s| s.len() == 40) {
        Some(h) => h.to_lowercase(),
        None => {
            let Ok(mut f) = File::open(src) else { return };
            let mut hasher = Sha1::new();
            let mut buf = [0u8; 16384];
            loop {
                match f.read(&mut buf) {
                    Ok(0) => break,
                    Ok(n) => hasher.update(&buf[..n]),
                    Err(_) => return,
                }
            }
            hex::encode(hasher.finalize())
        }
    };
    let cache_dir = root.join("cache");
    let _ = fs::create_dir_all(&cache_dir);
    let cached = cache_dir.join(hash);
    if !cached.exists() {
        if fs::hard_link(src, &cached).is_err() {
            let _ = fs::copy(src, &cached);
        }
    }
}

pub async fn download_cached_file(
    http: &Client,
    root: &Path,
    url: &str,
    sha1: Option<&str>,
    dest: &Path,
) -> Result<(), String> {
    if dest.exists() {
        store_in_sha1_cache(root, sha1, dest);
        return Ok(());
    }
    if link_from_sha1_cache(root, sha1, dest) {
        return Ok(());
    }
    if let Some(parent) = dest.parent() {
        fs::create_dir_all(parent).map_err(|e| e.to_string())?;
    }
    let bytes = http
        .get(url)
        .send()
        .await
        .map_err(|e| format!("Ошибка загрузки {url}: {e}"))?
        .error_for_status()
        .map_err(|e| format!("Сервер отклонил загрузку {url}: {e}"))?
        .bytes()
        .await
        .map_err(|e| e.to_string())?;
    fs::write(dest, &bytes).map_err(|e| e.to_string())?;
    store_in_sha1_cache(root, sha1, dest);
    Ok(())
}

pub async fn fetch_required_dependencies(
    root: &Path,
    game_dir: &Path,
    deps: &[Value],
    mc_version: Option<&str>,
    loader: Option<&str>,
) -> Vec<String> {
    let Ok(http) = client() else { return Vec::new() };
    let mut installed = Vec::new();
    let mut visited = HashSet::new();
    let mods_dir = game_dir.join("mods");
    let _ = fs::create_dir_all(&mods_dir);

    for dep in deps {
        if dep.get("dependency_type").and_then(|v| v.as_str()) != Some("required") {
            continue;
        }
        let Some(dep_id) = dep.get("project_id").and_then(|v| v.as_str()) else {
            continue;
        };
        if !visited.insert(dep_id.to_string()) {
            continue;
        }
        let mut params: Vec<(&str, String)> = Vec::new();
        if let Some(ver) = mc_version.filter(|s| !s.is_empty()) {
            params.push(("game_versions", json!([ver]).to_string()));
        }
        if let Some(ld) = loader.filter(|s| !s.is_empty() && *s != "vanilla") {
            params.push(("loaders", json!([ld]).to_string()));
        }
        let Ok(resp) = http
            .get(format!("{MODRINTH_API}/project/{dep_id}/version"))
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
        let (Some(dl), Some(fname)) = (
            file_obj.get("url").and_then(|v| v.as_str()),
            file_obj.get("filename").and_then(|v| v.as_str()),
        ) else {
            continue;
        };
        let sha1 = file_obj.pointer("/hashes/sha1").and_then(|v| v.as_str());
        let dest = mods_dir.join(fname);
        if download_cached_file(&http, root, dl, sha1, &dest).await.is_ok() {
            installed.push(fname.to_string());
        }
    }
    installed
}

#[tauri::command]
pub async fn import_local_mrpack(
    app: AppHandle,
    instance_id: String,
    mrpack_path: String,
) -> Result<MrpackImportResult, String> {
    if !is_valid_id(&instance_id) {
        return Err("Некорректный идентификатор сборки".into());
    }
    let archive_path = PathBuf::from(mrpack_path.trim().trim_matches('"'));
    if !archive_path.exists() {
        return Err("Файл .mrpack не найден".into());
    }
    let root = app_data_root(&app)?;
    let game_dir = root.join("instances").join(&instance_id);
    ensure_instance_dirs(&game_dir)?;

    let index_json: Value = {
        let f = File::open(&archive_path).map_err(|e| format!("Не удалось открыть .mrpack: {e}"))?;
        let mut zip = ZipArchive::new(f).map_err(|e| format!("Битый архив .mrpack: {e}"))?;
        let mut idx_text = String::new();
        zip.by_name("modrinth.index.json")
            .map_err(|_| "В архиве нет modrinth.index.json".to_string())?
            .read_to_string(&mut idx_text)
            .map_err(|e| e.to_string())?;
        for i in 0..zip.len() {
            let mut entry = zip.by_index(i).map_err(|e| e.to_string())?;
            let raw = entry.name().to_string();
            let rel = if let Some(r) = raw.strip_prefix("overrides/") {
                r
            } else if let Some(r) = raw.strip_prefix("client-overrides/") {
                r
            } else {
                continue;
            };
            if rel.is_empty() {
                continue;
            }
            let dest = safe_join(&game_dir, rel)?;
            if entry.is_dir() {
                fs::create_dir_all(&dest).map_err(|e| e.to_string())?;
            } else {
                if let Some(parent) = dest.parent() {
                    fs::create_dir_all(parent).map_err(|e| e.to_string())?;
                }
                let mut out = File::create(&dest).map_err(|e| e.to_string())?;
                io::copy(&mut entry, &mut out).map_err(|e| e.to_string())?;
            }
        }
        serde_json::from_str(&idx_text).map_err(|e| e.to_string())?
    };

    let http = client()?;
    let mut jobs: Vec<(String, Option<String>, PathBuf)> = Vec::new();
    if let Some(files) = index_json.get("files").and_then(|v| v.as_array()) {
        for item in files {
            if item.pointer("/env/client").and_then(|v| v.as_str()) == Some("unsupported") {
                continue;
            }
            let (Some(rel), Some(url)) = (
                item.get("path").and_then(|v| v.as_str()),
                item.get("downloads")
                    .and_then(|v| v.as_array())
                    .and_then(|a| a.first())
                    .and_then(|u| u.as_str()),
            ) else {
                continue;
            };
            let sha1 = item.pointer("/hashes/sha1").and_then(|v| v.as_str()).map(String::from);
            jobs.push((url.to_string(), sha1, safe_join(&game_dir, rel)?));
        }
    }

    let total = jobs.len();
    let results = stream::iter(jobs.into_iter().map(|(url, sha1, dest)| {
        let http = http.clone();
        let root = root.clone();
        async move { download_cached_file(&http, &root, &url, sha1.as_deref(), &dest).await }
    }))
    .buffer_unordered(12)
    .collect::<Vec<_>>()
    .await;
    for r in results {
        r?;
    }

    let title = index_json
        .get("name")
        .and_then(|v| v.as_str())
        .unwrap_or("Импортированная сборка")
        .to_string();
    let mc_version = index_json
        .pointer("/dependencies/minecraft")
        .and_then(|v| v.as_str())
        .unwrap_or("1.21.4")
        .to_string();
    let loader = if index_json.pointer("/dependencies/neoforge").is_some() {
        "neoforge"
    } else if index_json.pointer("/dependencies/forge").is_some() {
        "forge"
    } else if index_json.pointer("/dependencies/fabric-loader").is_some() {
        "fabric"
    } else {
        "vanilla"
    }
    .to_string();

    Ok(MrpackImportResult {
        title,
        mc_version,
        loader,
        files_downloaded: total,
    })
}

#[tauri::command]
pub async fn resolve_loader_version(loader: String, mc_version: String) -> Result<String, String> {
    let http = client()?;
    match loader.as_str() {
        "neoforge" => {
            let meta = http
                .get(format!("{NEOFORGE_META}/maven-metadata.xml"))
                .send()
                .await
                .map_err(|e| e.to_string())?
                .text()
                .await
                .map_err(|e| e.to_string())?;
            let prefix = mc_version.strip_prefix("1.").unwrap_or(&mc_version);
            let found = meta
                .split("<version>")
                .skip(1)
                .filter_map(|s| s.split("</version>").next())
                .filter(|v| v.starts_with(prefix))
                .last()
                .ok_or_else(|| format!("Не найдена версия NeoForge для {mc_version}"))?;
            Ok(found.to_string())
        }
        "forge" => {
            let promos: Value = http
                .get(FORGE_PROMOS)
                .send()
                .await
                .map_err(|e| e.to_string())?
                .json()
                .await
                .map_err(|e| e.to_string())?;
            let rec = promos.pointer(&format!("/promos/{mc_version}-recommended"));
            let lat = promos.pointer(&format!("/promos/{mc_version}-latest"));
            rec.or(lat)
                .and_then(|v| v.as_str())
                .map(String::from)
                .ok_or_else(|| format!("Не найдена версия Forge для {mc_version}"))
        }
        _ => Ok(mc_version),
    }
}

#[tauri::command]
pub fn list_instance_screenshots(
    app: AppHandle,
    instance_id: String,
) -> Result<Vec<ScreenshotItem>, String> {
    if !is_valid_id(&instance_id) {
        return Err("Некорректный идентификатор сборки".into());
    }
    let dir = app_data_root(&app)?
        .join("instances")
        .join(instance_id)
        .join("screenshots");
    fs::create_dir_all(&dir).map_err(|e| e.to_string())?;
    let mut items = Vec::new();
    for entry in fs::read_dir(&dir).map_err(|e| e.to_string())?.flatten() {
        let path = entry.path();
        if !path.is_file() {
            continue;
        }
        let name = entry.file_name().to_string_lossy().to_string();
        if !name.to_lowercase().ends_with(".png") {
            continue;
        }
        let bytes = fs::read(&path).map_err(|e| e.to_string())?;
        items.push(ScreenshotItem {
            name,
            size: bytes.len() as u64,
            data_url: format!("data:image/png;base64,{}", B64.encode(&bytes)),
        });
    }
    items.sort_by(|a, b| b.name.cmp(&a.name));
    Ok(items)
}
