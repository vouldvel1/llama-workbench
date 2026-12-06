use anyhow::{Context, Result, bail};
use fs2::FileExt;
use serde_json::{Value, json};
use std::{
    collections::BTreeMap,
    fs,
    path::{Path, PathBuf},
};

pub fn now() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap_or_default()
        .as_millis() as u64
}
pub fn text<'a>(v: &'a Value, k: &str) -> &'a str {
    v[k].as_str().unwrap_or("")
}
pub fn num(v: &Value, k: &str, default: u64) -> u64 {
    v[k].as_u64().unwrap_or(default)
}

/// Get timeout value from config (in seconds)
pub fn timeout_secs(cfg: &Value, key: &str, default: u64) -> u64 {
    cfg["timeouts"][key].as_u64().unwrap_or(default)
}
pub fn resolve_home(explicit: Option<PathBuf>) -> Result<PathBuf> {
    let path = if let Some(p) = explicit {
        p
    } else {
        let exe = std::env::current_exe()?;
        let parent = exe.parent().context("Папка программы не найдена")?;
        if parent
            .file_name()
            .is_some_and(|s| s == "debug" || s == "release")
            && parent.parent().is_some_and(|p| p.ends_with("target"))
        {
            PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        } else if parent.ends_with("bin") {
            parent.parent().unwrap().to_path_buf()
        } else {
            parent.to_path_buf()
        }
    };
    fs::create_dir_all(&path)
        .with_context(|| format!("Не удалось открыть папку Workbench: {}", path.display()))?;
    let path = fs::canonicalize(&path)
        .with_context(|| format!("Не удалось определить путь Workbench: {}", path.display()))?;
    #[cfg(windows)]
    {
        let s = path.to_string_lossy();
        if let Some(rest) = s.strip_prefix("\\\\?\\UNC\\") {
            return Ok(PathBuf::from(format!("\\\\{rest}")));
        }
        if let Some(rest) = s.strip_prefix("\\\\?\\") {
            return Ok(PathBuf::from(rest));
        }
    }
    Ok(path)
}
pub fn read(file: impl AsRef<Path>) -> Result<Value> {
    let s = fs::read_to_string(file)?;
    Ok(serde_json::from_str(s.trim_start_matches('\u{feff}'))?)
}

/// Get the lock file path for a given config file
fn lock_file_path(file: &Path) -> PathBuf {
    file.with_extension("lock")
}

