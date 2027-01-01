mod anticrash;
mod settings_pro;
mod cloud_host;
mod coop;
mod ecosystem;
mod pro_release;
mod ultimate_pro;
mod servers;
mod xmcl;
mod xmcl_pro;

use std::{
    fs,
    path::PathBuf,
    process::Command,
    sync::{
        atomic::{AtomicBool, Ordering},
        Arc, Mutex,
    },
};

use serde::Serialize;
use serde_json::Value;
use tauri::{ipc::Channel, AppHandle, Manager, State};

/// Защищает state.json от одновременной записи.
#[derive(Default)]
struct StateFile(Mutex<()>);

/// Общие флаги текущего запуска.
#[derive(Default)]
struct LaunchTask {
    running: Arc<AtomicBool>,
    cancelled: Arc<AtomicBool>,
}

/// Снимает флаг running, даже если задача завершилась ошибкой.
struct RunningGuard(Arc<AtomicBool>);

impl Drop for RunningGuard {
    fn drop(&mut self) {
        self.0.store(false, Ordering::SeqCst);
    }
}

use xmcl::LaunchProgress as Progress;

fn data_dir(app: &AppHandle) -> Result<PathBuf, String> {
    let dir = app
        .path()
        .app_data_dir()
        .map_err(|e| format!("Не найдена папка данных: {e}"))?;
    fs::create_dir_all(&dir).map_err(|e| format!("Не удалось создать папку данных: {e}"))?;
    Ok(dir)
}

/// id приходит из интерфейса и становится именем папки, поэтому проверяем его строго.
fn valid_id(id: &str) -> bool {
    !id.is_empty()
        && id.len() <= 64
        && id
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || c == '-' || c == '_')
}

#[tauri::command]
fn load_state(app: AppHandle, file: State<'_, StateFile>) -> Result<Option<Value>, String> {
    let _lock = file.0.lock().map_err(|e| e.to_string())?;
    let path = data_dir(&app)?.join("state.json");
    if !path.exists() {
        return Ok(None);
    }
    let text = fs::read_to_string(&path).map_err(|e| format!("Не удалось прочитать настройки: {e}"))?;
    match serde_json::from_str(&text) {
        Ok(value) => Ok(Some(value)),
        Err(_) => {
            // Повреждённый файл сохраняем рядом и начинаем с чистого состояния.
            let _ = fs::rename(&path, path.with_extension("broken.json"));
            Ok(None)
        }
    }
}

#[tauri::command]
fn save_state(app: AppHandle, file: State<'_, StateFile>, state: Value) -> Result<(), String> {
    let _lock = file.0.lock().map_err(|e| e.to_string())?;
    let path = data_dir(&app)?.join("state.json");
    let temp = path.with_extension("tmp");
    let text = serde_json::to_string_pretty(&state).map_err(|e| e.to_string())?;
    fs::write(&temp, text).map_err(|e| format!("Не удалось сохранить настройки: {e}"))?;
    fs::rename(&temp, &path).map_err(|e| format!("Не удалось сохранить настройки: {e}"))
}

/// Каркас запуска: папка сборки создаётся по-настоящему, загрузка пока демонстрационная.
/// Возвращает true, если дошли до конца, и false, если игрок отменил.
#[tauri::command]
async fn launch_instance(
    app: AppHandle,
    task: State<'_, LaunchTask>,
    instance_id: String,
    version: Option<String>,
    loader: Option<String>,
    memory_gb: Option<u32>,
    player_name: Option<String>,
    uuid: Option<String>,
    access_token: Option<String>,
    elyby: Option<bool>,
    server_host: Option<String>,
    server_port: Option<u16>,
    on_progress: Channel<Progress>,
) -> Result<bool, String> {
    if !valid_id(&instance_id) {
        return Err("Некорректный идентификатор сборки".into());
    }
    if task.running.swap(true, Ordering::SeqCst) {
        return Err("Запуск уже выполняется".into());
    }
    let _guard = RunningGuard(task.running.clone());
    task.cancelled.store(false, Ordering::SeqCst);
    let opts = xmcl::LaunchOptions {
        instance_id,
        version: version.unwrap_or_else(|| "1.21.4".into()),
        loader: loader.unwrap_or_else(|| "vanilla".into()),
        memory_gb: memory_gb.unwrap_or(4),
        player_name: player_name.unwrap_or_else(|| "Player".into()),
        uuid,
        access_token,
        elyby: elyby.unwrap_or(false),
        server_host,
        server_port,
    };
    xmcl::run_launch(app, Some(on_progress), task.cancelled.clone(), opts).await
}

