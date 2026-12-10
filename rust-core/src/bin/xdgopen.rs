use std::{
    env, fs,
    io::Write,
    path::PathBuf,
    process,
};

fn extract_http_url() -> Option<String> {
    let mut found: Option<String> = None;
    for arg in env::args().skip(1) {
        let trimmed = arg.trim();
        if trimmed.starts_with("https://") || trimmed.starts_with("http://") {
            found = Some(trimmed.to_string());
            break;
        }
    }
    found
}

fn write_atomic_private(path: &PathBuf, content: &[u8]) -> std::io::Result<()> {
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent)?;
    }
    let tmp_name = format!(
        ".tmp-xdgopen-{}-{}",
        process::id(),
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.as_nanos())
            .unwrap_or(0)
    );
    let tmp_path = path
        .parent()
        .map(|p| p.join(&tmp_name))
        .unwrap_or_else(|| PathBuf::from(&tmp_name));

    let mut opts = fs::OpenOptions::new();
    opts.write(true).create_new(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        opts.mode(0o600);
    }

    let mut file = opts.open(&tmp_path)?;
    file.write_all(content)?;
    file.sync_all()?;
    drop(file);

    fs::rename(&tmp_path, path)?;
    Ok(())
}

fn main() {
    let Some(url) = extract_http_url() else {
        process::exit(0);
    };

    if let Ok(out_file) = env::var("CODEDROID_AUTH_URL_FILE") {
        let trimmed = out_file.trim();
        if !trimmed.is_empty() {
            let line = format!("{url}\n");
            if let Err(err) = write_atomic_private(&PathBuf::from(trimmed), line.as_bytes()) {
                eprintln!("xdgopen: failed writing auth URL capture file: {err}");
                process::exit(1);
            }
            process::exit(0);
        }
    }

    println!("{url}");
}
