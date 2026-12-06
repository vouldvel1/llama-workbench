use crate::{
    app::App,
    config::{self, num, text, timeout_secs},
    process,
};
use serde_json::{Value, json};
use std::{
    collections::{HashMap, VecDeque},
    sync::Arc,
    time::Duration,
};
use tokio::sync::RwLock;
#[derive(Default)]
struct Task {
    points: VecDeque<(u64, f64)>,
    done: bool,
    first: Option<(u64, f64)>,
}
pub struct Monitor {
    pub snapshot: Value,
    tasks: HashMap<String, Task>,
    previous: Value,
    epoch: String,
    log_offset: usize,
    log_file: String,
    log_partial: String,
    log_tasks: HashMap<String, Value>,
}
pub type Shared = Arc<RwLock<Monitor>>;
static LOG_ID: std::sync::LazyLock<regex::Regex> =
    std::sync::LazyLock::new(|| regex::Regex::new(r"id\s+(\d+)\s*\|\s*task\s+(-?\d+)").unwrap());
static LOG_PROMPT: std::sync::LazyLock<regex::Regex> = std::sync::LazyLock::new(|| {
    regex::Regex::new(
        r"prompt eval time\s*=\s*([\d.]+) ms\s*/\s*(\d+) tokens.*?,\s*([\d.]+) tokens per second",
    )
    .unwrap()
});
static LOG_GENERATION: std::sync::LazyLock<regex::Regex> = std::sync::LazyLock::new(|| {
    regex::Regex::new(
        r"\|.*?\beval time\s*=\s*([\d.]+) ms\s*/\s*(\d+) tokens.*?,\s*([\d.]+) tokens per second",
    )
    .unwrap()
});
static LOG_PROGRESS: std::sync::LazyLock<regex::Regex> = std::sync::LazyLock::new(|| {
    regex::Regex::new(
        r"n_tokens\s*=\s*(\d+),\s*progress\s*=\s*([\d.]+).*?/\s*([\d.]+) tokens per second",
    )
    .unwrap()
});
const TASK_TTL_MS: u64 = 5 * 60 * 1000; // 5 minutes

impl Monitor {
    pub fn new(saved: Value) -> Self {
        Self {
            snapshot: json!({"now":config::now(),"server":"http://127.0.0.1:8080","connected":false,"status":"offline","model":{},"profile":null,"current":null,"minimum":saved["minimum"],"maximum":saved["maximum"],"since":saved["since"].as_u64().unwrap_or(config::now()),"lastAverage":null,"prefill":null,"usage":{"input":null,"cached":null,"generated":null,"scope":"all-server-clients"},"context":{"used":null,"capacity":null},"slots":[],"activeSlots":0,"queue":null,"history":saved["history"].as_array().cloned().unwrap_or_default(),"series":[],"sourceLog":false,"slotsFresh":false,"notices":[],"canControl":false,"changingContext":false}),
            tasks: HashMap::new(),
            previous: Value::Null,
            epoch: String::new(),
            log_offset: 0,
            log_file: String::new(),
            log_partial: String::new(),
            log_tasks: HashMap::new(),
        }
    }

