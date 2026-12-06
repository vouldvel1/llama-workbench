use crate::{
    config::{self, num, text},
    download, install, process, tune,
};
use anyhow::{Context, Result, bail};
use serde_json::{Value, json};
use std::{
    collections::HashMap,
    fs,
    path::PathBuf,
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
    },
    time::Duration,
};
use tokio::sync::Mutex;
use tokio_util::sync::CancellationToken;

pub struct App {
    pub home: PathBuf,
    pub data: PathBuf,
    pub http: reqwest::Client,
    pub jobs: Mutex<Vec<Value>>,
    pub cancellations: Mutex<HashMap<u64, CancellationToken>>,
    pub config_lock: Mutex<()>,
    pub server_lock: Mutex<()>,
    pub plans: Mutex<HashMap<String, Value>>,
    pub is_server: AtomicBool,
    pub shutdown: CancellationToken,
    home_lock: std::sync::Mutex<Option<fs::File>>,
    pub monitor: std::sync::Mutex<Option<crate::monitor::Shared>>,
}

impl App {
    pub fn new(home: PathBuf) -> Result<Self> {
        let data = std::env::var_os("LLAMA_MANAGER_DATA")
            .map(PathBuf::from)
            .unwrap_or_else(|| home.join("llama-manager/data"));
        fs::create_dir_all(&data)
            .with_context(|| format!("Не удалось открыть папку данных: {}", data.display()))?;
        use fs2::FileExt;
        let lock_file = fs::OpenOptions::new()
            .create(true)
            .truncate(false)
            .read(true)
            .write(true)
            .open(data.join("runtime.lock"))
            .with_context(|| {
                format!(
                    "Не удалось открыть блокировку: {}",
                    data.join("runtime.lock").display()
                )
            })?;
        let lock = if lock_file.try_lock_exclusive().is_ok() {
            Some(lock_file)
        } else {
            None
        };
        let http = reqwest::Client::builder()
            .user_agent("llama-workbench/3.0.0")
            .connect_timeout(Duration::from_secs(15))
            .redirect(reqwest::redirect::Policy::limited(10))
            .build()
            .context("Не удалось создать сетевой клиент Workbench")?;
        Ok(Self {
            home,
            data,
            http,
            jobs: Mutex::new(vec![]),
            cancellations: Mutex::new(HashMap::new()),
            config_lock: Mutex::new(()),
            server_lock: Mutex::new(()),
            plans: Mutex::new(HashMap::new()),
            is_server: AtomicBool::new(false),
            shutdown: CancellationToken::new(),
            home_lock: std::sync::Mutex::new(lock),
            monitor: std::sync::Mutex::new(None),
        })
    }
    pub fn release_home(&self) {
        *self.home_lock.lock().unwrap() = None;
    }
    pub fn acquire_home(&self) -> Result<()> {
        use fs2::FileExt;
        let mut held = self.home_lock.lock().unwrap();
        if held.is_none() {
            let f = fs::OpenOptions::new()
                .create(true)
                .truncate(false)
                .read(true)
                .write(true)
                .open(self.data.join("runtime.lock"))?;
            f.try_lock_exclusive()
                .context("Другая копия Workbench использует эту домашнюю папку")?;
            *held = Some(f);
        }
        Ok(())
    }
    pub fn file_info(&self, path: &std::path::Path) -> Value {
        let mut info = crate::gguf::inspect(path);
        let overrides = config::read(self.data.join("file-roles.json")).unwrap_or(json!({}));
        let key = path.to_string_lossy();
        let saved = &overrides[key.as_ref()];
        if saved["identity"] == info["fileIdentity"] && saved["role"].is_string() {
            info["role"] = saved["role"].clone();
            info["roleSource"] = json!("user");
            info["roleVerified"] = json!(false);
        }
        info
    }
    pub fn settings(&self) -> Result<Value> {
        let saved = config::read(self.data.join("settings.json")).unwrap_or(json!({}));
        let mut cfg = config::merge(
            &config::defaults(&self.home),
            &config::portable(&saved, &self.home, false),
        );
        if !saved["routerDir"].is_string() || text(&cfg, "routerDir").is_empty() {
            cfg["routerDir"] = cfg["downloadDir"].clone();
        }
        if !cfg["serverMode"].is_string() {
            cfg["serverMode"] = json!("single");
        }
        if cfg["routerMax"].as_u64().is_none() {
            cfg["routerMax"] = json!(1);
        }
        if text(&cfg, "model").is_empty()
            && let Some(file) = config::model_files(&cfg["modelDirs"], &self.home)
                .into_iter()
                .find(|p| self.file_info(p)["role"] == "model")
        {
            cfg["model"] = json!(file)
        }
        config::synchronize(&cfg)
    }
    pub fn save_settings(&self, cfg: &Value) -> Result<()> {
        config::write(
            self.data.join("settings.json"),
            &config::portable(cfg, &self.home, true),
        )
    }
    pub fn profiles(&self) -> Value {
        config::portable(
            &config::read(self.data.join("custom-profiles.json")).unwrap_or(json!([])),
            &self.home,
            false,
        )
    }
    fn profile_values(cfg: &Value) -> Value {
        let mut v = json!({});
        for k in [
            "server",
            "model",
            "context",
            "threads",
            "port",
            "backend",
            "profile",
            "launch",
            "connectHost",
            "serverMode",
            "routerDir",
            "routerMax",
            "routerEntries",
        ] {
            if !cfg[k].is_null() {
                v[k] = cfg[k].clone();
            }
        }
        v
    }
    /// Current profile format version
    const PROFILE_VERSION: u64 = 3;

