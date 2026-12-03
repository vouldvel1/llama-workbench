use anyhow::{Context, Result, bail};
use serde_json::{Value, json};
use std::{fs::File, io::Read, path::Path};
struct Header {
    data: Vec<u8>,
    offset: usize,
}
impl Header {
    fn take(&mut self, n: usize) -> Result<&[u8]> {
        let end = self.offset.checked_add(n).context("GGUF overflow")?;
        let s = self
            .data
            .get(self.offset..end)
            .context("Неполный заголовок GGUF")?;
        self.offset = end;
        Ok(s)
    }
    fn u32(&mut self) -> Result<u32> {
        Ok(u32::from_le_bytes(self.take(4)?.try_into()?))
    }
    fn u64(&mut self) -> Result<u64> {
        Ok(u64::from_le_bytes(self.take(8)?.try_into()?))
    }
    fn string(&mut self) -> Result<String> {
        let n = self.u64()?;
        if n > 1024 * 1024 {
            bail!("Слишком длинная строка GGUF")
        }
        Ok(String::from_utf8(self.take(n as usize)?.to_vec())?)
    }
    fn skip(&mut self, t: u32, depth: usize) -> Result<()> {
        if depth > 8 {
            bail!("Слишком глубокий GGUF")
        }
        let n = match t {
            0 | 1 | 7 => 1,
            2 | 3 => 2,
            4..=6 => 4,
            10..=12 => 8,
            8 => {
                self.string()?;
                return Ok(());
            }
            9 => {
                let e = self.u32()?;
                let count = self.u64()?;
                if count > 10_000_000 {
                    bail!("Слишком большой массив GGUF")
                }
                for _ in 0..count {
                    self.skip(e, depth + 1)?;
                }
                return Ok(());
            }
            _ => bail!("Неизвестный тип GGUF"),
        };
        self.take(n)?;
        Ok(())
    }
}
pub fn metadata(file: impl AsRef<Path>) -> Result<Value> {
    let mut data = vec![];
    File::open(file)?
        .take(4 * 1024 * 1024)
        .read_to_end(&mut data)?;
    let mut h = Header { data, offset: 0 };
    if h.take(4)? != b"GGUF" {
        bail!("Нужен GGUF")
    }
    if ![2, 3].contains(&h.u32()?) {
        bail!("Нужен GGUF v2/v3")
    }
    h.u64()?;
    let count = h.u64()?;
    let mut result = json!({});
    for _ in 0..count.min(10000) {
        let key = h.string()?;
        let kind = h.u32()?;
        if key == "general.architecture" && kind == 8 {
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
        if result["architecture"].is_string()
            && result["blocks"].is_number()
            && result["embedding"].is_number()
            && result["maximum"].is_number()
        {
            break;
        }
    }
    Ok(result)
}
pub fn same_model(a: &Value, b: &Value) -> bool {
    ["architecture", "blocks", "embedding"]
        .iter()
        .all(|k| !a[*k].is_null() && a[*k] == b[*k])
}
#[cfg(test)]
mod tests {
    use super::*;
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
