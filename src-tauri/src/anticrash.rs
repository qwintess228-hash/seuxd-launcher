use std::{
    collections::HashMap,
    fs::{self, File},
    io::Read,
    path::Path,
};

use serde::Serialize;
use serde_json::Value;
use sysinfo::System;
use zip::ZipArchive;

#[derive(Clone, Serialize)]
pub struct PreLaunchReport {
    pub adjusted_memory_gb: u32,
    pub free_memory_gb: f64,
    pub warnings: Vec<String>,
}

#[derive(Clone, Serialize)]
pub struct CrashReportAnalysis {
    pub instance_id: String,
    pub exit_code: i32,
    pub category: String,
    pub summary: String,
    pub advice: String,
    pub culprit_file: Option<String>,
    pub report_file: Option<String>,
    pub excerpt: String,
}

#[derive(Clone)]
struct ModMeta {
    file_name: String,
    mod_id: String,
    loader: &'static str,
}

fn inspect_mod_jar(path: &Path, file_name: &str) -> Option<ModMeta> {
    let file = File::open(path).ok()?;
    let mut zip = ZipArchive::new(file).ok()?;

    if let Ok(mut entry) = zip.by_name("fabric.mod.json") {
        let mut buf = String::new();
        if entry.read_to_string(&mut buf).is_ok() {
            if let Ok(val) = serde_json::from_str::<Value>(&buf) {
                if let Some(id) = val.get("id").and_then(|v| v.as_str()) {
                    return Some(ModMeta {
                        file_name: file_name.to_string(),
                        mod_id: id.to_lowercase(),
                        loader: "fabric",
                    });
                }
            }
        }
    }

    for toml_path in ["META-INF/mods.toml", "META-INF/neoforge.mods.toml"] {
        if let Ok(mut entry) = zip.by_name(toml_path) {
            let mut buf = String::new();
            if entry.read_to_string(&mut buf).is_ok() {
                for line in buf.lines() {
                    let trimmed = line.trim();
                    if let Some(rest) = trimmed.strip_prefix("modId") {
                        if let Some((_, val)) = rest.split_once('=') {
                            let id = val.trim().trim_matches('"').trim_matches('\'').to_lowercase();
                            if !id.is_empty() {
                                let loader = if toml_path.contains("neoforge") {
                                    "neoforge"
                                } else {
                                    "forge"
                                };
                                return Some(ModMeta {
                                    file_name: file_name.to_string(),
                                    mod_id: id,
                                    loader,
                                });
                            }
                        }
                    }
                }
            }
        }
    }

    None
}

pub fn pre_launch_check(game_dir: &Path, loader: &str, requested_gb: u32) -> PreLaunchReport {
    let mut warnings = Vec::new();
    let mut sys = System::new();
    sys.refresh_memory();

    let free_bytes = sys.available_memory();
    let free_gb = (free_bytes as f64) / (1024.0 * 1024.0 * 1024.0);
    let safe_max_gb = if free_gb > 1.5 {
        (free_gb - 1.0).floor().max(2.0) as u32
    } else {
        2
    };

    let mut adjusted = requested_gb.clamp(2, 32);
    if free_gb > 0.5 && adjusted > safe_max_gb {
        warnings.push(format!(
            "Выбрано {adjusted} ГБ ОЗУ, но сейчас свободно {:.1} ГБ — лимит -Xmx автоматически снижен до {safe_max_gb} ГБ.",
            free_gb
        ));
        adjusted = safe_max_gb;
    }

    let mods_dir = game_dir.join("mods");
    let mut by_id: HashMap<String, Vec<ModMeta>> = HashMap::new();
    let target_loader = loader.to_lowercase();

    if let Ok(entries) = fs::read_dir(&mods_dir) {
        for entry in entries.flatten() {
            let path = entry.path();
            if !path.is_file() {
                continue;
            }
            let file_name = entry.file_name().to_string_lossy().to_string();
            if !file_name.ends_with(".jar") {
                continue;
            }
            if let Some(meta) = inspect_mod_jar(&path, &file_name) {
                if target_loader == "fabric" && (meta.loader == "forge" || meta.loader == "neoforge") {
                    warnings.push(format!(
                        "Несовместимый загрузчик: мод «{}» собран для {}, а сборка работает на Fabric.",
                        meta.file_name, meta.loader
                    ));
                } else if (target_loader == "forge" || target_loader == "neoforge") && meta.loader == "fabric" {
                    warnings.push(format!(
                        "Несовместимый загрузчик: мод «{}» собран для Fabric, а сборка работает на {}.",
                        meta.file_name, target_loader
                    ));
                } else if target_loader == "vanilla" {
                    warnings.push(format!(
                        "В Vanilla-сборке лежит мод «{}» — без Fabric/Forge он не загрузится.",
                        meta.file_name
                    ));
                }
                by_id.entry(meta.mod_id.clone()).or_default().push(meta);
            }
        }
    }

    for (mod_id, list) in by_id {
        if list.len() > 1 {
            let names: Vec<String> = list.into_iter().map(|m| m.file_name).collect();
            warnings.push(format!(
                "Найден дубликат мода «{mod_id}» разных версий: {}.",
                names.join(", ")
            ));
        }
    }

    PreLaunchReport {
        adjusted_memory_gb: adjusted,
        free_memory_gb: (free_gb * 10.0).round() / 10.0,
        warnings,
    }
}

