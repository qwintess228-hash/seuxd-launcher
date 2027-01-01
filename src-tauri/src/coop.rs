use std::{
    net::{IpAddr, Ipv4Addr, SocketAddr, SocketAddrV4},
    sync::{
        atomic::{AtomicBool, Ordering},
        Arc, Mutex,
    },
    time::{Duration, SystemTime, UNIX_EPOCH},
};

use igd_next::{aio::tokio::search_gateway, PortMappingProtocol, SearchOptions};
use serde::Serialize;
use serde_json::{json, Value};
use tauri::{AppHandle, Emitter, State};
use tokio::{
    io::{AsyncBufReadExt, AsyncWriteExt, BufReader},
    net::{TcpStream, UdpSocket},
};
use uuid::Uuid;

const BORE_SERVER: &str = "bore.pub";
const BORE_CONTROL_PORT: u16 = 7835;
const IPIFY_URL: &str = "https://api.ipify.org";

#[derive(Default)]
pub struct CoopState {
    active: Mutex<Option<ActiveRoom>>,
}

struct ActiveRoom {
    mode: String,
    local_port: u16,
    remote_port: u16,
    stop: Arc<AtomicBool>,
}

#[derive(Clone, Serialize)]
pub struct CoopRoomInfo {
    pub active: bool,
    pub mode: String,
    pub address: String,
    pub local_port: u16,
    pub remote_port: u16,
    pub status: String,
}

#[derive(Clone, Serialize)]
struct CoopLogEvent {
    time: String,
    message: String,
    level: String,
}

fn now_hhmmss() -> String {
    let secs = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_secs()
        % 86_400;
    format!("{:02}:{:02}:{:02}", secs / 3600, (secs % 3600) / 60, secs % 60)
}

fn emit_log(app: &AppHandle, message: impl Into<String>, level: &str) {
    let _ = app.emit(
        "coop-log",
        CoopLogEvent {
            time: now_hhmmss(),
            message: message.into(),
            level: level.to_string(),
        },
    );
}

fn emit_status(app: &AppHandle, info: &CoopRoomInfo) {
    let _ = app.emit("coop-status", info.clone());
}

async fn local_ipv4() -> Result<Ipv4Addr, String> {
    let sock = UdpSocket::bind("0.0.0.0:0")
        .await
        .map_err(|e| format!("Не удалось открыть локальный сокет: {e}"))?;
    sock.connect("1.1.1.1:80")
        .await
        .map_err(|e| format!("Не удалось определить локальный интерфейс: {e}"))?;
    match sock.local_addr().map_err(|e| e.to_string())?.ip() {
        IpAddr::V4(ip) => Ok(ip),
        IpAddr::V6(_) => Err("Не найден локальный IPv4-адрес".into()),
    }
}

async fn public_ipv4() -> Result<String, String> {
    let client = reqwest::Client::builder()
        .user_agent("seuuxd-launcher/0.3.0")
        .timeout(Duration::from_secs(12))
        .build()
        .map_err(|e| format!("Ошибка HTTP-клиента: {e}"))?;
    let resp = client
        .get(IPIFY_URL)
        .send()
        .await
        .map_err(|e| format!("Не удалось определить внешний IP: {e}"))?;
    if !resp.status().is_success() {
        return Err(format!("Сервис api.ipify.org ответил {}", resp.status()));
    }
    let ip = resp
        .text()
        .await
        .map_err(|e| format!("Ошибка чтения ответа api.ipify.org: {e}"))?
        .trim()
        .to_string();
    ip.parse::<Ipv4Addr>()
        .map_err(|_| format!("Получен некорректный внешний IP: {ip}"))?;
    Ok(ip)
}

async fn write_bore_frame(stream: &mut TcpStream, msg: &Value) -> Result<(), String> {
    let mut data = serde_json::to_vec(msg).map_err(|e| e.to_string())?;
    data.push(0);
    stream
        .write_all(&data)
        .await
        .map_err(|e| format!("Ошибка отправки кадра bore: {e}"))?;
    stream
        .flush()
        .await
        .map_err(|e| format!("Ошибка сброса буфера bore: {e}"))
}

