use std::{fs, time::Duration};

use base64::{engine::general_purpose::STANDARD as B64, Engine};
use reqwest::{header, Client};
use serde::Serialize;
use serde_json::{json, Value};
use tauri::AppHandle;

use crate::xmcl::{app_data_root, is_valid_id};

const GITHUB_API: &str = "https://api.github.com";

#[derive(Clone, Serialize)]
pub struct CloudRepoReady {
    pub repo_full: String,
    pub message: String,
}

#[derive(Clone, Serialize)]
pub struct CloudStatus {
    pub state: String,
    pub address: String,
    pub version: String,
    pub core: String,
    pub console: String,
    pub updated_at: String,
}

const RUN_SERVER_WORKFLOW: &str = r#"name: MC Cloud Server

on:
  workflow_dispatch:
    inputs:
      mc_version:
        description: "Minecraft version"
        required: true
        default: "1.21.4"
      server_core:
        description: "Server core (paper or fabric)"
        required: true
        default: "paper"
      mods_json:
        description: "JSON array of mod filenames"
        required: false
        default: "[]"

permissions:
  contents: write

jobs:
  host:
    runs-on: ubuntu-latest
    timeout-minutes: 340
    steps:
      - name: Checkout repository
        uses: actions/checkout@v4

      - name: Setup Java 21
        uses: actions/setup-java@v4
        with:
          distribution: temurin
          java-version: "21"

      - name: Install bore CLI
        run: |
          curl -sSL https://github.com | tar -xz -C /usr/local/bin
          chmod +x /usr/local/bin/bore

      - name: Prepare server core and EULA
        env:
          MC_VERSION: ${{ inputs.mc_version }}
          SERVER_CORE: ${{ inputs.server_core }}
          MODS_JSON: ${{ inputs.mods_json }}
        run: |
          mkdir -p server/mods status
          echo "eula=true" > server/eula.txt
          echo "false" > status/stop.flag
          echo "$MODS_JSON" > server/requested_mods.json

          if [ "$SERVER_CORE" = "fabric" ]; then
            LOADER_VER=$(curl -sSL "https://meta.fabricmc.net/v2/versions/loader/{MC_VERSION}" | jq -r '.[0].loader.version')
            INSTALLER_VER=$(curl -sSL "https://meta.fabricmc.net/v2/versions/installer" | jq -r '.[0].version')
            curl -sSL -o server/server.jar "https://meta.fabricmc.net/v2/versions/loader/{MC_VERSION}/${LOADER_VER}/${INSTALLER_VER}/server/jar"
          else
            BUILD=$(curl -sSL "https://api.papermc.io/v2/projects/paper/versions/{MC_VERSION}/builds" | jq -r '.builds[-1].build')
            JAR_NAME="paper-${MC_VERSION}-${BUILD}.jar"
            curl -sSL -o server/server.jar "https://api.papermc.io/v2/projects/paper/versions/{MC_VERSION}/builds/${BUILD}/downloads/${JAR_NAME}"
          fi

          if [ -d world_backup ]; then
            rm -rf server/world
            cp -r world_backup server/world
          fi

      - name: Run Minecraft server and bore tunnel
        env:
          MC_VERSION: ${{ inputs.mc_version }}
          SERVER_CORE: ${{ inputs.server_core }}
        run: |
          git config user.name "seuuxd-cloud-bot"
          git config user.email "cloud-bot@github.com"

          push_status() {
            STATE="$1"
            ADDR="$2"
            TAIL_LOG=$(tail -n 35 server/latest.out 2>/dev/null || true)
            jq -n \
              --arg state "$STATE" \
              --arg address "$ADDR" \
              --arg version "$MC_VERSION" \
              --arg core "$SERVER_CORE" \
              --arg console "$TAIL_LOG" \
              --arg updated_at "$(date -u +%H:%M:%S)" \
              '{state:$state,address:$address,version:$version,core:$core,console:$console,updated_at:$updated_at}' > status/server.json
            git add status/server.json
            git diff --cached --quiet || (git commit -m "status: $STATE" && git pull --rebase origin "${GITHUB_REF_NAME}" && git push origin "HEAD:${GITHUB_REF_NAME}")
          }

          mkfifo /tmp/mc_in
          touch server/latest.out bore.log
          (cd server && tail -f /tmp/mc_in | java -Xms4G -Xmx12G -jar server.jar nogui > latest.out 2>&1) &
          MC_PID=$!
          exec 3>/tmp/mc_in

          bore local 25565 --to bore.pub > bore.log 2>&1 &
          BORE_PID=$!

          ADDR=""
          for _ in $(seq 1 30); do
            ADDR=$(grep -oE 'bore\.pub:[0-9]+' bore.log | head -n1 || true)
            if [ -n "$ADDR" ]; then
              break
            fi
            sleep 1
          done

          push_status "online" "$ADDR"

          while kill -0 "$MC_PID" 2>/dev/null; do
            git fetch origin "${GITHUB_REF_NAME}" --quiet || true
            STOP_VAL=$(git show "origin/${GITHUB_REF_NAME}:status/stop.flag" 2>/dev/null | tr -d '[:space:]' || echo "false")
            if [ "$STOP_VAL" = "true" ]; then
              push_status "stopping" "$ADDR"
              echo "save-all" >&3
              sleep 3
              echo "stop" >&3
              break
            fi
            push_status "online" "$ADDR"
            sleep 10
          done

          wait "$MC_PID" || true
          kill "$BORE_PID" 2>/dev/null || true
          exec 3>&-

          if [ -d server/world ]; then
            rm -rf world_backup
            cp -r server/world world_backup
          fi
          echo "false" > status/stop.flag
          push_status "stopped" ""
          git add world_backup status/stop.flag
          git diff --cached --quiet || (git commit -m "save world backup" && git pull --rebase origin "${GITHUB_REF_NAME}" && git push origin "HEAD:${GITHUB_REF_NAME}")
