use std::{
    collections::HashMap,
    fs::{self, File},
    io::{self, Read},
    path::{Component, Path, PathBuf},
    sync::{Mutex, OnceLock},
    time::{Duration, Instant, SystemTime, UNIX_EPOCH},
};

use base64::{engine::general_purpose::STANDARD as B64, Engine};
use reqwest::Client;
use serde::Serialize;
use serde_json::{json, Value};
use sha1::{Digest, Sha1};
use tauri::AppHandle;
use tokio::sync::{Mutex as AsyncMutex, Semaphore};
use zip::ZipArchive;

use crate::xmcl::{app_data_root, ensure_instance_dirs, is_valid_id};
use crate::xmcl_pro::download_cached_file;

const CF_API: &str = "https://api.curseforge.com/v1";
const MODRINTH_API: &str = "https://modrinth.com";
const QUILT_META: &str = "https://meta.quiltmc.org/v3";
const MS_CLIENT_ID: &str = "00000000402b5328";
const CF_CACHE_TTL_SECS: u64 = 15 * 60;
const CF_MIN_INTERVAL_MS: u64 = 350;

const CF_KEY_XOR: [u8; 60] = [0x4D, 0x2C, 0x6E, 0x18, 0x1C, 0xE2, 0xE7, 0x9D, 0xAC, 0xC1, 0xE6, 0xD6, 0xE9, 0x1D, 0x54, 0x38, 0x77, 0x68, 0x58, 0x03, 0xBC, 0x8E, 0xC6, 0x90, 0xA5, 0xDE, 0xFB, 0x96, 0x20, 0x19, 0x1A, 0x70, 0x40, 0x51, 0x1C, 0xA9, 0xFA, 0x9C, 0xCC, 0xD3, 0xF2, 0xC0, 0xC0, 0x10, 0x0C, 0x27, 0x4C, 0x6B, 0x09, 0x68, 0xB0, 0x81, 0xB9, 0x8D, 0xE2, 0xF3, 0xD8, 0xCA, 0x04, 0x0B];

fn decode_cf_key() -> String {
    let bytes: Vec<u8> = CF_KEY_XOR
        .iter()
        .enumerate()
        .map(|(i, b)| b ^ (0x5Au8 ^ ((i.wrapping_mul(17).wrapping_add(0x33)) as u8)))
        .collect();
    String::from_utf8(bytes).unwrap_or_default()
}

fn cf_semaphore() -> &'static Semaphore {
    static SEM: OnceLock<Semaphore> = OnceLock::new();
    SEM.get_or_init(|| Semaphore::new(2))
}

fn cf_last_request() -> &'static AsyncMutex<Option<Instant>> {
    static LAST: OnceLock<AsyncMutex<Option<Instant>>> = OnceLock::new();
    LAST.get_or_init(|| AsyncMutex::new(None))
}

fn cf_mem_cache() -> &'static Mutex<HashMap<String, (u64, String)>> {
    static CACHE: OnceLock<Mutex<HashMap<String, (u64, String)>>> = OnceLock::new();
    CACHE.get_or_init(|| Mutex::new(HashMap::new()))
}

fn now_unix() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_secs()
}

fn cache_key_hash(key: &str) -> String {
    let mut h = Sha1::new();
    h.update(key.as_bytes());
    hex::encode(h.finalize())
}

fn read_cf_cache(root: &Path, key: &str) -> Option<Value> {
    let now = now_unix();
    let hashed = cache_key_hash(key);
    if let Ok(guard) = cf_mem_cache().lock() {
        if let Some((ts, raw)) = guard.get(&hashed) {
            if now.saturating_sub(*ts) < CF_CACHE_TTL_SECS {
                if let Ok(v) = serde_json::from_str::<Value>(raw) {
                    return Some(v);
                }
            }
        }
    }
    let disk = root.join("cache").join("cf_meta").join(format!("{hashed}.json"));
    if let Ok(text) = fs::read_to_string(&disk) {
        if let Ok(wrapper) = serde_json::from_str::<Value>(&text) {
            let ts = wrapper.get("ts").and_then(|v| v.as_u64()).unwrap_or(0);
            if now.saturating_sub(ts) < CF_CACHE_TTL_SECS {
                if let Some(data) = wrapper.get("data") {
                    if let Ok(mut guard) = cf_mem_cache().lock() {
                        guard.insert(hashed, (ts, data.to_string()));
                    }
                    return Some(data.clone());
                }
            }
        }
    }
    None
}