async fn read_bore_frame(reader: &mut BufReader<TcpStream>) -> Result<Value, String> {
    let mut buf = Vec::new();
    let n = tokio::time::timeout(Duration::from_secs(20), reader.read_until(0, &mut buf))
        .await
        .map_err(|_| "Таймаут ожидания ответа от bore.pub".to_string())?
        .map_err(|e| format!("Ошибка чтения ответа bore.pub: {e}"))?;
    if n == 0 {
        return Err("Сервер bore.pub закрыл соединение".into());
    }
    if buf.last() == Some(&0) {
        buf.pop();
    }
    serde_json::from_slice(&buf).map_err(|e| format!("Некорректный кадр bore.pub: {e}"))
}

async fn proxy_bore_connection(id: Uuid, local_port: u16, app: AppHandle) {
    let remote = match TcpStream::connect((BORE_SERVER, BORE_CONTROL_PORT)).await {
        Ok(s) => s,
        Err(e) => {
            emit_log(&app, format!("Не удалось открыть поток данных bore: {e}"), "bad");
            return;
        }
    };
    let mut reader = BufReader::new(remote);
    let accept_msg = json!({ "Accept": id.to_string() });
    if let Err(e) = write_bore_frame(reader.get_mut(), &accept_msg).await {
        emit_log(&app, e, "bad");
        return;
    }
    let mut remote_stream = reader.into_inner();
    let mut local_stream = match TcpStream::connect(("127.0.0.1", local_port)).await {
        Ok(s) => s,
        Err(e) => {
            emit_log(
                &app,
                format!("Игрок подключился, но локальный порт {local_port} закрыт: {e}"),
                "bad",
            );
            return;
        }
    };
    emit_log(&app, format!("Новое подключение через туннель -> 127.0.0.1:{local_port}"), "ok");
    let _ = tokio::io::copy_bidirectional(&mut remote_stream, &mut local_stream).await;
    emit_log(&app, "Соединение игрока через туннель закрыто", "info");
}

async fn start_upnp_room(
    app: &AppHandle,
    local_port: u16,
    stop: Arc<AtomicBool>,
) -> Result<CoopRoomInfo, String> {
    emit_log(app, format!("Поиск роутера UPnP для TCP-порта {local_port}…"), "info");
    let lan_ip = local_ipv4().await?;
    let gateway = search_gateway(SearchOptions {
        timeout: Some(Duration::from_secs(6)),
        ..Default::default()
    })
    .await
    .map_err(|e| format!("Роутер с UPnP не найден ({e}). Включите режим туннеля для серого IP."))?;

    let local_addr = SocketAddr::V4(SocketAddrV4::new(lan_ip, local_port));
    gateway
        .add_port(
            PortMappingProtocol::TCP,
            local_port,
            local_addr,
            3600,
            "seuuxd launcher Coop",
        )
        .await
        .map_err(|e| format!("Не удалось пробросить порт {local_port} по UPnP: {e}"))?;

    let ext_ip = public_ipv4().await?;
    let address = format!("{ext_ip}:{local_port}");
    emit_log(
        app,
        format!("UPnP открыт: {address} -> {lan_ip}:{local_port}"),
        "ok",
    );

    let probe_app = app.clone();
    tauri::async_runtime::spawn(async move {
        while !stop.load(Ordering::SeqCst) {
            tokio::time::sleep(Duration::from_secs(2)).await;
        }
        let _ = gateway
            .remove_port(PortMappingProtocol::TCP, local_port)
            .await;
        emit_log(&probe_app, format!("UPnP-правило для порта {local_port} снято"), "info");
    });

    Ok(CoopRoomInfo {
        active: true,
        mode: "upnp".into(),
        address,
        local_port,
        remote_port: local_port,
        status: "Комната открыта по UPnP".into(),
    })
}

