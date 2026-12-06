use crate::{app::App, config, config::timeout_secs};
use anyhow::{Context, Result, bail};
use fs2::FileExt;
use serde_json::{Value, json};
use std::{
    fs,
    path::{Path, PathBuf},
    process::Stdio,
    time::Duration,
};
use tokio::process::Command;
use tokio_util::sync::CancellationToken;

// Windows-specific imports
#[cfg(windows)]
use windows::Win32::{
    Foundation::{CloseHandle, HANDLE},
    System::Threading::{
        GetExitCodeProcess, GetProcessTimes, OpenProcess, PROCESS_QUERY_LIMITED_INFORMATION,
        PROCESS_TERMINATE, TerminateProcess,
    },
};

pub fn command(exe: impl AsRef<std::ffi::OsStr>) -> Command {
    let c = Command::new(exe);
    #[cfg(windows)]
    let c = {
        let mut c = c;
        c.creation_flags(0x08000000); // CREATE_NO_WINDOW
        c
    };
    c
}

pub async fn output(exe: &str, args: &[&str]) -> Result<String> {
    let o =
        tokio::time::timeout(Duration::from_secs(30), command(exe).args(args).output()).await??;
    if !o.status.success() {
        bail!("{}: {}", exe, String::from_utf8_lossy(&o.stderr))
    }
    Ok(format!(
        "{}{}",
        String::from_utf8_lossy(&o.stdout),
        String::from_utf8_lossy(&o.stderr)
    ))
}

/// RAII wrapper for Windows process handle to ensure proper cleanup
#[cfg(windows)]
struct ProcessHandle(HANDLE);

#[cfg(windows)]
impl Drop for ProcessHandle {
    fn drop(&mut self) {
        if !self.0.is_invalid() {
            unsafe { CloseHandle(self.0).ok() };
        }
    }
}

#[cfg(windows)]
impl ProcessHandle {
    fn new(pid: u32, access: u32) -> Result<Self> {
        let access_rights = windows::Win32::System::Threading::PROCESS_ACCESS_RIGHTS(access);
        let handle = unsafe { OpenProcess(access_rights, false, pid)? };
        if handle.is_invalid() {
            bail!("Failed to open process {}", pid);
        }
        Ok(Self(handle))
    }

    fn as_raw(&self) -> HANDLE {
        self.0
    }
}

/// Get process fingerprint (creation time token + executable path)
pub fn fingerprint(pid: u32) -> Option<Value> {
    #[cfg(windows)]
    {
        use windows::Win32::{Foundation::FILETIME, System::Threading::QueryFullProcessImageNameW};

        let handle = match ProcessHandle::new(pid, PROCESS_QUERY_LIMITED_INFORMATION.0) {
            Ok(h) => h,
            Err(_) => return None,
        };

        let mut exit_code = 0u32;
        let mut creation_time = FILETIME::default();
        let mut exit_time = FILETIME::default();
        let mut kernel_time = FILETIME::default();
        let mut user_time = FILETIME::default();

        let ok = unsafe {
            GetExitCodeProcess(handle.as_raw(), &mut exit_code).is_ok()
                && exit_code == 259 // STILL_ACTIVE
                && GetProcessTimes(
                    handle.as_raw(),
                    &mut creation_time,
                    &mut exit_time,
                    &mut kernel_time,
                    &mut user_time,
                ).is_ok()
        };

        if !ok {
            return None;
        }

        let mut path_buf = vec![0u16; 32768];
        let mut len = path_buf.len() as u32;
        let ok = unsafe {
            QueryFullProcessImageNameW(
                handle.as_raw(),
                windows::Win32::System::Threading::PROCESS_NAME_FORMAT(0),
                windows::core::PWSTR(path_buf.as_mut_ptr()),
                &mut len,
            )
            .is_ok()
        };

        if !ok {
            return None;
        }

        // Existing Windows profiles store .NET DateTime ticks (year 0001).
        // Convert FILETIME (100-ns intervals since 1601-01-01) to .NET ticks (100-ns intervals since 0001-01-01)
        let token = ((creation_time.dwHighDateTime as u64) << 32
            | creation_time.dwLowDateTime as u64)
            + 504911232000000000;

        Some(json!({
            "token": token.to_string(),
            "executable": String::from_utf16_lossy(&path_buf[..len as usize])
        }))
    }

    #[cfg(unix)]
    {
        let content = fs::read_to_string(format!("/proc/{pid}/stat")).ok()?;
        let fields = content
            .rsplit_once(')')?
            .1
            .split_whitespace()
            .collect::<Vec<_>>();
        if fields.first() == Some(&"Z") {
            return None;
        }
        Some(json!({
            "token": fields.get(19)?,
            "executable": fs::read_link(format!("/proc/{pid}/exe")).ok()?.to_string_lossy()
        }))
    }
}