    /// Migrate profile config to current version
    fn migrate_profile(cfg: &mut Value) {
        let version = cfg["profileVersion"].as_u64().unwrap_or(1);
        if version >= Self::PROFILE_VERSION {
            return;
        }
        
        // Migration from v1 to v2: add serverMode, routerDir, routerMax, routerEntries
        if version < 2 {
            if !cfg["serverMode"].is_string() {
                cfg["serverMode"] = json!("single");
            }
            if cfg["routerDir"].is_null() || text(cfg, "routerDir").is_empty() {
                cfg["routerDir"] = cfg["downloadDir"].clone();
            }
            if cfg["routerMax"].as_u64().is_none() {
                cfg["routerMax"] = json!(1);
            }
            if !cfg["routerEntries"].is_array() {
                cfg["routerEntries"] = json!([]);
            }
        }
        
        // Migration from v2 to v3: ensure launch env is object, add profileVersion
        if version < 3 {
            if !cfg["launch"]["env"].is_object() {
                cfg["launch"]["env"] = json!({});
            }
            // Ensure all launch params have defaults
            for (key, default) in [
                ("batch", json!(512)),
                ("ub", json!(128)),
                ("fa", json!("auto")),
                ("kvK", json!("f16")),
                ("kvV", json!("f16")),
                ("gpuLayers", json!(99)),
                ("parallel", json!(1)),
            ] {
                if cfg["launch"][key].is_null() {
                    cfg["launch"][key] = default;
                }
            }
        }
        
        cfg["profileVersion"] = json!(Self::PROFILE_VERSION);
    }

