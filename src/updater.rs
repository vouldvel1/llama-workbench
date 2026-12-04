use anyhow::{Context, Result, bail};
use reqwest::{Client, Response, StatusCode};
use serde_json::{Value, json};
use std::time::Duration;

const REPO: &str = "vouldvel1/llama-workbench";
const ASSETS: [&str; 3] = [
    "llama-workbench-windows-x86_64.zip",
    "llama-workbench-linux-x86_64.tar.gz",
    "llama-workbench-linux-aarch64.tar.gz",
];

fn valid_digest(digest: &str) -> bool {
    digest.len() == 64 && digest.bytes().all(|c| c.is_ascii_hexdigit())
}

struct Endpoints {
    api: String,
    web: String,
    raw: String,
}

pub fn stable_version(value: &str) -> Option<[u64; 3]> {
    let parts = value.trim_start_matches('v').split('.').collect::<Vec<_>>();
    if parts.len() != 3
        || parts
            .iter()
            .any(|p| p.is_empty() || !p.bytes().all(|c| c.is_ascii_digit()))
    {
        return None;
    }
    Some([
        parts[0].parse().ok()?,
        parts[1].parse().ok()?,
        parts[2].parse().ok()?,
    ])
}

async fn request(client: &Client, url: &str, retries: usize) -> Result<Response> {
    for attempt in 0..=retries {
        let result = client
            .get(url)
            .timeout(Duration::from_secs(15))
            .send()
            .await
            .and_then(Response::error_for_status);
        match result {
            Ok(response) => return Ok(response),
            Err(error) => {
                let transient = error.is_connect()
                    || error.is_timeout()
                    || error
                        .status()
                        .is_some_and(|s| s.is_server_error() || s == StatusCode::TOO_MANY_REQUESTS);
                if attempt == retries || !transient {
                    return Err(error.into());
                }
                tokio::time::sleep(Duration::from_millis(400)).await;
            }
        }
    }
    unreachable!()
}

fn checksum_assets(sums: &str, base: &str) -> Result<Vec<Value>> {
    let mut assets = vec![];
    for line in sums.lines().filter(|s| !s.trim().is_empty()) {
        let fields = line.split_whitespace().collect::<Vec<_>>();
        if fields.len() != 2 {
            bail!("Некорректный файл SHA256SUMS")
        }
        let name = fields[1].trim_start_matches('*');
        if !ASSETS.contains(&name) {
            continue;
        }
        let digest = fields[0];
        if !valid_digest(digest) || assets.iter().any(|a: &Value| a["name"] == name) {
            bail!("Некорректная или повторная SHA-256 для {name}")
        }
        assets.push(json!({"name":name,"size":0,"digest":format!("sha256:{digest}"),"browser_download_url":format!("{base}/{name}")}));
    }
    if assets.is_empty() {
        bail!("В SHA256SUMS нет файлов Workbench")
    }
    Ok(assets)
}

async fn web_release(client: &Client, endpoints: &Endpoints, version: &str) -> Result<Value> {
    let tag = if version.is_empty() {
        let response = request(client, &format!("{}/releases/latest", endpoints.web), 1).await?;
        let expected = reqwest::Url::parse(&format!("{}/releases/tag/", endpoints.web))?;
        let actual = response.url();
        if actual.origin() != expected.origin() {
            bail!("Неожиданный адрес страницы выпуска")
        }
        actual
            .path()
            .strip_prefix(expected.path())
            .context("Не удалось определить версию выпуска")?
            .to_owned()
    } else {
        format!("v{}", version.trim_start_matches('v'))
    };
    if stable_version(&tag).is_none() {
        bail!("Не удалось определить стабильную версию выпуска")
    }
    let base = format!("{}/releases/download/{tag}", endpoints.web);
    let sums = request(client, &format!("{base}/SHA256SUMS"), 1)
        .await?
        .text()
        .await?;
    let assets = checksum_assets(&sums, &base)?;
    // Release notes are optional; archive verification must never depend on them.
    let notes = async {
        let response = client
            .get(format!("{}/{tag}/CHANGELOG.md", endpoints.raw))
            .timeout(Duration::from_secs(8))
            .send()
            .await?
            .error_for_status()?;
        crate::release_notes::extract(&response.text().await?, &tag)
    }
    .await
    .unwrap_or_else(|_| "Описание изменений доступно на странице выпуска.".into());
    Ok(
        json!({"tag_name":tag,"html_url":format!("{}/releases/tag/{tag}",endpoints.web),"body":notes,"published_at":null,"assets":assets,"source":"github-web"}),
    )
}