fn write_cf_cache(root: &Path, key: &str, data: &Value) {
    let now = now_unix();
    let hashed = cache_key_hash(key);
    if let Ok(mut guard) = cf_mem_cache().lock() {
        guard.insert(hashed.clone(), (now, data.to_string()));
    }
    let dir = root.join("cache").join("cf_meta");
    let _ = fs::create_dir_all(&dir);
    let wrapped = json!({ "ts": now, "data": data });
    let _ = fs::write(dir.join(format!("{hashed}.json")), wrapped.to_string());
}

fn http() -> Result<Client, String> {
    Client::builder()
        .user_agent("seuuxd-launcher/0.9.0")
        .timeout(Duration::from_secs(30))
        .build()
        .map_err(|e| format!("Ошибка HTTP-клиента: {e}"))
}

async fn cf_get_json(root: &Path, url: &str) -> Result<Value, String> {
    if let Some(cached) = read_cf_cache(root, url) {
        return Ok(cached);
    }
    let _permit = cf_semaphore()
        .acquire()
        .await
        .map_err(|_| "Очередь запросов CurseForge закрыта".to_string())?;
    {
        let mut last = cf_last_request().lock().await;
        if let Some(prev) = *last {
            let elapsed = prev.elapsed();
            let min_gap = Duration::from_millis(CF_MIN_INTERVAL_MS);
            if elapsed < min_gap {
                tokio::time::sleep(min_gap - elapsed).await;
            }
        }
        *last = Some(Instant::now());
    }

    let client = http()?;
    let key = decode_cf_key();
    let resp = client
        .get(url)
        .header("x-api-key", &key)
        .send()
        .await
        .map_err(|e| format!("Ошибка CurseForge API: {e}"))?;

    if resp.status().as_u16() == 429 {
        let wait_secs = resp
            .headers()
            .get("retry-after")
            .and_then(|v| v.to_str().ok())
            .and_then(|s| s.parse::<u64>().ok())
            .unwrap_or(2)
            .min(10);
        tokio::time::sleep(Duration::from_secs(wait_secs)).await;
        return Err("RATE_LIMITED_429".into());
    }
    if !resp.status().is_success() {
        return Err(format!("CurseForge API вернул код {}", resp.status()));
    }
    let val: Value = resp.json().await.map_err(|e| e.to_string())?;
    write_cf_cache(root, url, &val);
    Ok(val)
}

#[derive(Clone, Serialize)]
pub struct MsDevicePrompt {
    pub user_code: String,
    pub device_code: String,
    pub verification_uri: String,
    pub interval: u64,
}

#[derive(Clone, Serialize)]
pub struct MsAccountSession {
    pub name: String,
    pub uuid: String,
    pub access_token: String,
    pub skin_url: Option<String>,
}

#[derive(Clone, Serialize)]
pub struct CatalogHit {
    pub project_id: String,
    pub title: String,
    pub description: String,
    pub icon_url: Option<String>,
    pub downloads: u64,
    pub source: String,
    pub fallback_used: bool,
}

#[derive(Clone, Serialize)]
pub struct ServiceHealth {
    pub name: String,
    pub ok: bool,
    pub latency_ms: u64,
}

#[derive(Clone, Serialize)]
pub struct NewsEntry {
    pub title: String,
    pub version: String,
    pub date: String,
    pub summary: String,
}

#[derive(Clone, Serialize)]
pub struct CfZipImportResult {
    pub title: String,
    pub mc_version: String,
    pub loader: String,
    pub downloaded: usize,
}

#[tauri::command]
pub async fn ms_device_begin() -> Result<MsDevicePrompt, String> {
    let client = http()?;
    let resp = client
        .post("https://microsoftonline.com")
        .form(&[
            ("client_id", MS_CLIENT_ID),
            ("scope", "XboxLive.signin offline_access"),
        ])
        .send()
        .await
        .map_err(|e| format!("Ошибка запроса кода Microsoft: {e}"))?;
    if !resp.status().is_success() {
        return Err(format!("Microsoft OAuth вернул код {}", resp.status()));
    }
    let data: Value = resp.json().await.map_err(|e| e.to_string())?;
    Ok(MsDevicePrompt {
        user_code: data.get("user_code").and_then(|v| v.as_str()).unwrap_or("").to_string(),
        device_code: data.get("device_code").and_then(|v| v.as_str()).unwrap_or("").to_string(),
        verification_uri: data
            .get("verification_uri")
            .and_then(|v| v.as_str())
            .unwrap_or("https://microsoft.com")
            .to_string(),
        interval: data.get("interval").and_then(|v| v.as_u64()).unwrap_or(5),
    })
}