    pub fn validate(&self, input: &Value, base: &Value) -> Result<Value> {
        let input = config::portable(input, &self.home, false);
        let mut cfg = base.clone();
        for key in [
            "server",
            "model",
            "context",
            "threads",
            "port",
            "backend",
            "profile",
            "launch",
            "modelDirs",
            "downloadDir",
            "serverMode",
            "routerDir",
            "routerMax",
            "routerEntries",
        ] {
            if input.get(key).is_some() {
                cfg[key] = input[key].clone();
            }
        }
        // Migrate profile to current version
        Self::migrate_profile(&mut cfg);
        
        if !["vulkan", "cuda", "hip", "cpu", "auto"].contains(&text(&cfg, "backend")) {
            bail!("Выберите backend")
        }
        if !cfg["modelDirs"].is_array() {
            bail!("Папки моделей: массив путей")
        }
        let mut cfg = config::synchronize(&cfg)?;
        let p = config::plan(&cfg)?;
        cfg["port"] = json!(p.port);
        cfg["connectHost"] = json!(p.host);
        Ok(cfg)
    }
    fn remember(&self, item: &Value) -> Result<()> {
        let file = self
            .data
            .join("profile-history")
            .join(format!("{}.json", text(item, "id")));
        let mut history = config::read(&file)
            .unwrap_or(json!([]))
            .as_array()
            .cloned()
            .unwrap_or_default();
        history.insert(0, config::portable(item, &self.home, true));
        history.truncate(10);
        config::write(file, &json!(history))
    }
    pub async fn save_profile(&self, body: &Value) -> Result<Value> {
        let _guard = self.config_lock.lock().await;
        let name = text(body, "name").trim();
        if name.is_empty() || name.chars().count() > 80 {
            bail!("Название профиля: 1–80 символов")
        }
        let old = self.settings()?;
        let cfg = self.validate(&body["cfg"], &old)?;
        let mut list = self.profiles().as_array().cloned().unwrap_or_default();
        let id = text(body, "id");
        let index = list.iter().position(|v| text(v, "id") == id);
        if !id.is_empty() && index.is_none() {
            bail!("Профиль не найден")
        }
        let previous = index.map(|i| list[i].clone());
        if let Some(p) = &previous {
            if body["expectedUpdatedAt"].is_number() && p["updatedAt"] != body["expectedUpdatedAt"]
            {
                bail!("Профиль изменён в другой вкладке. Откройте его заново.")
            }
            self.remember(p)?;
        }
        let stamp = config::now().max(
            previous
                .as_ref()
                .map(|p| num(p, "updatedAt", 0) + 1)
                .unwrap_or(0),
        );
        let item = json!({"id":previous.as_ref().map(|p|text(p,"id").to_owned()).unwrap_or_else(||uuid::Uuid::new_v4().to_string()),"name":name,"cfg":Self::profile_values(&cfg),"createdAt":previous.as_ref().map(|p|p["createdAt"].clone()).unwrap_or(json!(stamp)),"updatedAt":stamp});
        if let Some(i) = index {
            list[i] = item.clone()
        } else {
            list.push(item.clone())
        }
        config::write(
            self.data.join("custom-profiles.json"),
            &config::portable(&json!(list), &self.home, true),
        )?;
        if body["select"] == true || (!id.is_empty() && text(&old, "selectedProfileId") == id) {
            config::write(self.data.join("settings-backup.json"), &old)?;
            let mut next = config::merge(&old, &cfg);
            next["selectedProfileId"] = item["id"].clone();
            next["profileSystemVersion"] = json!(1);
            self.save_settings(&next)?;
        }
        Ok(item)
    }
    async fn profile_action(&self, route: &str, id: &str) -> Result<Value> {
        let _guard = self.config_lock.lock().await;
        let mut list = self.profiles().as_array().cloned().unwrap_or_default();
        let i = list
            .iter()
            .position(|p| text(p, "id") == id)
            .context("Профиль не найден")?;
        let mut item = list[i].clone();
        let old = self.settings()?;
        let mut next = old.clone();
        match route {
            "profile-select" => {
                next = self.validate(&item["cfg"], &old)?;
                next["selectedProfileId"] = json!(id)
            }
            "profile-delete" => {
                self.remember(&item)?;
                list.remove(i);
                if text(&old, "selectedProfileId") == id {
                    next["selectedProfileId"] = Value::Null
                }
            }
            "profile-undo" => {
                let file = self.data.join("profile-history").join(format!("{id}.json"));
                let mut h = config::read(&file)?
                    .as_array()
                    .context("Неверная история")?
                    .clone();
                if h.is_empty() {
                    bail!("Нет предыдущей версии")
                }
                item = config::portable(&h.remove(0), &self.home, false);
                item["updatedAt"] = json!(config::now().max(num(&list[i], "updatedAt", 0) + 1));
                list[i] = item.clone();
                config::write(file, &json!(h))?;
                if text(&old, "selectedProfileId") == id {
                    next = config::merge(&old, &item["cfg"]);
                }
            }
            _ => bail!("Неизвестная операция"),
        };
        config::write(
            self.data.join("custom-profiles.json"),
            &config::portable(&json!(list), &self.home, true),
        )?;
        config::write(self.data.join("settings-backup.json"), &old)?;
        self.save_settings(&next)?;
        Ok(item)
    }
    pub async fn log(&self, id: u64, message: impl ToString) {
        let mut jobs = self.jobs.lock().await;
        if let Some(j) = jobs.iter_mut().find(|j| num(j, "id", 0) == id) {
            let a = j["messages"].as_array_mut().unwrap();
            a.push(json!(message.to_string()));
            if a.len() > 100 {
                a.remove(0);
            }
        }
    }
    pub async fn progress(&self, id: u64, mut value: Value) {
        fn size(mut n: f64) -> String {
            let mut unit = "Б";
            for u in ["КиБ", "МиБ", "ГиБ", "ТиБ"] {
                if n < 1024.0 {
                    break;
                }
                n /= 1024.0;
                unit = u;
            }
            format!("{n:.2} {unit}")
        }
        value["sizeText"] = json!(format!(
            "{} / {}",
            size(num(&value, "received", 0) as f64),
            size(num(&value, "total", 0) as f64)
        ));
        value["speedText"] = json!(format!(
            "{}/с",
            size(value["speed"].as_f64().unwrap_or(0.0))
        ));
        value["averageSpeedText"] = json!(
            value["averageSpeed"]
                .as_f64()
                .map(|n| format!("Средняя: {}/с", size(n)))
                .unwrap_or_default()
        );
        value["waitingText"] = json!(if num(&value, "waitingSeconds", 0) >= 3 {
            format!("Ожидание данных: {} с", num(&value, "waitingSeconds", 0))
        } else {
            String::new()
        });
        if value["speedWindowSeconds"] == 5 {
            value["speedText"] = json!(format!("{} · окно 5 с", text(&value, "speedText")));
        }
        let seconds = value["eta"].as_f64().unwrap_or(0.0) as u64;
        value["etaText"] = json!(if value["eta"].is_null() {
            "—".to_owned()
        } else if seconds > 60 {
            format!("{} мин {} с", seconds / 60, seconds % 60)
        } else {
            format!("{seconds} с")
        });
        if value["stage"] == "verify" {
            value["speedText"] = json!("Проверка SHA-256");
        }
        if let Some(j) = self
            .jobs
            .lock()
            .await
            .iter_mut()
            .find(|j| num(j, "id", 0) == id)
        {
            j["progress"] = value;
        }
    }
    async fn remote(&self, route: &str, body: Option<&Value>) -> Result<Option<Value>> {
        if self.is_server.load(Ordering::Relaxed) {
            return Ok(None);
        }
        let Ok(s) = config::read(self.data.join("site-state.json")) else {
            return Ok(None);
        };
        let Some(fp) = process::fingerprint(num(&s, "pid", 0) as u32) else {
            return Ok(None);
        };
        if !process::matches(&s, &fp) {
            return Ok(None);
        }
        let url = format!(
            "http://127.0.0.1:{}/api/workbench/{route}",
            num(&s, "port", 8090)
        );
        let req = if let Some(b) = body {
            self.http.post(url).json(b)
        } else {
            self.http.get(url)
        };
        let r = req.timeout(Duration::from_secs(20)).send().await?;
        let status = r.status();
        let value: Value = r.json().await?;
        if !status.is_success() {
            bail!("{}", text(&value, "error"))
        }
        Ok(Some(value))
    }
    pub async fn get(&self, route: &str, query: &HashMap<String, String>) -> Result<Value> {
        let mut remote_route = route.to_owned();
        if !query.is_empty() {
            let mut url = reqwest::Url::parse("http://localhost/")?;
            url.query_pairs_mut().extend_pairs(query);
            remote_route.push('?');
            remote_route.push_str(url.query().unwrap_or(""));
        }
        if let Some(v) = self.remote(&remote_route, None).await? {
            return Ok(v);
        }
        let cfg = self.settings()?;
        match route {
            "state" => {
                let state = process::owned(self);
                let running = state.is_some();
                let active = state
                    .as_ref()
                    .map(|s| s["launchSettings"].clone())
                    .unwrap_or(Value::Null);
                let profiles = self.profiles();
                let selected = profiles
                    .as_array()
                    .and_then(|a| a.iter().find(|p| p["id"] == cfg["selectedProfileId"]));
                let matches = if running {
                    match (config::plan(&cfg), config::plan(&active)) {
                        (Ok(a), Ok(b)) => json!(
                            a.executable == b.executable && a.args == b.args && a.env == b.env
                        ),
                        _ => Value::Null,
                    }
                } else {
                    Value::Null
                };
                let plan = match config::plan(&cfg) {
                    Ok(p) => json!({"executable":p.executable,"args":p.args,"env":p.env}),
                    Err(e) => json!({"error":e.to_string()}),
                };
                let responsive = if running {
                    tokio::time::timeout(
                        Duration::from_secs(2),
                        process::request(self, &active, "/health", None),
                    )
                    .await
                    .is_ok_and(|r| r.is_ok())
                } else {
                    false
                };
                Ok(
                    json!({"home":self.home,"dataDirectory":self.data,"cfg":cfg,"presets":config::presets(),"profiles":profiles,"profileState":{"selectedId":selected.map(|p|p["id"].clone()),"selectedName":selected.map(|p|text(p,"name")).unwrap_or("Несохранённая конфигурация"),"runningMatches":matches,"profiles":profiles},"running":running,"responsive":responsive,"pid":state.as_ref().map(|s|s["process_id"].clone()),"activeConfig":active,"plan":plan,"jobs":*self.jobs.lock().await,"platform":platform(),"runtime":"rust","version":env!("CARGO_PKG_VERSION")}),
                )
            }
            "benchmarks" => Ok(json!({"reports":crate::benchmark::history(self)})),
            "changelog" => Ok(
                json!({"version":env!("CARGO_PKG_VERSION"),"text":include_str!("../CHANGELOG.md")}),
            ),
            "activity" => Ok(process::activity(self).await),
            "logs" => self.log_tail(),
            "hardware" => install::hardware().await,
            "models" => {
                let files = config::model_files(&cfg["modelDirs"], &self.home);
                let local: Vec<_> = files
                    .iter()
                    .map(|p| {
                        let mut info = self.file_info(p);
                        info["file"] = json!(p);
                        info["name"] = json!(p.file_name().unwrap_or_default().to_string_lossy());
                        info["size"] = json!(fs::metadata(p).map(|s| s.len()).unwrap_or(0));
                        info
                    })
                    .collect();
                Ok(
                    json!({"local":local,"installations":install::inventory(self),"catalog":config::read(self.home.join("llama-manager/bonsai-catalog.json")).unwrap_or_else(|_|serde_json::from_str(include_str!("../llama-manager/bonsai-catalog.json")).unwrap())}),
                )
            }
            "search-models" => Ok(
                json!({"models":download::search_models(self,query.get("q").map(String::as_str).unwrap_or("")).await?}),
            ),
            "files" => Ok(
                json!({"files":download::hf_files(self,query.get("repo").map(String::as_str).unwrap_or("")).await?}),
            ),
            "devices" => Ok(
                json!({"server":cfg["server"],"text":process::output(text(&cfg,"server"),&["--list-devices"]).await?}),
            ),
            "setup" => install::status(self).await,
            "updates" => install::updates(self).await,
            "update-state" => {
                Ok(config::read(self.data.join("update-state.json")).unwrap_or(json!(null)))
            }
            _ => bail!("Неизвестный раздел: {route}"),
        }
    }
    pub fn log_tail(&self) -> Result<Value> {
        let state = config::read(self.home.join("llama-launchers/server-state.json"))
            .unwrap_or(Value::Null);
        let file = text(&state, "stderr");
        if file.is_empty() {
            return Ok(json!({"file":null,"text":"Пока нет лога сервера.","version":0}));
        }
        use std::io::{Read, Seek, SeekFrom};
        let mut h = fs::File::open(file)?;
        let len = h.metadata()?.len();
        h.seek(SeekFrom::Start(len.saturating_sub(128 * 1024)))?;
        let mut bytes = vec![];
        h.read_to_end(&mut bytes)?;
        Ok(json!({"file":file,"text":String::from_utf8_lossy(&bytes),"version":len}))
    }
    pub async fn post(self: &Arc<Self>, route: &str, body: Value) -> Result<Value> {
        if let Some(v) = self.remote(route, Some(&body)).await? {
            return Ok(v);
        }
        self.acquire_home()?;
        if route == "benchmark" {
            crate::benchmark::validate(self, &body)?;
        }
        if ["stop", "restart", "autotune", "benchmark"].contains(&route) {
            if body["interrupt"] == true
                && let Some(s) = process::owned(self)
                && body["interruptFor"].is_string()
                && body["interruptFor"] != s["fingerprint"]["token"]
            {
                bail!("Процесс модели изменился; повторите действие")
            }
            process::idle_guard(self, body["interrupt"] == true).await?;
        }
        match route {
            "initialise" => {
                let mut cfg = self.settings()?;
                if cfg["profileSystemVersion"].is_null() {
                    if config::plan(&cfg).is_ok() {
                        self.save_profile(
                            &json!({"name":"Текущий рабочий запуск","cfg":cfg,"select":true}),
                        )
                        .await?;
                    } else {
                        cfg["profileSystemVersion"] = json!(1);
                        self.save_settings(&cfg)?;
                    }
                }
                Ok(json!({"ok":true}))
            }
            "settings" => {
                let _g = self.config_lock.lock().await;
                let old = self.settings()?;
                let cfg = self.validate(&body, &old)?;
                config::write(self.data.join("settings-backup.json"), &old)?;
                self.save_settings(&cfg)?;
                Ok(json!({"ok":true}))
            }
            "profile-save" | "save-config" => {
                let mut b = body;
                if route == "save-config" {
                    b["select"] = json!(true);
                    if text(&b, "id").is_empty() {
                        b["id"] = self.settings()?["selectedProfileId"].clone();
                    }
                    if text(&b, "id").is_empty() {
                        bail!("Сначала создайте профиль или выберите существующий")
                    }
                }
                self.save_profile(&b).await
            }
            "profile-select" | "profile-delete" | "profile-undo" => {
                self.profile_action(route, text(&body, "id")).await
            }
            "profile-export" => Ok(
                json!({"text":serde_json::to_string_pretty(&config::portable(&json!({"version":2,"name":body["name"],"cfg":body["cfg"]}),&self.home,true))?}),
            ),
            "add-folder" | "select-model" => {
                let _g = self.config_lock.lock().await;
                let mut cfg = self.settings()?;
                let file = config::clean(
                    &self.home,
                    text(
                        &body,
                        if route == "select-model" {
                            "file"
                        } else {
                            "directory"
                        },
                    ),
                );
                if route == "select-model" {
                    if !file.is_file()
                        || file
                            .extension()
                            .is_none_or(|e| !e.eq_ignore_ascii_case("gguf"))
                    {
                        bail!("GGUF не найден")
                    }
                    if !["model", "unknown"].contains(&text(&self.file_info(&file), "role")) {
                        bail!(
                            "Это вспомогательный GGUF: подключите его как проектор или draft, а не как основную модель"
                        )
                    }
                    cfg["model"] = json!(file);
                } else if !file.is_dir() {
                    bail!("Папка не найдена")
                }
                let directory = if route == "select-model" {
                    file.parent().unwrap()
                } else {
                    file.as_path()
                };
                let a = cfg["modelDirs"].as_array_mut().context("Папки моделей")?;
                let p = json!(directory);
                if !a.contains(&p) {
                    a.push(p)
                }
                self.save_settings(&cfg)?;
                Ok(json!({"ok":true}))
            }
            "file-role" => {
                let file = config::clean(&self.home, text(&body, "file"));
                if !file.is_file()
                    || file
                        .extension()
                        .is_none_or(|v| !v.eq_ignore_ascii_case("gguf"))
                {
                    bail!("GGUF не найден")
                }
                let role = text(&body, "role");
                if ![
                    "model",
                    "projector",
                    "draft",
                    "lora",
                    "adapter",
                    "control",
                    "vocab",
                    "mtp",
                    "embedding",
                    "reranker",
                    "unknown",
                    "auto",
                ]
                .contains(&role)
                {
                    bail!("Неизвестная роль")
                }
                let info = crate::gguf::inspect(&file);
                let _guard = self.config_lock.lock().await;
                let path = self.data.join("file-roles.json");
                let mut roles = config::read(&path).unwrap_or(json!({}));
                if role == "auto" {
                    if let Some(map) = roles.as_object_mut() {
                        map.remove(file.to_string_lossy().as_ref());
                    }
                } else {
                    roles[file.to_string_lossy().as_ref()] =
                        json!({"role":role,"identity":info["fileIdentity"]});
                }
                config::write(path, &roles)?;
                Ok(json!({"ok":true}))
            }
            "preview-config" => {
                let cfg = self.validate(&body, &self.settings()?)?;
                let mut plan = config::plan(&cfg)?;
                let instances = if cfg["serverMode"] == "router" {
                    if crate::router::presets(&cfg)?.is_some() {
                        plan.args.extend([
                            "--models-preset".into(),
                            self.data
                                .join("runtime/router-presets.ini")
                                .to_string_lossy()
                                .into_owned(),
                        ]);
                    }
                    cfg["routerEntries"].clone()
                } else {
                    json!([])
                };
                Ok(
                    json!({"executable":plan.executable,"args":plan.args,"env":plan.env,"instances":instances}),
                )
            }
            "client-preview" => client_config(&body),
            "client-save" => self.save_client(&body),
            "install-plan" => install::prepare(self, &body).await,
            "register-existing" => install::register(self, &body).await,
            "use-installation" => install::use_installation(self, text(&body, "id")).await,
            "browse-path" => install::browse(self, &body).await,
            "cancel" => {
                let tokens = self.cancellations.lock().await;
                let token = tokens
                    .get(&num(&body, "id", 0))
                    .context("Операция не найдена")?;
                token.cancel();
                Ok(json!({"ok":true}))
            }
            "download-connections" => {
                let n = num(&body, "connections", 0);
                if n == 0 {
                    bail!("Укажите положительное число соединений")
                }
                let mut jobs = self.jobs.lock().await;
                let j = jobs
                    .iter_mut()
                    .find(|j| {
                        j["id"] == body["id"] && j["kind"] == "download" && j["status"] == "running"
                    })
                    .context("Загрузка не найдена")?;
                j["connectionLimit"] = json!(n);
                Ok(json!({"connections":n}))
            }
            "site-stop" => {
                if self
                    .jobs
                    .lock()
                    .await
                    .iter()
                    .any(|j| j["status"] == "running")
                {
                    bail!("Дождитесь текущей операции")
                }
                self.shutdown.cancel();
                Ok(json!({"ok":true}))
            }
            "start"
            | "restart"
            | "stop"
            | "autotune"
            | "benchmark"
            | "download"
            | "install"
            | "install-dependencies"
            | "refresh-catalog"
            | "update" => self.spawn_job(route, body).await,
            _ => bail!("Неизвестная операция: {route}"),
        }
    }
    async fn spawn_job(self: &Arc<Self>, kind: &str, body: Value) -> Result<Value> {
        let server_job =
            |s: &str| ["start", "restart", "stop", "autotune", "benchmark"].contains(&s);
        let mut jobs = self.jobs.lock().await;
        if jobs.iter().any(|j| {
            j["status"] == "running"
                && (server_job(text(j, "kind")) == server_job(kind)
                    || kind == "update"
                    || j["kind"] == "update")
        }) {
            bail!("Дождитесь текущей операции")
        }
        let id = config::now();
        let cancel = CancellationToken::new();
        jobs.insert(0,json!({"id":id,"kind":kind,"status":"running","cancellable":(["download","autotune","benchmark"].contains(&kind)),"startedAt":id,"messages":[]}));
        jobs.truncate(10);
        self.cancellations.lock().await.insert(id, cancel.clone());
        drop(jobs);
        let app = self.clone();
        let kind = kind.to_owned();
        tokio::spawn(async move {
            let result = app.execute(&kind, &body, id, &cancel).await;
            let mut jobs = app.jobs.lock().await;
            if let Some(j) = jobs.iter_mut().find(|j| num(j, "id", 0) == id) {
                match result {
                    Ok(v) => {
                        j["status"] = json!("done");
                        j["result"] = v
                    }
                    Err(e) => {
                        j["status"] = json!("error");
                        let message = e.to_string();
                        if message.starts_with("ACTIVE_REQUEST") {
                            j["code"] = json!("CONFIRM_INTERRUPT");
                            j["details"] = json!({"active":true,"known":false});
                        }
                        j["error"] = json!(message)
                    }
                }
            }
            jend(&mut jobs, id);
            app.cancellations.lock().await.remove(&id);
        });
        Ok(json!({"job":id}))
    }
    async fn execute(
        self: &Arc<Self>,
        kind: &str,
        body: &Value,
        id: u64,
        cancel: &CancellationToken,
    ) -> Result<Value> {
        // Lock ordering: always acquire config_lock before server_lock to prevent deadlocks
        match kind {
            "start" | "restart" | "stop" => {
                // Acquire config_lock first for settings(), then server_lock for process operations
                let _config_guard = self.config_lock.lock().await;
                let settings = self.settings()?;
                let _server_guard = self.server_lock.lock().await;
                let active = process::owned(self);
                if active.is_some() {
                    process::idle_guard(self, body["interrupt"] == true).await?;
                }
                if kind == "start" && active.is_some() {
                    bail!("Сервер уже запущен")
                }
                let original = active.as_ref().map(|s| s["launchSettings"].clone());
                if active.is_some() {
                    self.log(id, "Остановка сервера…").await;
                    process::stop(self).await?;
                }
                if kind == "stop" {
                    return Ok(json!({"stopped":true}));
                }
                self.log(id, "Загрузка модели…").await;
                match process::start(self, &settings, cancel).await {
                    Ok(s) => Ok(json!({"pid":s["process_id"]})),
                    Err(e) => {
                        if let Some(cfg) = original {
                            self.log(id, "Восстановление прежнего сервера…").await;
                            process::start(self, &cfg, &CancellationToken::new())
                                .await
                                .context(format!("{e}; восстановление не удалось"))?;
                        }
                        Err(e)
                    }
                }
            }
            "benchmark" => {
                let _config_guard = self.config_lock.lock().await;
                let _server_guard = self.server_lock.lock().await;
                process::idle_guard(self, body["interrupt"] == true).await?;
                crate::benchmark::run(self, body, id, cancel).await
            }
            "autotune" => {
                let _config_guard = self.config_lock.lock().await;
                let _server_guard = self.server_lock.lock().await;
                process::idle_guard(self, body["interrupt"] == true).await?;
                tune::run(self, body, id, cancel).await
            }
            "download" => download::model(self, body, id, cancel).await,
            "install" => install::run(self, body, id, cancel).await,
            "install-dependencies" => install::dependencies(self, body, id).await,
            "update" => install::update(self, body, id).await,
            "refresh-catalog" => download::catalog(self).await,
            _ => bail!("Неизвестная задача"),
        }
    }
    fn save_client(&self, input: &Value) -> Result<Value> {
        let mut r = client_config(input)?;
        let dir = if text(input, "directory").is_empty() {
            self.data.join("client-configs").join(text(&r, "client"))
        } else {
            config::clean(&self.home, text(input, "directory"))
        };
        let file = dir.join(text(&r, "filename"));
        let mut value = r["value"].clone();
        if file.exists() {
            let old = config::read(&file)
                .context("Существующий JSONC/YAML не перезаписывается. Выберите отдельную папку")?;
            value = config::merge(&old, &value);
            let field = if text(&r, "client") == "opencode2" {
                "providers"
            } else if text(&r, "client") == "opencode1" {
                "provider"
            } else {
                "model"
            };
            value[field] = config::merge(&old[field], &r["value"][field]);
            fs::copy(
                &file,
                file.with_extension(format!("backup-{}", config::now())),
            )?;
        }
        config::write(&file, &value)?;
        r["file"] = json!(file);
        r["directory"] = json!(dir);
        r["text"] = json!(serde_json::to_string_pretty(&value)?);
        Ok(r)
    }
}
fn jend(jobs: &mut [Value], id: u64) {
    if let Some(j) = jobs.iter_mut().find(|j| num(j, "id", 0) == id) {
        j["endedAt"] = json!(config::now());
    }
}
pub fn platform() -> &'static str {
    if cfg!(windows) { "win32" } else { "linux" }
}
pub fn client_config(b: &Value) -> Result<Value> {
    let client = b["client"].as_str().unwrap_or("opencode2");
    let model = b["model"].as_str().unwrap_or("local-model");
    let url = b["baseURL"].as_str().unwrap_or("http://127.0.0.1:8080/v1");
    let u = reqwest::Url::parse(url)?;
    if !["http", "https"].contains(&u.scheme())
        || !u.username().is_empty()
        || u.password().is_some()
        || u.query().is_some()
        || u.fragment().is_some()
    {
        bail!("Неверный URL API")
    }
    let ctx = num(b, "context", 16384);
    let out = num(b, "output", 4096);
    if ctx < 1024 || out == 0 || out >= ctx || model.is_empty() {
        bail!("Проверьте контекст и вывод")
    }
    let api = b["apiKey"].as_str().unwrap_or("local");
    let base = url.trim_end_matches('/');
    let (filename, value) = match client {
        "opencode2" => (
            "opencode.json",
            json!({"$schema":"https://opencode.ai/config.json","model":format!("local/{model}"),"providers":{"local":{"name":"Local llama.cpp","package":"@opencode/ai/providers/openai-compatible","settings":{"baseURL":base,"apiKey":api,"encoding":"none","headerTimeout":600000},"models":{model:{"name":model,"modelID":model,"limit":{"context":ctx,"output":out}}}}}}),
        ),
        "opencode1" => (
            "opencode.json",
            json!({"$schema":"https://opencode.ai/config.json","model":format!("local/{model}"),"provider":{"local":{"name":"Local llama.cpp","npm":"@ai-sdk/openai-compatible","options":{"baseURL":base,"apiKey":api},"models":{model:{"name":model,"limit":{"context":ctx,"output":out}}}}}}),
        ),
        "hermes" => (
            "config.yaml",
            json!({"model":{"provider":"custom","default":model,"base_url":base,"api_key":api,"context_length":ctx},"compression":{"enabled":true,"threshold":0.7},"auxiliary":{"compression":{"provider":"main"}}}),
        ),
        "generic" => (
            "openai-compatible.json",
            json!({"base_url":base,"model":model,"api_key":api,"context_window":ctx,"max_tokens":out}),
        ),
        _ => bail!("Неизвестный клиент"),
    };
    Ok(
        json!({"client":client,"filename":filename,"text":serde_json::to_string_pretty(&value)?,"value":value,"note":"Параметры клиента не меняют лимит сервера."}),
    )
}