pub fn matches(state: &Value, fp: &Value) -> bool {
    config::text(&state["fingerprint"], "token") == config::text(fp, "token")
        && config::text(&state["fingerprint"], "executable")
            .eq_ignore_ascii_case(config::text(fp, "executable"))
}

/// Get the path to the server state lock file
fn server_state_lock_path(app: &App) -> PathBuf {
    app.data.join("server-state.lock")
}

/// Get the path to the server state file
fn server_state_path(app: &App) -> PathBuf {
    app.home.join("llama-launchers/server-state.json")
}

/// Read server state with proper locking
fn read_server_state_locked(app: &App) -> Result<Option<Value>> {
    let lock_file = fs::OpenOptions::new()
        .create(true)
        .truncate(false)
        .read(true)
        .write(true)
        .open(server_state_lock_path(app))?;

    FileExt::lock_shared(&lock_file).context("Failed to acquire shared lock on server state")?;

    let state_path = server_state_path(app);
    if !state_path.exists() {
        FileExt::unlock(&lock_file)?;
        return Ok(None);
    }

    let state = config::read(&state_path)?;
    FileExt::unlock(&lock_file)?;
    Ok(Some(state))
}

/// Write server state with proper locking
fn write_server_state_locked(app: &App, state: &Value) -> Result<()> {
    let lock_file = fs::OpenOptions::new()
        .create(true)
        .truncate(false)
        .read(true)
        .write(true)
        .open(server_state_lock_path(app))?;

    lock_file
        .lock_exclusive()
        .context("Failed to acquire exclusive lock on server state")?;

    config::write(server_state_path(app), state)?;
    FileExt::unlock(&lock_file)?;
    Ok(())
}

/// Find owned server process by reading state with locking
pub fn owned(app: &App) -> Option<Value> {
    // Try primary state file first
    if let Ok(Some(mut s)) = read_server_state_locked(app) {
        let pid = s["process_id"].as_u64()? as u32;
        if let Some(fp) = fingerprint(pid)
            && matches(&s, &fp)
        {
            s["process_id"] = json!(pid);
            return Some(s);
        }
    }

    // Fallback to diagnostics state file (read without lock since it's not written by us)
    let diag_path = app.home.join("llama-diagnostics/server-state.json");
    if let Ok(mut s) = config::read(diag_path) {
        let pid = s["process_id"].as_u64()? as u32;
        if let Some(fp) = fingerprint(pid)
            && matches(&s, &fp)
        {
            s["process_id"] = json!(pid);
            return Some(s);
        }
    }

    None
}

/// Terminate a process by PID with fingerprint verification
pub fn terminate(pid: u32, fp: &Value) -> Result<()> {
    #[cfg(windows)]
    {
        use windows::Win32::Foundation::FILETIME;
        use windows::Win32::System::Threading::GetProcessTimes;

        let handle = ProcessHandle::new(
            pid,
            PROCESS_QUERY_LIMITED_INFORMATION.0 | PROCESS_TERMINATE.0,
        )?;

        let mut creation_time = FILETIME::default();
        let mut exit_time = FILETIME::default();
        let mut kernel_time = FILETIME::default();
        let mut user_time = FILETIME::default();

        let ok = unsafe {
            GetProcessTimes(
                handle.as_raw(),
                &mut creation_time,
                &mut exit_time,
                &mut kernel_time,
                &mut user_time,
            )
            .is_ok()
        };

        if !ok {
            bail!("Failed to get process times");
        }

        let token = ((((creation_time.dwHighDateTime as u64) << 32)
            | creation_time.dwLowDateTime as u64)
            + 504911232000000000)
            .to_string();

        if token != config::text(fp, "token") {
            bail!("Процесс изменился; остановка отменена");
        }

        let ok = unsafe { TerminateProcess(handle.as_raw(), 0).is_ok() };
        if !ok {
            bail!("Не удалось завершить процесс");
        }
    }

    #[cfg(unix)]
    {
        let actual = fingerprint(pid).context("Процесс завершён")?;
        if actual != *fp {
            bail!("Процесс изменился; остановка отменена");
        }
        if unsafe { libc::kill(pid as i32, libc::SIGTERM) } != 0 {
            return Err(std::io::Error::last_os_error().into());
        }
    }
    Ok(())
}