/// Write config with file locking to prevent corruption
pub fn write(file: impl AsRef<Path>, v: &Value) -> Result<()> {
    let p = file.as_ref();
    fs::create_dir_all(p.parent().context("Нет папки")?)?;

    // Use file locking to prevent concurrent writes
    let lock_path = lock_file_path(p);
    let lock_file = fs::OpenOptions::new()
        .create(true)
        .truncate(false)
        .read(true)
        .write(true)
        .open(&lock_path)?;

    lock_file
        .lock_exclusive()
        .context("Failed to acquire exclusive lock for config write")?;

    let temp = p.with_extension(format!("tmp-{}", uuid::Uuid::new_v4()));
    fs::write(&temp, serde_json::to_vec_pretty(v)?)?;
    let result = if let Err(e) = fs::rename(&temp, p) {
        let _ = fs::remove_file(&temp);
        Err(e.into())
    } else {
        Ok(())
    };

    FileExt::unlock(&lock_file)?;
    result
}
pub fn merge(base: &Value, overlay: &Value) -> Value {
    let mut v = base.clone();
    if let (Some(a), Some(b)) = (v.as_object_mut(), overlay.as_object()) {
        for (k, x) in b {
            a.insert(k.clone(), x.clone());
        }
    }
    v
}
pub fn portable(value: &Value, home: &Path, encode: bool) -> Value {
    match value {
        Value::String(s) => {
            if !encode {
                if let Some(t) = s.strip_prefix("$WORKBENCH_HOME") {
                    return json!(home.join(t.trim_start_matches('/')).to_string_lossy());
                }
            } else if let Ok(p) = Path::new(s).strip_prefix(home) {
                return json!(format!(
                    "$WORKBENCH_HOME/{}",
                    p.to_string_lossy().replace('\\', "/")
                ));
            }
            value.clone()
        }
        Value::Array(a) => Value::Array(a.iter().map(|v| portable(v, home, encode)).collect()),
        Value::Object(a) => Value::Object(
            a.iter()
                .map(|(k, v)| (k.clone(), portable(v, home, encode)))
                .collect(),
        ),
        _ => value.clone(),
    }
}
pub fn clean(home: &Path, s: &str) -> PathBuf {
    let s = s.trim().trim_matches('"');
    if s == "~" {
        home.to_path_buf()
    } else if s.starts_with("~/") || s.starts_with("~\\") {
        home.join(&s[2..])
    } else {
        let p = Path::new(s);
        if p.is_absolute() {
            p.to_path_buf()
        } else {
            home.join(p)
        }
    }
}
pub fn same_file(a: &str, b: &str) -> bool {
    if let (Ok(a), Ok(b)) = (fs::canonicalize(a), fs::canonicalize(b)) {
        return a == b;
    }
    if cfg!(windows) {
        a.replace('\\', "/")
            .eq_ignore_ascii_case(&b.replace('\\', "/"))
    } else {
        a == b
    }
}
pub fn defaults(home: &Path) -> Value {
    json!({
        "server":"","model":"","modelDirs":[home.join("models")],"downloadDir":home.join("models"),
        "context":4096,"threads":std::thread::available_parallelism().map(|x|x.get()).unwrap_or(1),
        "port":8080,"profile":"universal","backend":"auto","source":"prism",
        "installDir":home.join("installed"),"monitorPort":8090,"downloadConnections":8,
        "serverMode":"single","routerDir":home.join("models"),"routerMax":1,
        "timeouts": {
            "httpRequest": 30,
            "healthCheck": 2,
            "serverStart": 180,
            "downloadChunk": 30,
            "downloadIdle": 30,
            "processOutput": 300
        }
    })
}
pub fn presets() -> Value {
    json!({"universal":{"name":"Универсальный","kv":"f16","fa":"auto","batch":512,"ub":128,"env":{}},"compatible":{"name":"Совместимый · FP16 KV","kv":"f16","fa":"auto","batch":512,"ub":128,"env":{}},"cpu":{"name":"CPU","kv":"f16","fa":"off","batch":512,"ub":128,"env":{}},"generation":{"name":"Быстрая генерация · RX 5700 XT","kv":"q4_0","fa":"on","batch":2048,"ub":128,"env":{"GGML_VK_ENABLE_MEMORY_PRIORITY":"1"}},"prefill":{"name":"Быстрый prefill · RX 5700 XT","kv":"q4_0","fa":"on","batch":2048,"ub":128,"env":{"GGML_VK_ENABLE_MEMORY_PRIORITY":"1"}}})
}
pub const FLAGS: &[(&str, &[&str])] = &[
    ("model", &["-m", "--model"]),
    ("context", &["-c", "--ctx-size"]),
    ("threads", &["-t", "--threads"]),
    ("port", &["--port"]),
    ("gpuLayers", &["-ngl", "--gpu-layers", "--n-gpu-layers"]),
    ("parallel", &["-np", "--parallel"]),
    ("batch", &["-b", "--batch-size"]),
    ("ub", &["-ub", "--ubatch-size"]),
    ("fa", &["-fa", "--flash-attn"]),
    ("kvK", &["-ctk", "--cache-type-k"]),
    ("kvV", &["-ctv", "--cache-type-v"]),
    ("host", &["--host"]),
];
pub fn argument_rows(args: &[String]) -> Vec<Value> {
    let mut rows = vec![];
    let mut i = 0;
    while i < args.len() {
        let key = &args[i];
        let value = if !key.contains('=')
            && i + 1 < args.len()
            && (!args[i + 1].starts_with('-') || args[i + 1].parse::<f64>().is_ok())
        {
            i += 1;
            args[i].clone()
        } else {
            String::new()
        };
        rows.push(json!({"key":key,"value":value,"enabled":true}));
        i += 1;
    }
    rows
}
pub fn strings(value: &Value) -> Result<Vec<String>> {
    value
        .as_array()
        .context("Нужен массив строк")?
        .iter()
        .map(|x| {
            let s = x.as_str().context("Нужна строка")?;
            if s.contains(['\n', '\r', '\0']) {
                bail!("Недопустимый перенос в аргументе")
            }
            Ok(s.to_owned())
        })
        .collect()
}
pub fn synchronize(cfg: &Value) -> Result<Value> {
    let mut c = cfg.clone();
    if c["launch"]["argsOverride"].is_array() {
        let args = strings(&c["launch"]["argsOverride"])?;
        let mut rows = argument_rows(&args);
        if let Some(old) = c["launch"]["argRows"].as_array() {
            rows.extend(old.iter().filter(|r| r["enabled"] == false).cloned());
        }
        c["launch"]["argRows"] = json!(rows);
        for row in argument_rows(&args) {
            let raw = text(&row, "key");
            let (k, v) = raw.split_once('=').unwrap_or((raw, text(&row, "value")));
            if let Some((field, _)) = FLAGS.iter().find(|(_, names)| names.contains(&k)) {
                let value = if [
                    "context",
                    "threads",
                    "port",
                    "gpuLayers",
                    "parallel",
                    "batch",
                    "ub",
                ]
                .contains(field)
                {
                    json!(v.parse::<u64>().context("Неверное число в аргументах")?)
                } else {
                    json!(v)
                };
                if ["model", "context", "threads", "port"].contains(field) {
                    c[*field] = value
                } else if *field != "host" {
                    c["launch"][*field] = value
                }
            }
        }
    }
    crate::router::normalize_entries(&mut c);
    Ok(c)
}
#[derive(Clone, Debug)]
pub struct Plan {
    pub executable: String,
    pub args: Vec<String>,
    pub env: BTreeMap<String, String>,
    pub port: u16,
    pub host: String,
}
pub fn migrate_legacy_gpu_environment(cfg: &mut Value) {
    let env = &cfg["launch"]["env"];
    let priority = json!({"GGML_VK_ENABLE_MEMORY_PRIORITY":"1"});
    let legacy_prefill =
        json!({"GGML_VK_ENABLE_MEMORY_PRIORITY":"1","GGML_VK_DISABLE_HOST_VISIBLE_VIDMEM":"1"});
    let legacy_generation = json!({"GGML_VK_ENABLE_MEMORY_PRIORITY":"1","GGML_VK_DISABLE_HOST_VISIBLE_VIDMEM":"1","GGML_VK_SUBALLOCATION_BLOCK_SIZE":"4194304"});
    if env == &legacy_prefill || env == &legacy_generation {
        cfg["launch"]["env"] = priority;
    }
}
pub fn materialize(cfg: &Value) -> Value {
    let mut c = cfg.clone();
    migrate_legacy_gpu_environment(&mut c);
    crate::router::normalize_entries(&mut c);
    if text(&c, "serverMode").is_empty() {
        c["serverMode"] = json!("single");
    }
    if c["routerMax"].as_u64().is_none() {
        c["routerMax"] = json!(1);
    }
    if text(&c, "routerDir").is_empty() {
        c["routerDir"] = if !text(&c, "downloadDir").is_empty() {
            c["downloadDir"].clone()
        } else {
            c["modelDirs"][0].clone()
        };
    }
    let preset = presets();
    let p = if preset[text(cfg, "profile")].is_object() {
        &preset[text(cfg, "profile")]
    } else {
        &preset["universal"]
    };
    let explicit_env = c["launch"]["env"].clone();
    let launch = merge(p, &c["launch"]);
    c["launch"] = launch;
    // An explicitly empty environment disables template overrides too.
    c["launch"]["env"] = if explicit_env.is_object() {
        explicit_env
    } else {
        p["env"].clone()
    };
    for key in ["kvK", "kvV"] {
        if !c["launch"][key].is_string() {
            c["launch"][key] = c["launch"]["kv"].clone();
        }
    }
    if c["launch"]["gpuLayers"].is_null() {
        // Try to read actual block count from model metadata
        let model_path = text(&c, "model");
        let gpu_layers = if text(cfg, "backend") == "cpu" || text(cfg, "profile") == "cpu" {
            0
        } else if !model_path.is_empty() && Path::new(model_path).is_file() {
            crate::gguf::metadata(model_path)
                .ok()
                .and_then(|m| m["blocks"].as_u64())
                .unwrap_or(99)
        } else {
            99
        };
        c["launch"]["gpuLayers"] = json!(gpu_layers);
    }
    c
}
pub fn plan(cfg: &Value) -> Result<Plan> {
    let c = materialize(cfg);
    let l = &c["launch"];
    if text(&c, "server").is_empty() {
        bail!("Выберите llama-server")
    }
    let mut env = BTreeMap::new();
    for (k, v) in l["env"]
        .as_object()
        .context("Переменные окружения: объект строк")?
    {
        if !["GGML_", "CUDA_", "HIP_", "ROCR_", "HSA_", "VK_"]
            .iter()
            .any(|p| k.starts_with(p))
            || !k
                .bytes()
                .all(|b| b.is_ascii_uppercase() || b.is_ascii_digit() || b == b'_')
        {
            bail!("Недопустимая переменная: {k}")
        }
        let v = v.as_str().context("Значение переменной: строка")?;
        if v.contains(['\r', '\n', '\0']) {
            bail!("Недопустимое значение переменной")
        }
        env.insert(k.clone(), v.into());
    }
    let mut args = if l["argsOverride"].is_array() {
        let args = strings(&l["argsOverride"])?;
        if args.len() > 512 {
            bail!("Слишком много аргументов")
        }
        args
    } else {
        if text(&c, "model").is_empty() && c["serverMode"] != "router" {
            bail!("Выберите GGUF")
        }
        for k in ["threads", "port"] {
            if num(&c, k, 0) == 0 {
                bail!("Проверьте {k}")
            }
        }
        for k in ["batch", "ub"] {
            if num(l, k, 0) == 0 {
                bail!("Проверьте {k}")
            }
        }
        if num(l, "ub", 0) > num(l, "batch", 0) {
            bail!("Microbatch больше batch")
        }
        for k in ["kvK", "kvV"] {
            if ![
                "f32", "f16", "bf16", "q8_0", "q4_0", "q4_1", "q5_0", "q5_1", "iq4_nl",
            ]
            .contains(&text(l, k))
            {
                bail!("Неверный тип KV")
            }
        }
        if !["on", "off", "auto"].contains(&text(l, "fa")) {
            bail!("Неверный Flash Attention")
        }
        let gpu = if text(&c, "backend") == "cpu" || text(&c, "profile") == "cpu" {
            0
        } else {
            num(l, "gpuLayers", 99)
        };
        let mut args = vec![
            "-m".into(),
            text(&c, "model").into(),
            "--alias".into(),
            "local-model".into(),
            "-ngl".into(),
            gpu.to_string(),
        ];
        for (k, flag) in [("context", "-c"), ("threads", "-t"), ("port", "--port")] {
            args.extend([flag.into(), num(&c, k, 0).to_string()]);
        }
        for (k, flag, default) in [
            ("parallel", "-np", 1),
            ("batch", "-b", 512),
            ("ub", "-ub", 128),
        ] {
            args.extend([flag.into(), num(l, k, default).to_string()]);
        }
        for (k, flag) in [("fa", "-fa"), ("kvK", "-ctk"), ("kvV", "-ctv")] {
            args.extend([flag.into(), text(l, k).into()]);
        }
        args.extend(
            [
                "--cache-ram",
                "0",
                "--metrics",
                "--slots",
                "--jinja",
                "--host",
                "127.0.0.1",
            ]
            .map(str::to_owned),
        );
        if l["extraArgs"].is_array() {
            let extra = strings(&l["extraArgs"])?;
            if extra.iter().any(|s| {
                FLAGS
                    .iter()
                    .any(|(_, names)| names.contains(&s.split('=').next().unwrap_or("")))
            }) {
                bail!("Основные параметры дублируются в дополнительных аргументах")
            }
            args.extend(extra);
        }
        args
    };
    if c["serverMode"] == "router" {
        let dir = text(&c, "routerDir");
        if dir.is_empty() || !Path::new(dir).is_dir() {
            bail!("Выберите существующую папку моделей роутера")
        }
        let mut routed = vec![];
        let mut i = 0;
        while i < args.len() {
            let flag = args[i].split('=').next().unwrap_or("");
            if c["routerEntries"].as_array().is_some_and(|v| !v.is_empty())
                && [
                    "-md",
                    "--model-draft",
                    "--mmproj",
                    "--lora",
                    "--lora-scaled",
                    "--control-vector",
                    "--control-vector-scaled",
                    "--spec-type",
                    "--spec-draft-n-max",
                    "-ngld",
                    "--gpu-layers-draft",
                    "--n-gpu-layers-draft",
                ]
                .contains(&flag)
            {
                i += if args[i].contains('=') { 1 } else { 2 };
                continue;
            }
            if [
                "-m",
                "--model",
                "--alias",
                "-a",
                "--models-dir",
                "--models-max",
            ]
            .contains(&flag)
            {
                i += if args[i].contains('=') { 1 } else { 2 };
            } else {
                routed.push(args[i].clone());
                i += 1;
            }
        }
        routed.extend([
            "--models-dir".into(),
            dir.into(),
            "--models-max".into(),
            num(&c, "routerMax", 1).to_string(),
        ]);
        args = routed;
    }
    let mut port = 8080u16;
    let mut host = "127.0.0.1".to_owned();
    for row in argument_rows(&args) {
        let raw = text(&row, "key");
        let (k, v) = raw.split_once('=').unwrap_or((raw, text(&row, "value")));
        if k == "--port" {
            port = v.parse().context("Неверный порт")?;
        }
        if k == "--host" {
            host = v.into();
        }
    }
    if port == 0 {
        bail!("Порт 0 недопустим")
    }
    if host == "0.0.0.0" || host == "::" {
        host = "127.0.0.1".into();
    }
    if host.contains(':') && !host.starts_with('[') {
        host = format!("[{host}]");
    }
    Ok(Plan {
        executable: text(&c, "server").into(),
        args,
        env,
        port,
        host,
    })
}
pub fn change(cfg: &Value, changes: &Value) -> Result<Value> {
    let mut c = materialize(cfg);
    c["profile"] = json!(
        if text(cfg, "backend") == "cpu" || text(cfg, "profile") == "cpu" {
            "cpu"
        } else {
            "universal"
        }
    );
    for (k, v) in changes.as_object().context("Нужен объект изменений")? {
        if k == "env" {
            c["launch"]["env"] = merge(&c["launch"]["env"], v);
            continue;
        }
        if k == "appendArgs" {
            let field = if c["launch"]["argsOverride"].is_array()
                && !["serverMode", "routerDir", "routerMax"].contains(&k.as_str())
            {
                "argsOverride"
            } else {
                "extraArgs"
            };
            let mut a = c["launch"][field].as_array().cloned().unwrap_or_default();
            strings(v)?;
            a.extend(v.as_array().unwrap().clone());
            c["launch"][field] = json!(a);
            continue;
        }
        if [
            "model",
            "context",
            "threads",
            "port",
            "serverMode",
            "routerDir",
            "routerMax",
        ]
        .contains(&k.as_str())
        {
            c[k] = v.clone()
        } else if k != "host" {
            c["launch"][k] = v.clone()
        }
        if c["launch"]["argsOverride"].is_array()
            && !["serverMode", "routerDir", "routerMax"].contains(&k.as_str())
        {
            let (_, names) = FLAGS
                .iter()
                .find(|(f, _)| *f == k)
                .context("Неизвестный параметр")?;
            let mut rows = argument_rows(&strings(&c["launch"]["argsOverride"])?);
            let val = v
                .as_str()
                .map(str::to_owned)
                .unwrap_or_else(|| v.to_string());
            let mut found = false;
            for row in &mut rows {
                let key = text(row, "key").split('=').next().unwrap_or("").to_owned();
                if names.contains(&key.as_str()) {
                    row["key"] = json!(key);
                    row["value"] = json!(val);
                    found = true;
                }
            }
            if !found {
                rows.push(json!({"key":names[0],"value":val,"enabled":true}));
            }
            c["launch"]["argsOverride"] = json!(
                rows.iter()
                    .flat_map(|r| {
                        let mut a = vec![text(r, "key").to_owned()];
                        if !text(r, "value").is_empty() {
                            a.push(text(r, "value").into())
                        }
                        a
                    })
                    .collect::<Vec<_>>()
            );
        }
    }
    synchronize(&c)
}
pub fn gguf_role(name: &str) -> &'static str {
    let name = name
        .rsplit(['/', '\\'])
        .next()
        .unwrap_or(name)
        .to_ascii_lowercase();
    if name.starts_with("mmproj") || name.contains("-mmproj-") || name.contains("_mmproj") {
        "projector"
    } else if name.starts_with("mtp-") {
        "mtp"
    } else if name.contains("dflash") || name.contains("dspark") {
        "draft"
    } else if name.starts_with("lora-") || name.ends_with("-lora.gguf") {
        "lora"
    } else if name.starts_with("control-vector") {
        "control"
    } else if name.starts_with("vocab-") {
        "vocab"
    } else {
        "model"
    }
}
pub fn model_files(dirs: &Value, home: &Path) -> Vec<PathBuf> {
    let mut files = std::collections::BTreeSet::new();
    let excluded = [
        "work",
        ".backups",
        ".updates",
        "target",
        ".git",
        "installed",
    ]
    .map(|p| home.join(p));
    let shard = regex::Regex::new(r"-(\d{5})-of-\d{5}\.gguf$").unwrap();
    if let Some(dirs) = dirs.as_array() {
        for dir in dirs {
            if let Some(dir) = dir.as_str() {
                for e in walkdir::WalkDir::new(dir)
                    .max_depth(5)
                    .follow_links(false)
                    .into_iter()
                    .filter_entry(|e| e.depth() == 0 || !excluded.iter().any(|p| e.path() == p))
                    .flatten()
                {
                    let name = e.file_name().to_string_lossy();
                    if e.file_type().is_file()
                        && name.to_lowercase().ends_with(".gguf")
                        && shard.captures(&name).is_none_or(|c| &c[1] == "00001")
                    {
                        files.insert(e.path().to_path_buf());
                    }
                }
            }
        }
    }
    files.into_iter().collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn model_scan_skips_workbench_service_folders_but_keeps_explicit_roots() {
        let home = std::env::temp_dir().join(format!("model-scan-{}", uuid::Uuid::new_v4()));
        let real = home.join("family/main.gguf");
        let fake = home.join("work/old-tests/model.gguf");
        for path in [&real, &fake] {
            fs::create_dir_all(path.parent().unwrap()).unwrap();
            fs::write(path, b"fixture").unwrap();
        }
        assert_eq!(model_files(&json!([home]), &home), vec![real]);
        assert_eq!(model_files(&json!([home.join("work")]), &home), vec![fake]);
        fs::remove_dir_all(home).unwrap();
    }
    #[test]
    fn router_instance_draft_is_not_overridden_by_global_none() {
        let dir = std::env::temp_dir();
        let mut cfg = defaults(&dir);
        cfg["server"] = json!("llama-server");
        cfg["serverMode"] = json!("router");
        cfg["routerDir"] = json!(dir);
        cfg["routerEntries"] = json!([{"alias":"code"}]);
        cfg["launch"] =
            json!({"argsOverride":["--spec-type","none","-md","wrong.gguf","--port","8080"]});
        let p = plan(&cfg).unwrap();
        assert!(!p.args.contains(&"--spec-type".into()));
        assert!(!p.args.contains(&"wrong.gguf".into()));
        assert!(!p.args.contains(&"wrong-projector.gguf".into()));
        assert!(p.args.contains(&"--port".into()));
    }
    #[test]
    fn router_removes_single_model_flags_and_preserves_resources() {
        let dir = std::env::temp_dir().join(format!("router-test-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&dir).unwrap();
        let mut cfg = defaults(&dir);
        cfg["server"] = json!("llama-server");
        cfg["model"] = json!("old.gguf");
        cfg = change(
            &cfg,
            &json!({"serverMode":"router","routerDir":dir,"routerMax":1}),
        )
        .unwrap();
        let p = plan(&cfg).unwrap();
        assert!(!p.args.contains(&"-m".into()));
        assert!(!p.args.contains(&"--alias".into()));
        assert!(p.args.contains(&"--models-dir".into()));
        assert!(p.args.contains(&"-ctk".into()));
        cfg["launch"]["argsOverride"] = json!([
            "-m",
            "old.gguf",
            "--alias=old",
            "-ngl",
            "27",
            "--custom",
            "yes"
        ]);
        cfg = change(&cfg, &json!({"routerMax":2})).unwrap();
        let p = plan(&cfg).unwrap();
        assert!(!p.args.contains(&"old.gguf".into()));
        assert!(p.args.contains(&"27".into()));
        assert!(p.args.contains(&"--custom".into()));
        std::fs::remove_dir(&dir).unwrap();
    }
    #[test]
    fn explicitly_cleared_environment_is_not_reintroduced_by_a_preset() {
        let cfg = json!({"server":"llama-server","model":"m.gguf","context":4096,"threads":4,"port":8080,"profile":"generation","launch":{"env":{}}});
        assert!(plan(&cfg).unwrap().env.is_empty());
        assert!(
            plan(&change(&cfg, &json!({"batch":1024})).unwrap())
                .unwrap()
                .env
                .is_empty()
        );
    }
    #[test]
    fn gpu_profiles_do_not_overcommit_memory_with_a_draft_model() {
        let p = presets();
        for profile in ["generation", "prefill"] {
            assert_eq!(
                p[profile]["env"],
                json!({"GGML_VK_ENABLE_MEMORY_PRIORITY": "1"}),
                "профиль {profile} не должен переполнять VRAM при draft-модели"
            );
        }
    }
    #[test]
    fn legacy_gpu_environment_is_migrated_without_changing_model_constraints() {
        let cfg = json!({"server":"llama-server","model":"main.gguf","profile":"universal","context":16384,"threads":6,"port":8080,"launch":{"gpuLayers":99,"kvK":"q4_0","kvV":"q4_0","extraArgs":["--spec-type","draft-dflash"],"env":{"GGML_VK_ENABLE_MEMORY_PRIORITY":"1","GGML_VK_DISABLE_HOST_VISIBLE_VIDMEM":"1","GGML_VK_SUBALLOCATION_BLOCK_SIZE":"4194304"}}});
        let next = materialize(&cfg);
        assert_eq!(
            next["launch"]["env"],
            json!({"GGML_VK_ENABLE_MEMORY_PRIORITY":"1"})
        );
        for key in ["context", "model", "threads"] {
            assert_eq!(next[key], cfg[key]);
        }
        for key in ["gpuLayers", "kvK", "kvV", "extraArgs"] {
            assert_eq!(next["launch"][key], cfg["launch"][key]);
        }
        let plan = plan(&cfg).unwrap();
        assert!(!plan.env.contains_key("GGML_VK_SUBALLOCATION_BLOCK_SIZE"));
        assert!(!plan.env.contains_key("GGML_VK_DISABLE_HOST_VISIBLE_VIDMEM"));
        let mut custom = cfg.clone();
        custom["launch"]["env"]["GGML_VK_SUBALLOCATION_BLOCK_SIZE"] = json!("8388608");
        assert_eq!(
            materialize(&custom)["launch"]["env"],
            custom["launch"]["env"]
        );
        custom["launch"]["env"] = json!({});
        assert_eq!(materialize(&custom)["launch"]["env"], json!({}));
    }
    #[test]
    fn exact_args_remain_authoritative() {
        let cfg = json!({"server":"llama-server","launch":{"argsOverride":["-m","a.gguf","-c","16384","-ngl","27","--port=8099","--host","0.0.0.0","--custom","-1"]},"profile":"universal"});
        let c = synchronize(&cfg).unwrap();
        assert_eq!(c["context"], 16384);
        let p = plan(&c).unwrap();
        assert_eq!(p.port, 8099);
        assert_eq!(p.host, "127.0.0.1");
        assert_eq!(p.args, strings(&cfg["launch"]["argsOverride"]).unwrap());
    }
    #[test]
    fn changes_preserve_constraints() {
        let c = json!({"server":"llama","model":"m.gguf","profile":"universal","context":32768,"threads":12,"port":8080,"launch":{"kvK":"q8_0","kvV":"q4_0","gpuLayers":27,"argsOverride":["-m","m.gguf","-c","32768","-ngl","27","--custom","yes"]}});
        let t = change(&c, &json!({"batch":1024})).unwrap();
        assert_eq!(t["context"], 32768);
        assert_eq!(t["launch"]["gpuLayers"], 27);
        assert_eq!(t["launch"]["kvV"], "q4_0");
        assert!(
            strings(&t["launch"]["argsOverride"])
                .unwrap()
                .contains(&"--custom".into())
        );
    }
    #[test]
    fn portable_paths_roundtrip() {
        let home = std::env::temp_dir().join("workbench");
        let v = json!({"path":home.join("models/m.gguf")});
        assert_eq!(portable(&portable(&v, &home, true), &home, false), v);
    }
}
