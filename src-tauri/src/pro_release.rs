use std::{
    fs::{self, File},
    io::{self, Read, Write},
    path::{Component, Path, PathBuf},
    sync::Mutex,
    time::{Duration, SystemTime, UNIX_EPOCH},
};

use discord_rich_presence::{activity, DiscordIpc, DiscordIpcClient};
use reqwest::{Client, Proxy};
use serde::{Deserialize, Serialize};
use sysinfo::System;
use tauri::AppHandle;
use zip::{write::SimpleFileOptions, CompressionMethod, ZipWriter};

use crate::xmcl::{app_data_root, ensure_instance_dirs, is_valid_id};

const DISCORD_APP_ID: &str = "1214567890123456789";

#[derive(Default)]
pub struct RpcState {
    client: Mutex<Option<DiscordIpcClient>>,
}

#[derive(Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct ExtraPrefs {
    pub discord_rpc: bool,
    pub download_mirror: String,
    pub panorama_preset: String,
    pub custom_bg: String,
    pub accent: String,
    pub proxy_enabled: bool,
    pub proxy_url: String,
    pub auto_backup_worlds: bool,
}

impl Default for ExtraPrefs {
    fn default() -> Self {
        Self {
            discord_rpc: true,
            download_mirror: "official".into(),
            panorama_preset: "classic".into(),
            custom_bg: String::new(),
            accent: "emerald".into(),
            proxy_enabled: false,
            proxy_url: String::new(),
            auto_backup_worlds: true,
        }
    }
}

pub fn load_extra_prefs_inner(root: &Path) -> ExtraPrefs {
    let path = root.join("extra_prefs.json");
    if let Ok(text) = fs::read_to_string(&path) {
        if let Ok(parsed) = serde_json::from_str::<ExtraPrefs>(&text) {
            return parsed;
        }
    }
    ExtraPrefs::default()
}

pub fn build_proxied_client(root: &Path, user_agent: &str, timeout_secs: u64) -> Result<Client, String> {
    let prefs = load_extra_prefs_inner(root);
    let mut builder = Client::builder()
        .user_agent(user_agent)
        .timeout(Duration::from_secs(timeout_secs));
    if prefs.proxy_enabled {
        let p = prefs.proxy_url.trim();
        if !p.is_empty() {
            let proxy = Proxy::all(p).map_err(|e| format!("Некорректный URL прокси: {e}"))?;
            builder = builder.proxy(proxy);
        }
    }
    builder.build().map_err(|e| format!("Ошибка HTTP-клиента: {e}"))
}

pub fn rewrite_mirror_url(root: &Path, url: &str) -> Vec<String> {
    let prefs = load_extra_prefs_inner(root);
    if prefs.download_mirror != "bmclapi" {
        return vec![url.to_string()];
    }
    let mirrored = url
        .replace("https://mojang.com", "https://bangbang93.com")
        .replace("https://mojang.com", "https://bangbang93.com")
        .replace("https://mojang.com", "https://bangbang93.com")
        .replace("https://minecraft.net", "https://bangbang93.com")
        .replace("https://minecraft.net", "https://bangbang93.com");
    if mirrored != url {
        vec![mirrored, url.to_string()]
    } else {
        vec![url.to_string()]
    }
}

pub fn set_discord_activity_inner(rpc: &RpcState, details: &str, state_text: &str, enabled: bool) {
    let Ok(mut guard) = rpc.client.lock() else { return };
    if !enabled {
        if let Some(mut c) = guard.take() {
            let _ = c.close();
        }
        return;
    }
    if guard.is_none() {
        if let Ok(mut c) = DiscordIpcClient::new(DISCORD_APP_ID) {
            if c.connect().is_ok() {
                *guard = Some(c);
            }
        }
    }
    if let Some(c) = guard.as_mut() {
        let now = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap_or_default()
            .as_secs() as i64;
        let act = activity::Activity::new()
            .details(details)
            .state(state_text)
            .timestamps(activity::Timestamps::new().start(now));
        let _ = c.set_activity(act);
    }
}

#[tauri::command]
pub fn load_extra_prefs(app: AppHandle) -> Result<ExtraPrefs, String> {
    Ok(load_extra_prefs_inner(&app_data_root(&app)?))
}

#[tauri::command]
pub fn save_extra_prefs(
    app: AppHandle,
    rpc: tauri::State<'_, RpcState>,
    prefs: ExtraPrefs,
) -> Result<ExtraPrefs, String> {
    let root = app_data_root(&app)?;
    let clean = ExtraPrefs {
        discord_rpc: prefs.discord_rpc,
        download_mirror: if prefs.download_mirror == "bmclapi" {
            "bmclapi".into()
        } else {
            "official".into()
        },
        panorama_preset: match prefs.panorama_preset.as_str() {
            "classic" | "nether" | "end" => prefs.panorama_preset,
            _ => "classic".into(),
        },
        custom_bg: prefs.custom_bg,
        accent: match prefs.accent.as_str() {
            "emerald" | "blue" | "purple" | "orange" => prefs.accent,
            _ => "emerald".into(),
        },
        proxy_enabled: prefs.proxy_enabled,
        proxy_url: prefs.proxy_url.trim().to_string(),
        auto_backup_worlds: prefs.auto_backup_worlds,
    };
    let text = serde_json::to_string_pretty(&clean).map_err(|e| e.to_string())?;
    fs::write(root.join("extra_prefs.json"), text).map_err(|e| e.to_string())?;
    set_discord_activity_inner(&rpc, "В меню seuuxd launcher", "Готов к запуску", clean.discord_rpc);
    Ok(clean)
}