"#;

fn github_client(token: &str) -> Result<Client, String> {
    let clean = token.trim();
    if clean.is_empty() {
        return Err("Введите GitHub Personal Access Token".into());
    }
    let mut headers = header::HeaderMap::new();
    headers.insert(
        header::ACCEPT,
        header::HeaderValue::from_static("application/vnd.github+json"),
    );
    let auth = header::HeaderValue::from_str(&format!("Bearer {clean}"))
        .map_err(|_| "Некорректный формат токена".to_string())?;
    headers.insert(header::AUTHORIZATION, auth);
    Client::builder()
        .user_agent("seuuxd-launcher/0.5.0")
        .default_headers(headers)
        .timeout(Duration::from_secs(25))
        .build()
        .map_err(|e| format!("Ошибка HTTP-клиента GitHub: {e}"))
}

async fn resolve_repo(client: &Client, repo_input: &str) -> Result<String, String> {
    let trimmed = repo_input.trim().trim_matches('/');
    let repo_name = if trimmed.is_empty() {
        "mc-cloud-server"
    } else {
        trimmed
    };
    if repo_name.contains('/') {
        return Ok(repo_name.to_string());
    }
    let resp = client
        .get(format!("{GITHUB_API}/user"))
        .send()
        .await
        .map_err(|e| format!("Ошибка запроса к GitHub API: {e}"))?;
    if !resp.status().is_success() {
        return Err(format!("GitHub отклонил токен (код {})", resp.status()));
    }
    let user: Value = resp.json().await.map_err(|e| e.to_string())?;
    let login = user
        .get("login")
        .and_then(|v| v.as_str())
        .ok_or("Не удалось определить логин GitHub")?;
    Ok(format!("{login}/{repo_name}"))
}

async fn put_repo_file(
    client: &Client,
    repo_full: &str,
    path: &str,
    content: &str,
    message: &str,
) -> Result<(), String> {
    let url = format!("{GITHUB_API}/repos/{repo_full}/contents/{path}");
    let existing_sha = match client.get(&url).send().await {
        Ok(r) if r.status().is_success() => r
            .json::<Value>()
            .await
            .ok()
            .and_then(|v| v.get("sha").and_then(|s| s.as_str()).map(String::from)),
        _ => None,
    };
    let mut body = json!({
        "message": message,
        "content": B64.encode(content.as_bytes()),
    });
    if let Some(sha) = existing_sha {
        body["sha"] = json!(sha);
    }
    let resp = client
        .put(&url)
        .json(&body)
        .send()
        .await
        .map_err(|e| format!("Ошибка загрузки {path}: {e}"))?;
    if !resp.status().is_success() {
        let err_txt = resp.text().await.unwrap_or_default();
        return Err(format!("GitHub не принял {path}: {err_txt}"));
    }
    Ok(())
}

async fn ensure_repo_and_workflow(client: &Client, repo_input: &str) -> Result<String, String> {
    let repo_full = resolve_repo(client, repo_input).await?;
    let repo_name = repo_full
        .split('/')
        .nth(1)
        .unwrap_or("mc-cloud-server")
        .to_string();

    let check = client
        .get(format!("{GITHUB_API}/repos/{repo_full}"))
        .send()
        .await
        .map_err(|e| e.to_string())?;

    if check.status().as_u16() == 404 {
        let create = client
            .post(format!("{GITHUB_API}/user/repos"))
            .json(&json!({
                "name": repo_name,
                "private": true,
                "auto_init": true,
                "description": "seuuxd launcher cloud Minecraft server"
            }))
            .send()
            .await
            .map_err(|e| format!("Не удалось создать репозиторий: {e}"))?;
        if !create.status().is_success() {
            let err_txt = create.text().await.unwrap_or_default();
            return Err(format!("Ошибка создания репозитория: {err_txt}"));
        }
        tokio::time::sleep(Duration::from_secs(2)).await;
    } else if !check.status().is_success() {
        return Err(format!("Ошибка доступа к {repo_full} ({})", check.status()));
    }

    put_repo_file(
        client,
        &repo_full,
        ".github/workflows/run_server.yml",
        RUN_SERVER_WORKFLOW,
        "chore: install run_server.yml workflow",
    )
    .await?;
    Ok(repo_full)
}