#[tauri::command]
pub async fn ms_device_poll(device_code: String) -> Result<Option<MsAccountSession>, String> {
    let client = http()?;
    let token_resp = client
        .post("https://microsoftonline.com")
        .form(&[
            ("grant_type", "urn:ietf:params:oauth:grant-type:device_code"),
            ("client_id", MS_CLIENT_ID),
            ("device_code", device_code.trim()),
        ])
        .send()
        .await
        .map_err(|e| e.to_string())?;
    let token_json: Value = token_resp.json().await.map_err(|e| e.to_string())?;
    if let Some(err) = token_json.get("error").and_then(|v| v.as_str()) {
        if err == "authorization_pending" || err == "slow_down" {
            return Ok(None);
        }
        return Err(format!("Авторизация Microsoft отклонена: {err}"));
    }
    let ms_access = token_json
        .get("access_token")
        .and_then(|v| v.as_str())
        .ok_or("Нет access_token от Microsoft")?;

    let xbl: Value = client
        .post("https://xboxlive.com")
        .json(&json!({
            "Properties": {
                "AuthMethod": "RPS",
                "SiteName": "xboxlive.com",
                "RpsTicket": format!("d={ms_access}")
            },
            "RelyingParty": "http://xboxlive.com",
            "TokenType": "JWT"
        }))
        .send()
        .await
        .map_err(|e| e.to_string())?
        .json()
        .await
        .map_err(|e| e.to_string())?;
    let xbl_token = xbl.get("Token").and_then(|v| v.as_str()).ok_or("Нет Xbox Live токена")?;
    let uhs = xbl
        .pointer("/DisplayClaims/xui/0/uhs")
        .and_then(|v| v.as_str())
        .ok_or("Нет uhs от Xbox Live")?;

    let xsts: Value = client
        .post("https://xboxlive.com")
        .json(&json!({
            "Properties": {
                "SandboxId": "RETAIL",
                "UserTokens": [xbl_token]
            },
            "RelyingParty": "rp://minecraftservices.com",
            "TokenType": "JWT"
        }))
        .send()
        .await
        .map_err(|e| e.to_string())?
        .json()
        .await
        .map_err(|e| e.to_string())?;
    let xsts_token = xsts.get("Token").and_then(|v| v.as_str()).ok_or("Нет XSTS токена")?;

    let mc_auth: Value = client
        .post("https://minecraftservices.com")
        .json(&json!({
            "identityToken": format!("XBL3.0 x={uhs};{xsts_token}")
        }))
        .send()
        .await
        .map_err(|e| e.to_string())?
        .json()
        .await
        .map_err(|e| e.to_string())?;
    let mc_token = mc_auth
        .get("access_token")
        .and_then(|v| v.as_str())
        .ok_or("Не получен Minecraft Access Token")?
        .to_string();

    let profile: Value = client
        .get("https://minecraftservices.com")
        .bearer_auth(&mc_token)
        .send()
        .await
        .map_err(|e| e.to_string())?
        .json()
        .await
        .map_err(|e| e.to_string())?;
    let name = profile
        .get("name")
        .and_then(|v| v.as_str())
        .ok_or("На этом аккаунте Microsoft не найден профиль Minecraft")?
        .to_string();
    let uuid = profile.get("id").and_then(|v| v.as_str()).unwrap_or("").to_string();
    let skin_url = profile
        .pointer("/skins/0/url")
        .and_then(|v| v.as_str())
        .map(String::from);

    Ok(Some(MsAccountSession {
        name,
        uuid,
        access_token: mc_token,
        skin_url,
    }))
}

#[tauri::command]
pub fn save_offline_texture(
    app: AppHandle,
    account_id: String,
    kind: String,
    data_base64: String,
) -> Result<String, String> {
    if !is_valid_id(&account_id) {
        return Err("Некорректный ID профиля".into());
    }
    let clean_kind = match kind.as_str() {
        "skin" => "skin",
        "cape" => "cape",
        _ => return Err("Неверный тип текстуры".into()),
    };
    let raw = data_base64
        .split_once(',')
        .map(|(_, b)| b)
        .unwrap_or(&data_base64);
    let bytes = B64
        .decode(raw.as_bytes())
        .map_err(|_| "Не удалось декодировать PNG-файл".to_string())?;
    if !bytes.starts_with(b"\x89PNG") {
        return Err("Файл должен быть в формате PNG".into());
    }
    let dir = app_data_root(&app)?.join("skins").join(&account_id);
    fs::create_dir_all(&dir).map_err(|e| e.to_string())?;
    let dest = dir.join(format!("{clean_kind}.png"));
    fs::write(&dest, &bytes).map_err(|e| e.to_string())?;
    Ok(format!("data:image/png;base64,{}", B64.encode(&bytes)))
}

