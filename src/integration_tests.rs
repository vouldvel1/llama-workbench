use crate::{app::App, config, download, process, tune, web};
use serde_json::{Value, json};
use std::{path::PathBuf, sync::Arc};
use tokio_util::sync::CancellationToken;
struct Sandbox(PathBuf);
impl Sandbox {
    fn new() -> Self {
        let p = std::env::temp_dir().join(format!(
            "llama-workbench-rust-test-{}",
            uuid::Uuid::new_v4()
        ));
        std::fs::create_dir_all(&p).unwrap();
        Self(p)
    }
}
impl Drop for Sandbox {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}
async fn fixture(home: &Sandbox) -> Value {
    let binary = home.0.join(if cfg!(windows) {
        "fixture.exe"
    } else {
        "fixture"
    });
    let status = process::command("rustc")
        .arg(concat!(
            env!("CARGO_MANIFEST_DIR"),
            "/tests/fixtures/llama.rs"
        ))
        .args(["-o", &binary.to_string_lossy()])
        .status()
        .await
        .unwrap();
    assert!(status.success());
    let model = home.0.join("fixture.gguf");
    std::fs::write(&model, b"GGUF fixture").unwrap();
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let port = listener.local_addr().unwrap().port();
    drop(listener);
    let mut cfg = config::defaults(&home.0);
    cfg["server"] = json!(binary);
    cfg["model"] = json!(model);
    cfg["port"] = json!(port);
    cfg["context"] = json!(32768);
    cfg["launch"] = json!({"gpuLayers":27,"kvK":"q8_0","kvV":"q4_0","extraArgs":["--temp","0.2"]});
    cfg
}
#[tokio::test]
async fn launch_preview_uses_server_plan_without_saving_or_starting() {
    let home = Sandbox::new();
    let app = Arc::new(App::new(home.0.clone()).unwrap());
    let model = home.0.join("main.gguf");
    let draft = home.0.join("DFlash.gguf");
    std::fs::write(&model, b"fixture").unwrap();
    std::fs::write(&draft, b"fixture").unwrap();
    let mut cfg = config::defaults(&home.0);
    cfg["server"] = json!("not-started.exe");
    cfg["model"] = json!(model);
    cfg["serverMode"] = json!("router");
    cfg["routerDir"] = json!(home.0);
    cfg["routerEntries"] =
        json!([{"alias":"main","model":model,"draft":draft,"specType":"draft-dflash"}]);
    cfg["launch"] = json!({"argsOverride":["-m",model,"--spec-type","none","--custom-option","preserved","--port","8080"]});
    let preview = app.post("preview-config", cfg).await.unwrap();
    let args = preview["args"].as_array().unwrap();
    assert!(args.contains(&json!("--models-preset")));
    assert!(args.contains(&json!("--custom-option")));
    assert!(!args.contains(&json!("--spec-type")));
    assert_eq!(preview["instances"][0]["specType"], "draft-dflash");
    assert!(app.jobs.lock().await.is_empty());
    assert!(!app.data.join("settings.json").exists());
    assert!(!app.data.join("runtime/router-presets.ini").exists());
}
#[tokio::test]
async fn explicit_file_roles_persist_reset_and_expire_when_file_is_replaced() {
    let home = Sandbox::new();
    let app = Arc::new(App::new(home.0.clone()).unwrap());
    let file = home.0.join("DFlash.gguf");
    std::fs::write(&file, b"GGUF bad metadata").unwrap();
    assert_eq!(app.file_info(&file)["role"], "draft");
    assert!(
        app.post("select-model", json!({"file":file}))
            .await
            .is_err()
    );
    app.post("file-role", json!({"file":file,"role":"model"}))
        .await
        .unwrap();
    assert_eq!(
        App::new(home.0.clone()).unwrap().file_info(&file)["roleSource"],
        "user"
    );
    app.post("select-model", json!({"file":file}))
        .await
        .unwrap();
    app.post("file-role", json!({"file":file,"role":"auto"}))
        .await
        .unwrap();
    assert_eq!(app.file_info(&file)["role"], "draft");
    app.post("file-role", json!({"file":file,"role":"model"}))
        .await
        .unwrap();
    std::fs::write(&file, b"GGUF replacement with a different length").unwrap();
    assert_eq!(app.file_info(&file)["role"], "draft");
    assert_eq!(app.file_info(&file)["roleSource"], "filename");
}
#[tokio::test]
async fn router_profile_survives_save_edit_select_and_reload() {
    let home = Sandbox::new();
    let mut cfg = fixture(&home).await;
    cfg["serverMode"] = json!("router");
    cfg["routerDir"] = json!(home.0);
    cfg["routerMax"] = json!(2);
    cfg["routerEntries"] = json!([{"alias":"vision-code","model":cfg["model"],"draft":cfg["model"],"mmproj":cfg["model"],"lora":["/models/one.gguf","/models/two.gguf"],"control":["/models/vector.gguf"],"specType":"draft-dflash","draftMax":5,"draftGpuLayers":99}]);
    let app = Arc::new(App::new(home.0.clone()).unwrap());
    app.save_settings(&cfg).unwrap();
    let p = app
        .save_profile(&json!({"name":"Router","cfg":cfg,"select":true}))
        .await
        .unwrap();
    for key in ["serverMode", "routerDir", "routerMax"] {
        assert_eq!(p["cfg"][key], cfg[key]);
    }
    cfg["routerMax"] = json!(4);
    app.save_profile(&json!({"id":p["id"],"name":"Router","cfg":cfg,"select":true}))
        .await
        .unwrap();
    app.post("profile-select", json!({"id":p["id"]}))
        .await
        .unwrap();
    let reloaded = App::new(home.0.clone()).unwrap().settings().unwrap();
    assert_eq!(reloaded["serverMode"], "router");
    assert_eq!(
        std::fs::canonicalize(reloaded["routerDir"].as_str().unwrap()).unwrap(),
        std::fs::canonicalize(cfg["routerDir"].as_str().unwrap()).unwrap()
    );
    assert_eq!(reloaded["routerMax"], 4);
    assert_eq!(reloaded["routerEntries"], cfg["routerEntries"]);
    assert_eq!(app.profiles().as_array().unwrap().len(), 1);
}
#[tokio::test]
async fn profile_roundtrip_history_conflict_and_portable_paths() {
    let home = Sandbox::new();
    let app = Arc::new(App::new(home.0.clone()).unwrap());
    let mut cfg = config::defaults(&home.0);
    cfg["server"] = json!(home.0.join("llama-server"));
    cfg["model"] = json!(home.0.join("m.gguf"));
    cfg["launch"] = json!({"kvK":"q8_0","kvV":"q4_0","gpuLayers":27,"extraArgs":["--temp","0.2"]});
    let saved = app
        .save_profile(&json!({"name":"Рабочий","cfg":cfg,"select":true}))
        .await
        .unwrap();
    let mut changed = cfg.clone();
    changed["threads"] = json!(3);
    let updated=app.save_profile(&json!({"id":saved["id"],"name":"Рабочий","cfg":changed,"expectedUpdatedAt":saved["updatedAt"]})).await.unwrap();
    assert_eq!(app.settings().unwrap()["threads"], 3);
    assert_eq!(app.profiles().as_array().unwrap().len(), 1);
    assert_eq!(updated["id"], saved["id"]);
    assert!(
        app.save_profile(
            &json!({"id":saved["id"],"name":"Old","cfg":cfg,"expectedUpdatedAt":saved["updatedAt"]})
        )
        .await
        .is_err()
    );
    app.post("profile-undo", json!({"id":saved["id"]}))
        .await
        .unwrap();
    assert_eq!(app.settings().unwrap()["launch"], cfg["launch"]);
    assert_ne!(updated["updatedAt"], saved["updatedAt"]);
    let disk = config::read(app.data.join("custom-profiles.json")).unwrap();
    assert!(
        disk[0]["cfg"]["model"]
            .as_str()
            .unwrap()
            .starts_with("$WORKBENCH_HOME")
    );
}
#[tokio::test]
async fn editing_selected_model_and_config_keeps_the_profile_identity() {
    let home = Sandbox::new();
    let app = Arc::new(App::new(home.0.clone()).unwrap());
    let mut cfg = config::defaults(&home.0);
    cfg["server"] = json!("llama-server");
    cfg["model"] = json!("old.gguf");
    let saved = app
        .save_profile(&json!({"name":"Мой профиль","cfg":cfg,"select":true}))
        .await
        .unwrap();
    let model = home.0.join("new.gguf");
    std::fs::write(&model, b"GGUF fixture").unwrap();
    app.post("select-model", json!({"file":model}))
        .await
        .unwrap();
    assert_eq!(app.settings().unwrap()["selectedProfileId"], saved["id"]);
    let mut changed = app.settings().unwrap();
    changed["threads"] = json!(3);
    let updated = app
        .post("save-config", json!({"name":"Мой профиль","cfg":changed}))
        .await
        .unwrap();
    assert_eq!(updated["id"], saved["id"]);
    assert_eq!(app.profiles().as_array().unwrap().len(), 1);
    assert_eq!(app.settings().unwrap()["threads"], 3);
}
#[tokio::test]
async fn llama_install_always_builds_locally_from_curated_sources() {
    let home = Sandbox::new();
    let app = App::new(home.0.clone()).unwrap();
    for (source, owner) in [("upstream", "ggml-org"), ("prism", "PrismML-Eng")] {
        let plan = crate::install::prepare(&app, &json!({"target":"llama","backend":"cpu","source":source,"method":"prebuilt","repository":"https://example.com/arbitrary.git"})).await.unwrap();
        assert_eq!(plan["method"], "source");
        assert_eq!(
            plan["build"]["repository"],
            format!("https://github.com/{owner}/llama.cpp.git")
        );
        assert!(plan["files"].as_array().unwrap().is_empty());
        assert!(plan["assets"].is_null());
    }
    assert!(
        crate::install::prepare(
            &app,
            &json!({"target":"llama","backend":"cpu","source":"custom"})
        )
        .await
        .is_err()
    );
}
#[tokio::test]
async fn download_connections_accept_values_above_sixteen() {
    let home = Sandbox::new();
    let app = Arc::new(App::new(home.0.clone()).unwrap());
    app.jobs
        .lock()
        .await
        .push(json!({"id":123,"kind":"download","status":"running"}));
    app.post("download-connections", json!({"id":123,"connections":128}))
        .await
        .unwrap();
    assert_eq!(app.jobs.lock().await[0]["connectionLimit"], 128);
    assert!(
        app.post("download-connections", json!({"id":123,"connections":0}))
            .await
            .is_err()
    );
}
#[tokio::test]
async fn native_process_ownership_busy_guard_and_restart() {
    let home = Sandbox::new();
    let cfg = fixture(&home).await;
    let app = Arc::new(App::new(home.0.clone()).unwrap());
    app.save_settings(&cfg).unwrap();
    let state = process::start(&app, &cfg, &CancellationToken::new())
        .await
        .unwrap();
    assert_eq!(
        process::owned(&app).unwrap()["process_id"],
        state["process_id"]
    );
    std::fs::write(format!("{}.busy", config::text(&cfg, "model")), b"1").unwrap();
    assert!(
        app.post("stop", json!({}))
            .await
            .unwrap_err()
            .to_string()
            .starts_with("ACTIVE_REQUEST")
    );
    assert!(process::owned(&app).is_some());
    assert_eq!(process::activity(&app).await["status"], "busy");
    process::stop(&app).await.unwrap();
    assert!(process::owned(&app).is_none());
}
#[tokio::test]
async fn autotune_uses_server_requests_restores_constraints_and_starts_winner() {
    let home = Sandbox::new();
    let cfg = fixture(&home).await;
    let app = Arc::new(App::new(home.0.clone()).unwrap());
    app.save_settings(&cfg).unwrap();
    let job = app
        .post(
            "autotune",
            json!({"memorySearch":false,"goal":"balanced","qualityPolicy":"preserve"}),
        )
        .await
        .unwrap();
    let completed = tokio::time::timeout(std::time::Duration::from_secs(45), async {
        loop {
            let item = app
                .jobs
                .lock()
                .await
                .iter()
                .find(|j| j["id"] == job["job"])
                .cloned()
                .unwrap();
            if item["status"] != "running" {
                break item;
            }
            tokio::time::sleep(std::time::Duration::from_millis(25)).await;
        }
    })
    .await
    .expect("autotune job must finish without holding config_lock while saving");
    assert_eq!(completed["status"], "done", "{completed}");
    let result = completed["result"].clone();
    let selected = app.settings().unwrap();
    assert_eq!(selected["context"], 32768);
    assert_eq!(selected["launch"]["gpuLayers"], 27);
    assert_eq!(selected["launch"]["kvK"], "q8_0");
    assert_eq!(selected["launch"]["kvV"], "q4_0");
    assert_eq!(result["name"], "Исходные параметры");
    assert!(
        result["trials"]
            .as_array()
            .unwrap()
            .iter()
            .all(|t| t["ok"] == true)
    );
    assert!(process::owned(&app).is_some());
    process::stop(&app).await.unwrap();
}
#[tokio::test]
async fn benchmark_compares_profiles_and_restores_server_without_editing_settings() {
    let home = Sandbox::new();
    let cfg = fixture(&home).await;
    let app = Arc::new(App::new(home.0.clone()).unwrap());
    let a = app
        .save_profile(&json!({"name":"First","cfg":cfg,"select":true}))
        .await
        .unwrap();
    let other = config::change(&cfg, &json!({"batch":1024})).unwrap();
    let b = app
        .save_profile(&json!({"name":"Second","cfg":other,"select":false}))
        .await
        .unwrap();
    let before = app.settings().unwrap();
    let profiles = app.profiles();
    process::start(&app, &before, &CancellationToken::new())
        .await
        .unwrap();
    let result = crate::benchmark::run(
        &app,
        &json!({"profileIds":[a["id"],b["id"]],"prompts":[512],"output":64,"repeats":2}),
        7,
        &CancellationToken::new(),
    )
    .await
    .unwrap();
    assert_eq!(result["status"], "done");
    assert_eq!(result["rows"].as_array().unwrap().len(), 2);
    assert_eq!(result["rows"][0]["samples"].as_array().unwrap().len(), 2);
    assert_eq!(result["rows"][1]["generation"]["mean"], 20.0);
    assert_eq!(app.settings().unwrap(), before);
    assert_eq!(app.profiles(), profiles);
    assert!(process::owned(&app).is_some());
    assert!(app.data.join("benchmarks/7.csv").is_file());
    assert_eq!(crate::benchmark::history(&app)[0]["id"], 7);
    process::stop(&app).await.unwrap();
    let cancelled = CancellationToken::new();
    cancelled.cancel();
    assert!(
        crate::benchmark::run(
            &app,
            &json!({"prompts":[512],"output":64,"repeats":2}),
            8,
            &cancelled
        )
        .await
        .is_err()
    );
    assert!(process::owned(&app).is_none());
    assert_eq!(
        config::read(app.data.join("benchmarks/8.json")).unwrap()["status"],
        "cancelled"
    );
}
#[tokio::test]
async fn benchmark_rejects_bad_samples_and_invalid_workloads() {
    let home = Sandbox::new();
    let cfg = fixture(&home).await;
    let app = Arc::new(App::new(home.0.clone()).unwrap());
    app.save_settings(&cfg).unwrap();
    let report = crate::benchmark::run(
        &app,
        &json!({"prompts":[256],"output":64,"repeats":2}),
        9,
        &CancellationToken::new(),
    )
    .await
    .unwrap();
    assert_eq!(report["status"], "partial");
    assert_eq!(report["rows"][0]["ok"], false);
    assert!(report["rows"][0]["prefill"].is_null());
    assert!(process::owned(&app).is_none());
    assert!(
        crate::benchmark::run(
            &app,
            &json!({"prompts":[32768],"output":64,"repeats":2}),
            10,
            &CancellationToken::new()
        )
        .await
        .is_err()
    );
    assert!(!app.data.join("benchmarks/10.json").exists());
}
#[tokio::test]
async fn benchmark_one_repeat_and_preflight_validation() {
    let home = Sandbox::new();
    let cfg = fixture(&home).await;
    let app = Arc::new(App::new(home.0.clone()).unwrap());
    app.save_settings(&cfg).unwrap();
    let error = app
        .post("benchmark", json!({"output":0,"repeats":1}))
        .await
        .unwrap_err();
    assert!(error.to_string().contains("Токены вывода"));
    assert!(app.jobs.lock().await.is_empty());
    let error = app
        .post("benchmark", json!({"output":64,"repeats":0}))
        .await
        .unwrap_err();
    assert!(error.to_string().contains("Повторы"));
    assert!(app.jobs.lock().await.is_empty());
    assert!(crate::benchmark::validate(&app, &json!({"output":5000,"repeats":1})).is_ok());
    let report = crate::benchmark::run(
        &app,
        &json!({"prompts":[512],"output":64,"repeats":1}),
        11,
        &CancellationToken::new(),
    )
    .await
    .unwrap();
    assert_eq!(report["status"], "done");
    assert_eq!(report["rows"][0]["samples"].as_array().unwrap().len(), 1);
    assert!(report["rows"][0]["generation"].is_null());
    assert_eq!(report["rows"][0]["first"]["predicted_per_second"], 20);
    assert!(process::owned(&app).is_none());
}
#[tokio::test]
async fn cancelled_autotune_restores_running_server_without_selecting_profile() {
    let home = Sandbox::new();
    let cfg = fixture(&home).await;
    let app = Arc::new(App::new(home.0.clone()).unwrap());
    app.save_settings(&cfg).unwrap();
    process::start(&app, &cfg, &CancellationToken::new())
        .await
        .unwrap();
    let original_pid = process::owned(&app).unwrap()["process_id"].clone();
    let cancelled = CancellationToken::new();
    cancelled.cancel();
    assert!(
        tune::run(&app, &json!({"memorySearch":false}), 2, &cancelled)
            .await
            .is_err()
    );
    assert_eq!(process::owned(&app).unwrap()["process_id"], original_pid);
    assert_eq!(app.settings().unwrap(), cfg);
    process::stop(&app).await.unwrap();
}
#[tokio::test]
async fn web_api_and_console_share_profiles_and_enforce_origin() {
    let home = Sandbox::new();
    let app = Arc::new(App::new(home.0.clone()).unwrap());
    let app_for_web = app.clone();
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let port = listener.local_addr().unwrap().port();
    drop(listener);
    let server = tokio::spawn(async move {
        web::serve(app_for_web, "127.0.0.1".into(), port)
            .await
            .unwrap()
    });
    let http = reqwest::Client::new();
    let base = format!("http://127.0.0.1:{port}");
    for _ in 0..50 {
        if http.get(format!("{base}/api/status")).send().await.is_ok() {
            break;
        }
        tokio::time::sleep(std::time::Duration::from_millis(20)).await;
    }
    assert!(http.get(&base).send().await.unwrap().status().is_success());
    assert_eq!(
        http.post(format!("{base}/api/workbench/initialise"))
            .header("Origin", "https://evil.example")
            .json(&json!({}))
            .send()
            .await
            .unwrap()
            .status(),
        reqwest::StatusCode::FORBIDDEN
    );
    let cli = Arc::new(App::new(home.0.clone()).unwrap());
    let cfg = json!({"server":"fake","model":"m.gguf","port":8080,"context":16384,"threads":4,"backend":"auto","profile":"universal","modelDirs":[]});
    cli.post(
        "profile-save",
        json!({"name":"Через терминал","cfg":cfg,"select":true}),
    )
    .await
    .unwrap();
    let state: Value = http
        .get(format!("{base}/api/workbench/state"))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(state["profiles"][0]["name"], "Через терминал");
    assert_eq!(state["runtime"], "rust");
    app.shutdown.cancel();
    tokio::time::timeout(std::time::Duration::from_secs(3), server)
        .await
        .unwrap()
        .unwrap();
}
#[tokio::test]
async fn range_download_is_exact_and_bad_hash_is_never_published() {
    use axum::{
        Router,
        http::{HeaderMap, StatusCode},
        response::IntoResponse,
        routing::get,
    };
    let data = Arc::new(
        (0..(17 * 1024 * 1024))
            .map(|n| (n % 251) as u8)
            .collect::<Vec<_>>(),
    );
    let fixture = data.clone();
    let route = get(move |headers: HeaderMap| {
        let data = fixture.clone();
        async move {
            let header = headers.get("range").unwrap().to_str().unwrap();
            let (a, b) = header
                .strip_prefix("bytes=")
                .unwrap()
                .split_once('-')
                .unwrap();
            let a = a.parse::<usize>().unwrap();
            let b = b.parse::<usize>().unwrap();
            (
                StatusCode::PARTIAL_CONTENT,
                [
                    ("content-range", format!("bytes {a}-{b}/{}", data.len())),
                    ("etag", "\"test-v1\"".into()),
                ],
                data[a..=b].to_vec(),
            )
                .into_response()
        }
    });
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let port = listener.local_addr().unwrap().port();
    let redirects = Arc::new(std::sync::atomic::AtomicUsize::new(0));
    let counter = redirects.clone();
    let server = tokio::spawn(async move {
        let source = get(move || {
            let counter = counter.clone();
            async move {
                counter.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
                axum::response::Redirect::temporary("/cdn")
            }
        });
        axum::serve(
            listener,
            Router::new().route("/file", source).route("/cdn", route),
        )
        .await
        .unwrap()
    });
    let home = Sandbox::new();
    let app = Arc::new(App::new(home.0.clone()).unwrap());
    let dest = home.0.join("model.gguf");
    use sha2::{Digest, Sha256};
    let hash = format!("{:x}", Sha256::digest(&*data));
    download::fetch(
        &app,
        &format!("http://127.0.0.1:{port}/file"),
        &dest,
        data.len() as u64,
        &hash,
        0,
        &CancellationToken::new(),
    )
    .await
    .unwrap();
    assert_eq!(std::fs::read(&dest).unwrap(), *data);
    assert_eq!(
        redirects.load(std::sync::atomic::Ordering::Relaxed),
        3,
        "Each range must refresh the source redirect"
    );
    let bad = home.0.join("bad.gguf");
    assert!(
        download::fetch(
            &app,
            &format!("http://127.0.0.1:{port}/file"),
            &bad,
            data.len() as u64,
            &"0".repeat(64),
            0,
            &CancellationToken::new()
        )
        .await
        .is_err()
    );
    assert!(!bad.exists());
    server.abort();
}