#[tauri::command]
fn cancel_launch(task: State<'_, LaunchTask>) {
    task.cancelled.store(true, Ordering::SeqCst);
}

/// Открывает общую папку данных или папку конкретной сборки.
#[tauri::command]
fn open_folder(app: AppHandle, instance_id: Option<String>) -> Result<(), String> {
 let mut dir = xmcl::app_data_root(&app)?;
    if let Some(id) = instance_id {
        if !valid_id(&id) {
            return Err("Некорректный идентификатор сборки".into());
        }
        dir = dir.join("instances").join(id);
        fs::create_dir_all(&dir).map_err(|e| e.to_string())?;
    }
    Command::new("explorer")
        .arg(dir)
        .spawn()
        .map(|_| ())
        .map_err(|e| format!("Не удалось открыть папку: {e}"))
}

/// Открывает страницу проекта в браузере. Разрешён только modrinth.com.
#[tauri::command]
fn open_project_page(url: String) -> Result<(), String> {
    let allowed = url.starts_with("https://modrinth.com/")
        && url
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || ":/.-_!+%".contains(c));
    if !allowed {
        return Err("Эту ссылку открыть нельзя".into());
    }
    Command::new("rundll32")
        .args(["url.dll,FileProtocolHandler", &url])
        .spawn()
        .map(|_| ())
        .map_err(|e| format!("Не удалось открыть браузер: {e}"))
}

pub fn run() {
    tauri::Builder::default()
        .manage(StateFile::default())
        .manage(LaunchTask::default())
        .plugin(tauri_plugin_single_instance::init(|app, _args, _cwd| {
            if let Some(w) = app.get_webview_window("main") {
                let _ = w.show();
                let _ = w.unminimize();
                let _ = w.set_focus();
            }
        }))
        .plugin(tauri_plugin_updater::Builder::new().build())
        .manage(coop::CoopState::default())
        .manage(pro_release::RpcState::default())
        .invoke_handler(tauri::generate_handler![
            load_state,
            save_state,
            launch_instance,
            cancel_launch,
            open_folder,
            open_project_page,
            xmcl::list_instance_files,
            xmcl::toggle_instance_mod,
            xmcl::delete_instance_file,
            xmcl::elyby_login,
            xmcl::install_modrinth_project,
            coop::start_coop_room,
            coop::stop_coop_room,
            servers::ping_mc_server,
            cloud_host::cloud_setup_repo,
            cloud_host::cloud_start_server,
            cloud_host::cloud_poll_status,
            cloud_host::cloud_stop_server,
            xmcl_pro::import_local_mrpack,
            xmcl_pro::resolve_loader_version,
            xmcl_pro::list_instance_screenshots,
            settings_pro::load_launcher_config,
            settings_pro::save_launcher_config,
            settings_pro::get_cache_stats,
            settings_pro::cleanup_unused_cache,
            settings_pro::open_launcher_root,
            settings_pro::install_smart_presets,
            settings_pro::check_mod_updates,
            settings_pro::apply_mod_updates,
            settings_pro::export_coop_pack_code,
            settings_pro::import_coop_pack_code,
            ecosystem::ms_device_begin,
            ecosystem::ms_device_poll,
            ecosystem::save_offline_texture,
            ecosystem::resolve_quilt_loader,
            ecosystem::search_curseforge_mods,
            ecosystem::import_curseforge_zip,
            ecosystem::check_services_health,
            ecosystem::fetch_mc_news,
            pro_release::load_extra_prefs,
            pro_release::save_extra_prefs,
            pro_release::update_discord_presence,
            pro_release::list_instance_configs,
            pro_release::read_instance_config,
            pro_release::write_instance_config,
            pro_release::copy_options_txt,
            pro_release::test_proxy_connection,
            pro_release::backup_instance_worlds,
            pro_release::build_support_diagnostics,
            ultimate_pro::get_mod_dependency_graph,
            ultimate_pro::upgrade_instance_version,
            ultimate_pro::inspect_world_nbt,
            ultimate_pro::toggle_world_datapack,
            ultimate_pro::search_modrinth_datapacks,
            ultimate_pro::install_world_datapack,
            ultimate_pro::get_playtime_stats,
            ultimate_pro::get_game_process_metrics,
            ultimate_pro::import_external_launcher_instance,
            xmcl::get_data_dir,
            xmcl::set_data_dir,
            xmcl::pick_data_dir_dialog,
         ])
        .run(tauri::generate_context!())
        .expect("Не удалось запустить лаунчер");
}