pub async fn prepare_custom_skin_loader(
    root: &Path,
    game_dir: &Path,
    player_name: &str,
    mc_version: &str,
    loader: &str,
) {
    let skins_root = root.join("skins");
    if !skins_root.exists() {
        return;
    }
    let mut found_skin: Option<PathBuf> = None;
    let mut found_cape: Option<PathBuf> = None;
    if let Ok(entries) = fs::read_dir(&skins_root) {
        for entry in entries.flatten() {
            let s = entry.path().join("skin.png");
            let c = entry.path().join("cape.png");
            if s.exists() {
                found_skin = Some(s);
            }
            if c.exists() {
                found_cape = Some(c);
            }
        }
    }
    if found_skin.is_none() && found_cape.is_none() {
        return;
    }

    let csl_dir = game_dir.join("CustomSkinLoader");
    let local_skins = csl_dir.join("LocalSkin").join("skins");
    let local_capes = csl_dir.join("LocalSkin").join("capes");
    let _ = fs::create_dir_all(&local_skins);
    let _ = fs::create_dir_all(&local_capes);
    if let Some(s) = found_skin {
        let _ = fs::copy(s, local_skins.join(format!("{player_name}.png")));
    }
    if let Some(c) = found_cape {
        let _ = fs::copy(c, local_capes.join(format!("{player_name}.png")));
    }
    let cfg = json!({
        "enable": true,
        "loadlist": [
            {
                "name": "LocalSkin",
                "type": "Legacy",
                "checkPNG": false,
                "skin": "LocalSkin/skins/{USERNAME}.png",
                "model": "auto",
                "cape": "LocalSkin/capes/{USERNAME}.png"
            }
        ]
    });
    let _ = fs::write(csl_dir.join("CustomSkinLoader.json"), cfg.to_string());

    if loader != "vanilla" {
        if let Ok(client) = http() {
            let params = [
                ("game_versions", json!([mc_version]).to_string()),
                ("loaders", json!([loader]).to_string()),
            ];
            if let Ok(resp) = client
                .get(format!("{MODRINTH_API}/project/customskinloader/version"))
                .query(&params)
                .send()
                .await
            {
                if let Ok(vers) = resp.json::<Value>().await {
                    if let Some(f) = vers
                        .as_array()
                        .and_then(|a| a.first())
                        .and_then(|v| v.pointer("/files/0"))
                    {
                        if let (Some(url), Some(fname)) = (
                            f.get("url").and_then(|v| v.as_str()),
                            f.get("filename").and_then(|v| v.as_str()),
                        ) {
                            let sha1 = f.pointer("/hashes/sha1").and_then(|v| v.as_str());
                            let _ = download_cached_file(
                                &client,
                                root,
                                url,
                                sha1,
                                &game_dir.join("mods").join(fname),
                            )
                            .await;
                        }
                    }
                }
            }
        }
    }
}

#[tauri::command]
pub async fn resolve_quilt_loader(mc_version: String) -> Result<String, String> {
    let client = http()?;
    let list: Value = client
        .get(format!("{QUILT_META}/versions/loader/{mc_version}"))
        .send()
        .await
        .map_err(|e| e.to_string())?
        .json()
        .await
        .map_err(|e| e.to_string())?;
    list.as_array()
        .and_then(|a| a.first())
        .and_then(|x| x.pointer("/loader/version"))
        .and_then(|v| v.as_str())
        .map(String::from)
        .ok_or_else(|| format!("Нет профиля Quilt для Minecraft {mc_version}"))
}