/// Rotate log files, keeping only the most recent `max_files`
fn rotate_logs(logs_dir: &Path, max_files: usize) -> Result<()> {
    let mut entries: Vec<_> = fs::read_dir(logs_dir)?
        .filter_map(|e| e.ok())
        .filter(|e| e.path().extension().is_some_and(|ext| ext == "log"))
        .collect();

    if entries.len() <= max_files {
        return Ok(());
    }

    // Sort by modification time (newest first)
    entries.sort_by(|a, b| {
        let a_time = a
            .metadata()
            .and_then(|m| m.modified())
            .unwrap_or(std::time::SystemTime::UNIX_EPOCH);
        let b_time = b
            .metadata()
            .and_then(|m| m.modified())
            .unwrap_or(std::time::SystemTime::UNIX_EPOCH);
        b_time.cmp(&a_time)
    });

    // Remove oldest files
    for entry in entries.into_iter().skip(max_files) {
        let _ = fs::remove_file(entry.path());
    }
    Ok(())
}

pub async fn stop(app: &App) -> Result<bool> {
    let Some(s) = owned(app) else {
        return Ok(false);
    };
    let pid = s["process_id"].as_u64().unwrap() as u32;
    terminate(pid, &s["fingerprint"])?;

    // Wait for process to actually terminate
    for _ in 0..100 {
        if fingerprint(pid).is_none() {
            // Clear the state file since process is gone
            let _ = write_server_state_locked(app, &json!({}));
            return Ok(true);
        }
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
    bail!("Сервер не завершился за 10 секунд")
}

pub async fn request(app: &App, cfg: &Value, route: &str, body: Option<&Value>) -> Result<Value> {
    let plan = config::plan(cfg)?;
    let url = format!("http://{}:{}{}", plan.host, plan.port, route);
    let mut req = if let Some(body) = body {
        app.http.post(url).json(body)
    } else {
        app.http.get(url)
    };
    if let Ok(key) = std::env::var("LLAMA_API_KEY") {
        req = req.bearer_auth(key)
    }
    let timeout = timeout_secs(cfg, "processOutput", 300);
    let res = req.timeout(Duration::from_secs(timeout)).send().await?;
    let status = res.status();
    let bytes = res.bytes().await?;
    if !status.is_success() {
        bail!(
            "{route}: HTTP {status} {}",
            String::from_utf8_lossy(&bytes)
                .chars()
                .take(400)
                .collect::<String>()
        )
    }
    Ok(serde_json::from_slice(&bytes)?)
}

pub async fn activity(app: &App) -> Value {
    let Some(s) = owned(app) else {
        return json!({"active":false,"known":true,"status":"offline","activeSlots":0,"slots":[],"identity":null});
    };
    let cfg = &s["launchSettings"];
    let timeout = timeout_secs(cfg, "healthCheck", 4);
    match tokio::time::timeout(
        Duration::from_secs(timeout),
        request(app, cfg, "/slots", None),
    )
    .await
    {
        Ok(Ok(slots)) => {
            let active = slots
                .as_array()
                .is_some_and(|s| s.iter().any(|s| s["is_processing"] == true));
            let count = slots
                .as_array()
                .map(|s| s.iter().filter(|s| s["is_processing"] == true).count())
                .unwrap_or(0);
            json!({"active":active,"known":true,"status":if active{"busy"}else{"idle"},"activeSlots":count,"slots":slots,"identity":s["fingerprint"]["token"]})
        }
        _ => {
            json!({"active":true,"known":false,"status":"unknown","activeSlots":0,"slots":[],"identity":s["fingerprint"]["token"]})
        }
    }
}

pub async fn idle_guard(app: &App, interrupt: bool) -> Result<()> {
    if !interrupt {
        let state = activity(app).await;
        if state["active"] == true {
            bail!(
                "ACTIVE_REQUEST: сервер обрабатывает запрос или его состояние неизвестно. Для прерывания выберите явную остановку с interrupt=true"
            )
        }
    }
    Ok(())
}

pub async fn start(app: &App, cfg: &Value, cancel: &CancellationToken) -> Result<Value> {
    let mut p = config::plan(cfg)?;
    if !Path::new(&p.executable).is_file() {
        bail!("Не найден llama-server: {}", p.executable)
    }
    if cfg["serverMode"] == "router" {
        let help = output(&p.executable, &["--help"]).await?;
        if !help.contains("--models-dir") {
            bail!(
                "Эта сборка llama-server не поддерживает роутер --models-dir. Соберите актуальную llama.cpp."
            )
        }
    }
    if cfg["serverMode"] == "router"
        && let Some(ini) = crate::router::presets(cfg)?
    {
        let help = output(&p.executable, &["--help"]).await?;
        for entry in cfg["routerEntries"].as_array().into_iter().flatten() {
            let kind = config::text(entry, "specType");
            if !config::text(entry, "draft").is_empty() && !help.contains(kind) {
                bail!(
                    "Выбранная сборка не объявляет поддержку {kind}. Нужна совместимая сборка PrismML."
                )
            }
        }
        if p.args.iter().any(|a| a.starts_with("--models-preset")) {
            bail!("Удалите ручной --models-preset, чтобы использовать настройки моделей Workbench")
        }
        let path = app.data.join("runtime/router-presets.ini");
        fs::create_dir_all(path.parent().unwrap())?;
        fs::write(&path, ini)?;
        p.args
            .extend(["--models-preset".into(), path.to_string_lossy().to_string()]);
    }
    if cfg["serverMode"] != "router"
        && !cfg["launch"]["argsOverride"].is_array()
        && !Path::new(config::text(cfg, "model")).is_file()
    {
        bail!("Не найдена модель")
    }
    if tokio::net::TcpStream::connect((p.host.trim_matches(['[', ']']), p.port))
        .await
        .is_ok()
    {
        bail!("Порт {} занят; чужой процесс не останавливается", p.port)
    }
    let logs = app.home.join("llama-launchers/logs");
    fs::create_dir_all(&logs)?;

    // Rotate old log files (keep last 10)
    rotate_logs(&logs, 10)?;

    let log = logs.join(format!("{}.log", config::now()));
    let file = fs::OpenOptions::new()
        .create(true)
        .append(true)
        .open(&log)?;
    let mut cmd = command(&p.executable);
    cmd.args(&p.args)
        .current_dir(&app.home)
        .stdin(Stdio::null())
        .stdout(file.try_clone()?)
        .stderr(file);
    for k in [
        "GGML_VK_SUBALLOCATION_BLOCK_SIZE",
        "GGML_VK_DISABLE_HOST_VISIBLE_VIDMEM",
        "GGML_VK_ENABLE_MEMORY_PRIORITY",
        "GGML_VK_PERF_LOGGER",
        "GGML_VK_SYNC_LOGGER",
        "GGML_VK_MEMORY_LOGGER",
        "GGML_VK_PIPELINE_STATS",
        "GGML_VK_DISABLE_ASYNC",
        "GGML_VK_DISABLE_MMVQ",
    ] {
        cmd.env_remove(k);
    }
    cmd.envs(&p.env);
    #[cfg(unix)]
    {
        use std::os::unix::process::CommandExt;
        unsafe {
            cmd.as_std_mut().pre_exec(|| {
                if libc::setsid() == -1 {
                    return Err(std::io::Error::last_os_error());
                }
                Ok(())
            });
        }
    }
    let mut child = cmd.spawn()?;
    let pid = child.id().context("Нет PID")?;
    let fp = fingerprint(pid).context("Не удалось подтвердить процесс")?;
    let mut effective = cfg.clone();
    effective["port"] = json!(p.port);
    effective["connectHost"] = json!(p.host);
    let state = json!({
        "process_id": pid,
        "fingerprint": fp,
        "port": p.port,
        "connectHost": p.host,
        "launchSettings": effective,
        "stderr": log,
        "model": cfg["model"],
        "executable": p.executable,
        "arguments": p.args,
        "config": "rust-manager.json"
    });
    // Write state with locking to prevent race conditions
    write_server_state_locked(app, &state)?;

    tokio::spawn(async move {
        let _ = child.wait().await;
    });
    let result = async {
        for _ in 0..240 {
            if cancel.is_cancelled() {
                bail!("Операция отменена")
            }
            if fingerprint(pid).is_none() {
                bail!("Сервер завершился. Лог: {}", log.display())
            }
            let health_timeout = timeout_secs(&effective, "healthCheck", 2);
            if tokio::time::timeout(
                Duration::from_secs(health_timeout),
                request(app, &effective, "/health", None),
            )
            .await
            .is_ok_and(|r| r.is_ok())
            {
                return Ok(state);
            }
            tokio::time::sleep(Duration::from_millis(750)).await;
        }
        bail!("Истекло время загрузки. Лог: {}", log.display())
    }
    .await;
    if result.is_err() {
        let _ = stop(app).await;
    }
    result
}

pub async fn stop_site(app: &App) -> Result<()> {
    let file = app.data.join("site-state.json");
    if let Ok(s) = config::read(file)
        && let Some(fp) = fingerprint(config::num(&s, "pid", 0) as u32)
        && matches(&s, &fp)
    {
        let url = format!(
            "http://127.0.0.1:{}/api/workbench/site-stop",
            config::num(&s, "port", 8090)
        );
        app.http
            .post(url)
            .json(&json!({}))
            .send()
            .await?
            .error_for_status()?;
        for _ in 0..100 {
            if fingerprint(config::num(&s, "pid", 0) as u32).is_none() {
                break;
            }
            tokio::time::sleep(Duration::from_millis(100)).await;
        }
        if fingerprint(config::num(&s, "pid", 0) as u32).is_some() {
            bail!("Сайт ещё завершает работа. Повторите установку через несколько секунд.")
        }
        println!("Сайт выключен; модель продолжает работать.");
        return Ok(());
    }
    println!("Сайт уже выключен.");
    Ok(())
}

pub async fn start_site(app: &App, host: &str, port: u16) -> Result<()> {
    let address = if host == "0.0.0.0" { "127.0.0.1" } else { host };
    if tokio::net::TcpStream::connect((address, port))
        .await
        .is_ok()
    {
        bail!("Порт сайта {port} уже занят")
    }
    // Rotate monitor log (keep last 5)
    let monitor_log = app.data.join("monitor.log");
    if monitor_log.exists() {
        let mut entries: Vec<_> = fs::read_dir(app.data.clone())?
            .filter_map(|e| e.ok())
            .filter(|e| e.file_name().to_string_lossy().starts_with("monitor.log"))
            .collect();
        if entries.len() > 5 {
            entries.sort_by(|a, b| {
                let a_time = a
                    .metadata()
                    .and_then(|m| m.modified())
                    .unwrap_or(std::time::SystemTime::UNIX_EPOCH);
                let b_time = b
                    .metadata()
                    .and_then(|m| m.modified())
                    .unwrap_or(std::time::SystemTime::UNIX_EPOCH);
                b_time.cmp(&a_time)
            });
            for entry in entries.into_iter().skip(5) {
                let _ = fs::remove_file(entry.path());
            }
        }
    }
    let file = fs::OpenOptions::new()
        .create(true)
        .append(true)
        .open(monitor_log)?;
    let mut cmd = command(std::env::current_exe()?);
    cmd.args([
        "--home",
        &app.home.to_string_lossy(),
        "--port",
        &port.to_string(),
        "--host",
        host,
        "web",
    ])
    .stdin(Stdio::null())
    .stdout(file.try_clone()?)
    .stderr(file);
    #[cfg(unix)]
    {
        use std::os::unix::process::CommandExt;
        unsafe {
            cmd.as_std_mut().pre_exec(|| {
                if libc::setsid() == -1 {
                    return Err(std::io::Error::last_os_error());
                }
                Ok(())
            });
        }
    }
    app.release_home();
    let mut child = cmd.spawn()?;
    let pid = child.id().context("Нет PID сайта")?;
    for _ in 0..100 {
        if child.try_wait()?.is_some() {
            bail!(
                "Сайт не запустился; журнал {}",
                app.data.join("monitor.log").display()
            )
        }
        if let Ok(state) = config::read(app.data.join("site-state.json"))
            && config::num(&state, "pid", 0) == pid as u64
        {
            println!("Сайт: http://127.0.0.1:{port}");
            return Ok(());
        }
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
    bail!("Сайт не подтвердил запуск; проверьте monitor.log")
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn identity_checks_reject_pid_reuse() {
        let fp = fingerprint(std::process::id()).unwrap();
        assert!(matches(&json!({"fingerprint":fp}), &fp));
        assert!(!matches(
            &json!({"fingerprint":{"token":"old","executable":fp["executable"]}}),
            &fp
        ));
    }
}
