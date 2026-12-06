use crate::config::{num, text};
use anyhow::{Result, bail};
use serde_json::Value;
use std::path::Path;

/// Escape a value for INI format
/// INI values with spaces, =, ;, #, or quotes need to be quoted
/// Double quotes inside must be doubled
fn escape_ini_value(value: &str) -> String {
    let needs_quotes = value.contains([' ', '=', ';', '#', '"', '\t', '\n', '\r']);
    let escaped = value.replace('"', "\"\"");
    if needs_quotes {
        format!("\"{}\"", escaped)
    } else {
        escaped
    }
}

pub fn model_id(dir: &str, model: &str) -> Option<String> {
    let path = std::path::Path::new(model);
    let parent = path.parent()?;
    if crate::config::same_file(dir, &parent.to_string_lossy()) {
        return Some(path.file_stem()?.to_string_lossy().into_owned());
    }
    if crate::config::same_file(dir, &parent.parent()?.to_string_lossy()) {
        return Some(parent.file_name()?.to_string_lossy().into_owned());
    }
    None
}
pub fn normalize_entries(cfg: &mut Value) {
    if !cfg.get("routerEntries").is_some_and(Value::is_array) {
        return;
    }
    let dir = text(cfg, "routerDir").to_owned();
    let Some(entries) = cfg["routerEntries"].as_array_mut() else {
        return;
    };
    let mut normalized = vec![];
    for mut entry in entries.drain(..) {
        if text(&entry, "alias").starts_with("wb-")
            && let Some(id) = model_id(&dir, text(&entry, "model"))
        {
            entry["alias"] = serde_json::json!(id);
        }
        if !normalized.contains(&entry) {
            normalized.push(entry);
        }
    }
    *entries = normalized;
}

pub fn paths(value: &Value) -> Result<Vec<String>> {
    let items = match value {
        Value::Null => vec![],
        Value::String(s) => vec![s.clone()],
        Value::Array(a) => a
            .iter()
            .map(|v| {
                v.as_str()
                    .map(str::to_owned)
                    .ok_or_else(|| anyhow::anyhow!("Путь должен быть строкой"))
            })
            .collect::<Result<Vec<_>>>()?,
        _ => bail!("Ожидался файл или список файлов"),
    };
    let mut result = vec![];
    for item in items {
        if !item.is_empty() && !result.contains(&item) {
            result.push(item);
        }
    }
    Ok(result)
}

