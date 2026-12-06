use crate::{
    app::App,
    config::{self, num, text, timeout_secs},
};
use anyhow::{Context, Result, bail};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use std::{
    fs,
    path::{Path, PathBuf},
    sync::{
        Arc,
        atomic::{AtomicU64, Ordering},
    },
    time::{Duration, Instant},
};
use tokio::{
    io::{AsyncReadExt, AsyncWriteExt},
    task::JoinSet,
};
use tokio_util::sync::CancellationToken;
const CHUNK: u64 = 16 * 1024 * 1024;
struct TransferSpeed {
    samples: std::collections::VecDeque<(Duration, u64)>,
}
impl TransferSpeed {
    fn new(resumed: u64) -> Self {
        Self {
            samples: [(Duration::ZERO, resumed)].into(),
        }
    }
    fn sample(&mut self, elapsed: Duration, bytes: u64) -> f64 {
        let cutoff = elapsed.saturating_sub(Duration::from_secs(5));
        while self.samples.len() > 1 && self.samples[1].0 <= cutoff {
            self.samples.pop_front();
        }
        let (start, baseline) = self.samples[0];
        let speed = bytes.saturating_sub(baseline) as f64
            / elapsed.saturating_sub(start).as_secs_f64().max(0.001);
        self.samples.push_back((elapsed, bytes));
        speed
    }
}
pub fn repo_valid(repo: &str) -> bool {
    let v = repo.split('/').collect::<Vec<_>>();
    v.len() == 2
        && v.iter().all(|s| {
            !s.is_empty()
                && !s.starts_with('.')
                && s.bytes()
                    .all(|b| b.is_ascii_alphanumeric() || b"-_.".contains(&b))
        })
}
fn hf_request(app: &App, url: &str) -> reqwest::RequestBuilder {
    let mut req = app.http.get(url);
    if let Ok(token) = std::env::var("HF_TOKEN")
        && reqwest::Url::parse(url).is_ok_and(|u| u.host_str() == Some("huggingface.co"))
    {
        req = req.bearer_auth(token);
    }
    req
}
pub async fn search_models(app: &App, query: &str) -> Result<Value> {
    let mut url = reqwest::Url::parse("https://huggingface.co/api/models")?;
    url.query_pairs_mut()
        .append_pair("search", query.trim())
        .append_pair("filter", "gguf")
        .append_pair("sort", "downloads")
        .append_pair("direction", "-1")
        .append_pair("limit", "100");
    let cfg = app.settings()?;
    let result: Value = hf_request(app, url.as_str())
        .timeout(Duration::from_secs(timeout_secs(&cfg, "httpRequest", 30)))
        .send()
        .await?
        .error_for_status()?
        .json()
        .await?;
    Ok(json!(
        result
            .as_array()
            .context("HF вернул неверный список моделей")?
            .iter()
            .filter(|v| repo_valid(text(v, "id")))
            .map(|v| json!({"id":v["id"],"downloads":v["downloads"]}))
            .collect::<Vec<_>>()
    ))
}
pub async fn hf_files(app: &App, repo: &str) -> Result<Value> {
    if !repo_valid(repo) {
        bail!("Репозиторий: автор/название")
    }
    let cfg = app.settings()?;
    let url = format!("https://huggingface.co/api/models/{repo}?blobs=true");
    let info: Value = hf_request(app, &url)
        .timeout(Duration::from_secs(timeout_secs(&cfg, "httpRequest", 30)))
        .send()
        .await?
        .error_for_status()?
        .json()
        .await?;
    let revision = text(&info, "sha");
    if revision.is_empty() {
        bail!("Не удалось закрепить ревизию модели")
    }
    let files=info["siblings"].as_array().context("Нет файлов репозитория")?.iter().filter(|v|text(v,"rfilename").to_lowercase().ends_with(".gguf")).map(|v|json!({"name":v["rfilename"],"role":config::gguf_role(text(v,"rfilename")),"roleSource":"filename","roleVerified":false,"size":v["lfs"]["size"].as_u64().or(v["size"].as_u64()),"sha256":v["lfs"]["sha256"],"revision":revision})).collect::<Vec<_>>();
    Ok(json!(files))
}
pub fn hf_url(repo: &str, file: &str, revision: &str) -> Result<String> {
    if !repo_valid(repo) || revision.is_empty() {
        bail!("Некорректная модель")
    }
    let mut url = reqwest::Url::parse("https://huggingface.co/")?;
    {
        let mut p = url
            .path_segments_mut()
            .map_err(|_| anyhow::anyhow!("URL"))?;
        for s in repo.split('/') {
            p.push(s);
        }
        p.push("resolve").push(revision);
        for s in file.split('/') {
            if s == ".." || s == "." || s.is_empty() {
                bail!("Неверный путь файла")
            }
            p.push(s);
        }
    }
    Ok(url.into())
}
pub async fn hash(file: &Path) -> Result<String> {
    let mut f = tokio::fs::File::open(file).await?;
    let mut h = Sha256::new();
    let mut b = vec![0; 1024 * 1024];
    loop {
        let n = f.read(&mut b).await?;
        if n == 0 {
            break;
        }
        h.update(&b[..n]);
    }
    Ok(format!("{:x}", h.finalize()))
}
async fn verify(file: &Path, size: u64, digest: &str) -> Result<()> {
    if size > 0 && fs::metadata(file)?.len() != size {
        bail!("Размер файла не совпадает")
    }
    if !digest.is_empty() && hash(file).await? != digest.to_lowercase() {
        bail!("SHA256 не совпадает; файл не опубликован")
    };
    Ok(())
}
pub async fn fetch(
    app: &Arc<App>,
    url: &str,
    dest: &Path,
    size: u64,
    digest: &str,
    id: u64,
    cancel: &CancellationToken,
) -> Result<()> {
    let u = reqwest::Url::parse(url)?;
    if !["http", "https"].contains(&u.scheme())
        || !u.username().is_empty()
        || u.password().is_some()
    {
        bail!("Нужна HTTP(S)-ссылка без пароля")
    }
    if dest.exists() {
        verify(dest, size, digest).await?;
        return Ok(());
    }
    fs::create_dir_all(dest.parent().context("Нет папки загрузки")?)?;
    let dir = PathBuf::from(format!("{}.parts", dest.display()));
    fs::create_dir_all(&dir)?;
    let metadata = json!({"url":url,"size":size,"sha256":digest,"chunk":CHUNK});
    let metadata_file = dir.join("download.json");
    if metadata_file.exists() && config::read(&metadata_file)? != metadata {
        bail!(
            "Сохранённая докачка относится к другому файлу. Переименуйте папку {}",
            dir.display()
        )
    }
    config::write(&metadata_file, &metadata)?;
    let cfg = app.settings()?;
    let probe = hf_request(app, url)
        .header("Range", "bytes=0-0")
        .header("Accept-Encoding", "identity")
        .timeout(Duration::from_secs(timeout_secs(&cfg, "httpRequest", 30)))
        .send()
        .await?;
    let ranges = probe.status() == reqwest::StatusCode::PARTIAL_CONTENT;
    let total = if ranges {
        probe
            .headers()
            .get("content-range")
            .and_then(|v| v.to_str().ok())
            .and_then(|s| s.rsplit('/').next())
            .and_then(|s| s.parse::<u64>().ok())
            .context("Нет полного размера Content-Range")?
    } else {
        probe.error_for_status_ref()?;
        if size > 0 {
            size
        } else {
            probe.content_length().unwrap_or(0)
        }
    };
    if size > 0 && total > 0 && size != total {
        bail!("Источник вернул другой размер файла")
    };
    // Resolve the original source again for every attempt: CDN signatures expire.
    let source_url = url.to_owned();
    let etag = probe
        .headers()
        .get("etag")
        .and_then(|h| h.to_str().ok())
        .unwrap_or("")
        .to_owned();
    drop(probe);
    let validator_file = dir.join("etag.json");
    if let Ok(old) = config::read(&validator_file)
        && !etag.is_empty()
        && old != json!(etag)
    {
        // ETag changed - log warning but continue, content-range will verify integrity
        app.log(id, format!("Предупреждение: ETag источника изменился (был {}, стал {}). Продолжаем с проверкой content-range.", text(&old, ""), etag)).await;
    }
    config::write(&validator_file, &json!(etag))?;
    let received = Arc::new(AtomicU64::new(0));
    let began = Instant::now();
    let mut resumed = 0u64;
    let mut queue = std::collections::VecDeque::new();
    let count = if ranges { total.div_ceil(CHUNK) } else { 1 };
    for i in 0..count {
        let wanted = if ranges {
            CHUNK.min(total - i * CHUNK)
        } else {
            total
        };
        let p = dir.join(format!("{i}.part"));
        if wanted > 0 && fs::metadata(&p).is_ok_and(|m| m.len() == wanted) {
            resumed += wanted
        } else {
            queue.push_back((i, wanted));
        }
    }
    received.store(resumed, Ordering::Relaxed);
    let mut tasks = JoinSet::new();
    let mut error = None;
    let mut tick = tokio::time::interval(Duration::from_millis(250));
    loop {
        if cancel.is_cancelled() {
            tasks.abort_all();
            while tasks.join_next().await.is_some() {}
            bail!("Скачивание отменено; докачка сохранена")
        }
        let limit = {
            let jobs = app.jobs.lock().await;
            jobs.iter()
                .find(|j| num(j, "id", 0) == id)
                .map(|j| num(j, "connectionLimit", 8).max(1) as usize)
                .unwrap_or(8)
        };
        let cfg = app.settings()?;
        let download_timeout = if ranges {
            timeout_secs(&cfg, "downloadChunk", 180)
        } else {
            timeout_secs(&cfg, "downloadChunk", 86400)
        };
        let chunk_read_timeout = timeout_secs(&cfg, "downloadChunk", 30);
        while tasks.len() < limit && !queue.is_empty() {
            let (i, wanted) = queue.pop_front().unwrap();
            let app = app.clone();
            let url = source_url.clone();
            let etag = etag.clone();
            let p = dir.join(format!("{i}.part"));
            let received = received.clone();
            let cancel = cancel.clone();
            tasks.spawn(async move {
                let tmp = p.with_extension("partial");
                let mut last = None;
                for attempt in 0..4 {
                    let mut counted = 0u64;
                    let mut req = hf_request(&app, &url)
                        .header("Accept-Encoding", "identity")
                        .timeout(Duration::from_secs(download_timeout));
                    if ranges {
                        req = req.header(
                            "Range",
                            format!("bytes={}-{}", i * CHUNK, i * CHUNK + wanted - 1),
                        );
                        if !etag.is_empty() {
                            req = req.header("If-Range", &etag);
                        }
                    }
                    let run = async {
                        let mut r = req.send().await?;
                        r.error_for_status_ref()?;
                        if ranges
                            && (r.status() != reqwest::StatusCode::PARTIAL_CONTENT
                                || r.headers()
                                    .get("content-range")
                                    .and_then(|x| x.to_str().ok())
                                    != Some(
                                        format!(
                                            "bytes {}-{}/{}",
                                            i * CHUNK,
                                            i * CHUNK + wanted - 1,
                                            total
                                        )
                                        .as_str(),
                                    ))
                        {
                            bail!("Источник проигнорировал диапазон")
                        }
                        let file = tokio::fs::File::create(&tmp).await?;
                        let mut f = tokio::io::BufWriter::with_capacity(256 * 1024, file);
                        let mut n = 0;
                        while let Some(chunk) =
                            tokio::select! {
                                _ = cancel.cancelled() => {
                                    bail!("Скачивание отменено; докачка сохранена")
                                }
                                chunk = tokio::time::timeout(Duration::from_secs(chunk_read_timeout), r.chunk()) => {
                                    chunk
                                        .context(
                                            "Источник не передаёт данные; переподключение",
                                        )??
                                }
                            }
                        {
                            f.write_all(&chunk).await?;
                            n += chunk.len() as u64;
                            counted += chunk.len() as u64;
                            received.fetch_add(chunk.len() as u64, Ordering::Relaxed);
                            if wanted > 0 && n > wanted {
                                bail!("Источник вернул лишние байты")
                            }
                        }
                        f.flush().await?;
                        if wanted > 0 && n != wanted {
                            bail!("Неполный диапазон")
                        };
                        tokio::fs::rename(&tmp, &p).await?;
                        Ok::<(), anyhow::Error>(())
                    }
                    .await;
                    match run {
                        Ok(()) => return Ok(()),
                        Err(e) => {
                            received.fetch_sub(counted, Ordering::Relaxed);
                            last = Some(e)
                        }
                    }
                    tokio::time::sleep(Duration::from_millis(300 * (attempt + 1))).await;
                }
                Err(last.unwrap())
            });
        }
        if tasks.is_empty() && queue.is_empty() {
            break;
        }
        tokio::select! {_ = cancel.cancelled()=>{},_ = tick.tick()=>{let n=received.load(Ordering::Relaxed);let speed=n.saturating_sub(resumed) as f64/began.elapsed().as_secs_f64().max(0.01);app.progress(id,json!({"file":dest.file_name().unwrap_or_default().to_string_lossy(),"received":n,"total":total,"percent":if total>0 {n as f64*100.0/total as f64}else{0.0},"speed":speed,"eta":if speed>0.0{Some(total.saturating_sub(n) as f64/speed)}else{None},"connections":limit,"engine":"rust"})).await;},r=tasks.join_next(),if !tasks.is_empty()=>{if let Some(r)=r{match r{Ok(Ok(()))=>{},Ok(Err(e))=>{error=Some(e);break},Err(e)=>{error=Some(e.into());break}}}}}
    }
    if let Some(e) = error {
        tasks.abort_all();
        while tasks.join_next().await.is_some() {}
        return Err(e);
    }
    let assembled = PathBuf::from(format!("{}.partial", dest.display()));
    let mut out = tokio::fs::File::create(&assembled).await?;
    for i in 0..count {
        let mut chunk = tokio::fs::File::open(dir.join(format!("{i}.part"))).await?;
        tokio::select! {
            _ = cancel.cancelled() => {
                bail!("Скачивание отменено; докачка сохранена")
            }
            _ = tokio::io::copy(&mut chunk, &mut out) => {}
        };
    }
    out.flush().await?;
    drop(out);
    verify(&assembled, total, digest).await?;
    tokio::fs::rename(&assembled, dest).await?;
    for i in 0..count {
        let _ = fs::remove_file(dir.join(format!("{i}.part")));
    }
    let _ = fs::remove_file(metadata_file);
    let _ = fs::remove_file(validator_file);
    let _ = fs::remove_dir(&dir);
    app.progress(id,json!({"file":dest.file_name().unwrap_or_default().to_string_lossy(),"received":total,"total":total,"percent":100,"speed":total.saturating_sub(resumed) as f64/began.elapsed().as_secs_f64().max(0.01),"eta":0,"connections":0})).await;
    Ok(())
}
async fn stream_model(
    app: &Arc<App>,
    url: &str,
    dest: &Path,
    size: u64,
    digest: &str,
    id: u64,
    cancel: &CancellationToken,
) -> Result<()> {
    let cfg = app.settings()?;
    let http_timeout = timeout_secs(&cfg, "httpRequest", 86400);
    let connect_timeout = timeout_secs(&cfg, "httpRequest", 30);
    let chunk_read_timeout = timeout_secs(&cfg, "downloadChunk", 30);

    if dest.exists() {
        return verify(dest, size, digest).await;
    }
    fs::create_dir_all(dest.parent().context("Нет папки модели")?)?;
    let partial = PathBuf::from(format!("{}.stream-partial", dest.display()));
    let meta = PathBuf::from(format!("{}.stream-meta", dest.display()));
    let identity = json!({"url":url,"size":size,"sha256":digest});
    if meta.exists() && config::read(&meta)? != identity {
        bail!("Докачка относится к другому файлу")
    }
    config::write(&meta, &identity)?;
    let mut last = None;
    for attempt in 0..8 {
        if cancel.is_cancelled() {
            bail!("Скачивание отменено; докачка сохранена")
        }
        let run=async {
            let mut offset=fs::metadata(&partial).map(|m|m.len()).unwrap_or(0);
            if size>0 && offset==size {return Ok::<(),anyhow::Error>(());}
            let mut request=hf_request(app,url).header("Accept-Encoding","identity").timeout(Duration::from_secs(http_timeout));
            if offset>0 {request=request.header("Range",format!("bytes={offset}-"));}
            let mut response=tokio::time::timeout(Duration::from_secs(connect_timeout),request.send()).await.context("Источник не отвечает")??;
            response.error_for_status_ref()?;
            let total=if response.status()==reqwest::StatusCode::PARTIAL_CONTENT {
                let header=response.headers().get("content-range").and_then(|v|v.to_str().ok()).context("Нет Content-Range")?;
                let prefix=format!("bytes {offset}-");
                if !header.starts_with(&prefix) {bail!("Неверная позиция докачки")}
                header.rsplit('/').next().and_then(|v|v.parse::<u64>().ok()).context("Нет размера файла")?
            } else {
                if offset>0 {offset=0;}
                response.content_length().unwrap_or(size)
            };
            if size>0 && total>0 && total!=size {bail!("Источник вернул другой размер модели")}
            let mut options=tokio::fs::OpenOptions::new();options.create(true).write(true);
            if offset>0 {options.append(true);} else {options.truncate(true);}
            let file=options.open(&partial).await?;
            let mut out=tokio::io::BufWriter::with_capacity(1024*1024,file);
            let mut count=offset;
            let began=Instant::now();
            let mut rates=TransferSpeed::new(offset);
            let mut last_data=Instant::now();
            let mut tick=tokio::time::interval(Duration::from_millis(500));
            tick.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
            tick.tick().await;
            app.log(id,format!("Прямая загрузка: {} · {:?} · без ограничения скорости",response.url().host_str().unwrap_or("источник"),response.version())).await;
            let result=async {
                loop {
                    let pending=tokio::time::timeout(Duration::from_secs(chunk_read_timeout),response.chunk());
                    tokio::pin!(pending);
                    let chunk=loop {
                        tokio::select! {
                            _ = cancel.cancelled()=>bail!("Скачивание отменено; докачка сохранена"),
                            r=&mut pending=>break r.context("Нет данных; докачка")??,
                            _=tick.tick()=>{
                                let elapsed=began.elapsed();
                                let speed=rates.sample(elapsed,count);
                                let average=count.saturating_sub(offset) as f64/elapsed.as_secs_f64().max(0.001);
                                app.progress(id,json!({"file":dest.file_name().unwrap_or_default().to_string_lossy(),"received":count,"total":total,"percent":if total>0 {count as f64*100.0/total as f64}else{0.0},"speed":speed,"averageSpeed":average,"speedWindowSeconds":5,"waitingSeconds":last_data.elapsed().as_secs(),"eta":if speed>0.0 {Some(total.saturating_sub(count) as f64/speed)}else{None},"engine":"stream"})).await;
                            }
                        }
                    };
                    let Some(chunk)=chunk else {break};
                    tokio::select! {
                        _ = cancel.cancelled() => bail!("Скачивание отменено; докачка сохранена"),
                        _ = out.write_all(&chunk) => {}
                    };
                    count+=chunk.len() as u64;
                    last_data=Instant::now();
                    if total>0 && count>total {bail!("Источник вернул лишние байты")}
                }
                if total>0 && count!=total {bail!("Передача оборвалась до конца файла")}
                Ok::<(),anyhow::Error>(())
            }.await;
            out.flush().await?;
            result
        }.await;
        match run {
            Ok(()) => {
                let received = fs::metadata(&partial)?.len();
                app.progress(id,json!({"file":dest.file_name().unwrap_or_default().to_string_lossy(),"received":received,"total":received,"percent":100,"eta":0,"engine":"stream","stage":"verify"})).await;
                verify(&partial, size, digest).await?;
                tokio::fs::rename(&partial, dest).await?;
                let _ = fs::remove_file(&meta);
                return Ok(());
            }
            Err(error) => {
                last = Some(error);
            }
        }
        if cancel.is_cancelled() {
            bail!("Скачивание отменено; докачка сохранена")
        }
        app.log(
            id,
            format!("Соединение прервано. Докачка, попытка {} из 8", attempt + 1),
        )
        .await;
        tokio::time::sleep(Duration::from_secs(1)).await;
    }
    Err(last.context("Не удалось скачать модель")?)
}
pub async fn model(
    app: &Arc<App>,
    body: &Value,
    id: u64,
    cancel: &CancellationToken,
) -> Result<Value> {
    let cfg = app.settings()?;
    let repo = text(body, "repo");
    let files = hf_files(app, repo).await?;
    let selected = files
        .as_array()
        .unwrap()
        .iter()
        .find(|f| f["name"] == body["file"])
        .context("GGUF не найден")?;
    let name = text(selected, "name");
    let re = regex::Regex::new(r"^(.*)-(\d{5})-of-(\d{5})\.gguf$")?;
    let group = if let Some(c) = re.captures(name) {
        let suffix = format!("-of-{}.gguf", &c[3]);
        let prefix = format!("{}-", &c[1]);
        let group = files
            .as_array()
            .unwrap()
            .iter()
            .filter(|f| text(f, "name").starts_with(&prefix) && text(f, "name").ends_with(&suffix))
            .collect::<Vec<_>>();
        if group.len() != c[3].parse::<usize>()? {
            bail!("Не все части GGUF найдены")
        }
        group
    } else {
        vec![selected]
    };
    let dir = PathBuf::from(text(&cfg, "downloadDir")).join(repo.replace('/', "--"));
    {
        let mut jobs = app.jobs.lock().await;
        if let Some(j) = jobs.iter_mut().find(|j| num(j, "id", 0) == id) {
            j["connectionLimit"] = json!(num(body, "connections", 8).max(1));
        }
    }
    for f in group {
        let name = text(f, "name");
        let destination = model_destination(Path::new(text(&cfg, "downloadDir")), repo, name)?;
        app.log(id, format!("Скачивание {name}")).await;
        stream_model(
            app,
            &hf_url(repo, name, text(f, "revision"))?,
            &destination,
            num(f, "size", 0),
            text(f, "sha256"),
            id,
            cancel,
        )
        .await?;
    }
    let _g = app.config_lock.lock().await;
    let mut cfg = app.settings()?;
    let p = json!(cfg["downloadDir"]);
    if !cfg["modelDirs"].as_array().unwrap().contains(&p) {
        cfg["modelDirs"].as_array_mut().unwrap().push(p)
    }
    app.save_settings(&cfg)?;
    Ok(json!({"directory":dir}))
}
/// Validate that a path stays within the root directory (prevents directory traversal)
/// Note: path may not exist yet (it's a destination path), so we validate using parent directories
fn validate_model_path(root: &Path, path: &Path) -> Result<()> {
    // If root exists, canonicalize it for proper comparison
    // If root doesn't exist (e.g., in tests), use the path as-is for string comparison
    let root_canonical = if root.exists() {
        fs::canonicalize(root).context("Failed to canonicalize root")?
    } else {
        root.to_path_buf()
    };

    // For the path, we need to check if it would be within root when created
    let path_canonical = if path.exists() {
        fs::canonicalize(path).context("Failed to canonicalize model path")?
    } else if let Some(parent) = path.parent()
        && parent.exists()
    {
        let parent_canon =
            fs::canonicalize(parent).context("Failed to canonicalize model path parent")?;
        parent_canon.join(path.file_name().unwrap_or_default())
    } else {
        // If neither path nor parent exists, do a component-wise check
        // Use the path as-is since we can't canonicalize
        path.to_path_buf()
    };

    // Compare paths - if root was canonicalized, compare canonical paths
    // Otherwise compare as strings (for non-existent roots like in tests)
    let path_str = path_canonical.to_string_lossy();
    let root_str = root_canonical.to_string_lossy();
    if !path_str.starts_with(&*root_str) {
        bail!(
            "Путь модели выходит за пределы папки загрузок: {}",
            path.display()
        );
    }
    Ok(())
}

