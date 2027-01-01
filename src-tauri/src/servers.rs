use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use serde::Serialize;
use serde_json::Value;
use tokio::{
    io::{AsyncReadExt, AsyncWriteExt},
    net::TcpStream,
};

#[derive(Clone, Serialize)]
pub struct ServerPingResult {
    pub online: bool,
    pub host: String,
    pub port: u16,
    pub latency_ms: u64,
    pub players_online: u64,
    pub players_max: u64,
    pub version: String,
    pub motd: String,
    pub error: Option<String>,
}

fn write_varint(mut value: i32, out: &mut Vec<u8>) {
    loop {
        let mut temp = (value & 0x7f) as u8;
        value = ((value as u32) >> 7) as i32;
        if value != 0 {
            temp |= 0x80;
        }
        out.push(temp);
        if value == 0 {
            break;
        }
    }
}

fn write_mc_string(s: &str, out: &mut Vec<u8>) {
    let bytes = s.as_bytes();
    write_varint(bytes.len() as i32, out);
    out.extend_from_slice(bytes);
}

fn wrap_packet(packet_id: i32, payload: &[u8]) -> Vec<u8> {
    let mut body = Vec::with_capacity(payload.len() + 5);
    write_varint(packet_id, &mut body);
    body.extend_from_slice(payload);
    let mut framed = Vec::with_capacity(body.len() + 5);
    write_varint(body.len() as i32, &mut framed);
    framed.extend_from_slice(&body);
    framed
}

async fn read_varint(stream: &mut TcpStream) -> Result<i32, String> {
    let mut num_read = 0;
    let mut result = 0i32;
    loop {
        let byte = stream
            .read_u8()
            .await
            .map_err(|e| format!("Ошибка чтения VarInt: {e}"))?;
        let val = (byte & 0x7f) as i32;
        result |= val << (7 * num_read);
        num_read += 1;
        if num_read > 5 {
            return Err("Слишком длинный VarInt в ответе сервера".into());
        }
        if (byte & 0x80) == 0 {
            break;
        }
    }
    Ok(result)
}

fn extract_motd(desc: Option<&Value>) -> String {
    let Some(val) = desc else {
        return String::new();
    };
    if let Some(s) = val.as_str() {
        return s.trim().to_string();
    }
    let mut out = String::new();
    if let Some(text) = val.get("text").and_then(|v| v.as_str()) {
        out.push_str(text);
    }
    if let Some(extra) = val.get("extra").and_then(|v| v.as_array()) {
        for part in extra {
            out.push_str(&extract_motd(Some(part)));
        }
    }
    out.trim().to_string()
}

pub fn parse_host_port(address: &str) -> Result<(String, u16), String> {
    let trimmed = address.trim();
    if trimmed.is_empty() {
        return Err("Укажите адрес сервера".into());
    }
    if let Some((host, port_str)) = trimmed.rsplit_once(':') {
        let host = host.trim().trim_matches(|c| c == '[' || c == ']');
        if host.is_empty() {
            return Err("Некорректный адрес сервера".into());
        }
        let port = port_str
            .trim()
            .parse::<u16>()
            .map_err(|_| format!("Некорректный порт: {port_str}"))?;
        if port == 0 {
            return Err("Порт должен быть от 1 до 65535".into());
        }
        Ok((host.to_string(), port))
    } else {
        Ok((trimmed.to_string(), 25565))
    }
}

async fn slp_exchange(host: &str, port: u16) -> Result<ServerPingResult, String> {
    let mut stream = TcpStream::connect((host, port))
        .await
        .map_err(|e| format!("Не удалось подключиться: {e}"))?;

    let mut handshake_payload = Vec::new();
    write_varint(767, &mut handshake_payload);
    write_mc_string(host, &mut handshake_payload);
    handshake_payload.extend_from_slice(&port.to_be_bytes());
    write_varint(1, &mut handshake_payload);

    let handshake = wrap_packet(0x00, &handshake_payload);
    let status_req = wrap_packet(0x00, &[]);
    stream
        .write_all(&handshake)
        .await
        .map_err(|e| format!("Ошибка отправки handshake: {e}"))?;
    stream
        .write_all(&status_req)
        .await
        .map_err(|e| format!("Ошибка запроса статуса: {e}"))?;
    stream.flush().await.map_err(|e| e.to_string())?;

    let _packet_len = read_varint(&mut stream).await?;
    let packet_id = read_varint(&mut stream).await?;
    if packet_id != 0x00 {
        return Err(format!("Неожиданный ID пакета статуса: {packet_id}"));
    }
    let json_len = read_varint(&mut stream).await?;
    if !(0..=2_097_152).contains(&json_len) {
        return Err("Некорректная длина JSON-ответа сервера".into());
    }
    let mut json_buf = vec![0u8; json_len as usize];
    stream
        .read_exact(&mut json_buf)
        .await
        .map_err(|e| format!("Ошибка чтения JSON статуса: {e}"))?;
    let status: Value =
        serde_json::from_slice(&json_buf).map_err(|e| format!("Битый JSON от сервера: {e}"))?;

    let token = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_millis() as i64;
    let started = Instant::now();
    let ping_pkt = wrap_packet(0x01, &token.to_be_bytes());
    let latency_ms = if stream.write_all(&ping_pkt).await.is_ok() && stream.flush().await.is_ok() {
        let _ = read_varint(&mut stream).await;
        let pong_id = read_varint(&mut stream).await.unwrap_or(-1);
        if pong_id == 0x01 {
            let _ = stream.read_i64().await;
        }
        started.elapsed().as_millis() as u64
    } else {
        started.elapsed().as_millis() as u64
    };

    Ok(ServerPingResult {
        online: true,
        host: host.to_string(),
        port,
        latency_ms,
        players_online: status.pointer("/players/online").and_then(|v| v.as_u64()).unwrap_or(0),
        players_max: status.pointer("/players/max").and_then(|v| v.as_u64()).unwrap_or(0),
        version: status
            .pointer("/version/name")
            .and_then(|v| v.as_str())
            .unwrap_or("")
            .to_string(),
        motd: extract_motd(status.get("description")),
        error: None,
    })
}

#[tauri::command]
pub async fn ping_mc_server(address: String) -> Result<ServerPingResult, String> {
    let (host, port) = parse_host_port(&address)?;
    match tokio::time::timeout(Duration::from_secs(6), slp_exchange(&host, port)).await {
        Ok(Ok(res)) => Ok(res),
        Ok(Err(err)) => Ok(ServerPingResult {
            online: false,
            host,
            port,
            latency_ms: 0,
            players_online: 0,
            players_max: 0,
            version: String::new(),
            motd: String::new(),
            error: Some(err),
        }),
        Err(_) => Ok(ServerPingResult {
            online: false,
            host,
            port,
            latency_ms: 0,
            players_online: 0,
            players_max: 0,
            version: String::new(),
            motd: String::new(),
            error: Some("Таймаут ответа сервера".into()),
        }),
    }
}