#[tauri::command]
pub async fn search_curseforge_mods(
    app: AppHandle,
    query: String,
    project_type: String,
    mc_version: Option<String>,
) -> Result<Vec<CatalogHit>, String> {
    let root = app_data_root(&app)?;
    let class_id = match project_type.as_str() {
        "modpack" => 4471,
        "resourcepack" => 12,
        "shader" => 6552,
        _ => 6,
    };
    let encoded_q: String = query
        .trim()
        .bytes()
        .flat_map(|b| match b {
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'_' | b'.' => vec![b as char],
            b' ' => vec!['+'],
            _ => format!("%{b:02X}").chars().collect(),
        })
        .collect();
    let mut url = format!(
        "{CF_API}/mods/search?gameId=432&classId={class_id}&sortField=2&sortOrder=desc&pageSize=18&searchFilter={encoded_q}"
    );
    if let Some(ver) = mc_version.as_deref().filter(|s| !s.is_empty()) {
        url.push_str(&format!("&gameVersion={ver}"));
    }

    match cf_get_json(&root, &url).await {
        Ok(val) => {
            let mut out = Vec::new();
            if let Some(arr) = val.get("data").and_then(|v| v.as_array()) {
                for item in arr {
                    let id = item.get("id").and_then(|v| v.as_u64()).unwrap_or(0).to_string();
                    out.push(CatalogHit {
                        project_id: id,
                        title: item.get("name").and_then(|v| v.as_str()).unwrap_or("").to_string(),
                        description: item.get("summary").and_then(|v| v.as_str()).unwrap_or("").to_string(),
                        icon_url: item.pointer("/logo/thumbnailUrl").and_then(|v| v.as_str()).map(String::from),
                        downloads: item.get("downloadCount").and_then(|v| v.as_u64()).unwrap_or(0),
                        source: "curseforge".into(),
                        fallback_used: false,
                    });
                }
            }
            Ok(out)
        }
        Err(_) => {
            let client = http()?;
            let facets = json!([[format!("project_type:{project_type}")]]).to_string();
            let mr: Value = client
                .get(format!("{MODRINTH_API}/search"))
                .query(&[
                    ("query", query.trim().to_string()),
                    ("facets", facets),
                    ("limit", "12".to_string()),
                ])
                .send()
                .await
                .map_err(|e| e.to_string())?
                .json()
                .await
                .map_err(|e| e.to_string())?;
            let mut out = Vec::new();
            if let Some(hits) = mr.get("hits").and_then(|v| v.as_array()) {
                for h in hits {
                    out.push(CatalogHit {
                        project_id: h.get("project_id").and_then(|v| v.as_str()).unwrap_or("").to_string(),
                        title: h.get("title").and_then(|v| v.as_str()).unwrap_or("").to_string(),
                        description: h.get("description").and_then(|v| v.as_str()).unwrap_or("").to_string(),
                        icon_url: h.get("icon_url").and_then(|v| v.as_str()).map(String::from),
                        downloads: h.get("downloads").and_then(|v| v.as_u64()).unwrap_or(0),
                        source: "modrinth".into(),
                        fallback_used: true,
                    });
                }
            }
            Ok(out)
        }
    }
}

fn safe_rel_join(base: &Path, rel: &str) -> Result<PathBuf, String> {
    let mut out = base.to_path_buf();
    for comp in Path::new(rel).components() {
        match comp {
            Component::Normal(p) => out.push(p),
            Component::CurDir => {}
            _ => return Err("Небезопасный путь в архиве CurseForge".into()),
        }
    }
    Ok(out)
}