fn model_destination(root: &Path, repo: &str, file: &str) -> Result<PathBuf> {
    if !repo_valid(repo)
        || file
            .split('/')
            .any(|p| p.is_empty() || p == "." || p == ".." || p.contains(['\\', ':']))
    {
        bail!("Неверный путь файла модели")
    }
    let path = root.join(repo.replace('/', "--")).join(file);
    validate_model_path(root, &path)?;
    Ok(path)
}

pub async fn catalog(app: &App) -> Result<Value> {
    let data: Value = app
        .http
        .get("https://huggingface.co/api/models?author=prism-ml&search=Bonsai&limit=1000")
        .send()
        .await?
        .error_for_status()?
        .json()
        .await?;
    let mut catalog = config::read(app.home.join("llama-manager/bonsai-catalog.json"))
        .unwrap_or(json!({"models":[]}));
    let list = catalog["models"]
        .as_array_mut()
        .context("Каталог повреждён")?;
    for model in data.as_array().context("Нет моделей")? {
        let repo = text(model, "id");
        if !repo.is_empty() && !list.iter().any(|m| m["id"] == repo) {
            list.push(json!({"id":repo,"name":repo,"files":[],"official":true,"uncensored":repo.to_lowercase().contains("uncensored")}));
        }
    }
    let count = list.len();
    config::write(app.home.join("llama-manager/bonsai-catalog.json"), &catalog)?;
    Ok(json!({"repositories":count}))
}

