use anyhow::{Context, Result, bail};
use serde_json::{Value, json};
use std::{
    fs::File,
    io::{BufReader, Read},
    path::Path,
};
struct Header {
    reader: BufReader<File>,
    offset: u64,
    len: u64,
}
impl Header {
    fn advance(&mut self, n: u64) -> Result<()> {
        let end = self.offset.checked_add(n).context("GGUF overflow")?;
        if end > self.len {
            bail!("Неполный заголовок GGUF")
        }
        if end > 256 * 1024 * 1024 {
            bail!("Заголовок GGUF превышает 256 МиБ")
        }
        self.offset = end;
        Ok(())
    }
    fn take(&mut self, n: usize) -> Result<Vec<u8>> {
        self.advance(n as u64)?;
        let mut data = vec![0; n];
        self.reader.read_exact(&mut data)?;
        Ok(data)
    }
    fn skip_bytes(&mut self, n: u64) -> Result<()> {
        self.advance(n)?;
        self.reader.seek_relative(n as i64)?;
        Ok(())
    }
    fn u32(&mut self) -> Result<u32> {
        self.advance(4)?;
        let mut bytes = [0; 4];
        self.reader.read_exact(&mut bytes)?;
        Ok(u32::from_le_bytes(bytes))
    }
    fn u64(&mut self) -> Result<u64> {
        self.advance(8)?;
        let mut bytes = [0; 8];
        self.reader.read_exact(&mut bytes)?;
        Ok(u64::from_le_bytes(bytes))
    }
    fn string(&mut self) -> Result<String> {
        let n = self.u64()?;
        if n > 1024 * 1024 {
            bail!("Слишком длинная строка GGUF")
        }
        Ok(String::from_utf8(self.take(n as usize)?)?)
    }
    fn skip(&mut self, t: u32, depth: usize) -> Result<()> {
        if depth > 8 {
            bail!("Слишком глубокий GGUF")
        }
        if t == 8 {
            let n = self.u64()?;
            return self.skip_bytes(n);
        }
        if t == 9 {
            let element = self.u32()?;
            let count = self.u64()?;
            if count > 10_000_000 {
                bail!("Слишком большой массив GGUF")
            }
            let width = match element {
                0 | 1 | 7 => Some(1),
                2 | 3 => Some(2),
                4..=6 => Some(4),
                10..=12 => Some(8),
                _ => None,
            };
            if let Some(width) = width {
                return self.skip_bytes(count * width);
            }
            for _ in 0..count {
                self.skip(element, depth + 1)?;
            }
            return Ok(());
        }
        self.skip_bytes(match t {
            0 | 1 | 7 => 1,
            2 | 3 => 2,
            4..=6 => 4,
            10..=12 => 8,
            _ => bail!("Неизвестный тип GGUF"),
        })
    }
}
pub fn metadata(file: impl AsRef<Path>) -> Result<Value> {
    let file = File::open(file)?;
    let len = file.metadata()?.len();
    let mut h = Header {
        reader: BufReader::with_capacity(64 * 1024, file),
        offset: 0,
        len,
    };
    if h.take(4)?.as_slice() != b"GGUF" {
        bail!("Нужен GGUF")
    }
    if ![2, 3].contains(&h.u32()?) {
        bail!("Нужен GGUF v2/v3")
    }
    let tensors = h.u64()?;
    let count = h.u64()?;
    let mut result = json!({"tensorCount":tensors,"complete":false,"fields":{}});
    for index in 0..count.min(10000) {
        let key = h.string()?;
        let kind = h.u32()?;
        if kind == 8
            && (key.starts_with("general.")
                || key.starts_with("adapter.")
                || key.starts_with("clip.")
                || key.starts_with("controlvector."))
        {
            let value = h.string()?;
            if key == "general.architecture" {
                result["architecture"] = json!(value);
            }
            result["fields"][key] = json!(value);
        } else if key.starts_with("split.") && [2, 4, 10].contains(&kind) {
            let value = match kind {
                2 => u16::from_le_bytes(h.take(2)?.try_into().unwrap()) as u64,
                4 => h.u32()? as u64,
                _ => h.u64()?,
            };
            result["fields"][key] = json!(value);
        } else if key == "general.architecture" && kind == 8 {
            result["architecture"] = json!(h.string()?)
        } else if key.ends_with(".block_count") && kind == 4 {
            result["blocks"] = json!(h.u32()?)
        } else if key.ends_with(".embedding_length") && kind == 4 {
            result["embedding"] = json!(h.u32()?)
        } else if key.ends_with(".context_length") && (kind == 4 || kind == 10) {
            result["maximum"] = json!(if kind == 4 { h.u32()? as u64 } else { h.u64()? })
        } else {
            if let Err(e) = h.skip(kind, 0) {
                if result["architecture"].is_string() {
                    break;
                } else {
                    return Err(e);
                }
            }
        }
        if index + 1 == count {
            result["complete"] = json!(true);
        }
    }

    Ok(result)
}
pub fn same_model(a: &Value, b: &Value) -> bool {
    ["architecture", "blocks", "embedding"]
        .iter()
        .all(|k| !a[*k].is_null() && a[*k] == b[*k])
}
pub fn role_label(role: &str) -> &'static str {
    match role {
        "auto" => "Определять автоматически",
        "model" => "Основная модель",
        "projector" => "Мультимодальный проектор",
        "draft" => "Draft-модель",
        "lora" => "LoRA-адаптер",
        "adapter" => "Другой адаптер",
        "control" => "Управляющий вектор",
        "mtp" => "MTP: отдельный компонент",
        "vocab" => "Только словарь",
        "encoder" => "Encoder: назначение уточнить",
        "embedding" => "Embedding",
        "reranker" => "Reranker",
        _ => "Роль неизвестна",
    }
}
pub fn classify(meta: &Value, name: &str) -> Value {
    let fields = &meta["fields"];
    let field = |key: &str| fields[key].as_str().unwrap_or("");
    let arch = meta["architecture"]
        .as_str()
        .unwrap_or("")
        .to_ascii_lowercase();
    let hint = crate::config::gguf_role(name);
    let (role, source) = if field("adapter.type") == "lora" {
        ("lora", "metadata")
    } else if arch == "controlvector" {
        ("control", "metadata")
    } else if field("general.type") == "adapter" {
        ("adapter", "metadata")
    } else if arch == "clip"
        || !field("clip.projector_type").is_empty()
        || !field("clip.vision.projector_type").is_empty()
    {
        ("projector", "metadata")
    } else if arch.contains("dflash") || arch.contains("dspark") {
        ("draft", "metadata")
    } else if fields
        .as_object()
        .is_some_and(|f| f.keys().any(|k| k.starts_with("controlvector.")))
    {
        ("control", "metadata")
    } else if meta["tensorCount"] == 0 {
        ("vocab", "metadata")
    } else if hint != "model" {
        (hint, "filename")
    } else if [
        "bert",
        "nomic-bert",
        "nomic-bert-moe",
        "jina-bert-v2",
        "jina-bert-v3",
    ]
    .contains(&arch.as_str())
    {
        ("encoder", "metadata")
    } else if !arch.is_empty()
        && (field("general.type") == "model"
            || [
                "llama",
                "qwen2",
                "qwen2moe",
                "qwen3",
                "qwen3moe",
                "gemma",
                "gemma2",
                "gemma3",
                "phi3",
                "deepseek2",
                "gpt2",
                "gptneox",
                "mistral3",
            ]
            .contains(&arch.as_str()))
        && meta["complete"] == true
    {
        ("model", "metadata")
    } else {
        ("unknown", "unknown")
    };
    json!({"role":role,"roleSource":source,"roleVerified":source=="metadata","architecture":arch,"maximum":meta["maximum"],"splitIndex":fields["split.no"],"splitCount":fields["split.count"],"compatibility":"unverified"})
}
pub fn inspect(path: impl AsRef<Path>) -> Value {
    use std::{
        collections::HashMap,
        sync::{Mutex, OnceLock},
        time::SystemTime,
    };
    type Key = (std::path::PathBuf, u64, u128);
    static CACHE: OnceLock<Mutex<HashMap<Key, Value>>> = OnceLock::new();
    let path = path.as_ref();
    let stat = std::fs::metadata(path).ok();
    let stamp = stat
        .as_ref()
        .and_then(|s| s.modified().ok())
        .and_then(|t| t.duration_since(SystemTime::UNIX_EPOCH).ok())
        .map(|d| d.as_nanos())
        .unwrap_or(0);
    let key = (
        path.to_path_buf(),
        stat.map(|s| s.len()).unwrap_or(0),
        stamp,
    );
    let cache = CACHE.get_or_init(|| Mutex::new(HashMap::new()));
    if let Some(value) = cache.lock().unwrap().get(&key).cloned() {
        return value;
    }
    let meta = metadata(path);
    let mut value = classify(
        meta.as_ref().unwrap_or(&Value::Null),
        &path.to_string_lossy(),
    );
    value["fileIdentity"] = json!(format!("{}:{}", key.1, key.2));
    if let Err(error) = meta {
        value["metadataError"] = json!(error.to_string());
    }
    let mut cache = cache.lock().unwrap();
    if cache.len() > 512 {
        cache.clear();
    }
    cache.insert(key, value.clone());
    value
}
#[cfg(test)]
mod tests {
    use super::*;
    fn fixture(fields: &[(&str, &str)], tensors: u64) -> std::path::PathBuf {
        let p = std::env::temp_dir().join(format!("gguf-role-{}.gguf", uuid::Uuid::new_v4()));
        let mut bytes = b"GGUF".to_vec();
        bytes.extend(3u32.to_le_bytes());
        bytes.extend(tensors.to_le_bytes());
        bytes.extend((fields.len() as u64).to_le_bytes());
        for (k, v) in fields {
            bytes.extend((k.len() as u64).to_le_bytes());
            bytes.extend(k.as_bytes());
            bytes.extend(8u32.to_le_bytes());
            bytes.extend((v.len() as u64).to_le_bytes());
            bytes.extend(v.as_bytes());
        }
        std::fs::write(&p, bytes).unwrap();
        p
    }
    #[test]
    fn reads_role_after_large_tokenizer_without_loading_weights() {
        let p = fixture(
            &[("general.architecture", "llama"), ("general.type", "model")],
            10,
        );
        let mut bytes = std::fs::read(&p).unwrap();
        bytes[16..24].copy_from_slice(&4u64.to_le_bytes());
        let key = "tokenizer.ggml.tokens";
        bytes.extend((key.len() as u64).to_le_bytes());
        bytes.extend(key.as_bytes());
        bytes.extend(9u32.to_le_bytes());
        bytes.extend(8u32.to_le_bytes());
        bytes.extend(2u64.to_le_bytes());
        for _ in 0..2 {
            bytes.extend((3 * 1024 * 1024u64).to_le_bytes());
            bytes.resize(bytes.len() + 3 * 1024 * 1024, b'x');
        }
        let key = "adapter.type";
        let value = "lora";
        bytes.extend((key.len() as u64).to_le_bytes());
        bytes.extend(key.as_bytes());
        bytes.extend(8u32.to_le_bytes());
        bytes.extend((value.len() as u64).to_le_bytes());
        bytes.extend(value.as_bytes());
        std::fs::write(&p, &bytes).unwrap();
        let meta = metadata(&p).unwrap();
        assert_eq!(meta["complete"], true);
        assert_eq!(classify(&meta, "ordinary.gguf")["role"], "lora");
        std::fs::write(&p, &bytes[..bytes.len() - 3]).unwrap();
        assert!(metadata(&p).is_err());
        std::fs::remove_file(p).unwrap();
    }
    #[test]
    fn metadata_role_overrides_misleading_name_and_reads_late_keys() {
        let p = fixture(
            &[("general.architecture", "clip"), ("general.type", "model")],
            10,
        );
        let meta = metadata(&p).unwrap();
        assert_eq!(classify(&meta, "chat-model.gguf")["role"], "projector");
        std::fs::remove_file(p).unwrap();
        let p = fixture(
            &[
                ("general.architecture", "llama"),
                ("general.type", "adapter"),
                ("adapter.type", "lora"),
            ],
            10,
        );
        let meta = metadata(&p).unwrap();
        assert_eq!(classify(&meta, "DFlash.gguf")["role"], "lora");
        assert_eq!(meta["complete"], true);
        std::fs::remove_file(p).unwrap();
        assert_eq!(classify(&Value::Null, "ordinary.gguf")["role"], "unknown");
        assert_eq!(
            classify(&json!({"tensorCount":0}), "ordinary.gguf")["role"],
            "vocab"
        );
        assert_eq!(
            classify(
                &json!({"architecture":"llama","fields":{"general.type":"model"},"complete":false}),
                "ordinary.gguf"
            )["role"],
            "unknown"
        );
    }
    #[test]
    fn rejects_non_gguf_and_incompatible_networks() {
        let p = std::env::temp_dir().join(format!("gguf-{}", uuid::Uuid::new_v4()));
        std::fs::write(&p, b"notgguf").unwrap();
        assert!(metadata(&p).is_err());
        std::fs::remove_file(p).unwrap();
        assert!(!same_model(
            &json!({"architecture":"qwen3","blocks":36,"embedding":4096}),
            &json!({"architecture":"qwen3","blocks":32,"embedding":4096})
        ));
    }
}
