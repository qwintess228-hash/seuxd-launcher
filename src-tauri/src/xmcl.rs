use std::{
    collections::HashSet,
    env,
    fs::{self, File},
    io::{self, BufRead, BufReader, Read},
    path::{Component, Path, PathBuf},
    process::{Command, Stdio},
    sync::{
        atomic::{AtomicBool, AtomicUsize, Ordering},
        Arc,
    },
    time::Duration,
};

use futures_util::{stream, StreamExt};
use md5::{Digest as Md5Digest, Md5};
use reqwest::Client;
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use sha1::Sha1;
use tauri::{ipc::Channel, AppHandle, Emitter, Manager};
use zip::ZipArchive;

const MOJANG_MANIFEST: &str = concat!("https://", "piston-meta.", "mojang.com", "/mc/game/version_manifest_v2.json");
const FABRIC_META: &str = concat!("https://", "meta.", "fabricmc.net", "/v2");
const MODRINTH_API: &str = concat!("https://", "api.", "modrinth.com", "/v2");
const RESOURCES_BASE: &str = concat!("https://", "resources.download.", "minecraft.net");
const LIBRARIES_BASE: &str = concat!("https://", "libraries.", "minecraft.net");
const AUTHLIB_INJECTOR_API: &str = concat!("https://", "authlib-injector.", "yushi.moe", "/artifact/latest.json");

#[derive(Clone, Serialize)]
pub struct LaunchProgress {
    pub stage: String,
    pub percent: u32,
}

#[derive(Clone, Serialize)]
pub struct InstanceFileItem {
    pub name: String,
    pub enabled: bool,
    pub size: u64,
    pub is_dir: bool,
}

#[derive(Clone, Serialize)]
pub struct InstallModrinthResult {
    pub message: String,
    pub project_type: String,
    pub version: Option<String>,
    pub loader: Option<String>,
    pub title: String,
    pub icon_url: Option<String>,
}

#[derive(Clone, Serialize)]
pub struct ElybySession {
    pub name: String,
    pub uuid: String,
    pub access_token: String,
}

#[derive(Clone, Deserialize)]
pub struct LaunchOptions {
    pub instance_id: String,
    pub version: String,
    pub loader: String,
    pub memory_gb: u32,
    pub player_name: String,
    #[serde(default)]
    pub uuid: Option<String>,
    #[serde(default)]
    pub access_token: Option<String>,
    #[serde(default)]
    pub elyby: bool,
    #[serde(default)]
    pub server_host: Option<String>,
    #[serde(default)]
    pub server_port: Option<u16>,
}

struct DownloadJob {
    url: String,
    dest: PathBuf,
    sha1: Option<String>,
}

pub fn app_data_root(app: &AppHandle) -> Result<PathBuf, String> {
    let default_dir = app
        .path()
        .app_data_dir()
        .map_err(|e| format!("Не найдена папка данных: {e}"))?;
    fs::create_dir_all(&default_dir)
        .map_err(|e| format!("Не удалось создать папку данных: {e}"))?;

    let pointer_file = default_dir.join("data_dir.txt");
    let chosen = if let Ok(raw) = fs::read_to_string(&pointer_file) {
        let trimmed = raw.trim().trim_matches('"');
        if !trimmed.is_empty() {
            PathBuf::from(trimmed)
        } else if Path::new("D:\\").exists() {
            PathBuf::from("D:\\seuuxd-minecraft")
        } else {
            default_dir.clone()
        }
    } else if Path::new("D:\\").exists() {
        PathBuf::from("D:\\seuuxd-minecraft")
    } else {
        default_dir.clone()
    };

    if fs::create_dir_all(&chosen).is_ok() {
        Ok(chosen)
    } else {
        Ok(default_dir)
    }
}

#[tauri::command]
pub fn get_data_dir(app: AppHandle) -> Result<String, String> {
    Ok(app_data_root(&app)?.to_string_lossy().to_string())
}

#[tauri::command]
pub fn set_data_dir(app: AppHandle, path: String) -> Result<String, String> {
    let clean = path.trim().trim_matches('"');
    if clean.is_empty() {
        return Err("Укажите путь к папке".into());
    }
    let target = PathBuf::from(clean);
    fs::create_dir_all(&target).map_err(|e| format!("Не удалось создать папку: {e}"))?;
    let default_dir = app
        .path()
        .app_data_dir()
        .map_err(|e| format!("Не найдена папка данных: {e}"))?;
    fs::create_dir_all(&default_dir).map_err(|e| e.to_string())?;
    fs::write(default_dir.join("data_dir.txt"), clean).map_err(|e| e.to_string())?;
    Ok(target.to_string_lossy().to_string())
}

#[tauri::command]
pub fn pick_data_dir_dialog() -> Result<Option<String>, String> {
    let script = concat!(
        "Add-Type -AssemblyName System.Windows.Forms; ",
        "$d = New-Object System.Windows.Forms.FolderBrowserDialog; ",
        "$d.Description = 'Выберите папку для данных seuuxd launcher'; ",
        "if (Test-Path 'D:\\') { $d.SelectedPath = 'D:\\' }; ",
        "if ($d.ShowDialog() -eq [System.Windows.Forms.DialogResult]::OK) { Write-Output $d.SelectedPath }"
    );
    let out = Command::new("powershell")
        .args(["-NoProfile", "-STA", "-Command", script])
        .output()
        .map_err(|e| format!("Не удалось открыть окно выбора папки: {e}"))?;
    let picked = String::from_utf8_lossy(&out.stdout).trim().to_string();
    if picked.is_empty() {
        Ok(None)
    } else {
        Ok(Some(picked))
    }
}

