use crate::{
    app::App,
    config::{self, num, text},
    gguf, process,
};
use anyhow::{Context, Result, bail};
use serde_json::{Value, json};
use std::{
    sync::Arc,
    time::{Duration, Instant},
};
use tokio_util::sync::CancellationToken;

pub fn history(app: &App) -> Value {
    let mut paths = std::fs::read_dir(app.data.join("benchmarks"))
        .into_iter()
        .flatten()
        .flatten()
        .map(|e| e.path())
        .filter(|p| p.extension().is_some_and(|e| e == "json"))
        .collect::<Vec<_>>();
    paths.sort();
    paths.reverse();
    json!(
        paths
            .into_iter()
            .take(30)
            .filter_map(|p| config::read(p).ok())
            .collect::<Vec<_>>()
    )
}
struct Options {
    configs: Vec<(String, Value)>,
    lengths: Vec<u64>,
    output: u64,
    repeats: u64,
}
fn settings(app: &App, body: &Value) -> Result<Options> {
    let output = if body["output"].is_null() {
        128
    } else {
        body["output"]
            .as_u64()
            .context("Токены вывода: укажи положительное целое число")?
    };
    let repeats = if body["repeats"].is_null() {
        3
    } else {
        body["repeats"]
            .as_u64()
            .context("Повторы: укажи целое число от 1 до 100")?
    };
    if output == 0 {
        bail!(
            "Токены вывода: нужно хотя бы 1; максимальное значение определяется контекстом профиля"
        )
    }
    if !(1..=100).contains(&repeats) {
        bail!(
            "Повторы: указано {repeats}; допустимо от 1 до 100. Один повтор измеряет только первый запрос"
        )
    }
    let lengths = if body["prompts"].is_null() {
        vec![512]
    } else {
        body["prompts"]
            .as_array()
            .context("Длины входа: список чисел")?
            .iter()
            .map(|v| v.as_u64().context("Длина входа: целое число"))
            .collect::<Result<Vec<_>>>()?
    };
    if lengths.is_empty() || lengths.len() > 8 || lengths.iter().any(|n| *n < 32 || *n > 262144) {
        bail!("Выберите до восьми длин входа от 32 до 262144")
    }
    let ids = body["profileIds"].as_array().cloned().unwrap_or_default();
    if ids.len() > 8 {
        bail!("Сравнивайте до восьми профилей за один запуск")
    }
    let profiles = app.profiles();
    let configs = if ids.is_empty() {
        vec![("Текущие настройки".into(), app.settings()?)]
    } else {
        ids.iter()
            .map(|id| {
                let p = profiles
                    .as_array()
                    .unwrap()
                    .iter()
                    .find(|p| p["id"] == *id)
                    .context("Профиль не найден")?;
                Ok((
                    text(p, "name").to_owned(),
                    config::merge(&app.settings()?, &p["cfg"]),
                ))
            })
            .collect::<Result<Vec<_>>>()?
    };
    for (name, cfg) in &configs {
        if cfg["serverMode"] == "router" {
            bail!("Для бенчмарка выберите режим одной модели")
        }
        let maximum = if num(cfg, "context", 0) == 0 {
            gguf::metadata(text(cfg, "model"))?["maximum"]
                .as_u64()
                .context("Не прочитан максимум контекста")?
        } else {
            num(cfg, "context", 0)
        };
        if lengths.iter().any(|n| n.saturating_add(output) > maximum) {
            let input = lengths.iter().max().unwrap();
            bail!(
                "Профиль «{name}»: вход {input} + вывод {output} превышают контекст {maximum}. При таком входе доступно до {} токенов вывода",
                maximum.saturating_sub(*input)
            )
        }
        config::plan(cfg)?;
    }
    Ok(Options {
        configs,
        lengths,
        output,
        repeats,
    })
}
pub fn validate(app: &App, body: &Value) -> Result<()> {
    settings(app, body).map(|_| ())
}
async fn request(
    app: &App,
    cfg: &Value,
    route: &str,
    body: &Value,
    cancel: &CancellationToken,
) -> Result<Value> {
    tokio::select! { _=cancel.cancelled()=>bail!("Бенчмарк отменён"),r=process::request(app,cfg,route,Some(body))=>r }
}
fn sample(response: &Value, prompt: u64, output: u64) -> Result<Value> {
    let t = &response["timings"];
    if num(t, "predicted_n", 0) != output
        || num(t, "prompt_n", 0).abs_diff(prompt) > 1
        || num(t, "cache_n", num(response, "tokens_cached", 0)) > 1
        || response["truncated"] == true
    {
        bail!("Неполный замер или повторное использование KV-кэша")
    }
    for key in ["prompt_per_second", "predicted_per_second", "prompt_ms"] {
        if !t[key].as_f64().is_some_and(|x| x.is_finite() && x > 0.0) {
            bail!("Сервер не вернул корректные метрики: {key}")
        }
    }
    Ok(t.clone())
}
fn stats(samples: &[Value], key: &str) -> Value {
    if samples.is_empty() {
        return Value::Null;
    }
    let values = samples
        .iter()
        .filter_map(|s| s[key].as_f64())
        .collect::<Vec<_>>();
    json!({"mean":values.iter().sum::<f64>()/values.len() as f64,"min":values.iter().copied().fold(f64::INFINITY,f64::min),"max":values.iter().copied().fold(f64::NEG_INFINITY,f64::max)})
}
fn csv(report: &Value) -> String {
    let mut lines = vec!["profile,prompt,output,load_seconds,first_prefill,first_generation,prefill_mean,prefill_min,prefill_max,generation_mean,generation_min,generation_max,error".to_owned()];
    for r in report["rows"].as_array().unwrap() {
        let fields = vec![
            r["profile"].clone(),
            r["prompt"].clone(),
            r["output"].clone(),
            r["loadSeconds"].clone(),
            r["first"]["prompt_per_second"].clone(),
            r["first"]["predicted_per_second"].clone(),
            r["prefill"]["mean"].clone(),
            r["prefill"]["min"].clone(),
            r["prefill"]["max"].clone(),
            r["generation"]["mean"].clone(),
            r["generation"]["min"].clone(),
            r["generation"]["max"].clone(),
            r["error"].clone(),
        ];
        lines.push(
            fields
                .iter()
                .map(|v| {
                    format!(
                        "\"{}\"",
                        v.as_str()
                            .map(str::to_owned)
                            .unwrap_or_else(|| if v.is_null() {
                                String::new()
                            } else {
                                v.to_string()
                            })
                            .replace('"', "\"\"")
                    )
                })
                .collect::<Vec<_>>()
                .join(","),
        );
    }
    format!("\u{feff}{}\r\n", lines.join("\r\n"))
}
pub async fn run(
    app: &Arc<App>,
    body: &Value,
    id: u64,
    cancel: &CancellationToken,
) -> Result<Value> {
    let Options {
        configs,
        lengths,
        output,
        repeats,
    } = settings(app, body)?;
    let original = process::owned(app);
    let dir = app.data.join("benchmarks");
    std::fs::create_dir_all(&dir)?;
    let path = dir.join(format!("{id}.json"));
    let mut report = json!({"id":id,"version":env!("CARGO_PKG_VERSION"),"startedAt":config::now(),"status":"running","output":output,"repeats":repeats,"prompts":lengths,"rows":[],"note":"Первый запрос после загрузки и прогретые запросы. KV-кэш не переиспользуется; файловый кэш ОС не очищается. Проверяется скорость, не качество ответов."});
    report["hardware"] = crate::install::hardware().await.unwrap_or(json!({}));
    config::write(&path, &report)?;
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
                    if err_str.contains("Порт")
                        && err_str.contains("занят")
                        && attempt < max_retries - 1
                    {
                        app.log(
                            0,
                            format!(
                                "Порт {port} занят, повторная попытка ({}/{})",
                                attempt + 1,
                                max_retries
                            ),
                        )
                        .await;
                        tokio::time::sleep(Duration::from_millis(50)).await;
                        continue;
                    }
                    return Err(e);
                }
            }
        }
        bail!(
            "Не удалось найти свободный порт после {} попыток",
            max_retries
        )
    }

    let outcome=async {
        if original.is_some(){process::stop(app).await?;}
        for (name,cfg) in &configs { for length in &lengths {
            if cancel.is_cancelled(){bail!("Бенчмарк отменён")}
            app.log(id,format!("{name} · вход {length} · загрузка…")).await;
            let mut row=json!({"profile":name,"prompt":length,"output":output,"cfg":cfg,"ok":false});
            let test=async {
                let begin=Instant::now();
                let state = start_server_with_port_retry(app, cfg, cancel, 5).await?;
                let tested = config::change(cfg, &json!({"port": state["port"], "host": "127.0.0.1"}))?;
                row["loadSeconds"]=json!(begin.elapsed().as_secs_f64());
                let content="The quick brown fox jumps over the lazy dog. ".repeat((*length as usize/8)+100);
                let tokens=request(app,&tested,"/tokenize",&json!({"content":content,"add_special":true}),cancel).await?;
                let tokens=tokens["tokens"].as_array().context("Нет токенов")?.iter().take(*length as usize).cloned().collect::<Vec<_>>();
                if tokens.len()!=*length as usize{bail!("Токенизатор вернул недостаточно токенов")}
                let mut samples=vec![];
                for index in 0..repeats {
                    let _=request(app,&tested,"/slots/0?action=erase",&json!({}),cancel).await;
                    let response=request(app,&tested,"/completion",&json!({"prompt":tokens,"id_slot":0,"n_predict":output,"ignore_eos":true,"cache_prompt":false,"temperature":0,"seed":1234,"stream":false}),cancel).await?;
                    let t=sample(&response,*length,output)?;
                    app.log(id,format!("{} {}/{}: prefill {:.1}; генерация {:.1} ток/с",if index==0{"Первый"}else{"Прогретый"},index+1,repeats,t["prompt_per_second"].as_f64().unwrap(),t["predicted_per_second"].as_f64().unwrap())).await;
                    samples.push(t);row["samples"]=json!(samples);
                }
                row["first"]=samples[0].clone();row["prefill"]=stats(&samples[1..],"prompt_per_second");row["generation"]=stats(&samples[1..],"predicted_per_second");row["ok"]=json!(true);Ok::<(),anyhow::Error>(())
            }.await;
            process::stop(app).await?;
            if let Err(e)=test{row["error"]=json!(e.to_string());app.log(id,e.to_string()).await;}
            report["rows"].as_array_mut().unwrap().push(row);config::write(&path,&report)?;
            if cancel.is_cancelled(){bail!("Бенчмарк отменён")}
        }} Ok::<(),anyhow::Error>(())
    }.await;
    let cleanup = async {
        process::stop(app).await?;
        if let Some(s) = original {
            app.log(id, "Восстановление исходного сервера…").await;
            process::start(app, &s["launchSettings"], &CancellationToken::new()).await?;
        }
        Ok::<(), anyhow::Error>(())
    }
    .await;
    report["endedAt"] = json!(config::now());
    report["status"] = json!(if cancel.is_cancelled() {
        "cancelled"
    } else if outcome.is_err() || cleanup.is_err() {
        "error"
    } else if report["rows"]
        .as_array()
        .unwrap()
        .iter()
        .any(|r| r["ok"] != true)
    {
        "partial"
    } else {
        "done"
    });
    if let Err(e) = &outcome {
        report["error"] = json!(e.to_string());
    }
    if let Err(e) = &cleanup {
        report["restoreError"] = json!(e.to_string());
    }
    config::write(&path, &report)?;
    std::fs::write(dir.join(format!("{id}.csv")), csv(&report))?;
    cleanup.context("Не удалось восстановить исходный сервер")?;
    outcome?;
    Ok(report)
}