pub fn newest_crash_report(game_dir: &Path, started_after: std::time::SystemTime) -> Option<(String, String)> {
    let dir = game_dir.join("crash-reports");
    let entries = fs::read_dir(dir).ok()?;
    let mut best: Option<(std::time::SystemTime, String, String)> = None;
    for entry in entries.flatten() {
        let path = entry.path();
        if !path.is_file() {
            continue;
        }
        let Ok(meta) = entry.metadata() else { continue };
        let Ok(modified) = meta.modified() else { continue };
        if modified < started_after {
            continue;
        }
        let Ok(text) = fs::read_to_string(&path) else { continue };
        let name = entry.file_name().to_string_lossy().to_string();
        if best.as_ref().map(|b| modified > b.0).unwrap_or(true) {
            best = Some((modified, name, text));
        }
    }
    best.map(|(_, name, text)| (name, text))
}

fn detect_culprit_jar(game_dir: &Path, full_log: &str) -> Option<String> {
    let mods_dir = game_dir.join("mods");
    let lower = full_log.to_lowercase();
    let entries = fs::read_dir(mods_dir).ok()?;
    let mut jars: Vec<String> = entries
        .flatten()
        .filter(|e| e.path().is_file())
        .map(|e| e.file_name().to_string_lossy().to_string())
        .filter(|n| n.ends_with(".jar"))
        .collect();
    jars.sort_by_key(|b| std::cmp::Reverse(b.len()));

    for jar in &jars {
        let jar_low = jar.to_lowercase();
        let stem = jar_low.trim_end_matches(".jar");
        let short_key = stem.split(['-', '_']).next().unwrap_or(stem);
        if lower.contains(&jar_low) || (short_key.len() >= 4 && lower.contains(&format!("({short_key})"))) {
            return Some(jar.clone());
        }
    }
    None
}

pub fn analyze_crash(
    instance_id: &str,
    game_dir: &Path,
    exit_code: i32,
    live_log: &str,
    started_at: std::time::SystemTime,
) -> CrashReportAnalysis {
    let report = newest_crash_report(game_dir, started_at);
    let (report_file, report_text) = match report {
        Some((name, text)) => (Some(name), text),
        None => (None, String::new()),
    };
    let combined = if report_text.is_empty() {
        live_log.to_string()
    } else {
        format!("{report_text}\n{live_log}")
    };
    let low = combined.to_lowercase();
    let culprit = detect_culprit_jar(game_dir, &combined);

    let (category, summary, advice) = if low.contains("outofmemoryerror") || low.contains("java heap space") {
        (
            "OutOfMemoryError".to_string(),
            "Игре не хватило выделенной оперативной памяти (-Xmx).".to_string(),
            "Увеличьте лимит ОЗУ в настройках лаунчера или отключите тяжёлые моды и ресурспаки.".to_string(),
        )
    } else if low.contains("missingmodexception")
        || low.contains("modresolutionexception")
        || low.contains("requires mod")
        || low.contains("fabric-api")
        || low.contains("geckolib")
    {
        let missing_hint = if low.contains("geckolib") {
            "Похоже, не хватает библиотеки GeckoLib."
        } else if low.contains("fabric-api") || low.contains("fabric api") {
            "Похоже, не хватает базовой библиотеки Fabric API."
        } else {
            "Одному из модов не хватает обязательной библиотеки-зависимости."
        };
        (
            "MissingModException".to_string(),
            missing_hint.to_string(),
            "Доустановите недостающую библиотеку из «Каталога модов» или отключите проблемный мод.".to_string(),
        )
    } else if low.contains("iris")
        || low.contains("oculus")
        || low.contains("optifine")
        || low.contains("shader")
    {
        (
            "Конфликт шейдеров".to_string(),
            "Произошёл конфликт загрузчика шейдеров (Iris / Oculus / OptiFine) с модами рендера.".to_string(),
            "Отключите конфликтующий мод рендера или временно уберите активный шейдерпак.".to_string(),
        )
    } else if low.contains("opengl")
        || low.contains("glfw")
        || low.contains("pixel format")
        || low.contains("ig7icd")
        || low.contains("nvoglv")
    {
        (
            "Ошибка OpenGL / драйвера".to_string(),
            "Сбой инициализации графики OpenGL или драйвера видеокарты.".to_string(),
            "Обновите драйвер видеокарты и проверьте, что игра запускается на дискретной видеокарте.".to_string(),
        )
    } else {
        (
            format!("Код выхода {exit_code}"),
            match &culprit {
                Some(name) => format!("Процесс Minecraft аварийно завершился. В логе фигурирует мод «{name}»."),
                None => "Процесс Minecraft аварийно завершился с ошибкой.".to_string(),
            },
            "Проверьте фрагмент лога ниже или отключите недавно добавленные моды.".to_string(),
        )
    };

    let lines: Vec<&str> = combined.lines().collect();
    let start = lines.len().saturating_sub(28);
    let excerpt = lines[start..].join("\n");

    CrashReportAnalysis {
        instance_id: instance_id.to_string(),
        exit_code,
        category,
        summary,
        advice,
        culprit_file: culprit,
        report_file,
        excerpt,
    }
}
