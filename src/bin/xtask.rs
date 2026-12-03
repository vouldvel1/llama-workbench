#[path = "../distribution.rs"]
mod distribution;
#[path = "../release_notes.rs"]
mod release_notes;
use anyhow::{Context, Result, bail};
use sha2::{Digest, Sha256};
use std::{
    fs,
    io::{Read, Write},
    path::Path,
};
fn main() -> Result<()> {
    let args = std::env::args().skip(1).collect::<Vec<_>>();
    if args.len() == 3 && args[0] == "notes" {
        let changelog =
            fs::read_to_string(Path::new(env!("CARGO_MANIFEST_DIR")).join("CHANGELOG.md"))?;
        let notes = release_notes::extract(&changelog, &args[1])?;
        fs::write(&args[2], notes)?;
        return Ok(());
    }
    if args.len() != 3 || args[0] != "package" {
        bail!("xtask package <binary> <windows-x86_64|linux-x86_64|linux-aarch64>")
    }
    let binary = Path::new(&args[1]);
    let target = &args[2];
    if !binary.is_file() {
        bail!("Binary does not exist")
    }
    let windows = target.starts_with("windows-");
    if !["windows-x86_64", "linux-x86_64", "linux-aarch64"].contains(&target.as_str()) {
        bail!("Unsupported target")
    }
    let root = Path::new(env!("CARGO_MANIFEST_DIR"));
    let release = root.join("release");
    fs::create_dir_all(&release)?;
    let mut files = vec![(
        if windows {
            "llama-workbench.exe"
        } else {
            "llama-workbench"
        }
        .to_owned(),
        fs::read(binary)?,
        true,
    )];
    for name in distribution::FILES {
        files.push((
            (*name).into(),
            fs::read(root.join(name)).context(*name)?,
            name.ends_with(".sh") || *name == "bin/llama-workbench",
        ));
    }
    let name = format!(
        "llama-workbench-{target}.{}",
        if windows { "zip" } else { "tar.gz" }
    );
    let archive = release.join(&name);
    if windows {
        let file = fs::File::create(&archive)?;
        let mut zip = zip::ZipWriter::new(file);
        for (name, data, executable) in &files {
            zip.start_file(
                name,
                zip::write::SimpleFileOptions::default()
                    .compression_method(zip::CompressionMethod::Deflated)
                    .unix_permissions(if *executable { 0o755 } else { 0o644 }),
            )?;
            zip.write_all(data)?;
        }
        zip.finish()?;
    } else {
        let file = fs::File::create(&archive)?;
        let gz = flate2::write::GzEncoder::new(file, flate2::Compression::default());
        let mut tar = tar::Builder::new(gz);
        for (name, data, exec) in &files {
            let mut header = tar::Header::new_gnu();
            header.set_size(data.len() as u64);
            header.set_mode(if *exec { 0o755 } else { 0o644 });
            header.set_mtime(0);
            header.set_cksum();
            tar.append_data(&mut header, name, data.as_slice())?;
        }
        tar.into_inner()?.finish()?;
    }
    let mut h = Sha256::new();
    let mut file = fs::File::open(&archive)?;
    let mut buf = vec![0; 1024 * 1024];
    loop {
        let n = file.read(&mut buf)?;
        if n == 0 {
            break;
        }
        h.update(&buf[..n]);
    }
    fs::write(
        release.join(format!("{name}.sha256")),
        format!("{:x}  {name}\n", h.finalize()),
    )?;
    println!(
        "{} · {} files · {} bytes",
        archive.display(),
        files.len(),
        fs::metadata(&archive)?.len()
    );
    Ok(())
}