#[tokio::test]
async fn update_replaces_only_program_files_and_retains_backups_and_data() {
    let sandbox = Sandbox::new();
    let home = &sandbox.0;
    let staged = home.join(".updates/test/extracted");
    std::fs::create_dir_all(&staged).unwrap();
    let mut files = crate::distribution::FILES
        .iter()
        .map(|s| s.to_string())
        .collect::<Vec<_>>();
    files.push(crate::install::executable("llama-workbench"));
    for name in &files {
        for (root, bytes) in [
            (home.as_path(), b"old".as_slice()),
            (staged.as_path(), b"new".as_slice()),
        ] {
            let f = root.join(name);
            std::fs::create_dir_all(f.parent().unwrap()).unwrap();
            std::fs::write(f, bytes).unwrap();
        }
    }
    let data = home.join("llama-manager/data/settings.json");
    config::write(&data, &json!({"model":"my-model.gguf","context":32768})).unwrap();
    std::fs::create_dir_all(home.join("models")).unwrap();
    std::fs::write(home.join("models/keep.gguf"), b"weights").unwrap();
    let manifest = home.join(".updates/test/apply.json");
    config::write(&manifest,&json!({"home":home,"source":staged.join(crate::install::executable("llama-workbench")),"pid":0,"site":false})).unwrap();
    crate::install::apply_update(&manifest).await.unwrap();
    assert_eq!(
        std::fs::read(home.join(crate::install::executable("llama-workbench"))).unwrap(),
        b"new"
    );
    assert_eq!(config::read(data).unwrap()["context"], 32768);
    assert_eq!(
        std::fs::read(home.join("models/keep.gguf")).unwrap(),
        b"weights"
    );
    assert!(
        std::fs::read_dir(home.join(".backups"))
            .unwrap()
            .next()
            .is_some()
    );
}
#[tokio::test]
async fn updater_replaces_a_binary_still_mapped_by_an_old_console() {
    let sandbox = Sandbox::new();
    let home = &sandbox.0;
    let fixture_cfg = fixture(&sandbox).await;
    let binary = home.join(crate::install::executable("llama-workbench"));
    std::fs::copy(config::text(&fixture_cfg, "server"), &binary).unwrap();
    let mut attempt = 0;
    let mut child = loop {
        let result = process::command(&binary)
            .args(["--port", &fixture_cfg["port"].to_string()])
            .stdin(std::process::Stdio::null())
            .stdout(std::process::Stdio::null())
            .stderr(std::process::Stdio::null())
            .spawn();
        match result {
            Ok(child) => break child,
            // Parallel test forks can briefly inherit the copy's write handle
            // before exec closes it. Retry only this transient OS error.
            Err(error)
                if error.kind() == std::io::ErrorKind::ExecutableFileBusy && attempt < 20 =>
            {
                attempt += 1;
                tokio::time::sleep(std::time::Duration::from_millis(25)).await;
            }
            Err(error) => panic!("Cannot start mapped-binary fixture: {error}"),
        }
    };
    let staged = home.join(".updates/mapped/extracted");
    let mut files = crate::distribution::FILES
        .iter()
        .map(|s| s.to_string())
        .collect::<Vec<_>>();
    files.push(crate::install::executable("llama-workbench"));
    for name in files {
        let target = staged.join(&name);
        std::fs::create_dir_all(target.parent().unwrap()).unwrap();
        std::fs::write(target, b"replacement").unwrap();
    }
    let manifest = home.join(".updates/mapped/apply.json");
    config::write(&manifest,&json!({"home":home,"source":staged.join(crate::install::executable("llama-workbench")),"pid":0,"site":false,"version":"v9.0.0","id":1})).unwrap();
    let result = crate::install::apply_update(&manifest).await;
    let _ = child.kill().await;
    let _ = child.wait().await;
    result.unwrap();
    assert_eq!(std::fs::read(binary).unwrap(), b"replacement");
    assert_eq!(
        config::read(home.join("llama-manager/data/update-state.json")).unwrap()["version"],
        "v9.0.0"
    );
}
#[tokio::test]
async fn updater_failures_are_reported_instead_of_remaining_running() {
    let sandbox = Sandbox::new();
    let home = &sandbox.0;
    let staged = home.join(".updates/bad/extracted");
    std::fs::create_dir_all(&staged).unwrap();
    let binary = staged.join(crate::install::executable("llama-workbench"));
    std::fs::write(&binary, b"new").unwrap();
    let manifest = home.join(".updates/bad/apply.json");
    config::write(
        &manifest,
        &json!({"home":home,"source":binary,"pid":0,"site":false}),
    )
    .unwrap();
    assert!(crate::install::apply_update(&manifest).await.is_err());
    let state = config::read(home.join("llama-manager/data/update-state.json")).unwrap();
    assert_eq!(state["status"], "error");
    assert!(state["error"].as_str().unwrap().contains("отсутствует"));
}

#[tokio::test]
async fn model_names_and_paths_are_strings_in_the_web_contract() {
    let home = Sandbox::new();
    let app = Arc::new(App::new(home.0.clone()).unwrap());
    let mut cfg = config::defaults(&home.0);
    cfg["server"] = json!("fake");
    cfg["modelDirs"] = json!([home.0]);
    std::fs::write(home.0.join("тест.gguf"), b"GGUF bad metadata").unwrap();
    app.save_settings(&cfg).unwrap();
    let list = app.get("models", &Default::default()).await.unwrap();
    assert_eq!(list["local"][0]["name"], "тест.gguf");
    assert!(list["local"][0]["file"].is_string());
    assert_eq!(list["catalog"]["models"].as_array().unwrap().len(), 313);
}