#[tauri::command]
pub fn update_discord_presence(
    app: AppHandle,
    rpc: tauri::State<'_, RpcState>,
    details: String,
    state_text: String,
) -> Result<(), String> {
    let root = app_data_root(&app)?;
    let prefs = load_extra_prefs_inner(&root);
    set_discord_activity_inner(&rpc, &details, &state_text, prefs.discord_rpc);
    Ok(())
}

fn safe_config_rel(rel: &str) -> Result<PathBuf, String> {
    let mut out = PathBuf::new();
    for comp in Path::new(rel).components() {
        match comp {
            Component::Normal(p) => out.push(p),
            Component::CurDir => {}
            _ => return Err("Небезопасный путь конфига".into()),
        }
    }
    Ok(out)
}

#[tauri::command]
pub fn list_instance_configs(app: AppHandle, instance_id: String) -> Result<Vec<String>, String> {
    if !is_valid_id(&instance_id) {
        return Err("Некорректный ID сборки".into());
    }
    let cfg_dir = app_data_root(&app)?
        .join("instances")
        .join(instance_id)
        .join("config");
    fs::create_dir_all(&cfg_dir).map_err(|e| e.to_string())?;
    let mut out = Vec::new();
    fn walk(base: &Path, cur: &Path, acc: &mut Vec<String>) {
        let Ok(entries) = fs::read_dir(cur) else { return };
        for entry in entries.flatten() {
            let p = entry.path();
            if p.is_dir() {
                walk(base, &p, acc);
            } else if let Some(ext) = p.extension().and_then(|s| s.to_str()) {
                let low = ext.to_lowercase();
                if matches!(low.as_str(), "toml" | "json" | "json5" | "properties" | "cfg") {
                    if let Ok(rel) = p.strip_prefix(base) {
                        acc.push(rel.to_string_lossy().replace('\\', "/"));
                    }
                }
            }
        }
    }
    walk(&cfg_dir, &cfg_dir, &mut out);
    out.sort();
    Ok(out)
}

#[tauri::command]
pub fn read_instance_config(
    app: AppHandle,
    instance_id: String,
    rel_path: String,
) -> Result<String, String> {
    if !is_valid_id(&instance_id) {
        return Err("Некорректный ID сборки".into());
    }
    let target = app_data_root(&app)?
        .join("instances")
        .join(instance_id)
        .join("config")
        .join(safe_config_rel(&rel_path)?);
    fs::read_to_string(&target).map_err(|e| format!("Не удалось прочитать файл: {e}"))
}

#[tauri::command]
pub fn write_instance_config(
    app: AppHandle,
    instance_id: String,
    rel_path: String,
    content: String,
) -> Result<(), String> {
    if !is_valid_id(&instance_id) {
        return Err("Некорректный ID сборки".into());
    }
    let target = app_data_root(&app)?
        .join("instances")
        .join(instance_id)
        .join("config")
        .join(safe_config_rel(&rel_path)?);
    if let Some(parent) = target.parent() {
        fs::create_dir_all(parent).map_err(|e| e.to_string())?;
    }
    fs::write(&target, content).map_err(|e| format!("Не удалось сохранить файл: {e}"))
}

#[tauri::command]
pub fn copy_options_txt(
    app: AppHandle,
    from_instance_id: String,
    to_instance_id: String,
) -> Result<String, String> {
    if !is_valid_id(&from_instance_id) || !is_valid_id(&to_instance_id) {
        return Err("Некорректный ID сборки".into());
    }
    let root = app_data_root(&app)?;
    let src = root.join("instances").join(&from_instance_id).join("options.txt");
    if !src.exists() {
        return Err("В выбранной сборке ещё нет файла options.txt".into());
    }
    let dst_dir = root.join("instances").join(&to_instance_id);
    ensure_instance_dirs(&dst_dir)?;
    fs::copy(&src, dst_dir.join("options.txt")).map_err(|e| e.to_string())?;
    Ok("Файл options.txt успешно перенесён".into())
}

#[tauri::command]
pub async fn test_proxy_connection(proxy_url: String) -> Result<String, String> {
    let clean = proxy_url.trim();
    if clean.is_empty() {
        return Err("Введите адрес прокси (http://... или socks5://...)".into());
    }
    let proxy = Proxy::all(clean).map_err(|e| format!("Некорректный прокси: {e}"))?;
    let client = Client::builder()
        .user_agent("seuuxd-launcher/0.11.0")
        .proxy(proxy)
        .timeout(Duration::from_secs(10))
        .build()
        .map_err(|e| e.to_string())?;
    let resp = client
        .get("https://ipify.org")
        .send()
        .await
        .map_err(|e| format!("Прокси не отвечает: {e}"))?;
    let ip = resp.text().await.unwrap_or_default();
    Ok(format!("Прокси работает! Внешний IP: {}", ip.trim()))
}

