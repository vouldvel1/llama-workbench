use crate::{
    app::App,
    config::{self, num, text},
    download, process,
};
use anyhow::{Context, Result, bail};
use serde_json::{Value, json};
use std::{
    collections::BTreeMap,
    fs,
    path::{Path, PathBuf},
    sync::Arc,
    time::Duration,
};
use tokio::{
    io::{AsyncBufReadExt, BufReader},
    process::Command,
};
use tokio_util::sync::CancellationToken;
pub fn executable(name: &str) -> String {
    format!("{name}{}", if cfg!(windows) { ".exe" } else { "" })
}
pub fn find_tool(name: &str) -> Option<PathBuf> {
    let paths = std::env::var_os("PATH")?;
    std::env::split_paths(&paths)
        .flat_map(|p| vec![p.join(name), p.join(executable(name))])
        .find(|p| p.is_file())
}
pub async fn hardware() -> Result<Value> {
    let ram = system_ram();
    let cpu = std::env::var("PROCESSOR_IDENTIFIER").unwrap_or_else(|_| {
        fs::read_to_string("/proc/cpuinfo")
            .ok()
            .and_then(|s| {
                s.lines()
                    .find(|l| l.starts_with("model name"))
                    .map(|l| l.split(':').nth(1).unwrap_or("").trim().to_owned())
            })
            .unwrap_or_default()
    });
    let mut gpus = vec![];
    if cfg!(windows) {
        if let Ok(raw)=process::output("powershell.exe",&["-NoProfile","-Command","Get-CimInstance Win32_VideoController | Select-Object Name,DriverVersion | ConvertTo-Json -Compress"]).await&& let Ok(v)=serde_json::from_str::<Value>(raw.trim_start_matches('\u{feff}')){for g in v.as_array().cloned().unwrap_or(vec![v]){gpus.push(json!({"name":g["Name"],"driver":g["DriverVersion"]}));}}
    } else if let Ok(raw) = process::output("lspci", &[]).await {
        for l in raw.lines().filter(|l| {
            l.contains("VGA") || l.contains("3D controller") || l.contains("Display controller")
        }) {
            gpus.push(json!({"name":l}));
        }
    }
    let backend = if gpus
        .iter()
        .any(|g| text(g, "name").to_lowercase().contains("nvidia"))
    {
        "cuda"
    } else if !gpus.is_empty() {
        "vulkan"
    } else {
        "cpu"
    };
    Ok(
        json!({"platform":crate::app::platform(),"arch":if cfg!(target_arch="aarch64"){"arm64"}else{"x64"},"cpu":cpu,"ram":ram,"threads":std::thread::available_parallelism().map(|n|n.get()).unwrap_or(1),"gpus":gpus,"suggestedBackend":backend}),
    )
}
fn system_ram() -> u64 {
    #[cfg(windows)]
    unsafe {
        use windows_sys::Win32::System::SystemInformation::{GlobalMemoryStatusEx, MEMORYSTATUSEX};
        let mut s: MEMORYSTATUSEX = std::mem::zeroed();
        s.dwLength = std::mem::size_of::<MEMORYSTATUSEX>() as u32;
        if GlobalMemoryStatusEx(&mut s) != 0 {
            return s.ullTotalPhys;
        }
    }
    #[cfg(unix)]
    {
        if let Ok(raw) = fs::read_to_string("/proc/meminfo") {
            if let Some(line) = raw.lines().find(|l| l.starts_with("MemTotal:")) {
                return line
                    .split_whitespace()
                    .nth(1)
                    .and_then(|n| n.parse::<u64>().ok())
                    .unwrap_or(0)
                    * 1024;
            }
        }
    }
    0
}
pub fn system() -> Value {
    if cfg!(windows) {
        return json!({"name":"Windows","family":"windows"});
    }
    let raw = fs::read_to_string("/etc/os-release").unwrap_or_default();
    let mut info = json!({});
    for l in raw.lines() {
        if let Some((k, v)) = l.split_once('=') {
            info[k] = json!(v.trim_matches(['\'', '"']));
        }
    }
    let ids = format!("{} {}", text(&info, "ID"), text(&info, "ID_LIKE"));
    let family = if ids
        .split_whitespace()
        .any(|s| ["arch", "manjaro", "endeavouros"].contains(&s))
    {
        "arch"
    } else if ids
        .split_whitespace()
        .any(|s| ["fedora", "rhel", "centos", "rocky", "almalinux"].contains(&s))
    {
        "fedora"
    } else if ids
        .split_whitespace()
        .any(|s| ["debian", "ubuntu", "linuxmint", "pop"].contains(&s))
    {
        "debian"
    } else if ids.contains("suse") {
        "suse"
    } else {
        "generic"
    };
    info["name"] = json!(info["PRETTY_NAME"].as_str().unwrap_or("Linux"));
    info["family"] = json!(family);
    info["atomic"] = json!(Path::new("/run/ostree-booted").exists());
    info
}
async fn inspect(file: &str) -> Value {
    if !Path::new(file).is_file() {
        return json!({"status":"missing","file":file,"version":null});
    }
    match process::output(file, &["--version"]).await {
        Ok(v) => {
            json!({"status":"ready","file":file,"version":v.lines().take(3).collect::<Vec<_>>().join(" · ")})
        }
        Err(e) => json!({"status":"broken","file":file,"error":e.to_string(),"version":null}),
    }
}
pub async fn status(app: &App) -> Result<Value> {
    let cfg = app.settings()?;
    let hw = hardware().await?;
    let vendor = if hw["gpus"]
        .as_array()
        .unwrap()
        .iter()
        .any(|g| text(g, "name").to_lowercase().contains("nvidia"))
    {
        "nvidia"
    } else if hw["gpus"]
        .as_array()
        .unwrap()
        .iter()
        .any(|g| text(g, "name").to_lowercase().contains("intel"))
    {
        "intel"
    } else {
        "amd"
    };
    let op = cfg["opencode"]
        .as_str()
        .map(PathBuf::from)
        .or_else(|| find_tool("opencode"))
        .unwrap_or_default();
    Ok(
        json!({"system":system(),"home":app.home,"hardware":hw,"recommendation":{"backend":hw["suggestedBackend"],"gpuVendor":vendor,"source":if text(&cfg,"model").to_lowercase().contains("bonsai"){"prism"}else{"upstream"}},"tools":{"llama":inspect(text(&cfg,"server")).await,"opencode":inspect(&op.to_string_lossy()).await},"model":{"ready":Path::new(text(&cfg,"model")).is_file(),"name":Path::new(text(&cfg,"model")).file_name().map(|n|n.to_string_lossy())},"installDir":cfg["installDir"],"installations":inventory(app),"dependencies":[],"platform":crate::app::platform()}),
    )
}
fn inventory(app: &App) -> Value {
    config::portable(
        &config::read(app.data.join("installations.json")).unwrap_or(json!([])),
        &app.home,
        false,
    )
}
pub fn build_options(b: &Value) -> Result<Value> {
    let repo = text(b, "repository");
    if !repo.is_empty() {
        let u = reqwest::Url::parse(repo)?;
        if u.scheme() != "https"
            || !u.username().is_empty()
            || u.password().is_some()
            || u.query().is_some()
            || u.fragment().is_some()
        {
            bail!("Репозиторий: HTTPS без пароля и параметров")
        }
    }
    let reference = text(b, "ref");
    if reference.len() > 200
        || reference.starts_with('-')
        || reference.contains("..")
        || !reference
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b"_./-".contains(&b))
    {
        bail!("Некорректная ветка / тег / commit")
    }
    let args = if b["cmakeArgs"].is_array() {
        config::strings(&b["cmakeArgs"])?
    } else {
        text(b, "cmakeArgs")
            .lines()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(str::to_owned)
            .collect()
    };
    let re = regex::Regex::new(r"^-D[A-Za-z0-9_]+(?::[A-Za-z_]+)?=[^\r\n\x00]*$")?;
    if args.len() > 50 || args.iter().any(|s| !re.is_match(s)) {
        bail!("Параметры CMake: -DИМЯ=значение на строку")
    }
    let parallel = num(b, "parallel", 4);
    if !(1..=128).contains(&parallel) {
        bail!("Потоки сборки: 1–128")
    }
    Ok(json!({"repository":repo,"ref":reference,"cmakeArgs":args,"parallel":parallel}))
}
async fn build_env(app: &App) -> Result<BTreeMap<String, String>> {
    let mut env: BTreeMap<_, _> = std::env::vars().collect();
    if cfg!(windows) {
        let script = app.data.join("helpers/windows-build-env.ps1");
        if let Some(p) = script.parent() {
            fs::create_dir_all(p)?
        }
        fs::write(
            &script,
            include_str!("../llama-manager/windows-build-env.ps1"),
        )?;
        let raw = process::output(
            "powershell.exe",
            &[
                "-NoProfile",
                "-ExecutionPolicy",
                "Bypass",
                "-File",
                &script.to_string_lossy(),
            ],
        )
        .await?;
        env.extend(serde_json::from_str::<BTreeMap<String, String>>(
            raw.trim_start_matches('\u{feff}'),
        )?);
    } else if find_tool("hipconfig").is_some() || Path::new("/opt/rocm/bin/hipconfig").exists() {
        let tool =
            find_tool("hipconfig").unwrap_or_else(|| PathBuf::from("/opt/rocm/bin/hipconfig"));
        let root = process::output(&tool.to_string_lossy(), &["-R"]).await?;
        let compiler = process::output(&tool.to_string_lossy(), &["-l"]).await?;
        env.insert("HIP_PATH".into(), root.trim().into());
        env.insert(
            "HIPCXX".into(),
            Path::new(compiler.trim())
                .join("clang")
                .to_string_lossy()
                .into(),
        );
    }
    Ok(env)
}
fn dependency_plan(sys: &Value, backend: &str, vendor: &str) -> Value {
    let family = text(sys, "family");
    let base = match family {
        "arch" => vec!["base-devel", "cmake", "ninja", "git", "tar"],
        "fedora" => vec![
            "gcc",
            "gcc-c++",
            "make",
            "cmake",
            "ninja-build",
            "git",
            "tar",
        ],
        "debian" => vec!["build-essential", "cmake", "ninja-build", "git", "tar"],
        "suse" => vec!["gcc", "gcc-c++", "make", "cmake", "ninja", "git", "tar"],
        _ => vec![],
    };
    let mut packages = base.iter().map(|s| s.to_string()).collect::<Vec<_>>();
    let extra = match (family, backend) {
        ("arch", "vulkan") => vec![
            "vulkan-headers",
            "vulkan-icd-loader",
            "shaderc",
            "spirv-headers",
            "vulkan-tools",
        ],
        ("fedora", "vulkan") => vec![
            "vulkan-headers",
            "vulkan-loader-devel",
            "glslc",
            "spirv-headers-devel",
            "vulkan-tools",
        ],
        ("debian", "vulkan") => vec!["libvulkan-dev", "glslc", "spirv-headers", "vulkan-tools"],
        ("suse", "vulkan") => vec![
            "vulkan-devel",
            "shaderc",
            "spirv-headers-devel",
            "vulkan-tools",
        ],
        ("arch", "cuda") => vec!["cuda"],
        ("arch", "hip") => vec!["hip-runtime-amd", "hipblas", "rocblas", "rocm-llvm"],
        ("fedora", "hip") => vec!["rocm-hip-devel", "hipblas-devel", "rocblas-devel"],
        _ => vec![],
    };
    packages.extend(extra.iter().map(|s| s.to_string()));
    if backend == "vulkan" && vendor != "nvidia" {
        packages.push(
            match family {
                "arch" => {
                    if vendor == "intel" {
                        "vulkan-intel"
                    } else {
                        "vulkan-radeon"
                    }
                }
                "suse" => {
                    if vendor == "intel" {
                        "libvulkan_intel"
                    } else {
                        "libvulkan_radeon"
                    }
                }
                _ => "mesa-vulkan-drivers",
            }
            .into(),
        );
    }
    let commands = match family {
        "arch" => vec![
            [
                vec!["pacman".to_owned(), "-S".into(), "--needed".into()],
                packages.clone(),
            ]
            .concat(),
        ],
        "fedora" => vec![
            [
                vec!["dnf".to_owned(), "install".into(), "-y".into()],
                packages.clone(),
            ]
            .concat(),
        ],
        "debian" => vec![
            vec!["apt-get".into(), "update".into()],
            [
                vec!["apt-get".into(), "install".into(), "-y".into()],
                packages.clone(),
            ]
            .concat(),
        ],
        "suse" => vec![
            [
                vec![
                    "zypper".to_owned(),
                    "--non-interactive".into(),
                    "install".into(),
                ],
                packages.clone(),
            ]
            .concat(),
        ],
        _ => vec![],
    };
    let mut required = vec![
        "git",
        "cmake",
        "ninja",
        if cfg!(windows) { "cl" } else { "c++" },
        "tar",
    ];
    required.extend(match backend {
        "cuda" => vec!["nvcc"],
        "hip" => {
            if cfg!(windows) {
                vec!["clang++"]
            } else {
                vec!["hipconfig", "hipcc"]
            }
        }
        "vulkan" => vec!["glslc"],
        _ => vec![],
    });
    json!({"system":sys,"packages":packages,"commands":commands,"required":required,"notes":if backend=="hip"{vec!["ROCm/HIP требует совместимой GPU и SDK; RX 5700 XT официально не поддерживается."]}else{vec![]}})
}
pub async fn prepare(app: &App, b: &Value) -> Result<Value> {
    let cfg = app.settings()?;
    let status = status(app).await?;
    let mut p = b.clone();
    let target = b["target"].as_str().unwrap_or("llama");
    if !["llama", "opencode"].contains(&target) {
        bail!("Выберите программу")
    }
    for k in ["backend", "source", "gpuVendor"] {
        if text(&p, k).is_empty() || p[k] == "auto" {
            p[k] = status["recommendation"][k].clone()
        }
    }
    if !["vulkan", "cuda", "hip", "cpu"].contains(&text(&p, "backend"))
        || !["prism", "upstream", "custom"].contains(&text(&p, "source"))
    {
        bail!("Неизвестный вариант установки")
    }
    p["id"] = json!(uuid::Uuid::new_v4().to_string());
    p["createdAt"] = json!(config::now());
    p["home"] = json!(app.home);
    p["target"] = json!(target);
    p["installDir"] = if text(b, "installDir").is_empty() {
        cfg["installDir"].clone()
    } else {
        json!(config::clean(&app.home, text(b, "installDir")))
    };
    p["method"] = json!(if target == "llama"
        && (text(b, "method") == "source" || text(&p, "source") == "custom" || !cfg!(windows))
    {
        "source"
    } else {
        "prebuilt"
    });
    p["system"] = system();
    p["files"] = json!([]);
    p["needsDependencies"] = json!(false);
    p["missing"] = json!([]);
    p["notes"] = json!([]);
    p["steps"] = json!(["Подготовка", "Скачивание", "Распаковка", "Проверка"]);
    if p["method"] == "source" {
        p["build"] = build_options(b)?;
        if p["source"] == "custom" && text(&p["build"], "repository").is_empty() {
            bail!("Укажите HTTPS-репозиторий")
        };
        let env = build_env(app).await?;
        let mut deps = dependency_plan(&system(), text(&p, "backend"), text(&p, "gpuVendor"));
        let mut missing = vec![];
        for tool in deps["required"].as_array().unwrap() {
            let name = tool.as_str().unwrap();
            let path = env
                .get(if cfg!(windows) { "Path" } else { "PATH" })
                .or_else(|| env.get("PATH"))
                .cloned()
                .unwrap_or_default();
            if !std::env::split_paths(&path)
                .any(|p| p.join(executable(name)).is_file() || p.join(name).is_file())
                && !Path::new(&format!("/opt/rocm/bin/{name}")).is_file()
            {
                missing.push(name.to_owned());
            }
        }
        if cfg!(windows)
            && p["backend"] == "hip"
            && env
                .get("HIP_PATH")
                .is_none_or(|p| !Path::new(p).join("include/hip/hip_runtime.h").is_file())
        {
            missing.push("HIP SDK".into());
        }
        #[cfg(unix)]
        {
            for package in deps["packages"].as_array().unwrap() {
                let name = package.as_str().unwrap();
                let family = text(&p["system"], "family");
                let result = match family {
                    "arch" => process::output("pacman", &["-Q", name]).await,
                    "debian" => process::output("dpkg-query", &["-W", "-f=${Status}", name]).await,
                    _ => process::output("rpm", &["-q", name]).await,
                };
                if result.as_ref().is_err()
                    || family == "debian"
                        && result.is_ok_and(|s| !s.contains("install ok installed"))
                {
                    missing.push(name.to_owned());
                }
            }
        }
        if cfg!(windows) {
            let mut commands = vec![];
            let mut packages = vec![];
            for tool in &missing {
                let id = match tool.as_str() {
                    "git" => "Git.Git",
                    "cmake" => "Kitware.CMake",
                    "ninja" => "Ninja-build.Ninja",
                    "cl" => "Microsoft.VisualStudio.2022.BuildTools",
                    "nvcc" => "Nvidia.CUDA",
                    "glslc" => "KhronosGroup.VulkanSDK",
                    _ => continue,
                };
                let mut args = vec![
                    "winget.exe",
                    "install",
                    "--source",
                    "winget",
                    "--id",
                    id,
                    "--exact",
                    "--accept-package-agreements",
                    "--accept-source-agreements",
                ];
                if *tool == "cl" {
                    args.extend(["--override","--wait --passive --add Microsoft.VisualStudio.Workload.VCTools --includeRecommended"]);
                }
                commands.push(args);
                packages.push(id);
            }
            deps["commands"] = json!(commands);
            deps["packages"] = json!(packages);
        }
        p["missing"] = json!(missing);
        p["needsDependencies"] = json!(!missing.is_empty());
        p["dependencyPackages"] = deps["packages"].clone();
        p["notes"] = deps["notes"].clone();
        p["dependencies"] = deps.clone();
        p["dependencyScript"] = json!(
            deps["commands"]
                .as_array()
                .unwrap()
                .iter()
                .map(|c| format!(
                    "{}{}",
                    if cfg!(windows) { "" } else { "sudo " },
                    c.as_array()
                        .unwrap()
                        .iter()
                        .map(|s| s.as_str().unwrap())
                        .collect::<Vec<_>>()
                        .join(" ")
                ))
                .collect::<Vec<_>>()
                .join("\n")
        );
        p["steps"] = json!(["Зависимости", "Получение исходников", "Сборка", "Проверка"]);
        p["version"] = json!("Исходники выбранной ветки");
    } else if target == "llama" {
        let (release, assets) = release(app, text(&p, "source"), text(&p, "backend")).await?;
        p["version"] = release["tag_name"].clone();
        p["release"] = release;
        p["files"] = json!(assets);
        p["assets"] = p["files"].clone();
    } else {
        let os = if cfg!(windows) { "windows" } else { "linux" };
        let arch = if cfg!(target_arch = "aarch64") {
            "arm64"
        } else {
            "x64"
        };
        let name = format!(
            "opencode-{os}-{arch}.{}",
            if cfg!(windows) { "zip" } else { "tar.gz" }
        );
        p["assets"] = json!([{"name":name,"browser_download_url":format!("https://opencode.ai/update/api/latest/cli/opencode/{name}")}]);
        p["files"] = p["assets"].clone();
        p["version"] = json!("Последний официальный выпуск");
    }
    let id = text(&p, "id").to_owned();
    app.plans.lock().await.insert(id, p.clone());
    Ok(p)
}
async fn release(app: &App, source: &str, backend: &str) -> Result<(Value, Vec<Value>)> {
    let repo = if source == "prism" {
        "PrismML-Eng/llama.cpp"
    } else {
        "ggml-org/llama.cpp"
    };
    let list: Value = app
        .http
        .get(format!(
            "https://api.github.com/repos/{repo}/releases?per_page=20"
        ))
        .send()
        .await?
        .error_for_status()?
        .json()
        .await?;
    let arch = if cfg!(target_arch = "aarch64") {
        "arm64"
    } else {
        "x64"
    };
    for r in list.as_array().context("Нет выпусков")? {
        if r["draft"] == true || r["prerelease"] == true {
            continue;
        }
        let Some(assets) = r["assets"].as_array() else {
            continue;
        };
        let selected = assets.iter().find(|a| {
            let n = text(a, "name");
            n.starts_with("llama-")
                && n.contains("-bin-win-")
                && n.ends_with(&format!("-{arch}.zip"))
                && match backend {
                    "cuda" => n.contains("-cuda-"),
                    "hip" => n.contains("-hip-") || n.contains("-rocm-"),
                    "vulkan" => n.contains("-vulkan-"),
                    _ => {
                        !n.contains("-cuda-")
                            && !n.contains("-vulkan-")
                            && !n.contains("-hip-")
                            && !n.contains("-rocm-")
                    }
                }
        });
        if let Some(a) = selected {
            let mut files = vec![a.clone()];
            if backend == "cuda" {
                let cuda = regex::Regex::new(r"-cuda-([\d.]+)-")?;
                let version = cuda
                    .captures(text(a, "name"))
                    .context("Версия CUDA не найдена")?[1]
                    .to_owned();
                if let Some(runtime) = assets.iter().find(|f| {
                    text(f, "name").starts_with("cudart-")
                        && text(f, "name").ends_with(&format!("-win-cuda-{version}-{arch}.zip"))
                }) {
                    files.push(runtime.clone());
                }
            }
            return Ok((r.clone(), files));
        }
    }
    bail!("Нет готовой сборки; выберите сборку из исходников")
}
async fn get_plan(app: &App, id: &str) -> Result<Value> {
    let plans = app.plans.lock().await;
    let p = plans
        .get(id)
        .context("План не найден. Повторите проверку")?;
    if config::now() - num(p, "createdAt", 0) > 3600000 {
        bail!("План установки устарел")
    }
    Ok(p.clone())
}
pub async fn dependencies(app: &Arc<App>, body: &Value, id: u64) -> Result<Value> {
    let p = get_plan(app, text(body, "planId")).await?;
    if p["system"]["atomic"] == true {
        bail!("Запустите Workbench внутри toolbox/distrobox")
    }
    for args in p["dependencies"]["commands"]
        .as_array()
        .context("Нет команд установки зависимостей")?
    {
        let args = config::strings(args)?;
        let mut cmd = if cfg!(windows) {
            let mut c = process::command(&args[0]);
            c.args(&args[1..]);
            c
        } else if find_tool("pkexec").is_some() {
            let mut c = process::command("pkexec");
            c.args(&args);
            c
        } else {
            bail!("Запустите в терминале:\n{}", text(&p, "dependencyScript"))
        };
        run_command(app, id, &mut cmd).await?;
    }
    Ok(json!({"message":"Повторите проверку зависимостей"}))
}
pub async fn run_command(app: &App, id: u64, cmd: &mut Command) -> Result<()> {
    cmd.stdin(std::process::Stdio::null())
        .stdout(std::process::Stdio::piped())
        .stderr(std::process::Stdio::piped());
    let mut child = cmd.spawn()?;
    let out = child.stdout.take().unwrap();
    let err = child.stderr.take().unwrap();
    let mut out = BufReader::new(out).lines();
    let mut err = BufReader::new(err).lines();
    let mut a = true;
    let mut b = true;
    while a || b {
        tokio::select! {r=out.next_line(),if a=>{match r?{Some(line)=>app.log(id,line).await,None=>a=false}},r=err.next_line(),if b=>{match r?{Some(line)=>app.log(id,line).await,None=>b=false}}}
    }
    let status = child.wait().await?;
    if !status.success() {
        bail!("Команда завершилась с кодом {status}")
    }
    Ok(())
}
pub fn extract(archive: &Path, dest: &Path) -> Result<()> {
    fs::create_dir_all(dest)?;
    if archive.to_string_lossy().ends_with(".zip") {
        let mut z = zip::ZipArchive::new(fs::File::open(archive)?)?;
        for i in 0..z.len() {
            let mut f = z.by_index(i)?;
            let name = f.enclosed_name().context("Небезопасный путь в архиве")?;
            if f.unix_mode()
                .is_some_and(|mode| mode & 0o170000 == 0o120000)
            {
                bail!("Ссылки в архиве не допускаются")
            }
            let path = dest.join(name);
            if f.is_dir() {
                fs::create_dir_all(path)?
            } else {
                fs::create_dir_all(path.parent().unwrap())?;
                let mut out = fs::File::create(path)?;
                std::io::copy(&mut f, &mut out)?;
            }
        }
    } else {
        let mut tar = tar::Archive::new(flate2::read::GzDecoder::new(fs::File::open(archive)?));
        for entry in tar.entries()? {
            let mut e = entry?;
            if !e.header().entry_type().is_file() && !e.header().entry_type().is_dir() {
                bail!("Ссылки и специальные файлы в архиве не допускаются")
            }
            if !e.unpack_in(dest)? {
                bail!("Небезопасный путь в архиве")
            }
        }
    }
    Ok(())
}
fn find_binary(root: &Path, name: &str) -> Option<PathBuf> {
    walkdir::WalkDir::new(root)
        .max_depth(8)
        .follow_links(false)
        .into_iter()
        .flatten()
        .find(|e| e.file_type().is_file() && e.file_name() == name)
        .map(|e| e.into_path())
}
pub async fn run(
    app: &Arc<App>,
    body: &Value,
    id: u64,
    cancel: &CancellationToken,
) -> Result<Value> {
    let p = if text(body, "planId").is_empty() {
        prepare(app, body).await?
    } else {
        get_plan(app, text(body, "planId")).await?
    };
    if p["needsDependencies"] == true {
        bail!("Сначала установите зависимости и повторите проверку")
    }
    let dir = PathBuf::from(text(&p, "installDir")).join(format!(
        "{}-{}-{}",
        text(&p, "target"),
        text(&p, "backend"),
        config::now()
    ));
    fs::create_dir_all(&dir)?;
    let executable = if p["method"] == "source" {
        build(app, &p, &dir, id).await?
    } else {
        for a in p["assets"].as_array().context("Нет файлов установки")? {
            let name = Path::new(text(a, "name"))
                .file_name()
                .context("Неверное имя архива")?;
            let archive = app.data.join("downloads").join(name);
            let digest = text(a, "digest").strip_prefix("sha256:").unwrap_or("");
            download::fetch(
                app,
                text(a, "browser_download_url"),
                &archive,
                num(a, "size", 0),
                digest,
                id,
                cancel,
            )
            .await?;
            app.log(id, "Распаковка…").await;
            extract(&archive, &dir)?;
        }
        find_binary(
            &dir,
            &executable(if p["target"] == "llama" {
                "llama-server"
            } else {
                "opencode"
            }),
        )
        .context("В архиве не найден исполняемый файл")?
    };
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        fs::set_permissions(&executable, fs::Permissions::from_mode(0o755))?;
    }
    let item=register(app,&json!({"target":p["target"],"file":executable,"backend":p["backend"],"source":p["source"]})).await?;
    Ok(json!({"installation":item,"message":"Установлено. Нажмите «Использовать»"}))
}
async fn build(app: &Arc<App>, p: &Value, dir: &Path, id: u64) -> Result<PathBuf> {
    let opts = &p["build"];
    let source = text(p, "source");
    let backend = text(p, "backend");
    let repo = if text(opts, "repository").is_empty() {
        format!(
            "https://github.com/{}/llama.cpp.git",
            if source == "prism" {
                "PrismML-Eng"
            } else {
                "ggml-org"
            }
        )
    } else {
        text(opts, "repository").to_owned()
    };
    let env = build_env(app).await?;
    let run = |exe: &str, args: Vec<String>| {
        let mut c = process::command(exe);
        c.args(args).envs(&env);
        c
    };
    run_command(
        app,
        id,
        &mut run(
            "git",
            vec![
                "clone".into(),
                "--depth".into(),
                "1".into(),
                "--".into(),
                repo.clone(),
                dir.to_string_lossy().into(),
            ],
        ),
    )
    .await?;
    let reference = text(opts, "ref");
    if !reference.is_empty() {
        run_command(
            app,
            id,
            &mut run(
                "git",
                vec![
                    "-C".into(),
                    dir.to_string_lossy().into(),
                    "fetch".into(),
                    "--depth".into(),
                    "1".into(),
                    "origin".into(),
                    reference.into(),
                ],
            ),
        )
        .await?;
        run_command(
            app,
            id,
            &mut run(
                "git",
                vec![
                    "-C".into(),
                    dir.to_string_lossy().into(),
                    "checkout".into(),
                    "--detach".into(),
                    "FETCH_HEAD".into(),
                ],
            ),
        )
        .await?;
    }
    let output = dir.join("build");
    let mut args = vec![
        "-S".into(),
        dir.to_string_lossy().into(),
        "-B".into(),
        output.to_string_lossy().into(),
        "-G".into(),
        "Ninja".into(),
        "-DCMAKE_BUILD_TYPE=Release".into(),
        "-DLLAMA_CURL=OFF".into(),
    ];
    for (k, kind) in [("VULKAN", "vulkan"), ("CUDA", "cuda"), ("HIP", "hip")] {
        args.push(format!(
            "-DGGML_{k}={}",
            if backend == kind { "ON" } else { "OFF" }
        ));
    }
    if cfg!(windows) && backend == "hip" {
        args.extend([
            "-DCMAKE_C_COMPILER=clang".into(),
            "-DCMAKE_CXX_COMPILER=clang++".into(),
        ]);
    }
    if backend == "cuda"
        && let Some(path) = env.get("CUDA_PATH")
    {
        args.push(format!("-DCUDAToolkit_ROOT={path}"));
    }
    args.extend(config::strings(&opts["cmakeArgs"])?);
    run_command(app, id, &mut run("cmake", args)).await?;
    run_command(
        app,
        id,
        &mut run(
            "cmake",
            vec![
                "--build".into(),
                output.to_string_lossy().into(),
                "--target".into(),
                "llama-server".into(),
                "--parallel".into(),
                num(opts, "parallel", 4).to_string(),
            ],
        ),
    )
    .await?;
    let bin = output.join("bin");
    if cfg!(windows) && backend == "cuda" {
        copy_cuda(&env, &bin)?;
    }
    let server =
        find_binary(&bin, &executable("llama-server")).context("Сборка не создала сервер")?;
    let info = json!({"repository":repo,"backend":backend,"cmakeArgs":opts["cmakeArgs"],"installedAt":config::now()});
    config::write(dir.join("installation.json"), &info)?;
    Ok(server)
}
fn copy_cuda(env: &BTreeMap<String, String>, bin: &Path) -> Result<()> {
    let mut names = vec![];
    for root in [env.get("CUDA_PATH"), env.get("CUDA_HOME")]
        .into_iter()
        .flatten()
    {
        for dir in [Path::new(root).join("bin"), Path::new(root).join("bin/x64")] {
            if let Ok(entries) = fs::read_dir(dir) {
                for entry in entries.flatten() {
                    let name = entry.file_name().to_string_lossy().to_string();
                    if [
                        "cudart64",
                        "cublas64",
                        "cublasLt64",
                        "nvrtc64",
                        "nvrtc-builtins64",
                    ]
                    .iter()
                    .any(|p| name.starts_with(p))
                        && name.ends_with(".dll")
                    {
                        fs::copy(entry.path(), bin.join(&name))?;
                        names.push(name);
                    }
                }
            }
        }
    }
    for prefix in ["cudart64", "cublas64", "cublasLt64"] {
        if !names.iter().any(|n| n.starts_with(prefix)) {
            bail!("Не найден {prefix} DLL в CUDA Toolkit")
        }
    }
    Ok(())
}
pub async fn register(app: &App, b: &Value) -> Result<Value> {
    let target = text(b, "target");
    if !["llama", "opencode"].contains(&target) {
        bail!("Неизвестная программа")
    }
    let file = config::clean(&app.home, text(b, "file"));
    let probe = inspect(&file.to_string_lossy()).await;
    if probe["status"] != "ready" {
        bail!("Не удалось проверить запуск: {}", probe["error"])
    }
    let mut item = b.clone();
    item["executable"] = json!(file);
    item["id"] = json!(uuid::Uuid::new_v4().to_string());
    item["version"] = probe["version"].clone();
    item["installedAt"] = json!(config::now());
    let mut list = inventory(app).as_array().cloned().unwrap_or_default();
    list.retain(|i| i["executable"] != item["executable"]);
    list.insert(0, item.clone());
    config::write(
        app.data.join("installations.json"),
        &config::portable(&json!(list), &app.home, true),
    )?;
    Ok(item)
}
pub async fn use_installation(app: &App, id: &str) -> Result<Value> {
    let list = inventory(app);
    let item = list
        .as_array()
        .unwrap()
        .iter()
        .find(|i| text(i, "id") == id)
        .context("Установка не найдена")?;
    let mut cfg = app.settings()?;
    if item["target"] == "opencode" {
        cfg["opencode"] = item["executable"].clone();
        app.save_settings(&cfg)?;
        return Ok(json!({"item":item,"cfg":cfg,"client":true}));
    }
    cfg["server"] = item["executable"].clone();
    cfg["selectedProfileId"] = Value::Null;
    if item["backend"] != "auto" && item["backend"].is_string() && item["backend"] != cfg["backend"]
    {
        cfg["backend"] = item["backend"].clone();
        cfg["profile"] = json!(if item["backend"] == "cpu" {
            "cpu"
        } else {
            "universal"
        });
        cfg["launch"] = json!({});
    }
    Ok(json!({"item":item,"cfg":cfg,"client":false}))
}
pub async fn browse(app: &App, b: &Value) -> Result<Value> {
    let kind = text(b, "kind");
    let path = if cfg!(windows) {
        let script = app.data.join("helpers/pick-path.ps1");
        fs::create_dir_all(script.parent().unwrap())?;
        fs::write(&script, include_str!("../llama-manager/pick-path.ps1"))?;
        process::output(
            "powershell.exe",
            &[
                "-STA",
                "-NoProfile",
                "-ExecutionPolicy",
                "Bypass",
                "-File",
                &script.to_string_lossy(),
                "-Kind",
                if kind.is_empty() { "directory" } else { kind },
            ],
        )
        .await?
    } else {
        process::output(
            "zenity",
            if kind == "directory" {
                &["--file-selection", "--directory"]
            } else {
                &["--file-selection"]
            },
        )
        .await?
    };
    Ok(json!({"path":path.trim()}))
}
pub async fn updates(app: &App) -> Result<Value> {
    let release: Value = app
        .http
        .get("https://api.github.com/repos/vouldvel1/llama-workbench/releases/latest")
        .timeout(Duration::from_secs(30))
        .send()
        .await?
        .error_for_status()?
        .json()
        .await?;
    Ok(
        json!({"release":{"current":env!("CARGO_PKG_VERSION"),"latest":text(&release,"tag_name").trim_start_matches('v'),"available":newer_version(text(&release,"tag_name"),env!("CARGO_PKG_VERSION")),"url":release["html_url"],"notes":release["body"],"publishedAt":release["published_at"]},"operation":config::read(app.data.join("update-state.json")).unwrap_or(Value::Null)}),
    )
}
fn newer_version(next: &str, current: &str) -> bool {
    let parse = |s: &str| -> Option<Vec<u64>> {
        let parts = s
            .trim_start_matches('v')
            .split('.')
            .map(str::parse)
            .collect::<std::result::Result<Vec<u64>, _>>()
            .ok()?;
        if parts.len() != 3 {
            return None;
        }
        Some(parts)
    };
    match (parse(next), parse(current)) {
        (Some(a), Some(b)) => a > b,
        _ => false,
    }
}
pub async fn update(app: &Arc<App>, b: &Value, id: u64) -> Result<Value> {
    if app.home.join(".git").exists() {
        bail!("Это копия исходников. Обновляйте через git pull и cargo build --release.")
    }
    let version = text(b, "version");
    let endpoint = if version.is_empty() {
        "https://api.github.com/repos/vouldvel1/llama-workbench/releases/latest".into()
    } else {
        if !version
            .bytes()
            .all(|c| c.is_ascii_alphanumeric() || b".-".contains(&c))
        {
            bail!("Неверная версия")
        }
        format!(
            "https://api.github.com/repos/vouldvel1/llama-workbench/releases/tags/v{}",
            version.trim_start_matches('v')
        )
    };
    let r: Value = app
        .http
        .get(endpoint)
        .send()
        .await?
        .error_for_status()?
        .json()
        .await?;
    if !newer_version(text(&r, "tag_name"), env!("CARGO_PKG_VERSION")) {
        bail!("Более нового стабильного выпуска пока нет")
    }
    let target = if cfg!(windows) {
        "windows-x86_64.zip"
    } else if cfg!(target_arch = "aarch64") {
        "linux-aarch64.tar.gz"
    } else {
        "linux-x86_64.tar.gz"
    };
    let asset = r["assets"]
        .as_array()
        .context("Нет файлов выпуска")?
        .iter()
        .find(|a| text(a, "name").ends_with(target))
        .context("В этом выпуске нет Rust-сборки для вашей ОС")?;
    let digest = text(asset, "digest")
        .strip_prefix("sha256:")
        .context("Нет SHA256 у GitHub release asset")?;
    let stage = app
        .home
        .join(".updates")
        .join(uuid::Uuid::new_v4().to_string());
    fs::create_dir_all(&stage)?;
    let archive = stage.join(text(asset, "name"));
    download::fetch(
        app,
        text(asset, "browser_download_url"),
        &archive,
        num(asset, "size", 0),
        digest,
        id,
        &CancellationToken::new(),
    )
    .await?;
    let extracted = stage.join("extracted");
    extract(&archive, &extracted)?;
    let exe = find_binary(&extracted, &executable("llama-workbench"))
        .context("Нет Rust-программы в выпуске")?;
    let manifest = stage.join("apply.json");
    config::write(
        &manifest,
        &json!({"home":app.home,"source":exe,"pid":std::process::id(),"fingerprint":process::fingerprint(std::process::id()),"site":app.is_server.load(std::sync::atomic::Ordering::Relaxed),"port":config::read(app.data.join("site-state.json")).ok().map(|s|s["port"].clone()).unwrap_or(json!(8090))}),
    )?;
    process::command(&exe)
        .args(["apply-update", &manifest.to_string_lossy()])
        .stdin(std::process::Stdio::null())
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::null())
        .spawn()?;
    config::write(
        app.data.join("update-state.json"),
        &json!({"status":"running","version":r["tag_name"],"stage":"restart"}),
    )?;
    app.shutdown.cancel();
    Ok(json!({"updating":true}))
}
pub async fn apply_update(file: &Path) -> Result<()> {
    let m = config::read(file)?;
    let home = fs::canonicalize(Path::new(text(&m, "home")))?;
    let source = fs::canonicalize(Path::new(text(&m, "source")))?;
    if !source.starts_with(home.join(".updates")) {
        bail!("Обновление находится вне папки Workbench")
    }
    let pid = num(&m, "pid", 0) as u32;
    for _ in 0..300 {
        if process::fingerprint(pid).is_none() {
            break;
        }
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
    if process::fingerprint(pid).is_some() {
        bail!("Предыдущая программа ещё работает")
    }
    let dest = home.join(executable("llama-workbench"));
    let backup = home
        .join(".backups")
        .join(format!("rust-update-{}", config::now()));
    fs::create_dir_all(&backup)?;
    let root = source.parent().context("Нет папки обновления")?;
    let mut files = crate::distribution::FILES
        .iter()
        .map(|s| s.to_string())
        .collect::<Vec<_>>();
    files.push(executable("llama-workbench"));
    for name in &files {
        if !root.join(name).is_file() {
            bail!("В обновлении отсутствует {name}")
        }
    }
    let mut written: Vec<(String, bool)> = vec![];
    let replaced = (|| -> Result<()> {
        for name in &files {
            let target = home.join(name);
            let old = target.exists();
            let saved = backup.join(name);
            if old {
                fs::create_dir_all(saved.parent().unwrap())?;
                fs::copy(&target, &saved)?;
            }
            fs::create_dir_all(target.parent().unwrap())?;
            let temp = target.with_extension("wb-update");
            fs::copy(root.join(name), &temp)?;
            #[cfg(unix)]
            {
                use std::os::unix::fs::PermissionsExt;
                if name.ends_with(".sh")
                    || name == "llama-workbench"
                    || name == "bin/llama-workbench"
                {
                    fs::set_permissions(&temp, fs::Permissions::from_mode(0o755))?;
                }
            }
            fs::rename(&temp, &target)?;
            written.push((name.clone(), old));
        }
        Ok(())
    })();
    if let Err(e) = replaced {
        for (name, old) in written.iter().rev() {
            if *old {
                let _ = fs::copy(backup.join(name), home.join(name));
            } else {
                let _ = fs::remove_file(home.join(name));
            }
        }
        return Err(e);
    }
    config::write(
        home.join("llama-manager/data/update-state.json"),
        &json!({"status":"done","endedAt":config::now()}),
    )?;
    if m["site"] == true {
        process::command(&dest)
            .args([
                "--home",
                &home.to_string_lossy(),
                "--port",
                &num(&m, "port", 8090).to_string(),
                "web",
            ])
            .spawn()?;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn cmake_options_do_not_become_shell_commands() {
        assert!(build_options(&json!({"repository":"https://github.com/user/repo.git","cmakeArgs":"-DNAME=hello world"})).is_ok());
        assert!(build_options(&json!({"repository":"file:///bad"})).is_err());
        assert!(build_options(&json!({"ref":"--upload-pack=bad"})).is_err());
        assert!(build_options(&json!({"cmakeArgs":"-DOK=1\n--build"})).is_err());
    }
    #[test]
    fn updates_never_offer_downgrades_or_prereleases() {
        assert!(!newer_version("v2.8.1", "3.0.0"));
        assert!(!newer_version("v3.0.0", "3.0.0"));
        assert!(newer_version("v3.1.0", "3.0.0"));
        assert!(!newer_version("v3.1.0-beta", "3.0.0"));
    }
    #[test]
    fn linux_dependencies_cover_supported_families() {
        for family in ["arch", "fedora", "debian", "suse"] {
            for backend in ["vulkan", "cuda", "hip", "cpu"] {
                let p = dependency_plan(&json!({"family":family}), backend, "intel");
                assert!(!p["packages"].as_array().unwrap().is_empty());
                assert!(!p["commands"].as_array().unwrap().is_empty());
            }
        }
    }
}