#[tauri::command]
pub async fn import_curseforge_zip(
    app: AppHandle,
    instance_id: String,
    zip_path: String,
) -> Result<CfZipImportResult, String> {
    if !is_valid_id(&instance_id) {
        return Err("Некорректный идентификатор сборки".into());
    }
    let archive = PathBuf::from(zip_path.trim().trim_matches('"'));
    if !archive.exists() {
        return Err("ZIP-архив сборки CurseForge не найден".into());
    }
    let root = app_data_root(&app)?;
    let game_dir = root.join("instances").join(&instance_id);
    ensure_instance_dirs(&game_dir)?;

    let manifest: Value = {
        let f = File::open(&archive).map_err(|e| e.to_string())?;
        let mut zip = ZipArchive::new(f).map_err(|e| e.to_string())?;
        let mut raw = String::new();
        zip.by_name("manifest.json")
            .map_err(|_| "В ZIP-архиве нет manifest.json".to_string())?
            .read_to_string(&mut raw)
            .map_err(|e| e.to_string())?;
        let overrides_dir = serde_json::from_str::<Value>(&raw)
            .ok()
            .and_then(|v| v.get("overrides").and_then(|s| s.as_str()).map(String::from))
            .unwrap_or_else(|| "overrides".into());
        let prefix = format!("{}/", overrides_dir.trim_matches('/'));
        for i in 0..zip.len() {
            let mut entry = zip.by_index(i).map_err(|e| e.to_string())?;
            let name = entry.name().to_string();
            let Some(rel) = name.strip_prefix(&prefix) else { continue };
            if rel.is_empty() {
                continue;
            }
            let dest = safe_rel_join(&game_dir, rel)?;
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
        serde_json::from_str(&raw).map_err(|e| e.to_string())?
    };

    let client = http()?;
    let mut downloaded = 0usize;
    if let Some(files) = manifest.get("files").and_then(|v| v.as_array()) {
        for item in files {
            let (Some(pid), Some(fid)) = (
                item.get("projectID").and_then(|v| v.as_u64()),
                item.get("fileID").and_then(|v| v.as_u64()),
            ) else {
                continue;
            };
            let meta_url = format!("{CF_API}/mods/{pid}/files/{fid}");
            if let Ok(meta) = cf_get_json(&root, &meta_url).await {
                if let (Some(dl), Some(fname)) = (
                    meta.pointer("/data/downloadUrl").and_then(|v| v.as_str()),
                    meta.pointer("/data/fileName").and_then(|v| v.as_str()),
                ) {
                    let sha1 = meta
                        .pointer("/data/hashes")
                        .and_then(|v| v.as_array())
                        .and_then(|arr| arr.iter().find(|h| h.get("algo").and_then(|a| a.as_u64()) == Some(1)))
                        .and_then(|h| h.get("value"))
                        .and_then(|v| v.as_str());
                    if download_cached_file(&client, &root, dl, sha1, &game_dir.join("mods").join(fname))
                        .await
                        .is_ok()
                    {
                        downloaded += 1;
                    }
                }
            }
        }
    }

    let title = manifest
        .get("name")
        .and_then(|v| v.as_str())
        .unwrap_or("CurseForge сборка")
        .to_string();
    let mc_version = manifest
        .pointer("/minecraft/version")
        .and_then(|v| v.as_str())
        .unwrap_or("1.21.4")
        .to_string();
    let loader_id = manifest
        .pointer("/minecraft/modLoaders/0/id")
        .and_then(|v| v.as_str())
        .unwrap_or("fabric")
        .to_lowercase();
    let loader = if loader_id.contains("neoforge") {
        "neoforge"
    } else if loader_id.contains("forge") {
        "forge"
    } else if loader_id.contains("quilt") {
        "quilt"
    } else {
        "fabric"
    }
    .to_string();

    Ok(CfZipImportResult {
        title,
        mc_version,
        loader,
        downloaded,
    })
}

#[tauri::command]
pub async fn check_services_health() -> Vec<ServiceHealth> {
    let targets = [
        ("Mojang Auth", "https://minecraftservices.com"),
        ("Ely.by", "https://ely.by"),
        ("Modrinth API", "https://modrinth.com"),
        ("CurseForge API", "https://api.curseforge.com"),
    ];
    let Ok(client) = http() else { return Vec::new() };
    let mut out = Vec::new();
    for (name, url) in targets {
        let start = Instant::now();
        let ok = client.get(url).send().await.is_ok();
        out.push(ServiceHealth {
            name: name.to_string(),
            ok,
            latency_ms: start.elapsed().as_millis() as u64,
        });
    }
    out
}

#[tauri::command]
pub async fn fetch_mc_news() -> Vec<NewsEntry> {
    let Ok(client) = http() else { return Vec::new() };
    let Ok(resp) = client
        .get("https://mojang.com")
        .send()
        .await
    else {
        return Vec::new();
    };
    let Ok(val) = resp.json::<Value>().await else { return Vec::new() };
    val.get("entries")
        .and_then(|v| v.as_array())
        .map(|arr| {
            arr.iter()
                .take(4)
                .map(|e| NewsEntry {
                    title: e.get("title").and_then(|v| v.as_str()).unwrap_or("").to_string(),
                    version: e.get("version").and_then(|v| v.as_str()).unwrap_or("").to_string(),
                    date: e
                        .get("date")
                        .and_then(|v| v.as_str())
                        .unwrap_or("")
                        .chars()
                        .take(10)
                        .collect(),
                    summary: e.get("shortText").and_then(|v| v.as_str()).unwrap_or("").to_string(),
                })
                .collect()
        })
        .unwrap_or_default()
}