async fn start_bore_room(
    app: &AppHandle,
    local_port: u16,
    stop: Arc<AtomicBool>,
) -> Result<CoopRoomInfo, String> {
    emit_log(app, format!("Подключение к {BORE_SERVER}:{BORE_CONTROL_PORT}…"), "info");
    let stream = tokio::time::timeout(
        Duration::from_secs(12),
        TcpStream::connect((BORE_SERVER, BORE_CONTROL_PORT)),
    )
    .await
    .map_err(|_| "Таймаут подключения к bore.pub".to_string())?
    .map_err(|e| format!("Не удалось подключиться к bore.pub: {e}"))?;

    let mut reader = BufReader::new(stream);
    write_bore_frame(reader.get_mut(), &json!({ "Hello": 0 })).await?;
    let reply = read_bore_frame(&mut reader).await?;
    if let Some(err) = reply.get("Error").and_then(|v| v.as_str()) {
        return Err(format!("bore.pub отклонил запрос: {err}"));
    }
    let remote_port = reply
        .get("Hello")
        .and_then(|v| v.as_u64())
        .ok_or_else(|| format!("Неожиданный ответ bore.pub: {reply}"))? as u16;

    let address = format!("{BORE_SERVER}:{remote_port}");
    emit_log(
        app,
        format!("Туннель поднят: {address} -> 127.0.0.1:{local_port}"),
        "ok",
    );

    let loop_app = app.clone();
    tauri::async_runtime::spawn(async move {
        while !stop.load(Ordering::SeqCst) {
            match tokio::time::timeout(Duration::from_secs(2), read_bore_frame(&mut reader)).await {
                Ok(Ok(msg)) => {
                    if let Some(id_str) = msg.get("Connection").and_then(|v| v.as_str()) {
                        if let Ok(conn_id) = Uuid::parse_str(id_str) {
                            let conn_app = loop_app.clone();
                            tauri::async_runtime::spawn(async move {
                                proxy_bore_connection(conn_id, local_port, conn_app).await;
                            });
                        }
                    } else if let Some(err) = msg.get("Error").and_then(|v| v.as_str()) {
                        emit_log(&loop_app, format!("Ошибка bore.pub: {err}"), "bad");
                        break;
                    }
                }
                Ok(Err(e)) => {
                    if !stop.load(Ordering::SeqCst) {
                        emit_log(&loop_app, e, "bad");
                    }
                    break;
                }
                Err(_) => {}
            }
        }
        emit_log(&loop_app, "Туннель bore.pub остановлен", "info");
    });

    Ok(CoopRoomInfo {
        active: true,
        mode: "tunnel".into(),
        address,
        local_port,
        remote_port,
        status: "Туннель bore.pub активен".into(),
    })
}

fn stop_active_inner(state: &CoopState) {
    if let Ok(mut guard) = state.active.lock() {
        if let Some(prev) = guard.take() {
            prev.stop.store(true, Ordering::SeqCst);
        }
    }
}

#[tauri::command]
pub async fn start_coop_room(
    app: AppHandle,
    state: State<'_, CoopState>,
    local_port: u16,
    tunnel_mode: bool,
) -> Result<CoopRoomInfo, String> {
    if local_port == 0 {
        return Err("Укажите порт от 1 до 65535".into());
    }
    stop_active_inner(&state);

    let stop = Arc::new(AtomicBool::new(false));
    let info = if tunnel_mode {
        start_bore_room(&app, local_port, stop.clone()).await?
    } else {
        start_upnp_room(&app, local_port, stop.clone()).await?
    };

    if let Ok(mut guard) = state.active.lock() {
        *guard = Some(ActiveRoom {
            mode: info.mode.clone(),
            local_port: info.local_port,
            remote_port: info.remote_port,
            stop,
        });
    }
    emit_status(&app, &info);
    Ok(info)
}

#[tauri::command]
pub fn stop_coop_room(app: AppHandle, state: State<'_, CoopState>) -> CoopRoomInfo {
    stop_active_inner(&state);
    let info = CoopRoomInfo {
        active: false,
        mode: String::new(),
        address: String::new(),
        local_port: 25565,
        remote_port: 0,
        status: "Комната остановлена".into(),
    };
    emit_log(&app, "Комната закрыта", "info");
    emit_status(&app, &info);
    info
}
