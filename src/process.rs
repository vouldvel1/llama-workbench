use crate::{app::App, config};
use anyhow::{Context, Result, bail};
use serde_json::{Value, json};
use std::{fs, path::Path, process::Stdio, time::Duration};
use tokio::process::Command;
use tokio_util::sync::CancellationToken;

pub fn command(exe: impl AsRef<std::ffi::OsStr>) -> Command {
    let c = Command::new(exe);
    #[cfg(windows)]
    let c = {
        let mut c = c;
        c.creation_flags(0x08000000);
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
pub fn fingerprint(pid: u32) -> Option<Value> {
    #[cfg(windows)]
    unsafe {
        use windows_sys::Win32::{
            Foundation::{CloseHandle, FILETIME},
            System::Threading::{
                GetExitCodeProcess, GetProcessTimes, OpenProcess,
                PROCESS_QUERY_LIMITED_INFORMATION, QueryFullProcessImageNameW,
            },
        };
        let h = OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, 0, pid);
        if h.is_null() {
            return None;
        }
        let mut code = 0;
        let mut c: FILETIME = std::mem::zeroed();
        let mut e = c;
        let mut k = c;
        let mut u = c;
        let mut path = vec![0u16; 32768];
        let mut len = path.len() as u32;
        let ok = GetExitCodeProcess(h, &mut code) != 0
            && code == 259
            && GetProcessTimes(h, &mut c, &mut e, &mut k, &mut u) != 0
            && QueryFullProcessImageNameW(h, 0, path.as_mut_ptr(), &mut len) != 0;
        CloseHandle(h);
        if !ok {
            return None;
        }
        // Existing Windows profiles store .NET DateTime ticks (year 0001).
        let token =
            (((c.dwHighDateTime as u64) << 32) | c.dwLowDateTime as u64) + 504911232000000000;
        Some(
            json!({"token":token.to_string(),"executable":String::from_utf16_lossy(&path[..len as usize])}),
        )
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
        Some(
            json!({"token":fields.get(19)?,"executable":fs::read_link(format!("/proc/{pid}/exe")).ok()?.to_string_lossy()}),
        )
    }
}
pub fn matches(state: &Value, fp: &Value) -> bool {
    config::text(&state["fingerprint"], "token") == config::text(fp, "token")
        && config::text(&state["fingerprint"], "executable")
            .eq_ignore_ascii_case(config::text(fp, "executable"))
}
pub fn owned(app: &App) -> Option<Value> {
    for path in [
        app.home.join("llama-launchers/server-state.json"),
        app.home.join("llama-diagnostics/server-state.json"),
    ] {
        if let Ok(mut s) = config::read(path) {
            let pid = s["process_id"].as_u64()? as u32;
            if let Some(fp) = fingerprint(pid)
                && matches(&s, &fp)
            {
                s["process_id"] = json!(pid);
                return Some(s);
            }
        }
    }
    None
}
pub fn terminate(pid: u32, fp: &Value) -> Result<()> {
    #[cfg(windows)]
    unsafe {
        use windows_sys::Win32::{
            Foundation::{CloseHandle, FILETIME},
            System::Threading::{
                GetProcessTimes, OpenProcess, PROCESS_QUERY_LIMITED_INFORMATION, PROCESS_TERMINATE,
                TerminateProcess,
            },
        };
        let h = OpenProcess(
            PROCESS_QUERY_LIMITED_INFORMATION | PROCESS_TERMINATE,
            0,
            pid,
        );
        if h.is_null() {
            bail!("Процесс уже завершён или недоступен")
        }
        let mut c: FILETIME = std::mem::zeroed();
        let mut e = c;
        let mut k = c;
        let mut u = c;
        let ok = GetProcessTimes(h, &mut c, &mut e, &mut k, &mut u) != 0;
        let token = ((((c.dwHighDateTime as u64) << 32) | c.dwLowDateTime as u64)
            + 504911232000000000)
            .to_string();
        if !ok || token != config::text(fp, "token") {
            CloseHandle(h);
            bail!("Процесс изменился; остановка отменена")
        }
        let ok = TerminateProcess(h, 0) != 0;
        CloseHandle(h);
        if !ok {
            bail!("Не удалось завершить процесс")
        }
    }
    #[cfg(unix)]
    {
        let actual = fingerprint(pid).context("Процесс завершён")?;
        if actual != *fp {
            bail!("Процесс изменился; остановка отменена")
        }
        if unsafe { libc::kill(pid as i32, libc::SIGTERM) } != 0 {
            return Err(std::io::Error::last_os_error().into());
        }
    }
    Ok(())
}
pub async fn stop(app: &App) -> Result<bool> {
    let Some(s) = owned(app) else {
        return Ok(false);
    };
    let pid = s["process_id"].as_u64().unwrap() as u32;
    terminate(pid, &s["fingerprint"])?;
    for _ in 0..100 {
        if fingerprint(pid).is_none() {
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
    let res = req.timeout(Duration::from_secs(300)).send().await?;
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
    match tokio::time::timeout(Duration::from_secs(4), request(app, cfg, "/slots", None)).await {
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
    let state = json!({"process_id":pid,"fingerprint":fp,"port":p.port,"connectHost":p.host,"launchSettings":effective,"stderr":log,"model":cfg["model"],"executable":p.executable,"arguments":p.args,"config":"rust-manager.json"});
    config::write(app.home.join("llama-launchers/server-state.json"), &state)?;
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
            if tokio::time::timeout(
                Duration::from_secs(2),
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
            bail!("Сайт ещё завершает работу. Повторите установку через несколько секунд.")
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
    let file = fs::OpenOptions::new()
        .create(true)
        .append(true)
        .open(app.data.join("monitor.log"))?;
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
