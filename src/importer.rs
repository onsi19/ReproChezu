use std::collections::HashSet;
use std::path::{Path, PathBuf};
use std::sync::mpsc::Sender;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use yt_dlp::client::deps::Libraries;
use yt_dlp::Youtube;

#[derive(Debug)]
pub enum ImportMessage {
    Progress {
        current: usize,
        total: usize,
        track: String,
    },
    Downloaded(PathBuf),
    Complete(Result<Vec<PathBuf>, String>),
}

pub async fn import_from_url(
    url: &str,
    sender: &Sender<ImportMessage>,
    output_dir: &Path,
    quality: &str,
    cancelled: Arc<AtomicBool>,
) -> Result<Vec<PathBuf>, String> {
    if !url.starts_with("http://") && !url.starts_with("https://") {
        return Err("Introduce una URL HTTP o HTTPS valida.".to_string());
    }
    download_direct_url(url, sender, output_dir, quality, cancelled).await
}

async fn create_youtube(output_dir: &Path) -> Result<(Youtube, Libraries), String> {
    tokio::fs::create_dir_all(output_dir)
        .await
        .map_err(|error| format!("No se pudo crear la carpeta de descargas: {}", error))?;

    let libs_dir = output_dir.join("libs");
    tokio::fs::create_dir_all(&libs_dir)
        .await
        .map_err(|error| format!("No se pudo crear la carpeta de dependencias: {}", error))?;

    let executable = |name: &str| {
        if cfg!(windows) {
            libs_dir.join(format!("{}.exe", name))
        } else {
            libs_dir.join(name)
        }
    };

    let yt_dlp_path = find_youtube(&libs_dir).unwrap_or(executable("yt-dlp"));
    let yt_dlp_path = if yt_dlp_path.is_file() {
        yt_dlp_path
    } else {
        let ffmpeg_placeholder = find_ffmpeg(&libs_dir).unwrap_or(executable("ffmpeg"));
        let libraries = Libraries::new(yt_dlp_path.clone(), ffmpeg_placeholder);
        libraries
            .install_youtube()
            .await
            .map_err(|error| format!("No se pudo instalar yt-dlp: {}", error))?
    };

    let ffmpeg_path = find_ffmpeg(&libs_dir).ok_or_else(|| {
        "FFmpeg no encontrado. Coloca ffmpeg.exe en downloads/libs, en una carpeta del PATH, o vuelve a abrir la app desde la carpeta del proyecto."
            .to_string()
    })?;
    let libraries = Libraries::new(yt_dlp_path, ffmpeg_path);
    let youtube = Youtube::new(libraries.clone(), output_dir)
        .await
        .map_err(|error| format!("No se pudo iniciar yt-dlp: {}", error))?;

    Ok((youtube, libraries))
}

fn find_ffmpeg(libs_dir: &Path) -> Option<PathBuf> {
    let executable_name = if cfg!(windows) {
        "ffmpeg.exe"
    } else {
        "ffmpeg"
    };
    let mut candidates = vec![libs_dir.join(executable_name)];

    if let Ok(current_dir) = std::env::current_dir() {
        candidates.push(current_dir.join("downloads").join("libs").join(executable_name));
        candidates.push(current_dir.join("libs").join(executable_name));
        candidates.push(current_dir.join(executable_name));
    }
    if let Ok(executable_dir) = std::env::current_exe().map(|path| path.parent().map(Path::to_path_buf).unwrap_or_default()) {
        candidates.push(executable_dir.join("downloads").join("libs").join(executable_name));
        candidates.push(executable_dir.join("libs").join(executable_name));
        candidates.push(executable_dir.join(executable_name));
    }

    candidates.push(PathBuf::from(r"C:\ffmpeg\bin\ffmpeg.exe"));
    candidates.push(PathBuf::from(r"C:\Program Files\ffmpeg\bin\ffmpeg.exe"));
    candidates.push(PathBuf::from(r"C:\Program Files (x86)\ffmpeg\bin\ffmpeg.exe"));

    for candidate in candidates {
        if candidate.is_file() {
            return Some(candidate);
        }
    }

    find_in_path(executable_name)
}

fn find_youtube(libs_dir: &Path) -> Option<PathBuf> {
    let executable_name = if cfg!(windows) {
        "yt-dlp.exe"
    } else {
        "yt-dlp"
    };
    let mut candidates = vec![libs_dir.join(executable_name)];

    if let Ok(current_dir) = std::env::current_dir() {
        candidates.push(current_dir.join("downloads").join("libs").join(executable_name));
        candidates.push(current_dir.join("libs").join(executable_name));
    }
    if let Ok(executable_dir) = std::env::current_exe().map(|path| path.parent().map(Path::to_path_buf).unwrap_or_default()) {
        candidates.push(executable_dir.join("downloads").join("libs").join(executable_name));
        candidates.push(executable_dir.join("libs").join(executable_name));
    }

    for candidate in candidates {
        if candidate.is_file() {
            return Some(candidate);
        }
    }
    find_in_path(executable_name)
}

