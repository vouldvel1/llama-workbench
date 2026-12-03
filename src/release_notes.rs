use anyhow::{Result, bail};
pub fn extract(changelog: &str, version: &str) -> Result<String> {
    let version = version.trim_start_matches('v');
    let heading = format!("## {version}");
    let mut found = false;
    let mut lines = vec![];
    for line in changelog.lines() {
        if line.starts_with("## ") {
            if found {
                break;
            }
            if line.trim() == heading {
                found = true;
            }
            continue;
        }
        if found {
            lines.push(line);
        }
    }
    let body = lines.join("\n").trim().to_owned();
    if !found || body.is_empty() {
        bail!("Нет описания выпуска {version} в CHANGELOG.md")
    }
    Ok(format!("{body}\n"))
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn release_has_only_its_own_notes() {
        let all =
            "# История изменений\n\n## 3.0.1\n\n- New\n\n### Details\nText\n\n## 3.0.0\n- Old\n";
        let notes = extract(all, "v3.0.1").unwrap();
        assert_eq!(notes, "- New\n\n### Details\nText\n");
        assert!(!notes.contains("Old"));
        assert!(!notes.contains("История"));
        assert!(extract(all, "9.0.0").is_err());
    }
}