#[tauri::command]
pub async fn cloud_setup_repo(token: String, repo: String) -> Result<CloudRepoReady, String> {
    let client = github_client(&token)?;
    let repo_full = ensure_repo_and_workflow(&client, &repo).await?;
    Ok(CloudRepoReady {
        message: format!("Репозиторий {repo_full} готов, workflow загружен"),
        repo_full,
    })
}

#[tauri::command]
pub async fn cloud_start_server(
    app: AppHandle,
    token: String,
    repo: String,
    mc_version: String,
    server_core: String,
    instance_id: Option<String>,
) -> Result<CloudRepoReady, String> {
    let client = github_client(&token)?;
    let repo_full = ensure_repo_and_workflow(&client, &repo).await?;

    let mut mods_list: Vec<String> = Vec::new();
    if let Some(id) = instance_id.as_deref().filter(|id| is_valid_id(id)) {
        if let Ok(root) = app_data_root(&app) {
            let mods_dir = root.join("instances").join(id).join("mods");
            if let Ok(entries) = fs::read_dir(mods_dir) {
                for entry in entries.flatten() {
                    let name = entry.file_name().to_string_lossy().to_string();
                    if name.ends_with(".jar") {
                        mods_list.push(name);
                    }
                }
            }
        }
    }

    let core = if server_core == "fabric" {
        "fabric"
    } else {
        "paper"
    };
    let ver = if mc_version.trim().is_empty() {
        "1.21.4"
    } else {
        mc_version.trim()
    };

    let _ = put_repo_file(&client, &repo_full, "status/stop.flag", "false\n", "reset stop flag").await;

    let repo_meta: Value = client
        .get(format!("{GITHUB_API}/repos/{repo_full}"))
        .send()
        .await
        .map_err(|e| e.to_string())?
        .json()
        .await
        .map_err(|e| e.to_string())?;
    let branch = repo_meta
        .get("default_branch")
        .and_then(|v| v.as_str())
        .unwrap_or("main");

    let dispatch = client
        .post(format!(
            "{GITHUB_API}/repos/{repo_full}/actions/workflows/run_server.yml/dispatches"
        ))
        .json(&json!({
            "ref": branch,
            "inputs": {
                "mc_version": ver,
                "server_core": core,
                "mods_json": serde_json::to_string(&mods_list).unwrap_or_else(|_| "[]".into())
            }
        }))
        .send()
        .await
        .map_err(|e| format!("Ошибка запуска workflow_dispatch: {e}"))?;

    if !dispatch.status().is_success() {
        let err_txt = dispatch.text().await.unwrap_or_default();
        return Err(format!("GitHub не запустил workflow: {err_txt}"));
    }

    Ok(CloudRepoReady {
        message: format!("Облачный сервер ({core} {ver}) запускается в {repo_full}"),
        repo_full,
    })
}

#[tauri::command]
pub async fn cloud_poll_status(token: String, repo: String) -> Result<CloudStatus, String> {
    let client = github_client(&token)?;
    let repo_full = resolve_repo(&client, &repo).await?;
    let url = format!("{GITHUB_API}/repos/{repo_full}/contents/status/server.json");
    let resp = client.get(&url).send().await.map_err(|e| e.to_string())?;
    if resp.status().as_u16() == 404 {
        return Ok(CloudStatus {
            state: "starting".into(),
            address: String::new(),
            version: String::new(),
            core: String::new(),
            console: "Ожидание запуска раннера GitHub Actions…".into(),
            updated_at: String::new(),
        });
    }
    if !resp.status().is_success() {
        return Err(format!("Ошибка чтения статуса ({})", resp.status()));
    }
    let meta: Value = resp.json().await.map_err(|e| e.to_string())?;
    let raw_b64 = meta
        .get("content")
        .and_then(|v| v.as_str())
        .unwrap_or("")
        .replace(['\n', '\r'], "");
    let decoded = B64
        .decode(raw_b64.as_bytes())
        .map_err(|e| format!("Ошибка декодирования статуса: {e}"))?;
    let parsed: Value = serde_json::from_slice(&decoded).map_err(|e| e.to_string())?;
    Ok(CloudStatus {
        state: parsed.get("state").and_then(|v| v.as_str()).unwrap_or("starting").to_string(),
        address: parsed.get("address").and_then(|v| v.as_str()).unwrap_or("").to_string(),
        version: parsed.get("version").and_then(|v| v.as_str()).unwrap_or("").to_string(),
        core: parsed.get("core").and_then(|v| v.as_str()).unwrap_or("").to_string(),
        console: parsed.get("console").and_then(|v| v.as_str()).unwrap_or("").to_string(),
        updated_at: parsed.get("updated_at").and_then(|v| v.as_str()).unwrap_or("").to_string(),
    })
}

#[tauri::command]
pub async fn cloud_stop_server(token: String, repo: String) -> Result<String, String> {
    let client = github_client(&token)?;
    let repo_full = resolve_repo(&client, &repo).await?;
    put_repo_file(
        &client,
        &repo_full,
        "status/stop.flag",
        "true\n",
        "signal server stop and world save",
    )
    .await?;
    Ok("Сигнал остановки отправлен — сервер сохранит мир и выполнит git push".into())
}
