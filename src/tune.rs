use crate::{
    app::App,
    config::{self, num, text},
    gguf, process,
};
use anyhow::{Context, Result, bail};
use serde_json::{Value, json};
use std::{path::Path, sync::Arc, time::Duration};
use tokio_util::sync::CancellationToken;
#[derive(Clone, Debug)]
pub struct Candidate {
    pub name: String,
    pub cfg: Value,
    pub changes: Value,
    pub review: bool,
    pub custom: bool,
}
pub fn differences(a: &Value, b: &Value) -> Value {
    let a = config::materialize(a);
    let b = config::materialize(b);
    let mut changes = json!({});
    for k in ["model", "context", "threads"] {
        if a[k] != b[k] {
            changes[k] = json!([a[k], b[k]])
        }
    }
    for k in ["kvK", "kvV", "gpuLayers", "batch", "ub", "fa", "env"] {
        if a["launch"][k] != b["launch"][k] {
            changes[k] = json!([a["launch"][k], b["launch"][k]])
        }
    }
    changes
}
pub fn allowed(c: &Candidate, policy: &str) -> bool {
    !c.review
        || policy == "allow-all"
        || policy == "allow-kv"
            && c.changes["model"].is_null()
            && c.changes["gpuLayers"].is_null()
            && !c.custom
}
pub fn candidates(cfg: &Value, body: &Value, blocks: u64) -> Result<Vec<Candidate>> {
    for key in ["modelVariants", "customTrials"] {
        if !body[key].is_null() && !body[key].is_array() {
            bail!("{key}: нужен массив")
        }
    }
    let mut all = vec![("Исходные параметры".to_owned(), cfg.clone(), false)];
    let extended = body["extended"] == true;
    let mut variants = vec![
        (
            "Batch 512 / microbatch 128".into(),
            json!({"batch":512,"ub":128}),
        ),
        (
            "Batch 1024 / microbatch 256".into(),
            json!({"batch":1024,"ub":256}),
        ),
        (
            "Flash Attention".into(),
            json!({"fa":if config::materialize(cfg)["launch"]["fa"]=="on"{"auto"}else{"on"}}),
        ),
    ];
    if extended {
        let threads = std::thread::available_parallelism()
            .map(|n| n.get())
            .unwrap_or(1);
        variants.extend([
            (
                "Batch 2048 / microbatch 512".into(),
                json!({"batch":2048,"ub":512}),
            ),
            ("Меньший microbatch".into(), json!({"ub":64})),
            (
                "Половина потоков CPU".into(),
                json!({"threads":threads.div_ceil(2)}),
            ),
            ("Все потоки CPU".into(), json!({"threads":threads})),
        ]);
    }
    if body["memorySearch"] != false {
        for kv in ["f16", "q8_0", "q4_0"] {
            variants.push((
                format!("KV {kv} / {kv}"),
                json!({"kvK":kv,"kvV":kv,"fa":"on"}),
            ));
        }
        if text(cfg, "backend") != "cpu" && text(cfg, "profile") != "cpu" {
            for layers in [999, (blocks * 3 / 4).max(1)] {
                variants.push((format!("GPU-слои {layers}"), json!({"gpuLayers":layers})));
            }
            if extended {
                variants.push(("CPU".into(), json!({"gpuLayers":0})));
            }
        }
    }
    for (name, changes) in variants {
        all.push((name, config::change(cfg, &changes)?, false));
    }
    if let Some(models) = body["modelVariants"].as_array() {
        if models.len() > 4 {
            bail!("До четырёх вариантов GGUF")
        }
        let original = gguf::metadata(text(cfg, "model"))?;
        for model in models {
            let file = model.as_str().context("Путь GGUF: строка")?;
            if Path::new(file)
                .extension()
                .is_none_or(|s| !s.eq_ignore_ascii_case("gguf"))
                || !gguf::same_model(&original, &gguf::metadata(file)?)
            {
                bail!("Архитектура или размер GGUF отличается: {file}")
            }
            all.push((
                format!(
                    "GGUF {}",
                    Path::new(file)
                        .file_name()
                        .unwrap_or_default()
                        .to_string_lossy()
                ),
                config::change(cfg, &json!({"model":file}))?,
                false,
            ));
        }
    }
    if let Some(custom) = body["customTrials"].as_array() {
        if custom.len() > 6 {
            bail!("До шести своих вариантов")
        }
        for trial in custom {
            if trial["changes"]
                .as_object()
                .context("Объект изменений")?
                .keys()
                .any(|k| {
                    ![
                        "batch",
                        "ub",
                        "fa",
                        "threads",
                        "kvK",
                        "kvV",
                        "gpuLayers",
                        "env",
                        "appendArgs",
                    ]
                    .contains(&k.as_str())
                })
            {
                bail!("Неизвестный параметр своего варианта")
            }
            all.push((
                text(trial, "name").chars().take(100).collect(),
                config::change(cfg, &trial["changes"])?,
                true,
            ));
        }
    }
    let mut seen = std::collections::HashSet::new();
    let mut result = vec![];
    for (name, c, custom) in all {
        let plan = config::plan(&c)?;
        let key = format!("{:?}{:?}{:?}", plan.executable, plan.args, plan.env);
        if !seen.insert(key) {
            continue;
        }
        let changes = differences(cfg, &c);
        let review = custom
            || ["model", "kvK", "kvV", "gpuLayers"]
                .iter()
                .any(|k| !changes[*k].is_null());
        result.push(Candidate {
            name,
            cfg: c,
            changes,
            review,
            custom,
        });
    }
    Ok(result)
}
fn validate_timing(r: &Value, expected: usize) -> Result<Value> {
    let t = &r["timings"];
    let valid = num(t, "predicted_n", 0) == 64
        && (num(t, "prompt_n", 0) as i64 - expected as i64).abs() <= 1
        && num(t, "cache_n", num(r, "tokens_cached", 0)) <= 1
        && ["predicted_per_second", "prompt_per_second", "prompt_ms"]
            .iter()
            .all(|k| t[*k].as_f64().is_some_and(|x| x.is_finite() && x > 0.0))
        && r["truncated"] != true;
    if !valid {
        bail!("Замер неполный, использует кэш или содержит неверные метрики")
    }
    Ok(t.clone())
}
pub fn score(t: &Value, goal: &str) -> f64 {
    if t["ok"] != true {
        return f64::NEG_INFINITY;
    }
    let Some(g) = t["generation"]
        .as_f64()
        .filter(|x| *x > 0.0 && x.is_finite())
    else {
        return f64::NEG_INFINITY;
    };
    let Some(p) = t["prefill"].as_f64().filter(|x| *x > 0.0 && x.is_finite()) else {
        return f64::NEG_INFINITY;
    };
    match goal {
        "generation" => g,
        "prefill" => p,
        _ => -(t["promptSeconds"].as_f64().unwrap_or(f64::INFINITY) + 128.0 / g),
    }
}
async fn request(
    app: &App,
    cfg: &Value,
    route: &str,
    body: &Value,
    cancel: &CancellationToken,
) -> Result<Value> {
    tokio::select! {_ = cancel.cancelled()=>bail!("Автоподбор отменён"),r=process::request(app,cfg,route,Some(body))=>r}
}
async fn response(app: &App, cfg: &Value, cancel: &CancellationToken) -> Result<Value> {
    let r=request(app,cfg,"/v1/chat/completions",&json!({"messages":[{"role":"user","content":"Write one short sentence about a local language model."}],"max_tokens":96,"seed":1234,"stream":false,"chat_template_kwargs":{"enable_thinking":false}}),cancel).await;
    if let Ok(r) = r
        && ["content", "reasoning_content", "reasoning"]
            .iter()
            .any(|k| {
                r["choices"][0]["message"][*k]
                    .as_str()
                    .is_some_and(|s| !s.trim().is_empty())
            })
    {
        return Ok(r);
    }
    let r=request(app,cfg,"/completion",&json!({"prompt":"Write one short sentence about a local language model.","n_predict":96,"seed":1234,"stream":false,"cache_prompt":false}),cancel).await?;
    if text(&r, "content").trim().is_empty() || r["truncated"] == true {
        bail!("Нет текстового ответа")
    }
    Ok(r)
}