fn add_dir_to_zip(zip: &mut ZipWriter<File>, base: &Path, cur: &Path, opts: SimpleFileOptions) -> io::Result<()> {
    for entry in fs::read_dir(cur)? {
        let entry = entry?;
        let p = entry.path();
        let rel = p.strip_prefix(base).unwrap_or(&p).to_string_lossy().replace('\\', "/");
        if p.is_dir() {
            zip.add_directory(format!("{rel}/"), opts)?;
            add_dir_to_zip(zip, base, &p, opts)?;
        } else {
            zip.start_file(rel, opts)?;
            let mut f = File::open(&p)?;
            let mut buf = Vec::new();
            f.read_to_end(&mut buf)?;
            zip.write_all(&buf)?;
        }
    }
    Ok(())
}

pub fn create_worlds_backup_inner(root: &Path, instance_id: &str) -> Result<String, String> {
    let saves_dir = root.join("instances").join(instance_id).join("saves");
    if !saves_dir.exists() {
        return Err("Папка saves пока пуста".into());
    }
    let backup_dir = root.join("backups").join(instance_id);
    fs::create_dir_all(&backup_dir).map_err(|e| e.to_string())?;
    let ts = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_secs();
    let zip_name = format!("saves-{ts}.zip");
    let zip_path = backup_dir.join(&zip_name);
    let file = File::create(&zip_path).map_err(|e| e.to_string())?;
    let mut zip = ZipWriter::new(file);
    let opts = SimpleFileOptions::default().compression_method(CompressionMethod::Deflated);
    add_dir_to_zip(&mut zip, &saves_dir, &saves_dir, opts)
        .map_err(|e| format!("Ошибка упаковки мира: {e}"))?;
    zip.finish().map_err(|e| e.to_string())?;

    let mut existing: Vec<PathBuf> = fs::read_dir(&backup_dir)
        .map_err(|e| e.to_string())?
        .flatten()
        .map(|e| e.path())
        .filter(|p| p.extension().and_then(|s| s.to_str()) == Some("zip"))
        .collect();
    existing.sort();
    while existing.len() > 3 {
        let oldest = existing.remove(0);
        let _ = fs::remove_file(oldest);
    }
    Ok(zip_name)
}

#[tauri::command]
pub fn backup_instance_worlds(app: AppHandle, instance_id: String) -> Result<String, String> {
    if !is_valid_id(&instance_id) {
        return Err("Некорректный ID сборки".into());
    }
    let root = app_data_root(&app)?;
    let name = create_worlds_backup_inner(&root, &instance_id)?;
    Ok(format!("Бэкап создан: backups/{instance_id}/{name}"))
}

#[tauri::command]
pub fn build_support_diagnostics(
    app: AppHandle,
    instance_id: Option<String>,
    extra_log: Option<String>,
) -> Result<String, String> {
    let mut sys = System::new_all();
    sys.refresh_all();
    let total_gb = (sys.total_memory() as f64) / (1024.0 * 1024.0 * 1024.0);
    let free_gb = (sys.available_memory() as f64) / (1024.0 * 1024.0 * 1024.0);
    let cpu = sys
        .cpus()
        .first()
        .map(|c| c.brand().trim().to_string())
        .unwrap_or_else(|| "Неизвестно".into());

    let mut mods_list = Vec::new();
    if let Some(id) = instance_id.as_deref().filter(|s| is_valid_id(s)) {
        if let Ok(root) = app_data_root(&app) {
            let mods_dir = root.join("instances").join(id).join("mods");
            if let Ok(entries) = fs::read_dir(mods_dir) {
                for e in entries.flatten() {
                    mods_list.push(e.file_name().to_string_lossy().to_string());
                }
            }
        }
    }
    mods_list.sort();

    let log_tail = extra_log
        .unwrap_or_default()
        .lines()
        .rev()
        .take(50)
        .collect::<Vec<_>>()
        .into_iter()
        .rev()
        .collect::<Vec<_>>()
        .join("\n");

    Ok(format!(
        "=== seuuxd launcher Diagnostics ===\nLauncher: 0.11.0\nOS: {} {}\nCPU: {cpu}\nRAM: {:.1} ГБ свободно / {:.1} ГБ всего\nMods ({}): {}\n--- Last 50 log lines ---\n{}",
        System::name().unwrap_or_else(|| "Windows".into()),
        System::os_version().unwrap_or_default(),
        free_gb,
        total_gb,
        mods_list.len(),
        if mods_list.is_empty() { "—".into() } else { mods_list.join(", ") },
        if log_tail.is_empty() { "Лог пуст".into() } else { log_tail }
    ))
}