pub fn presets(cfg: &Value) -> Result<Option<String>> {
    let Some(entries) = cfg["routerEntries"].as_array().filter(|v| !v.is_empty()) else {
        return Ok(None);
    };
    let mut result = String::from("version = 1\n\n[*]\nspec-type = none\n");
    let mut names = std::collections::HashSet::new();
    for entry in entries {
        let alias = text(entry, "alias");
        if alias.is_empty()
            || alias.len() > 1024
            || alias.contains(['[', ']', '\n', '\r', '\0'])
            || alias == "*"
            || alias.trim() != alias
            || !names.insert(alias)
        {
            bail!("Некорректное или повторное имя модели роутера")
        }
        result.push_str(&format!("\n[{alias}]\n"));
        for (field, key) in [
            ("model", "model"),
            ("draft", "model-draft"),
            ("mmproj", "mmproj"),
            ("lora", "lora"),
            ("control", "control-vector"),
        ] {
            let paths = paths(&entry[field])?;
            if ["model", "draft", "mmproj"].contains(&field) && paths.len() > 1 {
                bail!("Для {field} допускается один активный файл")
            }
            if field == "model" && paths.is_empty() {
                bail!("Не выбрана основная модель")
            }
            if paths.is_empty() {
                continue;
            }
            for path in &paths {
                if path.contains(['\n', '\r', '\0']) || !Path::new(path).is_file() {
                    bail!("Не найден файл {field}: {path}")
                }
                // Check for characters that would break INI format even with quoting
                if path.contains('\0') {
                    bail!("Путь содержит недопустимые символы: {path}")
                }
            }
            let path = if ["lora", "control"].contains(&field) {
                paths
                    .iter()
                    .map(|p| escape_ini_value(p))
                    .collect::<Vec<_>>()
                    .join(",")
            } else {
                escape_ini_value(&paths[0])
            };
            result.push_str(&format!("{key} = {path}\n"));
        }
        if !text(entry, "draft").is_empty() {
            let kind = text(entry, "specType");
            if !["draft-dflash", "draft-dspark"].contains(&kind) {
                bail!("Неверный тип draft")
            }
            let max = num(entry, "draftMax", 5);
            if !(1..=16).contains(&max) {
                bail!("Длина draft: 1–16")
            }
            result.push_str(&format!(
                "spec-type = {kind}\nspec-draft-n-max = {max}\nn-gpu-layers-draft = {}\n",
                num(entry, "draftGpuLayers", 0)
            ));
        }
    }
    Ok(Some(result))
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;
    #[test]
    fn companions_override_native_model_instead_of_adding_an_alias() {
        let root = std::env::temp_dir().join(format!("router-id-{}", uuid::Uuid::new_v4()));
        let family = root.join("family");
        std::fs::create_dir_all(&family).unwrap();
        let file = family.join("main.gguf");
        std::fs::write(&file, b"fixture").unwrap();
        let mut cfg = json!({"routerDir":root,"routerEntries":[{"alias":"wb-main","model":file,"draft":"draft.gguf"},{"alias":"wb-main-2","model":file,"draft":"draft.gguf"}]});
        normalize_entries(&mut cfg);
        assert_eq!(cfg["routerEntries"].as_array().unwrap().len(), 1);
        assert_eq!(cfg["routerEntries"][0]["alias"], "family");
        assert_eq!(cfg["routerEntries"][0]["draft"], "draft.gguf");
        std::fs::remove_dir_all(root).unwrap();
    }
    #[test]
    fn draft_is_scoped_to_named_instance() {
        let root = std::env::temp_dir().join(format!("router-draft-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&root).unwrap();
        let model = root.join("main.gguf");
        let draft = root.join("DFlash.gguf");
        std::fs::write(&model, b"test").unwrap();
        std::fs::write(&draft, b"test").unwrap();
        let cfg = json!({"routerEntries":[{"alias":"bonsai-code","model":model,"draft":draft,"specType":"draft-dflash","draftMax":5,"draftGpuLayers":99},{"alias":"plain","model":model,"mmproj":draft}]});
        let ini = presets(&cfg).unwrap().unwrap();
        assert!(ini.contains("[*]\nspec-type = none"));
        assert!(ini.contains("spec-type = draft-dflash"));
        assert!(!ini.split("[plain]").nth(1).unwrap().contains("model-draft"));
        assert!(ini.split("[plain]").nth(1).unwrap().contains("mmproj = "));
        assert!(!ini.split("[plain]").next().unwrap().contains("mmproj = "));
        std::fs::remove_dir_all(root).unwrap();
    }
    #[test]
    fn multiple_adapters_preserve_all_files_and_singletons_are_checked() {
        let root = std::env::temp_dir().join(format!("router-files-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&root).unwrap();
        let files = [
            "main.gguf",
            "draft.gguf",
            "mmproj.gguf",
            "adapter,1.gguf",
            "adapter2.gguf",
            "vector.gguf",
        ]
        .map(|n| root.join(n));
        for file in &files {
            std::fs::write(file, b"test").unwrap();
        }
        let mut cfg = json!({"routerEntries":[{"alias":"all","model":files[0],"draft":files[1],"mmproj":files[2],"lora":[files[3],files[4]],"control":[files[5]],"specType":"draft-dflash"}]});
        let ini = presets(&cfg).unwrap().unwrap();
        assert!(ini.contains("model-draft = "));
        assert!(ini.contains("mmproj = "));
        let adapters = ini.lines().find(|l| l.starts_with("lora = ")).unwrap();
        assert!(adapters.contains("adapter,1.gguf\",\""));
        assert!(adapters.contains("adapter2.gguf\""));
        assert!(ini.contains("control-vector = "));
        cfg["routerEntries"][0]["mmproj"] = json!([files[1], files[2]]);
        assert!(presets(&cfg).is_err());
        std::fs::remove_dir_all(root).unwrap();
    }
}
