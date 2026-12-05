use crate::{
    app::App,
    config::{self, num, text},
    monitor, process,
};
use anyhow::{Context, Result, bail};
use crossterm::{
    cursor,
    event::{self, Event, KeyCode, KeyEventKind},
    execute, queue,
    terminal::{self},
};
use serde_json::{Value, json};
use std::{
    io::{self, IsTerminal, Write},
    path::Path,
    sync::Arc,
    time::Duration,
};
use unicode_width::{UnicodeWidthChar, UnicodeWidthStr};
struct Raw;
impl Raw {
    fn new() -> Result<Self> {
        terminal::enable_raw_mode()?;
        execute!(io::stdout(), cursor::Hide)?;
        Ok(Self)
    }
}
impl Drop for Raw {
    fn drop(&mut self) {
        let _ = terminal::disable_raw_mode();
        let _ = execute!(io::stdout(), cursor::Show);
    }
}
fn title(s: &str) {
    print!(
        "\x1b[2J\x1b[H\x1b[38;2;181;200;220mLLAMA WORKBENCH v{}\x1b[0m\r\n{s}\r\n\x1b[38;2;92;108;124m{}\x1b[0m\r\n\r\n",
        env!("CARGO_PKG_VERSION"),
        "─".repeat(65)
    );
}
fn clipped(text: &str, width: usize) -> String {
    let clean = text.chars().filter(|c| !c.is_control()).collect::<String>();
    if UnicodeWidthStr::width(clean.as_str()) <= width {
        return clean;
    }
    if width == 0 {
        return String::new();
    }
    let mut result = String::new();
    let mut used = 0;
    for ch in clean.chars() {
        let cells = UnicodeWidthChar::width(ch).unwrap_or(0);
        if used + cells > width - 1 {
            break;
        }
        result.push(ch);
        used += cells;
    }
    result.push('…');
    result
}
fn framed_header(title: &str, cols: u16, rows: u16) -> Vec<String> {
    let width = usize::from(cols.saturating_sub(1)).clamp(1, 96);
    if width < 28 || rows < 12 {
        return vec![
            clipped(
                &format!("LLAMA WORKBENCH v{}", env!("CARGO_PKG_VERSION")),
                width,
            ),
            clipped(title.lines().next().unwrap_or(""), width),
        ];
    }
    let border = "\x1b[38;2;92;108;124m";
    let inner = width - 4;
    let row = |value: &str, ink: &str| {
        let content = clipped(value, inner);
        let pad = inner - UnicodeWidthStr::width(content.as_str());
        format!(
            "{border}│\x1b[0m {ink}{content}\x1b[0m{} {border}│\x1b[0m",
            " ".repeat(pad)
        )
    };
    let version = format!("v{}", env!("CARGO_PKG_VERSION"));
    let brand = "LLAMA WORKBENCH";
    let brand = clipped(brand, inner.saturating_sub(version.len() + 1));
    let gap = inner.saturating_sub(UnicodeWidthStr::width(brand.as_str()) + version.len());
    let mut lines = vec![
        format!("{border}╭{}╮\x1b[0m", "─".repeat(width - 2)),
        row(
            &format!("{brand}{}{version}", " ".repeat(gap)),
            "\x1b[1;38;2;181;200;220m",
        ),
        format!("{border}├{}┤\x1b[0m", "─".repeat(width - 2)),
    ];
    for line in title.lines() {
        lines.push(row(line, "\x1b[38;2;210;218;228m"));
    }
    lines.push(format!("{border}╰{}╯\x1b[0m", "─".repeat(width - 2)));
    lines
}
fn visible_items(title: &str, cols: u16, rows: u16) -> usize {
    usize::from(rows)
        .saturating_sub(framed_header(title, cols, rows).len() + 4)
        .max(1)
}
fn main_menu_title(state: &Value) -> String {
    let running = state["running"] == true;
    let cfg = if running && state["activeConfig"].is_object() {
        &state["activeConfig"]
    } else {
        &state["cfg"]
    };
    let context = match cfg["context"].as_u64() {
        Some(0) => "максимум модели (0)".to_owned(),
        Some(n) if n % 1024 == 0 => format!("{}K ({n})", n / 1024),
        Some(n) => format!("{n} токенов"),
        None => "не указан".into(),
    };
    let model = Path::new(text(cfg, "model"))
        .file_name()
        .unwrap_or_default()
        .to_string_lossy();
    let effective = config::materialize(cfg);
    let launch = &effective["launch"];
    let backend = match text(cfg, "backend") {
        "vulkan" => "Vulkan",
        "cuda" => "CUDA",
        "hip" => "ROCm / HIP",
        "cpu" => "CPU",
        _ => "выбор сборки",
    };
    let profile = if running && state["profileState"]["runningMatches"] == false {
        "активный запуск"
    } else {
        state["profileState"]["selectedName"]
            .as_str()
            .filter(|s| !s.is_empty())
            .unwrap_or("не сохранён")
    };
    let gpu = if (cfg["backend"] == "cpu" || cfg["profile"] == "cpu")
        && !launch["argsOverride"].is_array()
    {
        0
    } else {
        num(launch, "gpuLayers", 99)
    };
    format!(
        "Сервер: {}    Профиль: {profile}\nМодель: {model}\nКонтекст: {context}    {backend} · порт {}\nGPU-слои: {gpu}    CPU: {} потоков    KV: {} / {}",
        if running {
            "запущен"
        } else {
            "остановлен"
        },
        num(cfg, "port", 8080),
        num(cfg, "threads", 1),
        text(launch, "kvK").to_uppercase(),
        text(launch, "kvV").to_uppercase()
    )
}
fn menu_lines(title: &str, items: &[String], selected: usize, cols: u16, rows: u16) -> Vec<String> {
    let width = usize::from(cols.saturating_sub(1)).clamp(1, 96);
    let visible = visible_items(title, cols, rows);
    let start = selected.saturating_sub(visible - 1);
    let mut lines = framed_header(title, cols, rows);
    lines.push(String::new());
    for (i, item) in items.iter().enumerate().skip(start).take(visible) {
        let row = clipped(
            &format!("{} {item}", if selected == i { " ›" } else { "  " }),
            width,
        );
        lines.push(if selected == i {
            format!("\x1b[48;2;32;45;57m\x1b[38;2;218;228;238m{row}\x1b[0m")
        } else {
            row
        });
    }
    lines.push(String::new());
    lines.push(format!(
        "\x1b[38;2;128;146;163m{}\x1b[0m",
        clipped(
            &format!(
                "↑ ↓ выбор   Enter открыть   Esc назад   {}/{}",
                selected + 1,
                items.len()
            ),
            width
        )
    ));
    lines.truncate(usize::from(rows.saturating_sub(1)).max(1));
    lines
}
#[derive(Default)]
struct MenuFrame {
    lines: Vec<String>,
    size: (u16, u16),
}
impl MenuFrame {
    fn draw(&mut self, out: &mut impl Write, lines: Vec<String>, size: (u16, u16)) -> Result<()> {
        let fresh = self.lines.is_empty() || self.size != size;
        let mut frame = Vec::new();
        queue!(frame, terminal::BeginSynchronizedUpdate)?;
        if fresh {
            queue!(frame, terminal::Clear(terminal::ClearType::All))?;
        }
        for i in 0..lines.len().max(self.lines.len()) {
            if i >= usize::from(size.1) {
                break;
            }
            if fresh || lines.get(i) != self.lines.get(i) {
                queue!(
                    frame,
                    cursor::MoveTo(0, i as u16),
                    crossterm::style::ResetColor,
                    terminal::Clear(terminal::ClearType::CurrentLine)
                )?;
                if let Some(line) = lines.get(i) {
                    frame.extend_from_slice(line.as_bytes());
                }
            }
        }
        queue!(frame, terminal::EndSynchronizedUpdate)?;
        out.write_all(&frame)?;
        out.flush()?;
        self.lines = lines;
        self.size = size;
        Ok(())
    }
}
fn menu(title_text: &str, items: &[String]) -> Result<Option<usize>> {
    if !io::stdin().is_terminal() {
        bail!("Для меню нужен терминал. Используйте --help или api для автоматизации.")
    }
    let _raw = Raw::new()?;
    if items.is_empty() {
        return Ok(None);
    }
    let mut selected = 0;
    let mut frame = MenuFrame::default();
    let mut stdout = io::stdout();
    let mut size = terminal::size()?;
    frame.draw(
        &mut stdout,
        menu_lines(title_text, items, selected, size.0, size.1),
        size,
    )?;
    loop {
        let previous = selected;
        match event::read()? {
            Event::Key(key) => {
                if key.kind == KeyEventKind::Release {
                    continue;
                }
                match key.code {
                    KeyCode::Up => selected = selected.checked_sub(1).unwrap_or(items.len() - 1),
                    KeyCode::Down => selected = (selected + 1) % items.len(),
                    KeyCode::Home => selected = 0,
                    KeyCode::End => selected = items.len() - 1,
                    KeyCode::PageUp => {
                        selected =
                            selected.saturating_sub(visible_items(title_text, size.0, size.1))
                    }
                    KeyCode::PageDown => {
                        selected = (selected + visible_items(title_text, size.0, size.1))
                            .min(items.len() - 1)
                    }
                    KeyCode::Enter => return Ok(Some(selected)),
                    KeyCode::Esc => return Ok(None),
                    KeyCode::Char('c') if key.modifiers.contains(event::KeyModifiers::CONTROL) => {
                        return Ok(None);
                    }
                    _ => {}
                }
            }
            Event::Resize(cols, rows) => {
                size = (cols, rows);
                frame.draw(
                    &mut stdout,
                    menu_lines(title_text, items, selected, cols, rows),
                    size,
                )?;
                continue;
            }
            _ => continue,
        }
        if previous != selected {
            frame.draw(
                &mut stdout,
                menu_lines(title_text, items, selected, size.0, size.1),
                size,
            )?;
        }
    }
}
fn ask(label: &str, default: &str) -> Result<String> {
    print!("{label}\nПо умолчанию: {default}\n› ");
    io::stdout().flush()?;
    let mut line = String::new();
    io::stdin().read_line(&mut line)?;
    let s = line.trim();
    Ok(if s.is_empty() {
        default.to_owned()
    } else {
        s.into()
    })
}
fn pause() {
    println!("\nEnter — продолжить");
    let _ = io::stdin().read_line(&mut String::new());
}
fn field_label(key: &str) -> &str {
    match key {
        "server" => "Программа сервера",
        "model" => "Модель",
        "context" => "Контекст",
        "threads" => "Потоки CPU",
        "port" => "Порт",
        "backend" => "Ускорение",
        "launch" => "Параметры запуска",
        "env" => "Переменные окружения",
        "extraArgs" | "appendArgs" => "Дополнительные аргументы",
        "argsOverride" => "Полная команда",
        "argRows" => "Строки команды",
        "profile" => "Базовый профиль",
        "modelDirs" => "Папки моделей",
        "downloadDir" => "Папка загрузок",
        "client" => "Приложение",
        "baseURL" => "Адрес API",
        "apiKey" => "Ключ API",
        "output" => "Вывод токенов",
        "directory" => "Папка проекта",
        "name" => "Название",
        "changes" => "Изменения",
        "batch" => "Batch",
        "ub" => "Microbatch",
        "fa" => "Flash Attention",
        "gpuLayers" => "Слоёв на GPU",
        "kvK" => "Кэш K",
        "kvV" => "Кэш V",
        "parallel" => "Параллельные слоты",
        "file" => "Файл",
        "message" => "Результат",
        "id" => "Идентификатор",
        _ => key,
    }
}
fn field_value(value: &Value) -> String {
    match value {
        Value::Object(o) => format!("{} параметров", o.len()),
        Value::Array(a) => format!("{} элементов", a.len()),
        Value::String(s) => s.clone(),
        Value::Bool(b) => if *b {
            "Включено"
        } else {
            "Выключено"
        }
        .into(),
        Value::Null => "Не задано".into(),
        _ => value.to_string(),
    }
}
fn edit_fields(label: &str, value: &Value) -> Result<Value> {
    let mut v = value.clone();
    loop {
        if !v.is_object() && !v.is_array() {
            if label == "client" {
                if let Some(i) = menu(
                    "Приложение",
                    &[
                        "OpenCode 2.x".into(),
                        "OpenCode 1.x".into(),
                        "Hermes".into(),
                        "Другой клиент".into(),
                    ],
                )? {
                    v = json!(["opencode2", "opencode1", "hermes", "generic"][i]);
                }
                return Ok(v);
            }
            if v.is_boolean() {
                v = json!(v != true);
                return Ok(v);
            }
            let input = ask(field_label(label), &field_value(&v))?;
            return Ok(if v.is_number() {
                json!(input.parse::<u64>()?)
            } else {
                json!(input)
            });
        }
        let keys = if let Some(o) = v.as_object() {
            o.keys().cloned().collect::<Vec<_>>()
        } else {
            (0..v.as_array().unwrap().len())
                .map(|i| i.to_string())
                .collect()
        };
        let mut items = vec!["Готово".into(), "Добавить".into()];
        items.extend(keys.iter().map(|k| {
            let value = if v.is_array() {
                &v[k.parse::<usize>().unwrap()]
            } else {
                &v[k]
            };
            format!(
                "{}: {}",
                if v.is_array() {
                    format!("Элемент {}", k.parse::<usize>().unwrap() + 1)
                } else {
                    field_label(k).to_owned()
                },
                field_value(value)
            )
        }));
        let Some(i) = menu(field_label(label), &items)? else {
            return Ok(v);
        };
        if i == 0 {
            return Ok(v);
        }
        if i == 1 {
            let key = if v.is_object() {
                ask("Имя параметра", "")?
            } else {
                String::new()
            };
            if v.is_object() && key.is_empty() {
                continue;
            }
            let new = if v.is_array() && label == "autotune-custom" {
                json!({"name":"Мой вариант","changes":{}})
            } else {
                let Some(t) = menu(
                    "Тип значения",
                    &[
                        "Текст".into(),
                        "Число".into(),
                        "Переключатель".into(),
                        "Группа параметров".into(),
                        "Список".into(),
                    ],
                )?
                else {
                    continue;
                };
                match t {
                    0 => json!(ask("Значение", "")?),
                    1 => json!(ask("Число", "0")?.parse::<u64>()?),
                    2 => json!(true),
                    3 => json!({}),
                    _ => json!([]),
                }
            };
            if let Some(a) = v.as_array_mut() {
                a.push(new);
            } else {
                v[&key] = new;
            }
            continue;
        }
        let key = &keys[i - 2];
        let old = if v.is_array() {
            v[key.parse::<usize>().unwrap()].clone()
        } else {
            v[key].clone()
        };
        match menu(
            "Действие",
            &["Изменить".into(), "Удалить".into(), "Назад".into()],
        )? {
            Some(0) => {
                let changed = edit_fields(key, &old)?;
                if v.is_array() {
                    v[key.parse::<usize>().unwrap()] = changed;
                } else {
                    v[key] = changed;
                }
            }
            Some(1) => {
                if let Some(a) = v.as_array_mut() {
                    a.remove(key.parse::<usize>().unwrap());
                } else {
                    v.as_object_mut().unwrap().remove(key);
                }
            }
            _ => {}
        }
    }
}
fn print_fields(v: &Value, depth: usize) {
    if depth > 3 {
        return;
    }
    if let Some(o) = v.as_object() {
        for (k, value) in o {
            if ["cfg", "text", "value"].contains(&k.as_str()) {
                continue;
            }
            println!(
                "{}{}: {}",
                "  ".repeat(depth),
                field_label(k),
                field_value(value)
            );
            if value.is_object() || value.is_array() {
                print_fields(value, depth + 1);
            }
        }
    } else if let Some(a) = v.as_array() {
        for value in a {
            if value.is_object() || value.is_array() {
                print_fields(value, depth + 1);
            } else {
                println!("{}• {}", "  ".repeat(depth), field_value(value));
            }
        }
    } else {
        println!("{}", field_value(v));
    }
}
fn notes_lines(text: &str, width: usize) -> Vec<String> {
    let mut lines = vec![];
    for raw in text.lines() {
        let raw = raw.trim().trim_start_matches('#').trim();
        if raw.is_empty() {
            lines.push(String::new());
            continue;
        }
        let mut line = String::new();
        for word in raw.split_whitespace() {
            if !line.is_empty()
                && UnicodeWidthStr::width(line.as_str()) + 1 + UnicodeWidthStr::width(word) > width
            {
                lines.push(line);
                line = String::new();
            }
            if !line.is_empty() {
                line.push(' ');
            }
            line.push_str(word);
        }
        lines.push(line);
    }
    lines
}
fn show_notes(title_text: &str, notes: &str) -> Result<()> {
    let width = terminal::size()?.0.saturating_sub(6).max(20) as usize;
    let lines = notes_lines(notes, width);
    let _ = menu(title_text, &lines)?;
    Ok(())
}
pub async fn update_command(app: Arc<App>, check: bool) -> Result<()> {
    println!("Проверяю доступную версию Workbench…");
    let info = app.get("updates", &Default::default()).await?;
    let release = &info["release"];
    println!(
        "Установлена версия {} · последняя {}",
        text(release, "current"),
        text(release, "latest")
    );
    if release["available"] != true {
        println!("Обновлений для установки нет.");
        return Ok(());
    }
    if check {
        println!("Доступно обновление. Для установки: llama-workbench update");
        return Ok(());
    }
    execute(app, "update", json!({"version":release["latest"]})).await
}
async fn update_menu(app: Arc<App>) -> Result<()> {
    let mut info = app
        .get("updates", &Default::default())
        .await
        .unwrap_or_else(|e| json!({"error":e.to_string()}));
    loop {
        let release = &info["release"];
        let heading = if release.is_object() {
            format!(
                "Обновление Workbench\nУстановлена {} · последняя {}",
                text(release, "current"),
                text(release, "latest")
            )
        } else {
            format!("Обновление Workbench\n{}", text(&info, "error"))
        };
        match menu(
            &heading,
            &[
                "Изменения нового выпуска".into(),
                "История установленных версий".into(),
                "Проверить ещё раз".into(),
                if release["available"] == true {
                    "Установить обновление".into()
                } else {
                    "Обновлений для установки нет".into()
                },
                "Назад".into(),
            ],
        )? {
            Some(0) => show_notes(
                "Что изменилось · Esc назад",
                if text(release, "notes").is_empty() {
                    "Описание выпуска недоступно."
                } else {
                    text(release, "notes")
                },
            )?,
            Some(1) => {
                let history = app.get("changelog", &Default::default()).await?;
                show_notes("История изменений · Esc назад", text(&history, "text"))?;
            }
            Some(2) => {
                info = app
                    .get("updates", &Default::default())
                    .await
                    .unwrap_or_else(|e| json!({"error":e.to_string()}))
            }
            Some(3) if release["available"] == true => {
                return execute(app, "update", json!({"version":release["latest"]})).await;
            }
            Some(3) => {}
            _ => return Ok(()),
        }
    }
}
pub async fn result(app: Arc<App>, value: Value) -> Result<()> {
    if let Some(id) = value["job"].as_u64() {
        let live = io::stdin().is_terminal() && io::stdout().is_terminal();
        let _raw = if live { Some(Raw::new()?) } else { None };
        let mut printed = 0;
        let mut previous = 0;
        loop {
            if let Ok(update) = config::read(app.data.join("update-state.json"))
                && update["job"] == id
                && update["status"] == "running"
                && update["stage"] == "restart"
            {
                drop(_raw);
                println!(
                    "Файлы проверены. Применяется обновление — эта консоль завершает работу. После завершения открой Workbench снова."
                );
                app.shutdown.cancel();
                return Ok(());
            }
            let state = app.get("state", &Default::default()).await?;
            let Some(job) = state["jobs"]
                .as_array()
                .and_then(|j| j.iter().find(|j| num(j, "id", 0) == id))
            else {
                bail!("Задача не найдена")
            };
            if let Some(messages) = job["messages"].as_array() {
                for line in messages
                    .iter()
                    .skip(if live { messages.len() } else { printed })
                {
                    println!("{}", line.as_str().unwrap_or(""));
                }
                printed = messages.len();
            }
            let p = &job["progress"];
            let n = num(p, "received", 0);
            if n != previous || job["status"] != "running" {
                previous = n;
                if !p.is_null() && !live {
                    println!(
                        "{} · {:.1}% · {} / {} · {}/с · осталось {} c · {}",
                        text(p, "file"),
                        p["percent"].as_f64().unwrap_or(0.0),
                        bytes(n as f64),
                        bytes(num(p, "total", 0) as f64),
                        bytes(p["speed"].as_f64().unwrap_or(0.0)),
                        p["eta"].as_f64().unwrap_or(0.0) as u64,
                        if text(p, "engine") == "stream" {
                            "Прямая загрузка".into()
                        } else {
                            format!("соединений {}", num(p, "connections", 0))
                        }
                    );
                }
            }
            if live {
                title("Ход операции");
                print!("{} · {}\r\n\r\n", text(job, "kind"), text(job, "status"));
                if !p.is_null() {
                    let percent = p["percent"].as_f64().unwrap_or(0.0).clamp(0.0, 100.0);
                    let filled = (percent * 0.4) as usize;
                    print!(
                        "{}\r\n[{}{}] {:5.1}%\r\n{} · {}\r\nОсталось: {} · {}\r\n\r\n",
                        text(p, "file"),
                        "━".repeat(filled),
                        "─".repeat(40 - filled),
                        percent,
                        text(p, "sizeText"),
                        text(p, "speedText"),
                        text(p, "etaText"),
                        if text(p, "engine") == "stream" {
                            "Прямая загрузка".into()
                        } else {
                            format!("соединений {}", num(p, "connections", 0))
                        }
                    );
                }
                if !text(p, "averageSpeedText").is_empty() {
                    println!("{}\r", text(p, "averageSpeedText"));
                }
                if !text(p, "waitingText").is_empty() {
                    println!("{}\r", text(p, "waitingText"));
                }
                if let Some(messages) = job["messages"].as_array() {
                    for line in messages.iter().skip(messages.len().saturating_sub(8)) {
                        print!("{}\r\n", line.as_str().unwrap_or(""));
                    }
                }
                if job["cancellable"] == true {
                    print!("\r\nc / Esc — отменить\r\n");
                }

                if job["kind"] == "update" {
                    print!(
                        "После проверки файлов программа перезапустится. Модель продолжает работу.\r\n"
                    );
                }
                io::stdout().flush()?;
            }
            if job["status"] != "running" {
                if job["status"] == "error" {
                    bail!("{}", text(job, "error"))
                }
                drop(_raw);
                if job["result"]["updating"] == true {
                    println!(
                        "Обновление подготовлено. Эта консоль закроется, чтобы применить новую версию. После завершения открой Workbench снова."
                    );
                    app.shutdown.cancel();
                    return Ok(());
                }
                if job["kind"] == "benchmark" {
                    benchmark_summary(&job["result"]);
                } else {
                    print_fields(&job["result"], 0);
                }
                return Ok(());
            }
            if io::stdin().is_terminal()
                && event::poll(Duration::ZERO)?
                && let Event::Key(k) = event::read()?
            {
                if matches!(k.code, KeyCode::Esc | KeyCode::Char('c')) && job["cancellable"] == true
                {
                    app.post("cancel", json!({"id":id})).await?;
                }
                if text(job, "kind") == "download" && text(p, "engine") != "stream" {
                    let limit = num(job, "connectionLimit", 8);
                    let next = match k.code {
                        KeyCode::Char('+') => Some(limit.saturating_add(1)),
                        KeyCode::Char('-') => Some(limit.saturating_sub(1).max(1)),
                        _ => None,
                    };
                    if let Some(n) = next {
                        app.post("download-connections", json!({"id":id,"connections":n}))
                            .await?;
                    }
                }
            }
            tokio::time::sleep(Duration::from_millis(500)).await;
        }
    } else {
        print_fields(&value, 0);
        Ok(())
    }
}
fn bytes(n: f64) -> String {
    let mut n = n;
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
fn edit_config(app: &App, cfg: &Value) -> Result<Option<Value>> {
    let mut cfg = config::materialize(&config::merge(&app.settings()?, cfg));
    let fields = [
        ("server", "llama-server"),
        ("model", "Модель GGUF"),
        ("serverMode", "Режим · single или router"),
        ("routerDir", "Папка моделей роутера"),
        ("routerMax", "Моделей одновременно · 0 без ограничения"),
        ("context", "Контекст · 0 = максимум модели"),
        ("threads", "Потоки CPU"),
        ("port", "Порт сервера"),
        ("backend", "Ускорение"),
        ("gpuLayers", "GPU-слои"),
        ("parallel", "Параллельные слоты"),
        ("batch", "Batch"),
        ("ub", "Microbatch"),
        ("fa", "Flash Attention"),
        ("kvK", "Тип кэша K"),
        ("kvV", "Тип кэша V"),
    ];
    let groups: [&[usize]; 3] = [
        &[0, 1, 2, 3, 4, 7, 8],
        &[5, 6, 9, 10, 11, 12],
        &[13, 14, 15],
    ];
    let mut section: Option<usize> = None;
    loop {
        let i = if let Some(group) = section {
            let visible = groups[group]
                .iter()
                .copied()
                .filter(|i| {
                    cfg["serverMode"] == "router"
                        || !["routerDir", "routerMax"].contains(&fields[*i].0)
                })
                .collect::<Vec<_>>();
            let items = visible
                .iter()
                .map(|i| {
                    let (key, label) = fields[*i];
                    let value = if ["gpuLayers", "parallel", "batch", "ub", "fa", "kvK", "kvV"]
                        .contains(&key)
                    {
                        &cfg["launch"][key]
                    } else {
                        &cfg[key]
                    };
                    format!("{label}: {}", field_value(value))
                })
                .collect::<Vec<_>>();
            let Some(chosen) = menu(
                [
                    "Модель и сервер",
                    "Контекст и скорость",
                    "Память и Flash Attention",
                ][group],
                &items,
            )?
            else {
                section = None;
                continue;
            };
            visible[chosen]
        } else {
            let items = [
                "Модель и сервер",
                "Контекст и скорость",
                "Память и Flash Attention",
                "Произвольные аргументы запуска",
                "Переменные окружения",
                "Прочие настройки",
                "Проверить команду запуска",
                "Готово",
            ]
            .map(str::to_owned);
            let Some(chosen) = menu("Настройки профиля", &items)? else {
                return Ok(None);
            };
            if chosen < 3 {
                section = Some(chosen);
                continue;
            }
            if chosen == 7 {
                return Ok(Some(cfg));
            }
            if chosen == 6 {
                let mut plan = config::plan(&cfg)?;
                if cfg["serverMode"] == "router" && crate::router::presets(&cfg)?.is_some() {
                    plan.args.extend([
                        "--models-preset".into(),
                        app.data
                            .join("runtime/router-presets.ini")
                            .to_string_lossy()
                            .into_owned(),
                    ]);
                }
                let mut parts = vec![plan.executable];
                parts.extend(plan.args);
                show_notes("Команда запуска · Esc назад", &parts.join("\n"))?;
                continue;
            }
            fields.len() + chosen - 3
        };
        if i < fields.len() {
            let (key, label) = fields[i];
            if key == "model" || key == "server" {
                let mut paths = if key == "model" {
                    config::model_files(&cfg["modelDirs"], &app.home)
                        .into_iter()
                        .filter(|p| app.file_info(p)["role"] == "model")
                        .map(|p| p.to_string_lossy().into_owned())
                        .collect::<Vec<_>>()
                } else {
                    crate::install::inventory(app)
                        .as_array()
                        .into_iter()
                        .flatten()
                        .filter(|p| p["target"] == "llama")
                        .map(|p| text(p, "executable").to_owned())
                        .collect::<Vec<_>>()
                };
                let current = text(&cfg, key).to_owned();
                if !current.is_empty() && !paths.contains(&current) {
                    paths.insert(0, current.clone());
                }
                let mut choices = paths.clone();
                choices.push("Указать путь вручную…".into());
                if let Some(i) = menu(label, &choices)? {
                    let path = if i < paths.len() {
                        paths[i].clone()
                    } else {
                        ask("Путь к файлу", &current)?
                    };
                    if key == "server" {
                        cfg[key] = json!(path);
                    } else {
                        cfg = config::change(&cfg, &json!({"model":path}))?;
                    }
                }
                continue;
            }
            if key == "serverMode" {
                if let Some(i) = menu(
                    "Режим сервера",
                    &["Одна модель".into(), "Роутер моделей".into()],
                )? {
                    cfg[key] = json!(if i == 0 { "single" } else { "router" });
                }
                continue;
            }
            if key == "routerDir" {
                let mut paths = vec![text(&cfg, "downloadDir").to_owned()];
                paths.extend(
                    cfg["modelDirs"]
                        .as_array()
                        .into_iter()
                        .flatten()
                        .filter_map(|v| v.as_str().map(str::to_owned)),
                );
                paths.retain(|p| !p.is_empty());
                paths.sort();
                paths.dedup();
                let mut choices = paths.clone();
                choices.push("Другая папка…".into());
                if let Some(i) = menu(label, &choices)? {
                    cfg[key] = json!(if i < paths.len() {
                        paths[i].clone()
                    } else {
                        ask("Путь к папке", text(&cfg, key))?
                    });
                }
                continue;
            }
            let values: Vec<&str> = match key {
                "routerMax" => vec!["1", "2", "3", "4", "8", "0"],
                "parallel" => vec!["1", "2", "4", "8"],
                "fa" => vec!["auto", "on", "off"],
                "kvK" | "kvV" => vec![
                    "f16", "q8_0", "q4_0", "q4_1", "q5_0", "q5_1", "bf16", "f32", "iq4_nl",
                ],
                "context" => vec![
                    "4096", "8192", "16384", "32768", "65536", "131072", "262144", "0",
                ],
                "batch" | "ub" => vec!["64", "128", "256", "512", "1024", "2048"],
                "gpuLayers" => vec!["99", "0", "16", "24", "32", "40"],
                "threads" => vec!["1", "2", "4", "6", "8", "12", "16", "24", "32"],
                "port" => vec!["8080", "8081", "8000", "5000"],
                _ => vec![],
            };
            if !values.is_empty() {
                let mut choices = values.iter().map(|s| s.to_string()).collect::<Vec<_>>();
                choices.push("Своё значение…".into());
                if let Some(i) = menu(label, &choices)? {
                    if i < values.len() {
                        let v = if ["fa", "kvK", "kvV"].contains(&key) {
                            json!(values[i])
                        } else {
                            json!(values[i].parse::<u64>()?)
                        };
                        cfg = config::change(&cfg, &json!({key:v}))?;
                        continue;
                    }
                } else {
                    continue;
                }
            }
            if key == "backend" {
                let values = ["auto", "vulkan", "cuda", "hip", "cpu"];
                if let Some(i) = menu(label, &values.map(str::to_owned))? {
                    cfg[key] = json!(values[i]);
                }
                continue;
            }
            let material = config::materialize(&cfg);
            let old = if [
                "model",
                "server",
                "context",
                "threads",
                "port",
                "serverMode",
                "routerDir",
                "routerMax",
            ]
            .contains(&key)
            {
                &material[key]
            } else {
                &material["launch"][key]
            };
            let input = ask(
                label,
                &old.as_str()
                    .map(str::to_owned)
                    .unwrap_or_else(|| old.to_string()),
            )?;
            let value = if [
                "routerMax",
                "context",
                "threads",
                "port",
                "gpuLayers",
                "parallel",
                "batch",
                "ub",
            ]
            .contains(&key)
            {
                json!(input.parse::<u64>()?)
            } else {
                json!(input)
            };
            if key == "server" {
                cfg[key] = value
            } else {
                cfg = config::change(&cfg, &json!({key:value}))?;
            }
            continue;
        }
        if i == fields.len() + 1 {
            cfg["launch"]["env"] = edit_fields("environment", &cfg["launch"]["env"])?;
            continue;
        }
        if i == fields.len() + 2 {
            cfg = edit_fields("config", &cfg)?;
            continue;
        }
        if !cfg["launch"]["argsOverride"].is_array() {
            let p = config::plan(&cfg)?;
            cfg["launch"]["argsOverride"] = json!(p.args);
            cfg = config::synchronize(&cfg)?;
        }
        loop {
            let mut rows = cfg["launch"]["argRows"]
                .as_array()
                .cloned()
                .unwrap_or_default();
            let mut labels = vec!["Добавить параметр".to_owned(), "Готово".to_owned()];
            labels.extend(rows.iter().map(|r| {
                format!(
                    "{} {} {}",
                    if r["enabled"] == false { "○" } else { "●" },
                    text(r, "key"),
                    text(r, "value")
                )
            }));
            let Some(i) = menu("Аргументы запуска", &labels)? else {
                break;
            };
            if i == 1 {
                break;
            }
            if i == 0 {
                let key = ask("Имя параметра, например --temp", "")?;
                let value = ask("Значение · пусто для флага", "")?;
                if !key.starts_with('-') || key.contains(char::is_whitespace) {
                    bail!("Имя флага должно начинаться с - и не содержать пробелов")
                }
                rows.push(json!({"key":key,"value":value,"enabled":true}));
            } else {
                let index = i - 2;
                let Some(action) = menu(
                    text(&rows[index], "key"),
                    &["Изменить значение", "Включить / выключить", "Удалить"].map(str::to_owned),
                )?
                else {
                    continue;
                };
                match action {
                    0 => {
                        rows[index]["value"] = json!(ask("Значение", text(&rows[index], "value"))?)
                    }
                    1 => rows[index]["enabled"] = json!(rows[index]["enabled"] == false),
                    _ => {
                        rows.remove(index);
                    }
                }
            }
            let args = rows
                .iter()
                .filter(|r| r["enabled"] != false)
                .flat_map(|r| {
                    let mut args = vec![json!(text(r, "key"))];
                    if !text(r, "value").is_empty() {
                        args.push(json!(text(r, "value")))
                    }
                    args
                })
                .collect::<Vec<_>>();
            cfg["launch"]["argRows"] = json!(rows);
            cfg["launch"]["argsOverride"] = json!(args);
            cfg = config::synchronize(&cfg)?;
        }
    }
}
pub async fn logs(app: &App, follow: bool) -> Result<()> {
    let mut version = 0;
    loop {
        let log = app.get("logs", &Default::default()).await?;
        let v = num(&log, "version", 0);
        if v != version || version == 0 {
            let raw = text(&log, "text");
            let delta = v.saturating_sub(version) as usize;
            print!(
                "{}",
                if version > 0 {
                    raw.get(raw.len().saturating_sub(delta)..).unwrap_or(raw)
                } else {
                    raw
                }
            );
            io::stdout().flush()?;
            version = v;
        }
        if !follow {
            return Ok(());
        }
        tokio::select! {_ = tokio::signal::ctrl_c()=>return Ok(()),_=tokio::time::sleep(Duration::from_millis(500))=>{}}
    }
}
async fn execute(app: Arc<App>, route: &str, body: Value) -> Result<()> {
    let result = app.post(route, body).await?;
    result_wait(app, result).await
}
async fn result_wait(app: Arc<App>, v: Value) -> Result<()> {
    result(app, v).await
}
async fn profiles(app: Arc<App>) -> Result<()> {
    let state = app.get("state", &Default::default()).await?;
    let mut items = vec![
        "Создать профиль из текущего конфига".into(),
        "Изменить все параметры и произвольные аргументы".into(),
        "Импорт профиля из файла".into(),
    ];
    let profiles = state["profiles"].as_array().cloned().unwrap_or_default();
    items.extend(profiles.iter().map(|p| {
        format!(
            "{}{}",
            if p["id"] == state["cfg"]["selectedProfileId"] {
                "● "
            } else {
                "  "
            },
            text(p, "name")
        )
    }));
    let Some(i) = menu("Профили и параметры", &items)? else {
        return Ok(());
    };
    if i < 2 {
        let Some(cfg) = edit_config(&app, &state["cfg"])? else {
            return Ok(());
        };
        let existing = if i == 1 {
            profiles
                .iter()
                .find(|p| p["id"] == state["cfg"]["selectedProfileId"])
        } else {
            None
        };
        let name = ask(
            "Название профиля",
            existing.map(|p| text(p, "name")).unwrap_or("Мой запуск"),
        )?;
        execute(
            app,
            "profile-save",
            json!({"id":existing.map(|p|&p["id"]),"expectedUpdatedAt":existing.map(|p|&p["updatedAt"]),"name":name,"cfg":cfg,"select":true}),
        )
        .await
    } else if i == 2 {
        let path = ask("Путь к файлу профиля", "")?;
        let b = config::read(config::clean(&app.home, &path))?;
        execute(
            app,
            "profile-save",
            json!({"name":b["name"],"cfg":b["cfg"],"select":true}),
        )
        .await
    } else {
        let p = &profiles[i - 3];
        let Some(action) = menu(
            text(p, "name"),
            &[
                "Выбрать для следующего запуска",
                "Изменить",
                "Копировать",
                "Переименовать",
                "Отменить последнее изменение",
                "Экспорт",
                "Удалить",
            ]
            .map(str::to_owned),
        )?
        else {
            return Ok(());
        };
        match action {
            0 => execute(app, "profile-select", json!({"id":p["id"]})).await,
            1..=3 => {
                let cfg = if action == 1 {
                    let Some(cfg) = edit_config(&app, &p["cfg"])? else {
                        return Ok(());
                    };
                    cfg
                } else {
                    p["cfg"].clone()
                };
                let name = ask("Название", text(p, "name"))?;
                execute(app,"profile-save",json!({"id":if action==2{Value::Null}else{p["id"].clone()},"name":name,"cfg":cfg,"expectedUpdatedAt":if action==2{Value::Null}else{p["updatedAt"].clone()},"select":false})).await
            }
            4 => execute(app, "profile-undo", json!({"id":p["id"]})).await,
            5 => {
                let file = ask("Файл экспорта", "profile.json")?;
                config::write(
                    config::clean(&app.home, &file),
                    &config::portable(
                        &json!({"version":2,"name":p["name"],"cfg":p["cfg"]}),
                        &app.home,
                        true,
                    ),
                )
            }
            _ => {
                let yes = ask("Удалить профиль? y/N", "n")?;
                if yes == "y" {
                    execute(app, "profile-delete", json!({"id":p["id"]})).await
                } else {
                    Ok(())
                }
            }
        }
    }
}
async fn save_model_files(app: Arc<App>, cfg: Value) -> Result<()> {
    let profiles = app.profiles();
    let selected = profiles
        .as_array()
        .and_then(|a| a.iter().find(|p| p["id"] == cfg["selectedProfileId"]));
    let body = json!({"id":selected.map(|p|&p["id"]),"name":selected.map(|p|text(p,"name")).unwrap_or("Мои модели"),"expectedUpdatedAt":selected.map(|p|&p["updatedAt"]),"cfg":cfg,"select":true});
    execute(app, "profile-save", body).await
}
async fn attach_file(app: Arc<App>, file: &Value, local: &[Value]) -> Result<()> {
    let mut cfg = app.settings()?;
    let role = text(file, "role");
    let path = text(file, "file");
    let gpu_layers = config::materialize(&cfg)["launch"]["gpuLayers"].clone();
    if cfg["serverMode"] == "router" {
        let models = local
            .iter()
            .filter(|m| m["role"] == "model")
            .collect::<Vec<_>>();
        if models.is_empty() {
            bail!("Сначала выберите роль основной модели в списке файлов")
        }
        let labels = models
            .iter()
            .map(|m| text(m, "name").to_owned())
            .collect::<Vec<_>>();
        let Some(i) = menu("Выбери совместимую основную модель", &labels)?
        else {
            return Ok(());
        };
        if !cfg["routerEntries"].is_array() {
            cfg["routerEntries"] = json!([]);
        }
        let router_dir = text(&cfg, "routerDir").to_owned();
        let entries = cfg["routerEntries"].as_array_mut().unwrap();
        let index = if let Some(i) = entries
            .iter()
            .position(|e| config::same_file(text(e, "model"), text(models[i], "file")))
        {
            i
        } else {
            let alias = crate::router::model_id(&router_dir, text(models[i], "file")).context(
                "Модель должна находиться в папке роутера или её непосредственной подпапке",
            )?;
            entries.push(json!({"alias":alias,"model":models[i]["file"]}));
            entries.len() - 1
        };
        let entry = &mut entries[index];
        let key = match role {
            "projector" => "mmproj",
            "draft" => "draft",
            "lora" => "lora",
            _ => "control",
        };
        if ["draft", "mmproj"].contains(&key)
            && entry[key].is_string()
            && entry[key] != path
            && menu(
                "Уже выбран файл. Заменить только его?",
                &["Отмена".into(), "Заменить".into()],
            )? != Some(1)
        {
            return Ok(());
        }
        if ["lora", "control"].contains(&key) {
            let mut paths = crate::router::paths(&entry[key])?;
            if !paths.iter().any(|p| p == path) {
                paths.push(path.to_owned());
            }
            entry[key] = json!(paths);
        } else {
            entry[key] = json!(path);
        }
        if role == "draft" {
            let types = ["draft-dflash", "draft-dspark"];
            let Some(i) = menu("Тип совместимого draft", &types.map(str::to_owned))?
            else {
                return Ok(());
            };
            entry["specType"] = json!(types[i]);
            entry["draftMax"] = json!(5);
            entry["draftGpuLayers"] = gpu_layers;
        }
    } else {
        let mut args = config::plan(&cfg)?.args;
        let keys: &[&str] = match role {
            "projector" => &["--mmproj"],
            "draft" => &["-md", "--model-draft", "--spec-type"],
            "lora" => &["--lora"],
            _ => &["--control-vector"],
        };
        if ["projector", "draft"].contains(&role) {
            if args
                .iter()
                .any(|a| keys.contains(&a.split('=').next().unwrap_or("")))
                && menu(
                    "Заменить активное дополнение этого типа?",
                    &["Отмена".into(), "Заменить".into()],
                )? != Some(1)
            {
                return Ok(());
            }
            let mut clean = vec![];
            let mut i = 0;
            while i < args.len() {
                if keys.contains(&args[i].split('=').next().unwrap_or("")) {
                    i += if args[i].contains('=') { 1 } else { 2 };
                } else {
                    clean.push(args[i].clone());
                    i += 1;
                }
            }
            args = clean;
        }
        if !args.windows(2).any(|p| p[0] == keys[0] && p[1] == path) {
            args.extend([keys[0].to_owned(), path.to_owned()]);
        }
        if role == "draft" {
            let types = ["draft-dflash", "draft-dspark"];
            let Some(i) = menu("Тип совместимого draft", &types.map(str::to_owned))?
            else {
                return Ok(());
            };
            args.extend(["--spec-type".into(), types[i].into()]);
        }
        cfg["launch"]["argsOverride"] = json!(args);
    }
    save_model_files(app, cfg).await
}
async fn router_files(app: Arc<App>) -> Result<()> {
    let mut cfg = app.settings()?;
    loop {
        let mut refs = vec![];
        let mut labels = vec![];
        for (i, e) in cfg["routerEntries"]
            .as_array()
            .into_iter()
            .flatten()
            .enumerate()
        {
            for key in ["draft", "mmproj", "lora", "control"] {
                for path in crate::router::paths(&e[key])? {
                    labels.push(format!(
                        "{} · {} · {}",
                        text(e, "alias"),
                        key,
                        Path::new(&path)
                            .file_name()
                            .unwrap_or_default()
                            .to_string_lossy()
                    ));
                    refs.push((i, key, path));
                }
            }
        }
        if labels.is_empty() {
            title("Дополнительных файлов роутера пока нет");
            return Ok(());
        }
        let Some(i) = menu("Дополнения · выбери файл для удаления", &labels)?
        else {
            return Ok(());
        };
        let (index, key, path) = &refs[i];
        if menu(
            "Убрать только выбранный файл из профиля?",
            &["Отмена".into(), "Убрать".into()],
        )? != Some(1)
        {
            continue;
        }
        let value = &mut cfg["routerEntries"][*index][*key];
        if value.is_array() {
            *value = json!(
                crate::router::paths(value)?
                    .into_iter()
                    .filter(|p| p != path)
                    .collect::<Vec<_>>()
            );
        } else {
            *value = Value::Null;
        }
        save_model_files(app.clone(), cfg.clone()).await?;
    }
}
async fn models(app: Arc<App>) -> Result<()> {
    let all = app.get("models", &Default::default()).await?;
    let local = all["local"].as_array().cloned().unwrap_or_default();
    let mut items = vec![
        "Скачать GGUF с Hugging Face".into(),
        "Готовый каталог Bonsai / Uncensored".into(),
        "Добавить папку моделей".into(),
        "Дополнительные файлы моделей роутера".into(),
    ];
    items.extend(local.iter().map(|f| {
        format!(
            "{} · {}",
            format_args!(
                "{} · {}",
                text(f, "name"),
                crate::gguf::role_label(text(f, "role"))
            ),
            bytes(num(f, "size", 0) as f64)
        )
    }));
    let Some(i) = menu("Модели", &items)? else {
        return Ok(());
    };
    if i == 2 {
        let dir = ask("Папка с GGUF", "")?;
        return execute(app, "add-folder", json!({"directory":dir})).await;
    }
    if i == 3 {
        return router_files(app).await;
    }
    if i >= 4 {
        let file = &local[i - 4];
        let role = text(file, "role");
        let mut actions = vec!["Изменить назначение файла".into()];
        if role == "model" {
            actions.push("Выбрать основную модель".into());
        }
        if ["draft", "projector", "lora", "control"].contains(&role) {
            actions.push("Подключить к модели".into());
        }
        let Some(action) = menu(
            &format!("{} · {}", text(file, "name"), crate::gguf::role_label(role)),
            &actions,
        )?
        else {
            return Ok(());
        };
        if action == 0 {
            let roles = [
                "auto",
                "model",
                "projector",
                "draft",
                "lora",
                "adapter",
                "control",
                "mtp",
                "vocab",
                "embedding",
                "reranker",
                "unknown",
            ];
            let labels = roles
                .iter()
                .map(|r| crate::gguf::role_label(r).to_owned())
                .collect::<Vec<_>>();
            if let Some(i) = menu("Назначение · совместимость проверяется отдельно", &labels)?
            {
                execute(
                    app,
                    "file-role",
                    json!({"file":file["file"],"role":roles[i]}),
                )
                .await?;
            }
            return Ok(());
        }
        if role == "model" {
            return execute(app, "select-model", json!({"file":file["file"]})).await;
        }
        return attach_file(app, file, &local).await;
    }
    let repo = if i == 1 {
        let list = all["catalog"]["models"]
            .as_array()
            .context("Нет каталога")?;
        let items = list
            .iter()
            .map(|m| text(m, "id").to_owned())
            .collect::<Vec<_>>();
        let Some(i) = menu("Bonsai · репозиторий", &items)? else {
            return Ok(());
        };
        items[i].clone()
    } else {
        let query = ask("Название модели для поиска на Hugging Face", "")?;
        let result = app
            .get(
                "search-models",
                &std::collections::HashMap::from([("q".into(), query)]),
            )
            .await?;
        let models = result["models"].as_array().context("Нет результатов")?;
        let choices = models
            .iter()
            .map(|m| text(m, "id").to_owned())
            .collect::<Vec<_>>();
        let Some(i) = menu("GGUF · Hugging Face", &choices)? else {
            return Ok(());
        };
        choices[i].clone()
    };
    let q = std::collections::HashMap::from([("repo".into(), repo.clone())]);
    let result = app.get("files", &q).await?;
    let files = result["files"].as_array().context("Нет GGUF")?;
    if files.is_empty() {
        bail!("В репозитории нет GGUF")
    }
    let items = files
        .iter()
        .map(|f| format!("{} · {}", text(f, "name"), bytes(num(f, "size", 0) as f64)))
        .collect::<Vec<_>>();
    let Some(i) = menu("Скачать GGUF", &items)? else {
        return Ok(());
    };
    execute(
        app,
        "download",
        json!({"repo":repo,"file":files[i]["name"]}),
    )
    .await
}
fn build_menu(app: &App, body: &Value) -> Result<Option<Value>> {
    let mut b = body.clone();
    if b["parallel"].is_null() {
        b["parallel"] = json!(4);
    }
    if b["cmakeArgs"].is_string() {
        b["cmakeArgs"] = json!(
            text(&b, "cmakeArgs")
                .lines()
                .filter(|s| !s.trim().is_empty())
                .collect::<Vec<_>>()
        );
    }
    if b["cmakeArgs"].is_null() {
        b["cmakeArgs"] = json!([]);
    }
    if text(&b, "installDir").is_empty() {
        b["installDir"] = app.settings()?["installDir"].clone();
    }
    loop {
        let args = b["cmakeArgs"].as_array().context("Параметры CMake")?;
        let labels = vec![
            format!(
                "Ветка / тег: {}",
                if text(&b, "ref").is_empty() {
                    "Основная"
                } else {
                    text(&b, "ref")
                }
            ),
            format!("Потоков сборки: {}", b["parallel"]),
            format!("Параметры CMake: {}", args.len()),
            format!("Папка: {}", text(&b, "installDir")),
            "Проверить зависимости и продолжить".into(),
            "Назад без установки".into(),
        ];
        let Some(i) = menu(
            "Сборка на этом компьютере\nДополнительные настройки необязательны.",
            &labels,
        )?
        else {
            return Ok(None);
        };
        match i {
            0 => {
                let value = ask("Ветка / тег / commit · '-' для основной", text(&b, "ref"))?;
                b["ref"] = json!(if value == "-" { String::new() } else { value });
            }
            1 => {
                b["parallel"] = json!(
                    ask("Число потоков сборки", &num(&b, "parallel", 4).to_string())?
                        .parse::<u64>()?
                )
            }
            2 => loop {
                let args = b["cmakeArgs"].as_array().unwrap();
                let mut items = vec!["Добавить параметр -DИМЯ=значение".into(), "Готово".into()];
                items.extend(
                    args.iter()
                        .map(|a| format!("Удалить {}", a.as_str().unwrap_or(""))),
                );
                match menu("Дополнительные параметры CMake", &items)? {
                    Some(0) => {
                        let value = ask("Один параметр -DИМЯ=значение", "")?;
                        let mut trial = b.clone();
                        trial["cmakeArgs"]
                            .as_array_mut()
                            .unwrap()
                            .push(json!(value));
                        match crate::install::build_options(&trial) {
                            Ok(_) => b = trial,
                            Err(e) => {
                                println!("{e}");
                                pause();
                            }
                        }
                    }
                    Some(1) | None => break,
                    Some(n) => {
                        b["cmakeArgs"].as_array_mut().unwrap().remove(n - 2);
                    }
                }
            },
            3 => b["installDir"] = json!(ask("Папка установки", text(&b, "installDir"))?),
            4 => match crate::install::build_options(&b) {
                Ok(_) => return Ok(Some(b)),
                Err(e) => {
                    println!("{e}");
                    pause();
                }
            },
            _ => return Ok(None),
        }
    }
}
async fn setup(app: Arc<App>) -> Result<()> {
    let Some(target) = menu(
        "Установка",
        &[
            "llama.cpp",
            "OpenCode CLI",
            "Подключить установленную программу",
            "Использовать установленную сборку",
        ]
        .map(str::to_owned),
    )?
    else {
        return Ok(());
    };
    if target == 2 {
        let file = ask("Путь к программе", "")?;
        let name = ask("Программа: llama или opencode", "llama")?;
        return execute(
            app,
            "register-existing",
            json!({"file":file,"target":name,"backend":"auto"}),
        )
        .await;
    }
    if target == 3 {
        let status = app.get("setup", &Default::default()).await?;
        let list = status["installations"]
            .as_array()
            .context("Нет установок")?;
        if list.is_empty() {
            bail!("Установок пока нет")
        }
        let labels = list
            .iter()
            .map(|i| format!("{} · {}", text(i, "target"), text(i, "executable")))
            .collect::<Vec<_>>();
        if let Some(i) = menu("Выбор сборки", &labels)? {
            let draft = app
                .post("use-installation", json!({"id":list[i]["id"]}))
                .await?;
            if draft["client"] != true {
                let name = ask("Название профиля сборки", "Новая сборка")?;
                execute(
                    app,
                    "profile-save",
                    json!({"name":name,"cfg":draft["cfg"],"select":true}),
                )
                .await?;
            }
        }
        return Ok(());
    }
    let backends = ["auto", "vulkan", "cuda", "hip", "cpu"];
    let Some(backend) = menu("Ускорение", &backends.map(str::to_owned))? else {
        return Ok(());
    };
    let source = if target == 0 {
        let Some(i) = menu(
            "Исходники для сборки на этом ПК",
            &["llama.cpp · ggml-org".into(), "PrismML · Bonsai".into()],
        )?
        else {
            return Ok(());
        };
        ["upstream", "prism"][i]
    } else {
        "upstream"
    };
    let mut b = json!({"target":if target==0{"llama"}else{"opencode"},"backend":backends[backend],"source":source,"method":"source"});
    if target == 0 {
        let Some(options) = build_menu(&app, &b)? else {
            return Ok(());
        };
        b = options;
    }
    loop {
        let plan = app.post("install-plan", b.clone()).await?;
        title("Проверка установки");
        println!(
            "Программа: {}\nУскорение: {}\nПапка: {}",
            if plan["target"] == "llama" {
                "llama.cpp"
            } else {
                "OpenCode"
            },
            text(&plan, "backend"),
            text(&plan, "installDir")
        );
        if plan["method"] == "source" {
            println!(
                "Сборка: на этом компьютере\nИсточник: {}\nВетка: {}\nПотоков сборки: {}",
                text(&plan["build"], "repository"),
                if text(&plan["build"], "ref").is_empty() {
                    "Основная"
                } else {
                    text(&plan["build"], "ref")
                },
                plan["build"]["parallel"]
            );
            for arg in plan["build"]["cmakeArgs"].as_array().unwrap() {
                println!("  {}", arg.as_str().unwrap_or(""));
            }
        }
        let missing = plan["needsDependencies"] == true;
        if missing {
            println!(
                "Нужны зависимости: {}",
                plan["missing"]
                    .as_array()
                    .unwrap()
                    .iter()
                    .filter_map(Value::as_str)
                    .collect::<Vec<_>>()
                    .join(", ")
            );
            println!("{}", text(&plan, "dependencyScript"));
        }
        let label = if missing {
            "Установить зависимости и проверить снова"
        } else {
            "Начать установку"
        };
        match menu(
            "Продолжить установку?",
            &[
                label.into(),
                "Изменить параметры".into(),
                "Назад без установки".into(),
            ],
        )? {
            Some(0) if missing => {
                execute(
                    app.clone(),
                    "install-dependencies",
                    json!({"planId":plan["id"]}),
                )
                .await?
            }
            Some(0) => return execute(app, "install", json!({"planId":plan["id"]})).await,
            Some(1) if target == 0 => {
                let Some(options) = build_menu(&app, &b)? else {
                    return Ok(());
                };
                b = options;
            }
            Some(1) => continue,
            _ => return Ok(()),
        }
    }
}
fn tune_menu_items(options: &Value) -> Vec<String> {
    let goal = match text(options, "goal") {
        "prefill" => "Обработка входа (prefill)",
        "generation" => "Генерация ответа",
        _ => "Полное время ответа",
    };
    let policy = match text(options, "qualityPolicy") {
        "allow-kv" => "Можно менять KV; веса и GPU-слои сохранить",
        "allow-all" => "Разрешены выбранные изменения весов, KV и GPU",
        _ => "Сохранить веса, KV, GPU-слои и свои параметры",
    };
    vec![
        format!("Цель: {goal}"),
        format!(
            "Тест: {}",
            if options["extended"] == true {
                "Расширенный · включая потоки CPU"
            } else {
                "Быстрый · batch и Flash Attention"
            }
        ),
        format!(
            "Проверять варианты KV и GPU: {}",
            if options["memorySearch"] == true {
                "да"
            } else {
                "нет"
            }
        ),
        format!("Применение: {policy}"),
        format!(
            "Другие GGUF на диске: {} выбрано",
            options["modelVariants"]
                .as_array()
                .map(Vec::len)
                .unwrap_or(0)
        ),
        "Дополнительно · свои варианты параметров".into(),
        "Начать подбор · временно отключит сервер от клиентов".into(),
        "Назад без запуска".into(),
    ]
}
async fn autotune_menu(app: Arc<App>) -> Result<()> {
    let mut options = json!({"goal":"balanced","extended":false,"memorySearch":true,"qualityPolicy":"preserve","modelVariants":[],"customTrials":[]});
    loop {
        let Some(choice) = menu(
            "Автоподбор · параметры теста\nКонтекст сохраняется. Esc — назад без запуска.",
            &tune_menu_items(&options),
        )?
        else {
            return Ok(());
        };
        match choice {
            0 => {
                if let Some(i) = menu(
                    "Что ускорять",
                    &[
                        "Полное время ответа".into(),
                        "Генерацию ответа".into(),
                        "Обработку входа (prefill)".into(),
                    ],
                )? {
                    options["goal"] = json!(["balanced", "generation", "prefill"][i]);
                }
            }
            1 => options["extended"] = json!(options["extended"] != true),
            2 => options["memorySearch"] = json!(options["memorySearch"] != true),
            3 => {
                if let Some(i) = menu(
                    "Что можно применить автоматически\nИзменения вне разрешений сохраняются отдельно на проверку.",
                    &[
                        "Сохранить веса GGUF, KV, GPU-слои и свои параметры".into(),
                        "Разрешить смену KV; веса и GPU-слои сохранить".into(),
                        "Разрешить выбранные изменения весов, KV, GPU и своих параметров".into(),
                    ],
                )? {
                    options["qualityPolicy"] = json!(["preserve", "allow-kv", "allow-all"][i]);
                }
            }
            4 => {
                let models = app.get("models", &Default::default()).await?;
                let files = models["local"].as_array().context("Нет списка GGUF")?;
                loop {
                    let chosen = options["modelVariants"].as_array().unwrap();
                    let mut items = vec!["Готово".into()];
                    items.extend(files.iter().map(|m| {
                        format!(
                            "[{}] {}",
                            if chosen.contains(&m["file"]) {
                                "x"
                            } else {
                                " "
                            },
                            text(m, "name")
                        )
                    }));
                    let Some(i) = menu(
                        "Другие квантизации тех же весов · до четырёх\nПроверяется архитектура; одинаковое обучение выбираешь сам.",
                        &items,
                    )?
                    else {
                        break;
                    };
                    if i == 0 {
                        break;
                    }
                    let file = &files[i - 1]["file"];
                    let chosen = options["modelVariants"].as_array_mut().unwrap();
                    if let Some(index) = chosen.iter().position(|v| v == file) {
                        chosen.remove(index);
                    } else if chosen.len() < 4 {
                        chosen.push(file.clone());
                    }
                }
            }
            5 => {
                if let Some(0) = menu(
                    "Дополнительные варианты · поля и списки",
                    &["Настроить свои варианты".into(), "Назад".into()],
                )? {
                    let trials = edit_fields("autotune-custom", &options["customTrials"])?;
                    if !trials.is_array() {
                        bail!("Нужен список вариантов параметров")
                    }
                    options["customTrials"] = trials;
                }
            }
            6 => {
                let activity = app.get("activity", &Default::default()).await?;
                if activity["active"] == true {
                    if menu(
                        "Сервер обрабатывает запрос\nАвтоподбор прервёт его и временно займёт сервер.",
                        &[
                            "Назад без прерывания".into(),
                            "Прервать запрос и начать подбор".into(),
                        ],
                    )? != Some(1)
                    {
                        continue;
                    }
                    options["interrupt"] = json!(true);
                }
                return execute(app, "autotune", options).await;
            }
            _ => return Ok(()),
        }
    }
}
fn benchmark_summary(report: &Value) {
    println!("Бенчмарк {} · {}", report["id"], text(report, "status"));
    if let Some(rows) = report["rows"].as_array() {
        for r in rows {
            println!(
                "{} · вход {} / вывод {}",
                text(r, "profile"),
                r["prompt"],
                r["output"]
            );
            if r["ok"] != true {
                println!("Ошибка: {}", text(r, "error"));
                continue;
            }
            println!(
                "Первый: prefill {:.1}; генерация {:.1} ток/с",
                r["first"]["prompt_per_second"].as_f64().unwrap_or(0.0),
                r["first"]["predicted_per_second"].as_f64().unwrap_or(0.0)
            );
            for (key, label) in [("prefill", "Prefill"), ("generation", "Генерация")] {
                if r[key].is_null() {
                    println!("{label}: нет прогретых повторов");
                    continue;
                }
                println!(
                    "{label}: средняя {:.1}; мин {:.1}; макс {:.1} ток/с",
                    r[key]["mean"].as_f64().unwrap_or(0.0),
                    r[key]["min"].as_f64().unwrap_or(0.0),
                    r[key]["max"].as_f64().unwrap_or(0.0)
                );
            }
        }
    }
}
async fn benchmark_menu(app: Arc<App>) -> Result<()> {
    let mut options = json!({"prompts":[512],"output":128,"repeats":3});
    loop {
        let labels = vec![
            format!(
                "Длины входа: {}",
                options["prompts"]
                    .as_array()
                    .unwrap()
                    .iter()
                    .map(field_value)
                    .collect::<Vec<_>>()
                    .join(", ")
            ),
            format!("Вывод: {} токенов", options["output"]),
            format!("Повторов: {}", options["repeats"]),
            "Запустить бенчмарк".into(),
            "История результатов".into(),
            "Назад без запуска".into(),
        ];
        let Some(i) = menu(
            "Бенчмарки · без изменения настроек\nПервый запрос и прогретые повторы; исходный сервер восстановится.",
            &labels,
        )?
        else {
            return Ok(());
        };
        match i {
            0 => {
                let value = ask("Длины входа через запятую", "512,2048")?;
                options["prompts"] = json!(
                    value
                        .split(',')
                        .map(|s| s.trim().parse::<u64>())
                        .collect::<std::result::Result<Vec<_>, _>>()?
                );
            }
            1 => options["output"] = json!(ask("Токенов вывода", "128")?.parse::<u64>()?),
            2 => {
                options["repeats"] = json!(
                    ask(
                        "Повторов · 1 — только первый запрос, 2–100 — с прогревом",
                        "3"
                    )?
                    .parse::<u64>()?
                )
            }
            3 => {
                if let Err(error) = crate::benchmark::validate(&app, &options) {
                    println!("{error}");
                    pause();
                    continue;
                }
                let activity = app.get("activity", &Default::default()).await?;
                if activity["active"] == true {
                    if menu(
                        "Есть активный запрос · бенчмарк прервёт его",
                        &["Назад без прерывания".into(), "Прервать и начать".into()],
                    )? != Some(1)
                    {
                        continue;
                    }
                    options["interrupt"] = json!(true);
                }
                execute(app.clone(), "benchmark", options.clone()).await?;
                println!("Отчёты: {}", app.data.join("benchmarks").display());
                pause();
            }
            4 => {
                let result = app.get("benchmarks", &Default::default()).await?;
                let reports = result["reports"].as_array().unwrap();
                let items = reports
                    .iter()
                    .map(|r| format!("{} · {}", r["id"], text(r, "status")))
                    .collect::<Vec<_>>();
                if let Some(j) = menu("История бенчмарков", &items)? {
                    benchmark_summary(&reports[j]);
                    println!(
                        "Отчёт: {}",
                        app.data
                            .join("benchmarks")
                            .join(format!("{}.json", reports[j]["id"]))
                            .display()
                    );
                    pause();
                }
            }
            _ => return Ok(()),
        }
    }
}
pub async fn run(app: Arc<App>, port: u16) -> Result<()> {
    let _ = app.post("initialise", json!({})).await;
    loop {
        let state = app.get("state", &Default::default()).await?;
        let running = state["running"] == true;
        let site = config::read(app.data.join("site-state.json"))
            .ok()
            .is_some_and(|s| {
                process::fingerprint(num(&s, "pid", 0) as u32)
                    .is_some_and(|fp| process::matches(&s, &fp))
            });
        let items = vec![
            if running {
                "Остановить сервер"
            } else {
                "Запустить сервер"
            }
            .into(),
            "Перезапустить сервер".into(),
            "Модели · локальные и скачивание".into(),
            "Профили и все параметры запуска".into(),
            "Установка llama.cpp / OpenCode / зависимостей".into(),
            "Автоподбор".into(),
            "Монитор".into(),
            "Журнал в реальном времени".into(),
            "Конфиги OpenCode / Hermes / других клиентов".into(),
            if site {
                "Выключить сайт"
            } else {
                "Включить сайт"
            }
            .into(),
            "Обновление Workbench".into(),
            "История изменений".into(),
            "Бенчмарки".into(),
            "Выход".into(),
        ];
        let Some(i) = menu(&main_menu_title(&state), &items)? else {
            return Ok(());
        };
        if i == 13 {
            return Ok(());
        }
        let action=async{match i{0|1=>{let route=if i==1{"restart"}else if running{"stop"}else{"start"};let active=app.get("activity",&Default::default()).await?;let interrupt=if active["active"]==true{ask("Есть активный запрос. Прервать его? y/N","n")?=="y"}else{false};if active["active"]==true&&!interrupt{return Ok(())}execute(app.clone(),route,json!({"interrupt":interrupt})).await},2=>models(app.clone()).await,3=>profiles(app.clone()).await,4=>setup(app.clone()).await,5=>autotune_menu(app.clone()).await,6=>{let m=monitor::start(app.clone());let _raw=Raw::new()?;loop{title("Монитор · Esc назад");let s=m.read().await.snapshot.clone();print!("{}\r\nСейчас: {}  Мин: {}  Макс: {} ток/с\r\nPrefill: {} ток/с\r\nКонтекст: {} / {}\r\nСтатус: {}\r\n",text(&s["model"],"name"),s["current"],s["minimum"],s["maximum"],s["prefill"],s["context"]["used"],s["context"]["capacity"],text(&s,"status"));io::stdout().flush()?;if event::poll(Duration::from_millis(500))?&& let Event::Key(k)=event::read()?&& k.code==KeyCode::Esc{break}}Ok(())},7=>logs(&app,true).await,8=>{let opts=edit_fields("client",&json!({"client":"opencode2","model":"local-model","baseURL":format!("http://127.0.0.1:{}/v1",num(&state["cfg"],"port",8080)),"context":num(&state["cfg"],"context",16384),"output":4096,"apiKey":"local"}))?;let preview=app.post("client-preview",opts.clone()).await?;print_fields(&opts,0);println!("{}",text(&preview,"note"));if ask("Сохранить? y/N","n")?=="y"{execute(app.clone(),"client-save",opts).await?;}Ok(())},9=>{if site{process::stop_site(&app).await}else{process::start_site(&app,"0.0.0.0",port).await}},12=>benchmark_menu(app.clone()).await,10=>update_menu(app.clone()).await,_=>{let history=app.get("changelog",&Default::default()).await?;show_notes("История изменений · Esc назад",text(&history,"text"))}}}.await;
        if let Err(e) = action {
            println!("\nОшибка: {e}");
            pause();
        }
        if app.shutdown.is_cancelled() {
            return Ok(());
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn changelog_is_wrapped_and_formatted_as_readable_lines() {
        let rows = notes_lines(
            "## 3.0.7\n\n- Исправлено сохранение профилей и обновление приложения.",
            24,
        );
        assert_eq!(rows[0], "3.0.7");
        assert!(rows.len() > 3);
        assert!(
            rows.iter()
                .all(|s| UnicodeWidthStr::width(s.as_str()) <= 24)
        );
        assert!(!rows.join(" ").contains("##"));
    }
    #[test]
    fn selecting_another_item_does_not_clear_the_screen() {
        let items = vec!["First".into(), "Second".into(), "Third".into()];
        let mut frame = MenuFrame::default();
        let mut out = vec![];
        frame
            .draw(&mut out, menu_lines("Test", &items, 0, 80, 24), (80, 24))
            .unwrap();
        out.clear();
        frame
            .draw(&mut out, menu_lines("Test", &items, 1, 80, 24), (80, 24))
            .unwrap();
        let diff = String::from_utf8(out).unwrap();
        assert!(!diff.contains("\x1b[2J"));
        assert!(!diff.contains("LLAMA WORKBENCH"));
        assert!(!diff.contains("Third"));
        assert!(diff.contains("First"));
        assert!(diff.contains("Second"));
    }
    #[test]
    fn long_lists_fit_the_viewport_and_keep_selection_visible() {
        let items = (0..100)
            .map(|i| format!("Model {i} {}", "широкое имя ".repeat(20)))
            .collect::<Vec<_>>();
        let lines = menu_lines(
            "Сервер остановлен · Контекст: 32K\nМодель: Qwen3.gguf",
            &items,
            60,
            40,
            15,
        );
        assert!(lines.len() < 15);
        assert!(lines.iter().any(|s| s.contains("Model 60")));
        assert!(!lines.iter().any(|s| s.contains("Model 0 ")));
        let ansi = regex::Regex::new(r"\x1b\[[0-9;]*m").unwrap();
        for line in &lines {
            assert!(UnicodeWidthStr::width(ansi.replace_all(line, "").as_ref()) < 40);
        }
    }
    #[test]
    fn header_uses_running_context_and_separates_model() {
        let mut state = json!({"running":true,"cfg":{"model":"next.gguf","context":32768},"activeConfig":{"model":"active.gguf","context":16384}});
        let header = main_menu_title(&state);
        assert!(header.contains("16K (16384)"));
        assert!(header.contains("\nМодель: active.gguf"));
        assert!(!header.contains("next.gguf"));
        let lines = menu_lines(&header, &["Start".into()], 0, 80, 24);
        assert!(!lines[0].contains("Сервер"));
        assert!(lines.iter().any(|line| line.contains("Контекст:")));
        assert!(lines.iter().any(|line| line.contains("Модель:")));
        state["running"] = json!(false);
        assert!(main_menu_title(&state).contains("32K (32768)"));
        state["cfg"]["context"] = json!(0);
        assert!(main_menu_title(&state).contains("максимум модели (0)"));
    }
    #[test]
    fn clipping_handles_wide_characters_and_control_codes() {
        assert_eq!(clipped("абвгд", 4), "абв…");
        assert_eq!(clipped("世界abcd", 5), "世界…");
        assert_eq!(clipped("a\nb", 10), "ab");
    }
}
