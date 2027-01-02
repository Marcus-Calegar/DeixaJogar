//! Instala sozinho o que falta: o FFmpeg (vídeo) e o driver do controle virtual.
//! Versões fixas e conferidas por SHA-256 antes de usar.
use crate::state::AppState;
use serde::Serialize;
use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::sync::Arc;
use std::time::Duration;
use tokio::process::Command;
use tracing::{info, warn};

pub struct Download {
    url: &'static str,
    sha256: &'static str,
    bytes: u64,
}

const FFMPEG: Download = Download {
    url: "https://github.com/GyanD/codexffmpeg/releases/download/8.1.2/ffmpeg-8.1.2-essentials_build.zip",
    sha256: "db580001caa24ac104c8cb856cd113a87b0a443f7bdf47d8c12b1d740584a2ec",
    bytes: 109_728_040,
};
const DRIVER: Download = Download {
    url: "https://github.com/nefarius/ViGEmBus/releases/download/v1.22.0/ViGEmBus_1.22.0_x64_x86_arm64.exe",
    sha256: "89220a7865076b342892f98865f3499fb7c4cfd673159e89d352c360fd014c6a",
    bytes: 6_278_576,
};

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(tag = "state", rename_all = "snake_case")]
pub enum Status {
    Ready,
    Missing,
    Working { percent: u8 },
    Failed { message: String },
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct SetupState {
    pub video: Status,
    pub controller: Status,
}

/// Comando sem janela de console piscando na tela.
pub fn quiet(program: impl AsRef<std::ffi::OsStr>) -> Command {
    let mut cmd = Command::new(program);
    cmd.stdin(Stdio::null()).kill_on_drop(true);
    #[cfg(windows)]
    cmd.creation_flags(0x0800_0000);
    cmd
}

/// FFmpeg a usar: ao lado do programa, baixado pelo app ou instalado no PC.
pub async fn find_ffmpeg(data_dir: &Path) -> Option<PathBuf> {
    let name = if cfg!(windows) { "ffmpeg.exe" } else { "ffmpeg" };
    let beside = std::env::current_exe().ok().and_then(|e| Some(e.parent()?.join(name)));
    for candidate in [beside, Some(data_dir.join(name)), Some(PathBuf::from("ffmpeg"))]
        .into_iter()
        .flatten()
    {
        let out = quiet(&candidate).args(["-hide_banner", "-filters"]).output().await;
        // No Windows só serve um que capture a tela; versões antigas não capturam janelas
        if out.is_ok_and(|o| o.status.success() && (!cfg!(windows) || captures_windows(&o.stdout))) {
            return Some(candidate);
        }
    }
    None
}

/// `gfxcapture` (FFmpeg 8.1+) captura uma janela só; `ddagrab`, a tela inteira.
fn captures_windows(filters: &[u8]) -> bool {
    let text = String::from_utf8_lossy(filters);
    let has = |name| text.lines().any(|l| l.split_whitespace().nth(1) == Some(name));
    has("ddagrab") && has("gfxcapture")
}

async fn fetch(d: &Download, dest: &Path, progress: impl Fn(u8)) -> Result<(), String> {
    let part = dest.with_extension("parte");
    // O curl vem com o Windows 10 e 11
    let mut child = quiet("curl")
        .args(["-fsSL", "--retry", "3", "--connect-timeout", "15", "-o"])
        .arg(&part)
        .arg(d.url)
        .spawn()
        .map_err(|e| format!("não consegui iniciar o download ({e})"))?;
    let status = loop {
        tokio::select! {
            s = child.wait() => break s.map_err(|e| e.to_string())?,
            _ = tokio::time::sleep(Duration::from_millis(300)) => {
                let now = std::fs::metadata(&part).map_or(0, |m| m.len());
                progress((now * 100 / d.bytes).min(99) as u8);
            }
        }
    };
    if !status.success() {
        return Err("o download falhou. Confira sua internet".into());
    }
    let file = part.clone();
    let hash = tokio::task::spawn_blocking(move || {
        let data = std::fs::read(file)?;
        let digest = ring::digest::digest(&ring::digest::SHA256, &data);
        std::io::Result::Ok(digest.as_ref().iter().map(|b| format!("{b:02x}")).collect::<String>())
    })
    .await
    .map_err(|e| e.to_string())?
    .map_err(|e| e.to_string())?;
    if hash != d.sha256 {
        let _ = std::fs::remove_file(&part);
        return Err("o arquivo baixado veio diferente do esperado e foi descartado".into());
    }
    std::fs::rename(&part, dest).map_err(|e| e.to_string())
}

async fn install_ffmpeg(data_dir: &Path, progress: impl Fn(u8)) -> Result<(), String> {
    std::fs::create_dir_all(data_dir).map_err(|e| e.to_string())?;
    let zip = data_dir.join("ffmpeg.zip");
    fetch(&FFMPEG, &zip, progress).await?;
    // O tar do Windows abre ZIP; só o programa principal interessa
    let status = quiet("tar")
        .args(["-xf", "ffmpeg.zip", "--strip-components", "2"])
        .arg("ffmpeg-8.1.2-essentials_build/bin/ffmpeg.exe")
        .current_dir(data_dir)
        .status()
        .await
        .map_err(|e| e.to_string())?;
    let _ = std::fs::remove_file(&zip);
    if !status.success() {
        return Err("não consegui abrir o arquivo baixado".into());
    }
    Ok(())
}

async fn install_driver(data_dir: &Path, progress: impl Fn(u8)) -> Result<(), String> {
    std::fs::create_dir_all(data_dir).map_err(|e| e.to_string())?;
    let exe = data_dir.join("controle-virtual.exe");
    fetch(&DRIVER, &exe, &progress).await?;
    progress(99);
    // Instalar driver exige administrador: o Windows mostra a pergunta dele, e é só um "Sim"
    let script = "$p = Start-Process -FilePath $env:DJ_DRIVER -ArgumentList '/exenoui','/qn','/norestart' \
                  -Verb RunAs -Wait -PassThru; exit $p.ExitCode";
    let status = quiet("powershell")
        .args(["-NoProfile", "-NonInteractive", "-Command", script])
        .env("DJ_DRIVER", &exe)
        .status()
        .await
        .map_err(|e| e.to_string())?;
    let _ = std::fs::remove_file(&exe);
    match status.code() {
        // 3010: instalado, pede para reiniciar; 1638: já havia uma versão
        Some(0 | 3010 | 1638) => Ok(()),
        code => Err(format!("a instalação não terminou (código {code:?}). Clique em Sim quando o Windows perguntar")),
    }
}

pub async fn detect(state: &AppState) {
    let video = match find_ffmpeg(&state.config.data_dir).await {
        Some(path) => {
            *state.ffmpeg.lock().unwrap() = Some(path);
            Status::Ready
        }
        None => Status::Missing,
    };
    let controller = if state.gamepad.recheck_driver() {
        Status::Ready
    } else {
        Status::Missing
    };
    state.setup.send_modify(|s| {
        s.video = video;
        s.controller = controller;
    });
    state.emit().await;
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Part {
    Video,
    Controller,
}

/// Instala uma parte em segundo plano. Chamar duas vezes não baixa duas vezes.
pub fn install(state: &Arc<AppState>, part: Part) {
    let started = state.setup.send_if_modified(|s| {
        let slot = s.part(part);
        let can = matches!(slot, Status::Missing | Status::Failed { .. });
        if can {
            *slot = Status::Working { percent: 0 };
        }
        can
    });
    if !started {
        return;
    }
    let state = Arc::clone(state);
    tokio::spawn(async move {
        state.emit().await;
        let handle = tokio::runtime::Handle::current();
        let progress = |percent: u8| {
            if state.setup.send_if_modified(|s| {
                let next = Status::Working { percent };
                let changed = *s.part(part) != next;
                *s.part(part) = next;
                changed
            }) {
                let state = Arc::clone(&state);
                handle.spawn(async move { state.emit().await });
            }
        };
        let dir = state.config.data_dir.clone();
        let result = match part {
            _ if !cfg!(windows) => Err("a instalação automática é só para Windows".to_string()),
            Part::Video => install_ffmpeg(&dir, progress).await,
            Part::Controller => install_driver(&dir, progress).await,
        };
        if let Err(e) = &result {
            warn!("Instalação ({part:?}) falhou: {e}");
        }
        detect(&state).await;
        let missing = *state.setup.borrow().clone().part(part) != Status::Ready;
        if missing {
            let message = result.err().unwrap_or_else(|| "instalou, mas não respondeu. Reinicie o PC".into());
            state.setup.send_modify(|s| *s.part(part) = Status::Failed { message });
        } else {
            info!("Instalação pronta: {part:?}");
            state.setup_finished(part).await;
        }
        state.emit().await;
    });
}

impl SetupState {
    pub fn part(&mut self, part: Part) -> &mut Status {
        match part {
            Part::Video => &mut self.video,
            Part::Controller => &mut self.controller,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn finds_screen_capture_support() {
        let old = " ... ddagrab           |->V       Grab Windows Desktop images";
        let new = format!("{old}\n ... gfxcapture        |->V       Capture graphics/screen content");
        assert!(captures_windows(new.as_bytes()));
        assert!(!captures_windows(old.as_bytes()), "sem captura de janela não serve");
    }

    #[test]
    fn downloads_are_pinned() {
        for d in [&FFMPEG, &DRIVER] {
            assert!(d.url.starts_with("https://github.com/"));
            assert!(!d.url.contains("latest"), "versão móvel quebraria a conferência");
            assert_eq!(d.sha256.len(), 64);
        }
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn tampered_download_is_discarded() {
        let dir = std::env::temp_dir().join(format!("dj-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir(&dir).unwrap();
        std::fs::write(dir.join("origem"), b"conteudo").unwrap();
        let url: &'static str = format!("file://{}", dir.join("origem").display()).leak();
        let good = ring::digest::digest(&ring::digest::SHA256, b"conteudo");
        let good: &'static str = good.as_ref().iter().map(|b| format!("{b:02x}")).collect::<String>().leak();
        let d = |sha256| Download { url, sha256, bytes: 8 };
        let dest = dir.join("saida");
        assert!(fetch(&d(FFMPEG.sha256), &dest, |_| {}).await.is_err());
        assert!(!dest.exists());
        fetch(&d(good), &dest, |_| {}).await.unwrap();
        assert_eq!(std::fs::read(&dest).unwrap(), b"conteudo");
        std::fs::remove_dir_all(&dir).unwrap();
    }
}