pub fn is_valid_id(id: &str) -> bool {
    !id.is_empty()
        && id.len() <= 64
        && id
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || c == '-' || c == '_')
}

fn validate_kind(kind: &str) -> Result<&'static str, String> {
    match kind {
        "mods" => Ok("mods"),
        "resourcepacks" => Ok("resourcepacks"),
        "shaderpacks" => Ok("shaderpacks"),
        "saves" => Ok("saves"),
        _ => Err("Неизвестный раздел файлов сборки".into()),
    }
}

fn safe_child_name(name: &str) -> Result<String, String> {
    if name.is_empty() || name.contains('/') || name.contains('\\') || name == "." || name == ".." {
        return Err("Некорректное имя файла".into());
    }
    Ok(name.to_string())
}

fn safe_join(base: &Path, rel: &str) -> Result<PathBuf, String> {
    let mut out = base.to_path_buf();
    for comp in Path::new(rel).components() {
        match comp {
            Component::Normal(part) => out.push(part),
            Component::CurDir => {}
            _ => return Err("Небезопасный путь внутри архива".into()),
        }
    }
    Ok(out)
}

pub fn ensure_instance_dirs(game_dir: &Path) -> Result<(), String> {
    for sub in ["mods", "resourcepacks", "shaderpacks", "saves"] {
        fs::create_dir_all(game_dir.join(sub))
            .map_err(|e| format!("Не удалось создать папку {sub}: {e}"))?;
    }
    Ok(())
}

fn http_client() -> Result<Client, String> {
    Client::builder()
        .user_agent("seuuxd launcher/0.2.0 (desktop)")
        .timeout(Duration::from_secs(60))
        .build()
        .map_err(|e| format!("Ошибка инициализации HTTP-клиента: {e}"))
}

fn emit_progress(
    app: &AppHandle,
    channel: Option<&Channel<LaunchProgress>>,
    stage: &str,
    percent: u32,
) {
    let payload = LaunchProgress {
        stage: stage.to_string(),
        percent: percent.min(100),
    };
    let _ = app.emit("launch-progress", payload.clone());
    if let Some(ch) = channel {
        let _ = ch.send(payload);
    }
}

fn sha1_file_matches(path: &Path, expected: &str) -> bool {
    let Ok(mut file) = File::open(path) else {
        return false;
    };
    let mut hasher = Sha1::new();
    let mut buf = [0u8; 16384];
    loop {
        match file.read(&mut buf) {
            Ok(0) => break,
            Ok(n) => hasher.update(&buf[..n]),
            Err(_) => return false,
        }
    }
    hex::encode(hasher.finalize()).eq_ignore_ascii_case(expected)
}

pub fn offline_uuid(name: &str) -> String {
    let mut hasher = Md5::new();
    hasher.update(format!("OfflinePlayer:{name}").as_bytes());
    let mut bytes = hasher.finalize();
    bytes[6] = (bytes[6] & 0x0f) | 0x30;
    bytes[8] = (bytes[8] & 0x3f) | 0x80;
    hex::encode(bytes)
}

async fn get_json(client: &Client, url: &str) -> Result<Value, String> {
    let resp = client
        .get(url)
        .send()
        .await
        .map_err(|e| format!("Ошибка запроса {url}: {e}"))?;
    if !resp.status().is_success() {
        return Err(format!("Сервер {url} ответил кодом {}", resp.status()));
    }
    resp.json::<Value>()
        .await
        .map_err(|e| format!("Ошибка разбора JSON от {url}: {e}"))
}

async fn download_one(client: &Client, job: &DownloadJob) -> Result<(), String> {
    if let Some(root) = job.dest.ancestors().find(|p| p.join("instances").exists()) {
        if crate::xmcl_pro::link_from_sha1_cache(root, job.sha1.as_deref(), &job.dest) {
            return Ok(());
        }
    }
    if job.dest.exists() {
        match &job.sha1 {
            Some(expected) if sha1_file_matches(&job.dest, expected) => return Ok(()),
            None if job.dest.metadata().map(|m| m.len() > 0).unwrap_or(false) => return Ok(()),
            _ => {}
        }
    }
    if let Some(parent) = job.dest.parent() {
        fs::create_dir_all(parent).map_err(|e| format!("Не удалось создать папку: {e}"))?;
    }
    let resp = client
        .get(&job.url)
        .send()
        .await
        .map_err(|e| format!("Не удалось скачать {}: {e}", job.url))?;
    if !resp.status().is_success() {
        return Err(format!("Ошибка загрузки {} ({})", job.url, resp.status()));
    }
    let bytes = resp
        .bytes()
        .await
        .map_err(|e| format!("Ошибка чтения потока {}: {e}", job.url))?;
    if let Some(expected) = &job.sha1 {
        let mut hasher = Sha1::new();
        hasher.update(&bytes);
        let actual = hex::encode(hasher.finalize());
        if !actual.eq_ignore_ascii_case(expected) {
            return Err(format!("Не совпал SHA-1 для {}", job.dest.display()));
        }
    }
    let tmp = job.dest.with_extension("part");
    fs::write(&tmp, &bytes).map_err(|e| format!("Ошибка записи файла: {e}"))?;
    fs::rename(&tmp, &job.dest).map_err(|e| format!("Ошибка сохранения файла: {e}"))?;
    if let Some(root) = job.dest.ancestors().find(|p| p.join("instances").exists()) {
        crate::xmcl_pro::store_in_sha1_cache(root, job.sha1.as_deref(), &job.dest);
    }
    Ok(())
}