/// Start server with port retry to avoid race condition
async fn start_server_with_port_retry(
    app: &Arc<App>,
    base_cfg: &Value,
    cancel: &CancellationToken,
    max_retries: u32,
) -> Result<Value> {
    for attempt in 0..max_retries {
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await?;
        let port = listener.local_addr()?.port();
        drop(listener);
        
        let tested = config::change(base_cfg, &json!({"port": port, "host": "127.0.0.1"}))?;
        
        match process::start(app, &tested, cancel).await {
            Ok(state) => return Ok(state),
            Err(e) => {
                let err_str = e.to_string();
                if err_str.contains("Порт") && err_str.contains("занят") && attempt < max_retries - 1 {
                    tokio::time::sleep(Duration::from_millis(50)).await;
                    continue;
                }
                return Err(e);
            }
        }
    }
    bail!("Не удалось найти свободный порт после {} попыток", max_retries)
}

pub async fn run(
    app: &Arc<App>,
    body: &Value,
    id: u64,
    cancel: &CancellationToken,
) -> Result<Value> {
    if cancel.is_cancelled() {
        bail!("Автоподбор отменён до запуска")
    }
    let cfg = app.settings()?;
    if cfg["serverMode"] == "router" {
        bail!("Для автоподбора выберите режим одной модели")
    }
    let policy = body["qualityPolicy"].as_str().unwrap_or("preserve");
    if !["preserve", "allow-kv", "allow-all"].contains(&policy) {
        bail!("Неизвестный режим сохранения параметров")
    }
    let goal = body["goal"].as_str().unwrap_or("balanced");
    if !["balanced", "generation", "prefill"].contains(&goal) {
        bail!("Неизвестная цель")
    }
    let blocks = gguf::metadata(text(&cfg, "model"))
        .ok()
        .and_then(|m| m["blocks"].as_u64())
        .unwrap_or(32);
    let mut variants = candidates(&cfg, body, blocks)?;
    let baseline = variants.first().context("Нет исходного варианта")?.clone();
    variants.push(baseline);
    let active = process::owned(app);
    if let Some(s) = &active
        && s["port"] != cfg["port"]
    {
        bail!("Выберите порт работающего сервера")
    }
    let dir = app.data.join("autotune").join(id.to_string());
    config::write(dir.join("before.json"), &cfg)?;
    let mut trials = vec![];
    let outcome=async{if active.is_some(){process::stop(app).await?;}for (index,c)in variants.iter().enumerate(){if cancel.is_cancelled(){bail!("Автоподбор отменён")}app.log(id,format!("{}: загрузка модели…",c.name)).await;let state = start_server_with_port_retry(app, &c.cfg, cancel, 5).await?;let tested=config::change(&c.cfg,&json!({"port":state["port"],"host":"127.0.0.1"}))?;let mut trial=json!({"name":c.name,"cfg":c.cfg,"changes":c.changes,"requiresReview":c.review,"custom":c.custom,"recheck":index==variants.len()-1,"modelBytes":std::fs::metadata(text(&c.cfg,"model")).map(|m|m.len()).unwrap_or(0),"ok":false});let r=async{let content="The quick brown fox jumps over the lazy dog. ".repeat(if body["extended"]==true{240}else{80});let tokenized=request(app,&tested,"/tokenize",&json!({"content":content,"add_special":true}),cancel).await?;let maximum=if body["extended"]==true{2048}else{512};let budget=maximum.min(num(&cfg,"context",4096).max(128).saturating_sub(128).max(32) as usize);let tokens=tokenized["tokens"].as_array().context("Нет токенов")?.iter().take(budget).cloned().collect::<Vec<_>>();if tokens.len()<32{bail!("Недостаточно токенов")}let mut samples=vec![];for i in 0..2{let _=request(app,&tested,"/slots/0?action=erase",&json!({}),cancel).await;let r=request(app,&tested,"/completion",&json!({"prompt":tokens,"id_slot":0,"n_predict":64,"ignore_eos":true,"cache_prompt":false,"temperature":0,"seed":1234,"stream":false}),cancel).await?;config::write(dir.join(format!("sample-{index}-{i}.json")),&r)?;let t=validate_timing(&r,tokens.len())?;app.log(id,format!("{}: prefill {:.1}; генерация {:.1} ток/с",if i==0{"Холодный"}else{"Прогретый"},t["prompt_per_second"].as_f64().unwrap(),t["predicted_per_second"].as_f64().unwrap())).await;samples.push(t);}let reply=response(app,&tested,cancel).await?;config::write(dir.join(format!("answer-{index}.json")),&reply)?;let answer=reply["content"].as_str().or(reply["choices"][0]["message"]["content"].as_str()).or(reply["choices"][0]["message"]["reasoning_content"].as_str()).unwrap_or("");trial["responseText"]=json!(answer);trial["generation"]=json!(samples.iter().filter_map(|s|s["predicted_per_second"].as_f64()).fold(f64::INFINITY,f64::min));trial["prefill"]=json!(samples.iter().filter_map(|s|s["prompt_per_second"].as_f64()).fold(f64::INFINITY,f64::min));trial["promptSeconds"]=json!(samples.iter().filter_map(|s|s["prompt_ms"].as_f64()).fold(0.0,f64::max)/1000.0);trial["samples"]=json!(samples);trial["ok"]=json!(true);Ok::<(),anyhow::Error>(())}.await;process::stop(app).await?;if let Err(e)=r{if cancel.is_cancelled(){return Err(e)}trial["error"]=json!(e.to_string());app.log(id,format!("Не подходит: {e}")).await;}trials.push(trial);config::write(dir.join("results.json"),&json!({"goal":goal,"qualityPolicy":policy,"original":cfg,"trials":trials}))?;}
 let rechecked=trials.len()-1;let mut eligible=(0..trials.len()).filter(|i|allowed(&variants[*i],policy)&&(*i!=0||trials[rechecked]["ok"]!=true)&&score(&trials[*i],goal).is_finite()).collect::<Vec<_>>();eligible.sort_by(|a,b|score(&trials[*b],goal).total_cmp(&score(&trials[*a],goal)));let best=*eligible.first().context("Ни один вариант не прошёл проверки")?;let base=if trials[rechecked]["ok"]==true{rechecked}else{0};let cost=|t:&Value|if goal=="generation"{1.0/t["generation"].as_f64().unwrap_or(0.0)}else if goal=="prefill"{1.0/t["prefill"].as_f64().unwrap_or(0.0)}else{t["promptSeconds"].as_f64().unwrap_or(f64::INFINITY)+128.0/t["generation"].as_f64().unwrap_or(0.0)};let winner=if trials[base]["ok"]==true&&cost(&trials[best])>cost(&trials[base])*0.97{base}else{best};let selected=&variants[winner];let state = start_server_with_port_retry(app, &selected.cfg, cancel, 5).await?;app.log(id,format!("Выбран: {}",selected.name)).await;process::start(app,&config::change(&selected.cfg,&json!({"port":state["port"],"host":"127.0.0.1"}))?,cancel).await?;response(app,&config::change(&selected.cfg,&json!({"port":state["port"],"host":"127.0.0.1"}))?,cancel).await?;process::stop(app).await?;process::start(app,&selected.cfg,cancel).await?;let saved=app.save_profile(&json!({"name":format!("Автоподбор · {}",id),"cfg":selected.cfg,"select":true})).await?;let mut recommendations=vec![];for(i,trial)in trials.iter().enumerate().filter(|(i,t)|*i!=winner&&t["ok"]==true&&variants[*i].review).take(6){let item=app.save_profile(&json!({"name":format!("На проверку · {}",variants[i].name).chars().take(80).collect::<String>(),"cfg":variants[i].cfg,"select":false})).await?;recommendations.push(json!({"id":item["id"],"name":item["name"],"changes":trial["changes"]}));}let result=json!({"version":3,"qualityPolicy":policy,"cfg":selected.cfg,"profile":selected.name,"name":selected.name,"profileId":saved["id"],"recommendations":recommendations,"results":dir,"trials":trials});config::write(app.data.join("best-profile.json"),&result)?;Ok::<Value,anyhow::Error>(result)}.await;
    if outcome.is_err() {
        process::stop(app).await?;
        if let Some(s) = active {
            app.log(id, "Восстановление исходного сервера…").await;
            process::start(app, &s["launchSettings"], &CancellationToken::new())
                .await
                .context("Не удалось восстановить исходный сервер")?;
        }
    }
    outcome
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn preserve_policy_rejects_even_faster_gpu_and_quality_changes() {
        let cfg = json!({"server":"llama-server","model":"m.gguf","context":32768,"threads":12,"port":8080,"profile":"universal","backend":"vulkan","launch":{"kvK":"q8_0","kvV":"q4_0","gpuLayers":27,"extraArgs":["--temp","0.2"]}});
        let trials = candidates(&cfg, &json!({"memorySearch":true,"extended":true}), 36).unwrap();
        for t in trials.iter().filter(|t| allowed(t, "preserve")) {
            let c = config::materialize(&t.cfg);
            assert_eq!(c["context"], 32768);
            assert_eq!(c["launch"]["kvK"], "q8_0");
            assert_eq!(c["launch"]["kvV"], "q4_0");
            assert_eq!(c["launch"]["gpuLayers"], 27);
            assert_eq!(c["launch"]["extraArgs"], cfg["launch"]["extraArgs"]);
        }
        assert!(trials.iter().any(|t| t.review));
        for t in &trials {
            if !t.changes["gpuLayers"].is_null() {
                assert!(!allowed(t, "allow-kv"));
                assert!(allowed(t, "allow-all"));
            }
        }
    }
    #[test]
    fn timing_validation_rejects_cached_or_short_samples() {
        let t = json!({"timings":{"prompt_n":512,"predicted_n":64,"cache_n":0,"predicted_per_second":30,"prompt_per_second":100,"prompt_ms":5120}});
        assert!(validate_timing(&t, 512).is_ok());
        let mut c = t;
        c["timings"]["cache_n"] = json!(42);
        assert!(validate_timing(&c, 512).is_err());
    }
}