fn find_in_path(executable_name: &str) -> Option<PathBuf> {
    if let Some(paths) = std::env::var_os("PATH") {
        for directory in std::env::split_paths(&paths) {
            let candidate = directory.join(executable_name);
            if candidate.is_file() {
                return Some(candidate);
            }
        }
    }
    None
}

fn sanitize_filename(name: &str) -> String {
    name.chars()
        .map(|character| {
            if character.is_ascii_alphanumeric() || matches!(character, ' ' | '-' | '_' | '.') {
                character
            } else {
                '_'
            }
        })
        .take(120)
        .collect::<String>()
        .trim()
        .to_string()
}

async fn download_direct_url(
    url: &str,
    sender: &Sender<ImportMessage>,
    output_dir: &Path,
    quality: &str,
    cancelled: Arc<AtomicBool>,
) -> Result<Vec<PathBuf>, String> {
    let (_youtube, libraries) = create_youtube(output_dir).await?;
    let before = collect_mp3_files(output_dir).unwrap_or_default();

    let _ = sender.send(ImportMessage::Progress {
        current: 0,
        total: 100,
        track: "Obteniendo informacion del audio".to_string(),
    });

    let mut child = tokio::process::Command::new(&libraries.youtube)
        .args([
            "-x",
            "--no-playlist",
            "--no-warnings",
            "--no-overwrites",
            "--newline",
            "--progress",
            "--concurrent-fragments",
            "8",
            "--extractor-retries",
            "2",
            "--fragment-retries",
            "2",
            "--socket-timeout",
            "30",
            "-f",
            "bestaudio/best",
            "--audio-format",
            "mp3",
            "--audio-quality",
            quality,
            "--newline",
            "--no-color",
            "--print",
            "after_move:%(title)s",
            "-o",
            "%(title)s.%(ext)s",
            "-P",
        ])
        .arg(output_dir)
        .args([
            "--ffmpeg-location",
        ])
        .arg(&libraries.ffmpeg)
        .arg(url)
        .stdout(std::process::Stdio::piped())
        .stderr(std::process::Stdio::piped())
        .spawn()
        .map_err(|error| format!("Error al ejecutar yt-dlp: {}", error))?;

    use tokio::io::{AsyncBufReadExt, BufReader};

    let stdout = child
        .stdout
        .take()
        .ok_or_else(|| "No se pudo leer la salida de yt-dlp".to_string())?;
    let stderr = child
        .stderr
        .take()
        .ok_or_else(|| "No se pudo leer el progreso de yt-dlp".to_string())?;

    let mut stdout = BufReader::new(stdout).lines();
    let mut stderr = BufReader::new(stderr).lines();
    let sender_for_stderr = sender.clone();
    let cancelled_for_stderr = cancelled.clone();
    let progress_task = tokio::spawn(async move {
        while let Ok(Some(line)) = stderr.next_line().await {
            if cancelled_for_stderr.load(Ordering::Relaxed) {
                break;
            }
            if let Some(percent_text) = line.split_whitespace().find(|token| token.ends_with('%')) {
                if let Ok(percent) = percent_text.trim_end_matches('%').parse::<f32>() {
                    let _ = sender_for_stderr.send(ImportMessage::Progress {
                        current: percent.round().clamp(0.0, 100.0) as usize,
                        total: 100,
                        track: format!("Descargando: {:.1}%", percent),
                    });
                }
            }
        }
    });

    while let Ok(Some(line)) = stdout.next_line().await {
        if cancelled.load(Ordering::Relaxed) {
            let _ = child.start_kill();
            break;
        }
        let title = line.trim().to_string();
        let title = sanitize_filename(&title);
        let title = if title.is_empty() {
            "Audio descargado".to_string()
        } else {
            title
        };
        let _ = sender.send(ImportMessage::Progress {
            current: 100,
            total: 100,
            track: title,
        });
    }

    let status = child
        .wait()
        .await
        .map_err(|error| format!("Error al esperar a yt-dlp: {}", error))?;
    let _ = progress_task.await;
    if cancelled.load(Ordering::Relaxed) {
        return Err("Descarga cancelada".to_string());
    }
    if !status.success() {
        return Err("yt-dlp terminó con errores".to_string());
    }

    let after = collect_mp3_files(output_dir).unwrap_or_default();
    let mut result = Vec::new();
    for path in after.into_iter().filter(|path| !before.contains(path)) {
        let _ = sender.send(ImportMessage::Downloaded(path.clone()));
        result.push(path);
    }
    Ok(result)
}

fn collect_mp3_files(directory: &Path) -> std::io::Result<HashSet<PathBuf>> {
    let mut files = HashSet::new();
    let entries = std::fs::read_dir(directory)?;
    for entry in entries.flatten() {
        let path = entry.path();
        if path.is_file()
            && path
                .extension()
                .and_then(|extension| extension.to_str())
                .is_some_and(|extension| extension.eq_ignore_ascii_case("mp3"))
        {
            files.insert(path);
        }
    }
    Ok(files)
}