async fn resolve(client: &Client, endpoints: &Endpoints, version: &str) -> Result<Value> {
    if !version.is_empty() && stable_version(version).is_none() {
        bail!("Неверная версия: ожидается номер вида 3.0.11")
    }
    let route = if version.is_empty() {
        "latest".to_owned()
    } else {
        format!("tags/v{}", version.trim_start_matches('v'))
    };
    let api = async {
        let release: Value = request(client, &format!("{}/releases/{route}", endpoints.api), 0)
            .await?
            .json()
            .await?;
        if stable_version(release["tag_name"].as_str().unwrap_or("")).is_none()
            || release["draft"] == true
            || release["prerelease"] == true
            || !release["assets"].as_array().is_some_and(|assets| {
                let expected = assets
                    .iter()
                    .filter(|a| ASSETS.contains(&a["name"].as_str().unwrap_or("")))
                    .collect::<Vec<_>>();
                !expected.is_empty()
                    && expected.iter().all(|a| {
                        a["digest"]
                            .as_str()
                            .and_then(|s| s.strip_prefix("sha256:"))
                            .is_some_and(valid_digest)
                    })
            })
        {
            bail!("GitHub API не вернул проверяемый стабильный выпуск")
        }
        Ok::<Value, anyhow::Error>(release)
    }
    .await;
    match api {
        Ok(release) => Ok(release),
        Err(api_error) => web_release(client, endpoints, version).await.map_err(|web_error| {
            anyhow::anyhow!("Не удалось получить обновление с GitHub. Основной и резервный способы недоступны. Проверь подключение и повтори позже.\nAPI: {api_error}\nСтраница выпуска: {web_error}")
        }),
    }
}

pub async fn release(client: &Client, version: &str) -> Result<Value> {
    resolve(
        client,
        &Endpoints {
            api: format!("https://api.github.com/repos/{REPO}"),
            web: format!("https://github.com/{REPO}"),
            raw: format!("https://raw.githubusercontent.com/{REPO}"),
        },
        version,
    )
    .await
}

#[cfg(test)]
mod tests {
    use super::*;
    use axum::{Router, http::StatusCode as HttpStatus, response::Redirect, routing::get};

    async fn fixture(sums: &'static str) -> (String, tokio::task::JoinHandle<()>) {
        let router = Router::new()
            .route(
                "/api/releases/latest",
                get(|| async { HttpStatus::FORBIDDEN }),
            )
            .route(
                "/web/releases/latest",
                get(|| async { Redirect::temporary("/web/releases/tag/v3.0.11") }),
            )
            .route("/web/releases/tag/v3.0.11", get(|| async { "Release" }))
            .route(
                "/web/releases/download/v3.0.11/SHA256SUMS",
                get(move || async move { sums }),
            )
            .route(
                "/raw/v3.0.11/CHANGELOG.md",
                get(|| async { "## 3.0.11\n\n- Fixed updates.\n\n## 3.0.10\nOld notes" }),
            );
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let base = format!("http://{}", listener.local_addr().unwrap());
        let task = tokio::spawn(async move {
            axum::serve(listener, router).await.unwrap();
        });
        (base, task)
    }

    #[tokio::test]
    async fn api_rate_limit_uses_pinned_web_release_and_checksums() {
        let (base,task)=fixture("aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa  llama-workbench-windows-x86_64.zip\n").await;
        let endpoints = Endpoints {
            api: format!("{base}/api"),
            web: format!("{base}/web"),
            raw: format!("{base}/raw"),
        };
        let r = resolve(&Client::new(), &endpoints, "").await.unwrap();
        assert_eq!(r["tag_name"], "v3.0.11");
        assert_eq!(r["source"], "github-web");
        assert_eq!(
            r["assets"][0]["digest"],
            format!("sha256:{}", "a".repeat(64))
        );
        assert!(
            r["assets"][0]["browser_download_url"]
                .as_str()
                .unwrap()
                .contains("/download/v3.0.11/")
        );
        assert!(!r["body"].as_str().unwrap().contains("Old notes"));
        let pinned = resolve(&Client::new(), &endpoints, "3.0.11").await.unwrap();
        assert_eq!(pinned["tag_name"], "v3.0.11");
        task.abort();
    }

    #[tokio::test]
    async fn fallback_rejects_missing_or_invalid_checksum() {
        let (base, task) = fixture("bad  llama-workbench-windows-x86_64.zip\n").await;
        let endpoints = Endpoints {
            api: format!("{base}/api"),
            web: format!("{base}/web"),
            raw: format!("{base}/raw"),
        };
        assert!(resolve(&Client::new(), &endpoints, "").await.is_err());
        assert!(checksum_assets("", &base).is_err());
        assert!(!valid_digest(""));
        assert!(stable_version("../3.0.11").is_none());
        assert!(stable_version("3.0.11-beta").is_none());
        task.abort();
    }

    #[tokio::test]
    async fn unreachable_api_still_uses_web_release() {
        let (base,task)=fixture("aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa  llama-workbench-windows-x86_64.zip\n").await;
        let endpoints = Endpoints {
            api: "http://127.0.0.1:0".into(),
            web: format!("{base}/web"),
            raw: format!("{base}/raw"),
        };
        let r = resolve(&Client::new(), &endpoints, "").await.unwrap();
        assert_eq!(r["tag_name"], "v3.0.11");
        task.abort();
    }
}