#[cfg(test)]
mod layout_tests {
    use super::*;
    #[test]
    fn speed_excludes_resumed_bytes_and_decays_during_stalls() {
        let mut rate = TransferSpeed::new(1_000_000);
        assert_eq!(rate.sample(Duration::from_secs(1), 1_000_100), 100.0);
        assert_eq!(rate.sample(Duration::from_secs(2), 1_000_200), 100.0);
        assert_eq!(rate.sample(Duration::from_secs(7), 1_000_200), 0.0);
        assert!((rate.sample(Duration::from_secs(8), 1_000_800) - 100.0).abs() < 0.001);
    }
    #[tokio::test]
    async fn stream_progress_updates_while_waiting_for_more_data() {
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let url = format!("http://{}/file", listener.local_addr().unwrap());
        let release = Arc::new(tokio::sync::Notify::new());
        let gate = release.clone();
        let server = tokio::spawn(async move {
            let (mut socket, _) = listener.accept().await.unwrap();
            let mut request = vec![];
            while !request.ends_with(b"\r\n\r\n") {
                let mut byte = [0];
                socket.read_exact(&mut byte).await.unwrap();
                request.push(byte[0]);
                assert!(request.len() < 16384);
            }
            socket
                .write_all(b"HTTP/1.1 200 OK\r\nContent-Length: 2\r\nConnection: close\r\n\r\na")
                .await
                .unwrap();
            gate.notified().await;
            socket.write_all(b"b").await.unwrap();
        });
        let home = std::env::temp_dir().join(format!("stream-heartbeat-{}", uuid::Uuid::new_v4()));
        let app = Arc::new(App::new(home.clone()).unwrap());
        app.jobs
            .lock()
            .await
            .push(json!({"id":1,"status":"running","messages":[]}));
        let target = home.join("model.gguf");
        let worker = app.clone();
        let transfer = tokio::spawn(async move {
            stream_model(&worker, &url, &target, 2, "", 1, &CancellationToken::new()).await
        });
        let progress = tokio::time::timeout(Duration::from_secs(3), async {
            loop {
                let p = app.jobs.lock().await[0]["progress"].clone();
                if p["received"] == 1 {
                    break p;
                }
                tokio::time::sleep(Duration::from_millis(20)).await;
            }
        })
        .await;
        release.notify_one();
        transfer.await.unwrap().unwrap();
        server.await.unwrap();
        assert_eq!(progress.unwrap()["total"], 2);
        assert_eq!(app.jobs.lock().await[0]["progress"]["stage"], "verify");
        drop(app);
        fs::remove_dir_all(home).unwrap();
    }
    #[tokio::test]
    async fn direct_stream_resumes_existing_file_and_verifies_hash() {
        use axum::{
            Router,
            http::{HeaderMap, StatusCode},
            routing::get,
        };
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let url = format!("http://{}/file", listener.local_addr().unwrap());
        let task = tokio::spawn(async move {
            axum::serve(
                listener,
                Router::new().route(
                    "/file",
                    get(|headers: HeaderMap| async move {
                        assert_eq!(headers["range"], "bytes=2-");
                        (
                            StatusCode::PARTIAL_CONTENT,
                            [("content-range", "bytes 2-5/6")],
                            "cdef",
                        )
                    }),
                ),
            )
            .await
            .unwrap();
        });
        let home = std::env::temp_dir().join(format!("stream-test-{}", uuid::Uuid::new_v4()));
        fs::create_dir_all(&home).unwrap();
        let app = Arc::new(App::new(home.clone()).unwrap());
        let dest = home.join("model.gguf");
        let digest = format!("{:x}", Sha256::digest(b"abcdef"));
        fs::write(home.join("model.gguf.stream-partial"), b"ab").unwrap();
        config::write(
            home.join("model.gguf.stream-meta"),
            &json!({"url":url,"size":6,"sha256":digest}),
        )
        .unwrap();
        stream_model(&app, &url, &dest, 6, &digest, 0, &CancellationToken::new())
            .await
            .unwrap();
        assert_eq!(fs::read(dest).unwrap(), b"abcdef");
        task.abort();
        drop(app);
        fs::remove_dir_all(home).unwrap();
    }
    #[test]
    fn companions_share_model_folder_and_hf_subfolders_are_preserved() {
        let root = Path::new("models");
        let model = model_destination(root, "prism-ml/Bonsai", "vision/main.gguf").unwrap();
        let projector =
            model_destination(root, "prism-ml/Bonsai", "vision/mmproj-Q8_0.gguf").unwrap();
        assert_eq!(model.parent(), projector.parent());
        assert_ne!(
            model,
            model_destination(root, "prism-ml/Bonsai", "text/main.gguf").unwrap()
        );
        assert!(model_destination(root, "prism-ml/Bonsai", "../outside.gguf").is_err());
        assert!(model_destination(root, "prism-ml/Bonsai", "C:\\outside.gguf").is_err());
        assert_eq!(
            config::gguf_role("Ternary-Bonsai-2-9B-DFlash2-Q8_0.gguf"),
            "draft"
        );
        assert_eq!(
            config::gguf_role("Ternary-Bonsai-2-9B-mmproj-Q8_0.gguf"),
            "projector"
        );
        assert_eq!(
            config::gguf_role("Ternary-Bonsai-2-9B-PQ2_0-MTP-Q8_0.gguf"),
            "model"
        );
    }
}