    /// Remove tasks older than TASK_TTL_MS
    fn cleanup_old_tasks(&mut self, now: u64) {
        // Clean up tasks - keep only those with recent activity
        self.tasks.retain(|_, task| {
            if task.done {
                false // Remove completed tasks immediately
            } else if let Some((last_at, _)) = task.points.back() {
                now.saturating_sub(*last_at) < TASK_TTL_MS
            } else if let Some((first_at, _)) = task.first {
                now.saturating_sub(first_at) < TASK_TTL_MS
            } else {
                false
            }
        });

        // Clean up log_tasks - remove entries older than TTL
        // log_tasks values have "progressAt" field with timestamp
        self.log_tasks.retain(|_, task| {
            if let Some(progress_at) = task["progressAt"].as_u64() {
                now.saturating_sub(progress_at) < TASK_TTL_MS
            } else if let Some(ended_at) = task["endedAt"].as_u64() {
                now.saturating_sub(ended_at) < TASK_TTL_MS
            } else {
                true // Keep entries without timestamps for now
            }
        });
    }
    pub fn slots(&mut self, raw: &Value, at: u64) {
        let Some(raw) = raw.as_array() else { return };
        let mut slots = vec![];
        let mut rates = vec![];
        for s in raw {
            let next = if s["next_token"].is_array() {
                &s["next_token"][0]
            } else {
                &s["next_token"]
            };
            let mut slot = json!({"id":s["id"],"task":s["id_task"],"busy":s["is_processing"]==true,"capacity":s["n_ctx"],"used":s["n_prompt_tokens"],"input":s["n_prompt_tokens_processed"],"cached":s["n_prompt_tokens_cache"],"generated":next["n_decoded"],"remaining":next["n_remain"]});
            if slot["busy"] == true
                && num(&slot, "generated", 0) == 0
                && let Some(progress) = self
                    .log_tasks
                    .get(&format!("{}:{}", slot["id"], slot["task"]))
            {
                for k in ["progress", "progressAt", "prefill"] {
                    slot[k] = progress[k].clone();
                }
                slot["input"] = json!(num(&slot, "input", 0).max(num(progress, "input", 0)));
            }
            let n = slot["generated"].as_f64().unwrap_or(0.0);
            let key = format!("{}:{}:{}", self.epoch, slot["id"], slot["task"]);
            let task = self.tasks.entry(key.clone()).or_default();
            if slot["busy"] == true && n > 0.0 {
                if task.first.is_none() {
                    task.first = Some((at, n))
                }
                if task
                    .points
                    .back()
                    .is_some_and(|(t, v)| n < *v || at.saturating_sub(*t) > 6000)
                {
                    task.points.clear();
                }
                task.points.push_back((at, n));
                while task.points.len() > 2 && at - task.points[1].0 >= 3000 {
                    task.points.pop_front();
                }
                if let Some((t, first)) = task.points.front() {
                    let elapsed = at.saturating_sub(*t) as f64 / 1000.0;
                    if elapsed >= 1.5 && n > *first {
                        rates.push((n - first) / elapsed);
                    }
                }
            } else if !task.done && n > 0.0 && slot["busy"] == false {
                task.done = true;
                let avg = task
                    .first
                    .filter(|(t, _)| at - *t > 1500)
                    .map(|(t, first)| (n - first) / ((at - t) as f64 / 1000.0));
                let row = json!({"key":key,"epoch":self.epoch,"slot":slot["id"],"task":slot["task"],"endedAt":at,"input":slot["input"],"cached":slot["cached"],"generated":slot["generated"],"used":slot["used"],"capacity":slot["capacity"],"average":avg,"prefill":null,"estimated":true});
                let history = self.snapshot["history"].as_array_mut().unwrap();
                if !history.iter().any(|r| {
                    r["slot"] == row["slot"]
                        && r["task"] == row["task"]
                        && r["epoch"] == row["epoch"]
                }) {
                    history.insert(0, row);
                    history.truncate(50)
                }
            }
            slots.push(slot);
        }
        if self.tasks.len() > 100 {
            self.tasks.retain(|_, t| !t.done)
        }
        let current = if rates.is_empty() {
            Value::Null
        } else {
            json!(rates.iter().sum::<f64>())
        };
        if let Some(v) = current.as_f64() {
            for (key, f) in [
                ("minimum", f64::min as fn(f64, f64) -> f64),
                ("maximum", f64::max as fn(f64, f64) -> f64),
            ] {
                self.snapshot[key] = json!(
                    self.snapshot[key]
                        .as_f64()
                        .map(|old| f(old, v))
                        .unwrap_or(v)
                );
            }
        }
        let busy = slots.iter().filter(|s| s["busy"] == true).count();
        let used: Vec<_> = slots.iter().filter_map(|s| s["used"].as_u64()).collect();
        let cap: u64 = slots.iter().filter_map(|s| s["capacity"].as_u64()).sum();
        self.snapshot["context"] = json!({"used":if used.is_empty(){None}else{Some(used.iter().sum::<u64>())},"capacity":if cap>0{json!(cap)}else{self.snapshot["model"]["capacity"].clone()}});
        self.snapshot["activeSlots"] = json!(busy);
        self.snapshot["status"] = json!(if busy == 0 {
            "idle"
        } else if slots
            .iter()
            .any(|s| s["busy"] == true && s["generated"].as_u64().unwrap_or(0) > 0)
        {
            "generation"
        } else {
            "prefill"
        });
        self.snapshot["current"] = current.clone();
        self.snapshot["slots"] = json!(slots);
        self.snapshot["slotsFresh"] = json!(true);
        self.snapshot["lastSlotsAt"] = json!(at);
        let series = self.snapshot["series"].as_array_mut().unwrap();
        series.push(json!({"at":at,"speed":current}));
        if series.len() > 240 {
            series.remove(0);
        }
    }
    pub fn metrics(&mut self, raw: &str, epoch: &str) {
        if !epoch.is_empty() && self.epoch != epoch {
            self.epoch = epoch.into();
            self.tasks.clear();
            self.previous = Value::Null;
        }
        let m = parse_metrics(raw);
        self.snapshot["usage"] = json!({"input":m["prompt_tokens_total"],"cached":m["prompt_tokens_cached_total"],"generated":m["tokens_predicted_total"],"updatedAt":config::now(),"epoch":self.epoch,"scope":"all-server-clients"});
        for (a, b, out) in [
            (
                "tokens_predicted_total",
                "tokens_predicted_seconds_total",
                "lastAverage",
            ),
            ("prompt_tokens_total", "prompt_seconds_total", "prefill"),
        ] {
            if let (Some(n), Some(t), Some(pn), Some(pt)) = (
                m[a].as_f64(),
                m[b].as_f64(),
                self.previous[a].as_f64(),
                self.previous[b].as_f64(),
            ) && n > pn
                && t > pt
            {
                self.snapshot[out] = json!((n - pn) / (t - pt));
            }
        }
        self.snapshot["queue"] = m["requests_deferred"].clone();
        self.previous = m;
    }
    fn log(&mut self, line: &str) {
        let Some(c) = LOG_ID.captures(line) else {
            return;
        };
        if c[2].starts_with('-') {
            return;
        }
        let key = format!("{}:{}", &c[1], &c[2]);
        let task=self.log_tasks.entry(key.clone()).or_insert_with(||json!({"slot":c[1].parse::<u64>().unwrap_or(0),"task":c[2].parse::<u64>().unwrap_or(0),"epoch":self.epoch}));
        if line.contains("launch_slot_") {
            *task = json!({"slot":c[1].parse::<u64>().unwrap_or(0),"task":c[2].parse::<u64>().unwrap_or(0),"epoch":self.epoch});
        }
        if let Some(c) = LOG_PROGRESS.captures(line) {
            task["input"] = json!(c[1].parse::<u64>().unwrap_or(0));
            task["progress"] = json!(c[2].parse::<f64>().unwrap_or(0.0));
            task["prefill"] = json!(c[3].parse::<f64>().unwrap_or(0.0));
            task["progressAt"] = json!(config::now());
            self.snapshot["prefill"] = task["prefill"].clone();
        }
        if let Some(c) = LOG_PROMPT.captures(line) {
            task["input"] = json!(c[2].parse::<u64>().unwrap_or(0));
            task["prefill"] = json!(c[3].parse::<f64>().unwrap_or(0.0));
            self.snapshot["prefill"] = task["prefill"].clone();
        } else if let Some(c) = LOG_GENERATION.captures(line) {
            task["generated"] = json!(c[2].parse::<u64>().unwrap_or(0));
            task["average"] = json!(c[3].parse::<f64>().unwrap_or(0.0));
            task["endedAt"] = json!(config::now());
            task["estimated"] = json!(false);
            task["key"] = json!(format!("log:{key}:{}", config::now()));
            self.snapshot["lastAverage"] = task["average"].clone();
            let h = self.snapshot["history"].as_array_mut().unwrap();
            if let Some(row) = h.iter_mut().find(|r| {
                r["epoch"] == task["epoch"]
                    && r["slot"] == task["slot"]
                    && r["task"] == task["task"]
            }) {
                *row = config::merge(row, task)
            } else {
                h.insert(0, task.clone());
                h.truncate(50)
            }
        }
        if self.log_tasks.len() > 100 {
            self.log_tasks.clear();
        }
    }
}
pub fn parse_metrics(raw: &str) -> Value {
    let mut result = json!({});
    for l in raw.lines() {
        if l.starts_with('#') {
            continue;
        }
        let mut s = l.split_whitespace();
        if let (Some(name), Some(v)) = (s.next(), s.next())
            && let Ok(n) = v.parse::<f64>()
            && n.is_finite()
        {
            let name = name
                .split('{')
                .next()
                .unwrap_or(name)
                .trim_start_matches("llamacpp:");
            result[name] = json!(n);
        }
    }
    result
}
pub fn start(app: Arc<App>) -> Shared {
    let mut existing = app.monitor.lock().unwrap();
    if let Some(m) = existing.as_ref() {
        return m.clone();
    }
    let saved = config::read(app.data.join("monitor/statistics.json")).unwrap_or(json!({}));
    let monitor = Arc::new(RwLock::new(Monitor::new(saved)));
    *existing = Some(monitor.clone());
    drop(existing);
    let m = monitor.clone();
    tokio::spawn(async move {
        let mut interval = tokio::time::interval(Duration::from_millis(750));
        let mut tick = 0;
        loop {
            tokio::select! {_ = app.shutdown.cancelled()=>break,_=interval.tick()=>{}}
            tick += 1;
            let cfg = process::owned(&app)
                .map(|s| s["launchSettings"].clone())
                .unwrap_or_else(|| app.settings().unwrap_or(json!({})));
            let Ok(plan) = config::plan(&cfg) else {
                continue;
            };
            let base = format!("http://{}:{}", plan.host, plan.port);
            {
                let mut state = m.write().await;
                if state.snapshot["server"] != base {
                    let since = state.snapshot["since"].clone();
                    *state = Monitor::new(json!({"since":since}));
                }
                state.snapshot["now"] = json!(config::now());
                state.snapshot["server"] = json!(base);
                state.snapshot["canControl"] = json!(process::owned(&app).is_some());
                state.snapshot["requestedContext"] = cfg["context"].clone();
                state.snapshot["profile"] = cfg["profile"].clone();
            }
            let health_timeout = timeout_secs(&cfg, "healthCheck", 3);
            let get = |route: &str| {
                let mut req = app.http.get(format!("{base}{route}"));
                if let Ok(key) = std::env::var("LLAMA_API_KEY") {
                    req = req.bearer_auth(key)
                }
                req.timeout(Duration::from_secs(health_timeout))
            };
            if let Ok(Ok(response)) =
                tokio::time::timeout(Duration::from_secs(health_timeout), get("/slots").send())
                    .await
                && response.status().is_success()
                && let Ok(slots) = response.json::<Value>().await
            {
                m.write().await.slots(&slots, config::now());
            }
            if tick % 2 == 0 {
                let health = get("/health").send().await;
                let mut state = m.write().await;
                let healthy = health.as_ref().is_ok_and(|r| r.status().is_success());
                state.snapshot["connected"] = json!(healthy);
                if !healthy {
                    state.snapshot["status"] = json!(if health
                        .as_ref()
                        .is_ok_and(|r| r.status().as_u16() == 503)
                    {
                        "loading"
                    } else {
                        "offline"
                    });
                    state.snapshot["current"] = Value::Null;
                }
                drop(state);
                if let Ok(r) = get("/metrics").send().await {
                    let epoch = r
                        .headers()
                        .get("process-start-time-unix")
                        .and_then(|h| h.to_str().ok())
                        .unwrap_or("")
                        .to_owned();
                    if let Ok(raw) = r.text().await {
                        m.write().await.metrics(&raw, &epoch)
                    }
                }
            }
            if tick % 16 == 1
                && let Ok(r) = get("/props").send().await
                && let Ok(props) = r.json::<Value>().await
            {
                let name = props["model_path"]
                    .as_str()
                    .or(props["model_alias"].as_str())
                    .unwrap_or("llama.cpp")
                    .rsplit(['\\', '/'])
                    .next()
                    .unwrap_or("llama.cpp");
                m.write().await.snapshot["model"] = json!({"name":name,"alias":props["model_alias"],"quant":props["model_ftype"],"capacity":props["default_generation_settings"]["n_ctx"],"slots":props["total_slots"],"build":props["build_info"]});
                if let Ok(r) = get("/v1/models").send().await
                    && let Ok(info) = r.json::<Value>().await
                {
                    m.write().await.snapshot["model"]["maxContext"] =
                        info["data"][0]["meta"]["n_ctx_train"].clone();
                }
            }
            if let Ok(tail) = app.log_tail() {
                let file = text(&tail, "file");
                let full = text(&tail, "text");
                let mut state = m.write().await;
                let len = num(&tail, "version", 0) as usize;
                let start = if state.log_file == file && len >= state.log_offset {
                    full.len().saturating_sub(len - state.log_offset)
                } else {
                    0
                };
                let raw = full.get(start..).unwrap_or(full);
                let combined = format!("{}{}", state.log_partial, raw);
                let mut lines = combined.split('\n').collect::<Vec<_>>();
                state.log_partial = lines.pop().unwrap_or("").into();
                for line in lines {
                    state.log(line)
                }
                state.log_offset = len;
                state.log_file = file.into();
                state.snapshot["sourceLog"] = json!(!file.is_empty());
            }
            {
                let mut s = m.write().await;
                if config::now().saturating_sub(num(&s.snapshot, "lastSlotsAt", 0)) > 5000 {
                    s.snapshot["slotsFresh"] = json!(false);
                    s.snapshot["current"] = Value::Null;
                }
                if tick % 7 == 0 {
                    let _ = config::write(app.data.join("monitor/statistics.json"), &s.snapshot);
                }
                // Clean up old tasks every 100 ticks (~75 seconds)
                if tick % 100 == 0 {
                    let now = config::now();
                    s.cleanup_old_tasks(now);
                }
            }
        }
        let _ = config::write(
            app.data.join("monitor/statistics.json"),
            &m.read().await.snapshot,
        );
    });
    monitor
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn rates_use_elapsed_time_and_ignore_idle() {
        let mut m = Monitor::new(json!({}));
        let slot = |n, busy| json!([{"id":0,"id_task":5,"is_processing":busy,"n_ctx":4096,"n_prompt_tokens":512,"next_token":{"n_decoded":n}}]);
        m.slots(&slot(1, true), 1000);
        m.slots(&slot(31, true), 4000);
        assert_eq!(m.snapshot["current"], 10.0);
        m.slots(&slot(31, false), 5000);
        assert!(m.snapshot["current"].is_null());
        assert_eq!(m.snapshot["minimum"], 10.0);
    }
    #[test]
    fn prefill_progress_survives_slot_refresh() {
        let mut m = Monitor::new(json!({}));
        m.log("slot print_timing: id 0 | task 5 | prompt processing, n_tokens = 2048, progress = 0.13, t = 150 s / 13.4 tokens per second");
        m.slots(&json!([{"id":0,"id_task":5,"is_processing":true,"n_ctx":32768,"n_prompt_tokens_processed":100,"next_token":{"n_decoded":0}}]),1000);
        assert_eq!(m.snapshot["slots"][0]["input"], 2048);
        assert_eq!(m.snapshot["slots"][0]["prefill"], 13.4);
        assert_eq!(m.snapshot["slots"][0]["progress"], 0.13);
    }
    #[test]
    fn metrics_cover_all_clients() {
        let mut m = Monitor::new(json!({}));
        m.metrics(
            "llamacpp:tokens_predicted_total 10\nllamacpp:tokens_predicted_seconds_total 1",
            "1",
        );
        m.metrics(
            "llamacpp:tokens_predicted_total 30\nllamacpp:tokens_predicted_seconds_total 2",
            "1",
        );
        assert_eq!(m.snapshot["lastAverage"], 20.0);
        assert_eq!(m.snapshot["usage"]["scope"], "all-server-clients");
    }
}
