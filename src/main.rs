mod app;
mod benchmark;
mod config;
mod distribution;
mod download;
mod gguf;
mod install;
#[cfg(test)]
mod integration_tests;
mod monitor;
mod process;
mod release_notes;
mod router;
mod terminal;
mod tune;
mod updater;
mod web;
use anyhow::Result;
use clap::Parser;
use std::{path::PathBuf, sync::Arc};

#[derive(Parser, Debug)]
#[command(version, about = "Llama Workbench · сайт и терминал без Node.js")]
struct Args {
    /// Папка Workbench: модели, конфиги, сборки и журналы
    #[arg(long, global = true, env = "LLAMA_WORKBENCH_HOME")]
    home: Option<PathBuf>,
    /// Порт сайта
    #[arg(long, default_value_t = 8090, global = true)]
    port: u16,
    /// Адрес сайта
    #[arg(long, default_value = "0.0.0.0", global = true)]
    host: String,
    #[command(subcommand)]
    command: Option<Command>,
}
#[derive(clap::Subcommand, Debug)]
enum Command {
    Web {
        #[arg(long)]
        background: bool,
    },
    Console,
    Start {
        #[arg(long)]
        interrupt: bool,
    },
    Stop {
        #[arg(long)]
        interrupt: bool,
    },
    Restart {
        #[arg(long)]
        interrupt: bool,
    },
    StopSite,
    Status,
    /// Обновить Workbench до последнего стабильного выпуска
    Update {
        /// Проверить доступную версию без установки
        #[arg(long)]
        check: bool,
    },
    Logs {
        #[arg(long)]
        follow: bool,
    },
    /// Любая операция общего API: api profile-save --body profile.json
    Api {
        route: String,
        #[arg(long)]
        body: Option<PathBuf>,
    },
    /// Установка подготовленного обновления отдельным процессом
    #[command(hide = true)]
    ApplyUpdate {
        manifest: PathBuf,
    },
}
#[tokio::main]
async fn main() -> Result<()> {
    let args = Args::parse();
    if let Some(Command::ApplyUpdate { manifest }) = &args.command {
        return install::apply_update(manifest).await;
    }
    let home = config::resolve_home(args.home)?;
    let app = Arc::new(app::App::new(home)?);
    match args.command.unwrap_or(Command::Console) {
        Command::Web { background: true } => process::start_site(&app, &args.host, args.port).await,
        Command::Web { background: false } => web::serve(app, args.host, args.port).await,
        Command::Console => terminal::run(app, args.port).await,
        Command::StopSite => process::stop_site(&app).await,
        Command::Logs { follow } => terminal::logs(&app, follow).await,
        Command::Status => {
            let state = app.get("state", &Default::default()).await?;
            terminal::result(app, state).await
        }
        Command::Update { check } => terminal::update_command(app, check).await,
        Command::Api { route, body } => {
            let result = if let Some(file) = body {
                app.post(&route, serde_json::from_slice(&std::fs::read(file)?)?)
                    .await?
            } else {
                app.get(&route, &Default::default()).await?
            };
            terminal::result(app, result).await
        }
        action => {
            let (route, interrupt) = match action {
                Command::Start { interrupt } => ("start", interrupt),
                Command::Stop { interrupt } => ("stop", interrupt),
                Command::Restart { interrupt } => ("restart", interrupt),
                _ => ("", false),
            };
            let result = app
                .post(route, serde_json::json!({"interrupt":interrupt}))
                .await?;
            terminal::result(app, result).await
        }
    }
}
#[cfg(test)]
mod cli_tests {
    use super::*;
    #[test]
    fn update_command_and_read_only_check_are_supported() {
        assert!(matches!(
            Args::try_parse_from(["llama-workbench", "update"])
                .unwrap()
                .command,
            Some(Command::Update { check: false })
        ));
        assert!(matches!(
            Args::try_parse_from(["llama-workbench", "update", "--check"])
                .unwrap()
                .command,
            Some(Command::Update { check: true })
        ));
        assert!(matches!(
            Args::try_parse_from(["llama-workbench", "--home", "portable", "update"])
                .unwrap()
                .command,
            Some(Command::Update { .. })
        ));
    }
}