async fn download_batch(
    app: &AppHandle,
    channel: Option<&Channel<LaunchProgress>>,
    client: &Client,
    jobs: Vec<DownloadJob>,
    stage: &str,
    from_pct: u32,
    to_pct: u32,
    cancelled: &AtomicBool,
) -> Result<(), String> {
    let total = jobs.len();
    if total == 0 {
        emit_progress(app, channel, stage, to_pct);
        return Ok(());
    }
    let done = Arc::new(AtomicUsize::new(0));
    let mut results = stream::iter(jobs.into_iter().map(|job| {
        let client = client.clone();
        let done = done.clone();
        async move {
            download_one(&client, &job).await?;
            Ok::<usize, String>(done.fetch_add(1, Ordering::Relaxed) + 1)
        }
    }))
    .buffer_unordered(12);

    let mut last_pct = from_pct;
    while let Some(res) = results.next().await {
        if cancelled.load(Ordering::SeqCst) {
            return Err("__CANCELLED__".into());
        }
        let count = res?;
        let pct = from_pct + ((to_pct - from_pct) as usize * count / total) as u32;
        if pct != last_pct || count == total {
            last_pct = pct;
            emit_progress(app, channel, &format!("{stage} ({count}/{total})"), pct);
        }
    }
    Ok(())
}

fn rule_allows_windows(rules: Option<&Value>) -> bool {
    let Some(list) = rules.and_then(|v| v.as_array()) else {
        return true;
    };
    let mut allowed = false;
    for rule in list {
        let action = rule.get("action").and_then(|v| v.as_str()).unwrap_or("allow");
        let os_ok = match rule.get("os").and_then(|o| o.get("name")).and_then(|v| v.as_str()) {
            Some(name) => name == "windows",
            None => true,
        };
        if os_ok && rule.get("features").is_none() {
            allowed = action == "allow";
        }
    }
    allowed
}

fn maven_rel_path(coord: &str) -> Option<String> {
    let (main_part, ext) = match coord.split_once('@') {
        Some((m, e)) => (m, e),
        None => (coord, "jar"),
    };
    let parts: Vec<&str> = main_part.split(':').collect();
    if parts.len() < 3 {
        return None;
    }
    let group = parts[0].replace('.', "/");
    let artifact = parts[1];
    let version = parts[2];
    let filename = if parts.len() >= 4 {
        format!("{artifact}-{version}-{}.{ext}", parts[3])
    } else {
        format!("{artifact}-{version}.{ext}")
    };
    Some(format!("{group}/{artifact}/{version}/{filename}"))
}

fn extract_natives(jar_path: &Path, natives_dir: &Path) -> Result<(), String> {
    let file = File::open(jar_path).map_err(|e| format!("Не удалось открыть natives: {e}"))?;
    let mut zip = ZipArchive::new(file).map_err(|e| format!("Битый архив natives: {e}"))?;
    fs::create_dir_all(natives_dir).map_err(|e| e.to_string())?;
    for i in 0..zip.len() {
        let mut entry = zip.by_index(i).map_err(|e| e.to_string())?;
        let name = entry.name().to_string();
        if entry.is_dir() || name.starts_with("META-INF/") {
            continue;
        }
        if name.ends_with(".dll") || name.ends_with(".so") || name.ends_with(".dylib") {
            let dest = safe_join(natives_dir, &name)?;
            if let Some(parent) = dest.parent() {
                fs::create_dir_all(parent).map_err(|e| e.to_string())?;
            }
            let mut out = File::create(&dest).map_err(|e| e.to_string())?;
            io::copy(&mut entry, &mut out).map_err(|e| e.to_string())?;
        }
    }
    Ok(())
}

fn probe_java_major(bin: &Path) -> Option<u32> {
    let output = Command::new(bin)
        .arg("-version")
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .output()
        .ok()?;
    let text = format!(
        "{}\n{}",
        String::from_utf8_lossy(&output.stderr),
        String::from_utf8_lossy(&output.stdout)
    );
    let quoted = text.split('"').nth(1)?;
    let mut parts = quoted.split('.');
    let first = parts.next()?.parse::<u32>().ok()?;
    if first == 1 {
        parts.next()?.parse::<u32>().ok()
    } else {
        Some(first)
    }
}

fn find_java_exe_in(dir: &Path, depth: u8) -> Option<PathBuf> {
    for candidate in [dir.join("bin").join("javaw.exe"), dir.join("bin").join("java.exe")] {
        if candidate.exists() {
            return Some(candidate);
        }
    }
    if depth == 0 {
        return None;
    }
    for entry in fs::read_dir(dir).ok()?.flatten() {
        let p = entry.path();
        if p.is_dir() {
            if let Some(found) = find_java_exe_in(&p, depth - 1) {
                return Some(found);
            }
        }
    }
    None
}

async fn ensure_java(
    app: &AppHandle,
    channel: Option<&Channel<LaunchProgress>>,
    client: &Client,
    root: &Path,
    required_major: u32,
) -> Result<PathBuf, String> {
    let runtime_dir = root.join("runtimes").join(format!("java-{required_major}"));
    if let Some(local) = find_java_exe_in(&runtime_dir, 2) {
        return Ok(local);
    }
    if let Ok(home) = env::var("JAVA_HOME") {
        if let Some(bin) = find_java_exe_in(Path::new(&home), 0) {
            if probe_java_major(&bin).unwrap_or(0) >= required_major {
                return Ok(bin);
            }
        }
    }
    let path_bin = PathBuf::from("java.exe");
    if probe_java_major(&path_bin).unwrap_or(0) >= required_major {
        return Ok(path_bin);
    }

    emit_progress(app, channel, &format!("Скачивание Java {required_major} (Adoptium)"), 6);
    let url = format!(
        "https://adoptium.net{required_major}/ga/windows/x64/jre/hotspot/normal/eclipse"
    );
    let zip_path = root.join("runtimes").join(format!("temurin-{required_major}.zip"));
    download_one(
        client,
        &DownloadJob {
            url,
            dest: zip_path.clone(),
            sha1: None,
        },
    )
    .await?;

    emit_progress(app, channel, &format!("Распаковка Java {required_major}"), 10);
    let target = runtime_dir.clone();
    let archive = zip_path.clone();
    tauri::async_runtime::spawn_blocking(move || -> Result<(), String> {
        fs::create_dir_all(&target).map_err(|e| e.to_string())?;
        let file = File::open(&archive).map_err(|e| e.to_string())?;
        let mut zip = ZipArchive::new(file).map_err(|e| e.to_string())?;
        for i in 0..zip.len() {
            let mut entry = zip.by_index(i).map_err(|e| e.to_string())?;
            let dest = safe_join(&target, entry.name())?;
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
        let _ = fs::remove_file(&archive);
        Ok(())
    })
    .await
    .map_err(|e| e.to_string())??;

    find_java_exe_in(&runtime_dir, 3)
        .ok_or_else(|| format!("Java {required_major} распакована, но java.exe не найден"))
}

async fn ensure_fabric_profile(
    client: &Client,
    game_dir: &Path,
    mc_version: &str,
) -> Result<Value, String> {
    let cached = game_dir.join("fabric-profile.json");
    if cached.exists() {
        if let Ok(text) = fs::read_to_string(&cached) {
            if let Ok(val) = serde_json::from_str::<Value>(&text) {
                if val.get("inheritsFrom").and_then(|v| v.as_str()) == Some(mc_version) {
                    return Ok(val);
                }
            }
        }
    }
    let loaders = get_json(client, &format!("{FABRIC_META}/versions/loader/{mc_version}")).await?;
    let loader_version = loaders
        .as_array()
        .and_then(|arr| {
            arr.iter()
                .find(|x| x.pointer("/loader/stable").and_then(|b| b.as_bool()) == Some(true))
                .or_else(|| arr.first())
        })
        .and_then(|x| x.pointer("/loader/version"))
        .and_then(|v| v.as_str())
        .ok_or_else(|| format!("Для Minecraft {mc_version} не найден загрузчик Fabric"))?;
    let profile = get_json(
        client,
        &format!("{FABRIC_META}/versions/loader/{mc_version}/{loader_version}/profile/json"),
    )
    .await?;
    fs::write(&cached, serde_json::to_string_pretty(&profile).map_err(|e| e.to_string())?)
        .map_err(|e| e.to_string())?;
    Ok(profile)
}

pub async fn run_launch(
    app: AppHandle,
    channel: Option<Channel<LaunchProgress>>,
    cancelled: Arc<AtomicBool>,
    opts: LaunchOptions,
) -> Result<bool, String> {
    if !is_valid_id(&opts.instance_id) {
        return Err("Некорректный идентификатор сборки".into());
    }
    let root = app_data_root(&app)?;
    let game_dir = root.join("instances").join(&opts.instance_id);
    ensure_instance_dirs(&game_dir)?;

    let client = http_client()?;
    emit_progress(&app, channel.as_ref(), "Получение манифеста Mojang", 2);
    let manifest = get_json(&client, MOJANG_MANIFEST).await?;
    let version_url = manifest
        .get("versions")
        .and_then(|v| v.as_array())
        .and_then(|arr| arr.iter().find(|v| v.get("id").and_then(|s| s.as_str()) == Some(&opts.version)))
        .and_then(|v| v.get("url"))
        .and_then(|v| v.as_str())
        .ok_or_else(|| format!("Версия {} не найдена в манифесте Mojang", opts.version))?;

    let version_meta = get_json(&client, version_url).await?;
    let _ = version_meta.pointer("/javaVersion/majorVersion");
    let java_bin = crate::xmcl_pro::ensure_portable_java(&app, channel.as_ref(), &root, &opts.version).await?;
    if cancelled.load(Ordering::SeqCst) {
        return Ok(false);
    }

    let fabric_profile = if opts.loader == "fabric" {
        emit_progress(&app, channel.as_ref(), "Загрузка профиля Fabric Meta", 12);
        Some(ensure_fabric_profile(&client, &game_dir, &opts.version).await?)
    } else {
        None
    };

    let versions_dir = root.join("versions").join(&opts.version);
    let client_jar = versions_dir.join(format!("{}.jar", opts.version));
    let client_url = version_meta
        .pointer("/downloads/client/url")
        .and_then(|v| v.as_str())
        .ok_or("В манифесте нет ссылки на client.jar")?;
    let client_sha1 = version_meta
        .pointer("/downloads/client/sha1")
        .and_then(|v| v.as_str())
        .map(String::from);

    emit_progress(&app, channel.as_ref(), "Скачивание client.jar", 15);
    download_one(
        &client,
        &DownloadJob {
            url: client_url.to_string(),
            dest: client_jar.clone(),
            sha1: client_sha1,
        },
    )
    .await?;

    let libraries_dir = root.join("libraries");
    let natives_dir = versions_dir.join("natives");
    let mut lib_jobs: Vec<DownloadJob> = Vec::new();
    let mut classpath: Vec<PathBuf> = Vec::new();
    let mut seen_paths: HashSet<PathBuf> = HashSet::new();
    let mut native_jars: Vec<PathBuf> = Vec::new();

    let mut lib_sources: Vec<&Value> = Vec::new();
    if let Some(arr) = version_meta.get("libraries").and_then(|v| v.as_array()) {
        lib_sources.extend(arr.iter());
    }
    if let Some(fp) = &fabric_profile {
        if let Some(arr) = fp.get("libraries").and_then(|v| v.as_array()) {
            lib_sources.extend(arr.iter());
        }
    }

    for lib in lib_sources {
        if !rule_allows_windows(lib.get("rules")) {
            continue;
        }
        if let Some(artifact) = lib.pointer("/downloads/artifact") {
            if let (Some(url), Some(rel)) = (
                artifact.get("url").and_then(|v| v.as_str()),
                artifact.get("path").and_then(|v| v.as_str()),
            ) {
                let dest = libraries_dir.join(rel);
                if seen_paths.insert(dest.clone()) {
                    classpath.push(dest.clone());
                    lib_jobs.push(DownloadJob {
                        url: url.to_string(),
                        dest,
                        sha1: artifact.get("sha1").and_then(|v| v.as_str()).map(String::from),
                    });
                }
            }
        } else if let Some(name) = lib.get("name").and_then(|v| v.as_str()) {
            if let Some(rel) = maven_rel_path(name) {
                let base = lib
                    .get("url")
                    .and_then(|v| v.as_str())
                    .unwrap_or(LIBRARIES_BASE)
                    .trim_end_matches('/');
                let dest = libraries_dir.join(&rel);
                if seen_paths.insert(dest.clone()) {
                    classpath.push(dest.clone());
                    lib_jobs.push(DownloadJob {
                        url: format!("{base}/{rel}"),
                        dest,
                        sha1: lib.get("sha1").and_then(|v| v.as_str()).map(String::from),
                    });
                }
            }
        }

        if let Some(native_key) = lib.pointer("/natives/windows").and_then(|v| v.as_str()) {
            let key = native_key.replace("${arch}", "64");
            if let Some(classifier) = lib.pointer(&format!("/downloads/classifiers/{key}")) {
                if let (Some(url), Some(rel)) = (
                    classifier.get("url").and_then(|v| v.as_str()),
                    classifier.get("path").and_then(|v| v.as_str()),
                ) {
                    let dest = libraries_dir.join(rel);
                    native_jars.push(dest.clone());
                    lib_jobs.push(DownloadJob {
                        url: url.to_string(),
                        dest,
                        sha1: classifier.get("sha1").and_then(|v| v.as_str()).map(String::from),
                    });
                }
            }
        }
    }

    if let Err(e) = download_batch(
        &app,
        channel.as_ref(),
        &client,
        lib_jobs,
        "Библиотеки",
        20,
        55,
        &cancelled,
    )
    .await
    {
        if e == "__CANCELLED__" {
            return Ok(false);
        }
        return Err(e);
    }

    for jar in &native_jars {
        extract_natives(jar, &natives_dir)?;
    }

    let assets_dir = root.join("assets");
    let asset_index_id = version_meta
        .pointer("/assetIndex/id")
        .and_then(|v| v.as_str())
        .unwrap_or(&opts.version);
    if let Some(index_url) = version_meta.pointer("/assetIndex/url").and_then(|v| v.as_str()) {
        let index_path = assets_dir
            .join("indexes")
            .join(format!("{asset_index_id}.json"));
        download_one(
            &client,
            &DownloadJob {
                url: index_url.to_string(),
                dest: index_path.clone(),
                sha1: version_meta
                    .pointer("/assetIndex/sha1")
                    .and_then(|v| v.as_str())
                    .map(String::from),
            },
        )
        .await?;
        let index_text = fs::read_to_string(&index_path).map_err(|e| e.to_string())?;
        let index_json: Value = serde_json::from_str(&index_text).map_err(|e| e.to_string())?;
        let mut asset_jobs = Vec::new();
        let mut seen_hashes = HashSet::new();
        if let Some(objects) = index_json.get("objects").and_then(|v| v.as_object()) {
            for obj in objects.values() {
                if let Some(hash) = obj.get("hash").and_then(|v| v.as_str()) {
                    if hash.len() >= 2 && seen_hashes.insert(hash.to_string()) {
                        let prefix = &hash[..2];
                        asset_jobs.push(DownloadJob {
                            url: format!("{RESOURCES_BASE}/{prefix}/{hash}"),
                            dest: assets_dir.join("objects").join(prefix).join(hash),
                            sha1: Some(hash.to_string()),
                        });
                    }
                }
            }
        }
        if let Err(e) = download_batch(
            &app,
            channel.as_ref(),
            &client,
            asset_jobs,
            "Ресурсы игры",
            56,
            95,
            &cancelled,
        )
        .await
        {
            if e == "__CANCELLED__" {
                return Ok(false);
            }
            return Err(e);
        }
    }

    classpath.push(client_jar);
    let cp_joined = classpath
        .iter()
        .map(|p| p.to_string_lossy().to_string())
        .collect::<Vec<_>>()
        .join(";");

    let main_class = fabric_profile
        .as_ref()
        .and_then(|p| p.get("mainClass"))
        .and_then(|v| v.as_str())
        .or_else(|| version_meta.get("mainClass").and_then(|v| v.as_str()))
        .unwrap_or("net.minecraft.client.main.Main");

    let guard_report = crate::anticrash::pre_launch_check(&game_dir, &opts.loader, opts.memory_gb);
    for warn in &guard_report.warnings {
        let _ = app.emit("prelaunch-warning", warn.clone());
    }
    let mem = guard_report.adjusted_memory_gb;
    let uuid = opts
        .uuid
        .clone()
        .filter(|s| !s.is_empty())
        .unwrap_or_else(|| offline_uuid(&opts.player_name));
    let access_token = opts
        .access_token
        .clone()
        .filter(|s| !s.is_empty())
        .unwrap_or_else(|| "0".into());

    if crate::pro_release::load_extra_prefs_inner(&root).auto_backup_worlds {
        let _ = crate::pro_release::create_worlds_backup_inner(&root, &opts.instance_id);
    }
    crate::ecosystem::prepare_custom_skin_loader(&root, &game_dir, &opts.player_name, &opts.version, &opts.loader).await;
    let launcher_cfg = crate::settings_pro::load_config_inner(&root);
    let mut cmd = Command::new(&java_bin);
    cmd.current_dir(&game_dir);
    cmd.arg(format!("-Xmx{mem}G"));
    cmd.arg(format!("-Xms{}G", (mem / 2).max(1)));
    for extra_flag in crate::settings_pro::jvm_flags_for_preset(&launcher_cfg) {
        cmd.arg(extra_flag);
    }

    if opts.elyby {
        if let Ok(meta) = get_json(&client, AUTHLIB_INJECTOR_API).await {
            if let Some(dl) = meta.get("download_url").and_then(|v| v.as_str()) {
                let injector = libraries_dir.join("moe/yushi/authlibinjector/authlib-injector.jar");
                if download_one(
                    &client,
                    &DownloadJob {
                        url: dl.to_string(),
                        dest: injector.clone(),
                        sha1: None,
                    },
                )
                .await
                .is_ok()
                {
                    cmd.arg(format!("-javaagent:{}=ely.by", injector.display()));
                }
            }
        }
    }

    cmd.arg(format!("-Djava.library.path={}", natives_dir.display()));
    cmd.arg("-cp");
    cmd.arg(&cp_joined);
    cmd.arg(main_class);
    cmd.args([
        "--username",
        &opts.player_name,
        "--version",
        &opts.version,
        "--gameDir",
        &game_dir.to_string_lossy(),
        "--assetsDir",
        &assets_dir.to_string_lossy(),
        "--assetIndex",
        asset_index_id,
        "--uuid",
        &uuid,
        "--accessToken",
        &access_token,
        "--userType",
        if opts.elyby { "mojang" } else { "legacy" },
        "--versionType",
        "seuuxd launcher",
        "--width",
        &launcher_cfg.width.to_string(),
        "--height",
        &launcher_cfg.height.to_string(),
    ]);
    if launcher_cfg.fullscreen {
        cmd.arg("--fullscreen");
    }

    if let Some(host) = opts.server_host.as_deref().map(str::trim).filter(|s| !s.is_empty()) {
        let port = opts.server_port.unwrap_or(25565).to_string();
        cmd.args(["--server", host, "--port", &port]);
    }

    cmd.stdout(Stdio::piped()).stderr(Stdio::piped());
    let started_at = std::time::SystemTime::now();
    emit_progress(&app, channel.as_ref(), "Запуск Minecraft", 100);
    let mut child = cmd
        .spawn()
        .map_err(|e| format!("Не удалось запустить Java ({}): {e}", java_bin.display()))?;

    let ring = Arc::new(std::sync::Mutex::new(Vec::<String>::new()));
    let push_line = |store: &Arc<std::sync::Mutex<Vec<String>>>, line: String| {
        if let Ok(mut buf) = store.lock() {
            buf.push(line);
            if buf.len() > 250 {
                let extra = buf.len() - 250;
                buf.drain(0..extra);
            }
        }
    };

    let stdout_handle = child.stdout.take().map(|out| {
        let store = ring.clone();
        std::thread::spawn(move || {
            for line in BufReader::new(out).lines().map_while(Result::ok) {
                push_line(&store, line);
            }
        })
    });
    let stderr_handle = child.stderr.take().map(|err| {
        let store = ring.clone();
        std::thread::spawn(move || {
            for line in BufReader::new(err).lines().map_while(Result::ok) {
                push_line(&store, line);
            }
        })
    });

    let watch_app = app.clone();
    let watch_id = opts.instance_id.clone();
    let watch_dir = game_dir.clone();
    let watch_root = root.clone();
    let session_timer = std::time::Instant::now();
    std::thread::spawn(move || {
        let status = child.wait();
        if let Some(h) = stdout_handle {
            let _ = h.join();
        }
        if let Some(h) = stderr_handle {
            let _ = h.join();
        }
        crate::ultimate_pro::record_playtime_secs(&watch_root, &watch_id, session_timer.elapsed().as_secs());
        if let Ok(exit) = status {
            let code = exit.code().unwrap_or(-1);
            if code != 0 {
                let joined = ring
                    .lock()
                    .map(|b| b.join("
"))
                    .unwrap_or_default();
                let analysis = crate::anticrash::analyze_crash(
                    &watch_id,
                    &watch_dir,
                    code,
                    &joined,
                    started_at,
                );
                let _ = watch_app.emit("crash-detected", analysis);
            }
        }
    });

    if let Some(win) = app.get_webview_window("main") {
        match launcher_cfg.on_launch.as_str() {
            "minimize" => {
                let _ = win.minimize();
            }
            "close" => {
                app.exit(0);
            }
            _ => {}
        }
    }

    Ok(true)
}

#[tauri::command]
pub fn list_instance_files(
    app: AppHandle,
    instance_id: String,
    kind: String,
) -> Result<Vec<InstanceFileItem>, String> {
    if !is_valid_id(&instance_id) {
        return Err("Некорректный идентификатор сборки".into());
    }
    let sub = validate_kind(&kind)?;
    let dir = app_data_root(&app)?
        .join("instances")
        .join(instance_id)
        .join(sub);
    fs::create_dir_all(&dir).map_err(|e| e.to_string())?;
    let mut items = Vec::new();
    for entry in fs::read_dir(&dir).map_err(|e| e.to_string())?.flatten() {
        let meta = entry.metadata().map_err(|e| e.to_string())?;
        let name = entry.file_name().to_string_lossy().to_string();
        if sub == "saves" {
            if !meta.is_dir() {
                continue;
            }
            items.push(InstanceFileItem {
                name,
                enabled: true,
                size: 0,
                is_dir: true,
            });
        } else if meta.is_file() {
            items.push(InstanceFileItem {
                enabled: !name.ends_with(".disabled"),
                name,
                size: meta.len(),
                is_dir: false,
            });
        }
    }
    items.sort_by(|a, b| a.name.to_lowercase().cmp(&b.name.to_lowercase()));
    Ok(items)
}

#[tauri::command]
pub fn toggle_instance_mod(
    app: AppHandle,
    instance_id: String,
    file_name: String,
) -> Result<String, String> {
    if !is_valid_id(&instance_id) {
        return Err("Некорректный идентификатор сборки".into());
    }
    let clean = safe_child_name(&file_name)?;
    let mods_dir = app_data_root(&app)?
        .join("instances")
        .join(instance_id)
        .join("mods");
    let src = mods_dir.join(&clean);
    if !src.exists() {
        return Err("Файл мода не найден".into());
    }
    let next_name = if let Some(stripped) = clean.strip_suffix(".disabled") {
        stripped.to_string()
    } else if clean.ends_with(".jar") {
        format!("{clean}.disabled")
    } else {
        return Err("Переключать можно только .jar и .jar.disabled".into());
    };
    fs::rename(&src, mods_dir.join(&next_name)).map_err(|e| e.to_string())?;
    Ok(next_name)
}

#[tauri::command]
pub fn delete_instance_file(
    app: AppHandle,
    instance_id: String,
    kind: String,
    file_name: String,
) -> Result<(), String> {
    if !is_valid_id(&instance_id) {
        return Err("Некорректный идентификатор сборки".into());
    }
    let sub = validate_kind(&kind)?;
    let clean = safe_child_name(&file_name)?;
    let target = app_data_root(&app)?
        .join("instances")
        .join(instance_id)
        .join(sub)
        .join(clean);
    if !target.exists() {
        return Ok(());
    }
    if target.is_dir() {
        fs::remove_dir_all(&target).map_err(|e| e.to_string())
    } else {
        fs::remove_file(&target).map_err(|e| e.to_string())
    }
}

#[tauri::command]
pub async fn elyby_login(username: String, password: String) -> Result<ElybySession, String> {
    let client = http_client()?;
    let body = json!({
        "agent": { "name": "Minecraft", "version": 1 },
        "username": username.trim(),
        "password": password,
        "requestUser": false
    });
    let resp = client
        .post("https://ely.by")
        .json(&body)
        .send()
        .await
        .map_err(|e| format!("Не удалось связаться с Ely.by: {e}"))?;
    if !resp.status().is_success() {
        return Err("Неверный логин или пароль Ely.by".into());
    }
    let data: Value = resp.json().await.map_err(|e| e.to_string())?;
    let name = data
        .pointer("/selectedProfile/name")
        .and_then(|v| v.as_str())
        .ok_or("Ely.by не вернул профиль игрока")?
        .to_string();
    Ok(ElybySession {
        name,
        uuid: data.pointer("/selectedProfile/id").and_then(|v| v.as_str()).unwrap_or("").to_string(),
        access_token: data.get("accessToken").and_then(|v| v.as_str()).unwrap_or("").to_string(),
    })
}

#[tauri::command]
pub async fn install_modrinth_project(
    app: AppHandle,
    project_id: String,
    instance_id: Option<String>,
    mc_version: Option<String>,
    loader: Option<String>,
) -> Result<InstallModrinthResult, String> {
    let client = http_client()?;
    let project = get_json(&client, &format!("{MODRINTH_API}/project/{project_id}")).await?;
    let ptype = project.get("project_type").and_then(|v| v.as_str()).unwrap_or("mod").to_string();
    let title = project.get("title").and_then(|v| v.as_str()).unwrap_or(&project_id).to_string();
    let icon_url = project.get("icon_url").and_then(|v| v.as_str()).map(String::from);

    let mut params: Vec<(&str, String)> = Vec::new();
    if let Some(ver) = mc_version.as_ref().filter(|s| !s.is_empty()) {
        params.push(("game_versions", json!([ver]).to_string()));
    }
    if ptype == "mod" || ptype == "modpack" {
        if let Some(ld) = loader.as_ref().filter(|s| !s.is_empty() && *s != "vanilla") {
            params.push(("loaders", json!([ld]).to_string()));
        }
    }
    let query_url = format!("{MODRINTH_API}/project/{project_id}/version");
    let mut versions = client
        .get(&query_url)
        .query(&params)
        .send()
        .await
        .map_err(|e| e.to_string())?
        .json::<Value>()
        .await
        .map_err(|e| e.to_string())?;

    if versions.as_array().map(|a| a.is_empty()).unwrap_or(true) {
        versions = get_json(&client, &query_url).await?;
    }
    let chosen = versions
        .as_array()
        .and_then(|arr| arr.first())
        .ok_or_else(|| format!("У проекта «{title}» нет доступных файлов"))?;
    let file_obj = chosen
        .get("files")
        .and_then(|v| v.as_array())
        .and_then(|arr| {
            arr.iter()
                .find(|f| f.get("primary").and_then(|b| b.as_bool()) == Some(true))
                .or_else(|| arr.first())
        })
        .ok_or("У выбранной версии нет файла для скачивания")?;

    let dl_url = file_obj.get("url").and_then(|v| v.as_str()).ok_or("Отсутствует ссылка на файл")?;
    let filename = safe_child_name(
        file_obj.get("filename").and_then(|v| v.as_str()).ok_or("Отсутствует имя файла")?,
    )?;
    let sha1 = file_obj.pointer("/hashes/sha1").and_then(|v| v.as_str()).map(String::from);

    let inst_id = instance_id
        .as_deref()
        .filter(|id| is_valid_id(id))
        .ok_or("Не выбран корректный идентификатор сборки")?;
    let game_dir = app_data_root(&app)?.join("instances").join(inst_id);
    ensure_instance_dirs(&game_dir)?;

    if ptype == "modpack" {
        let mrpack = game_dir.join(&filename);
        download_one(&client, &DownloadJob { url: dl_url.to_string(), dest: mrpack.clone(), sha1 }).await?;

        let (index_json, overrides_dest) = {
            let f = File::open(&mrpack).map_err(|e| e.to_string())?;
            let mut zip = ZipArchive::new(f).map_err(|e| e.to_string())?;
            let mut idx_text = String::new();
            zip.by_name("modrinth.index.json")
                .map_err(|_| "В архиве сборки нет modrinth.index.json".to_string())?
                .read_to_string(&mut idx_text)
                .map_err(|e| e.to_string())?;
            let parsed: Value = serde_json::from_str(&idx_text).map_err(|e| e.to_string())?;
            for i in 0..zip.len() {
                let mut entry = zip.by_index(i).map_err(|e| e.to_string())?;
                let raw_name = entry.name().to_string();
                let rel = if let Some(r) = raw_name.strip_prefix("overrides/") {
                    r
                } else if let Some(r) = raw_name.strip_prefix("client-overrides/") {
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
            (parsed, game_dir.clone())
        };

        let mut jobs = Vec::new();
        if let Some(files) = index_json.get("files").and_then(|v| v.as_array()) {
            for item in files {
                if item.pointer("/env/client").and_then(|v| v.as_str()) == Some("unsupported") {
                    continue;
                }
                let Some(rel_path) = item.get("path").and_then(|v| v.as_str()) else { continue };
                let Some(url) = item
                    .get("downloads")
                    .and_then(|v| v.as_array())
                    .and_then(|a| a.first())
                    .and_then(|u| u.as_str())
                else {
                    continue;
                };
                jobs.push(DownloadJob {
                    url: url.to_string(),
                    dest: safe_join(&overrides_dest, rel_path)?,
                    sha1: item.pointer("/hashes/sha1").and_then(|v| v.as_str()).map(String::from),
                });
            }
        }
        let cancel = AtomicBool::new(false);
        download_batch(&app, None, &client, jobs, &format!("Установка «{title}»"), 0, 100, &cancel).await?;
        let _ = fs::remove_file(&mrpack);

        let dep_mc = index_json.pointer("/dependencies/minecraft").and_then(|v| v.as_str()).map(String::from);
        let dep_loader = if index_json.pointer("/dependencies/fabric-loader").is_some() {
            Some("fabric".to_string())
        } else {
            Some("vanilla".to_string())
        };
        return Ok(InstallModrinthResult {
            message: format!("Сборка «{title}» установлена"),
            project_type: ptype,
            version: dep_mc,
            loader: dep_loader,
            title,
            icon_url,
        });
    }

    let folder = match ptype.as_str() {
        "resourcepack" => "resourcepacks",
        "shader" => "shaderpacks",
        _ => "mods",
    };
    let dest = game_dir.join(folder).join(&filename);
    let root_dir = app_data_root(&app)?;
    download_one(&client, &DownloadJob { url: dl_url.to_string(), dest: dest.clone(), sha1: sha1.clone() }).await?;
    crate::xmcl_pro::store_in_sha1_cache(&root_dir, sha1.as_deref(), &dest);

    let extra_deps = if ptype == "mod" {
        if let Some(deps) = chosen.get("dependencies").and_then(|v| v.as_array()) {
            crate::xmcl_pro::fetch_required_dependencies(
                &root_dir,
                &game_dir,
                deps,
                mc_version.as_deref(),
                loader.as_deref(),
            )
            .await
        } else {
            Vec::new()
        }
    } else {
        Vec::new()
    };
    let deps_note = if extra_deps.is_empty() {
        String::new()
    } else {
        format!(" (+ зависимости: {})", extra_deps.join(", "))
    };

    Ok(InstallModrinthResult {
        message: format!("«{title}» установлен в папку {folder}{deps_note}"),
        project_type: ptype,
        version: None,
        loader: None,
        title,
        icon_url,
    })
}
