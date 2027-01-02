//! Checagem guiada do que o anfitrião precisa ter funcionando, com a correção de cada item.
use serde::Serialize;
use std::process::Stdio;
use std::time::Duration;
use tokio::process::Command;

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Level {
    Ok,
    /// Funciona, mas com alguma perda.
    Warn,
    /// Impede de jogar.
    Error,
}

#[derive(Debug, Clone, Serialize)]
pub struct Check {
    pub name: &'static str,
    pub level: Level,
    pub detail: String,
    /// Comando para copiar, quando existe.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub fix: Option<String>,
}

fn check(name: &'static str, level: Level, detail: &str, fix: Option<&str>) -> Check {
    Check {
        name,
        level,
        detail: detail.to_string(),
        fix: fix.map(str::to_string),
    }
}

/// Saída (stdout + stderr) de um comando fixo; `None` se não existe ou demorou demais.
async fn output(program: &str, args: &[&str]) -> Option<String> {
    let mut cmd = Command::new(program);
    cmd.args(args).stdin(Stdio::null()).kill_on_drop(true);
    #[cfg(windows)]
    cmd.creation_flags(0x0800_0000); // sem abrir janela de console
    let out = tokio::time::timeout(Duration::from_secs(5), cmd.output())
        .await
        .ok()?
        .ok()?;
    Some(format!(
        "{}{}",
        String::from_utf8_lossy(&out.stdout),
        String::from_utf8_lossy(&out.stderr)
    ))
}

/// Interpreta `ffmpeg -filters` e um teste real do NVENC.
fn ffmpeg_checks(filters: Option<&str>, nvenc_test: Option<&str>) -> Vec<Check> {
    let install = Some("winget install Gyan.FFmpeg");
    let Some(filters) = filters else {
        let detail = "FFmpeg não encontrado. Sem ele não há vídeo. Instale e reabra o DeixaJogar.";
        return vec![check("Captura de tela", Level::Error, detail, install)];
    };
    let has_ddagrab = filters
        .lines()
        .any(|l| l.split_whitespace().nth(1) == Some("ddagrab"));
    if !has_ddagrab {
        let detail = "Este FFmpeg não captura a tela (falta ddagrab). Instale a versão completa.";
        return vec![check("Captura de tela", Level::Error, detail, install)];
    }
    // O FFmpeg não imprime nada com -loglevel error quando o encoder abre
    let encoder = if nvenc_test.is_some_and(|t| t.trim().is_empty()) {
        check("Placa de vídeo", Level::Ok, "Vídeo codificado pela placa NVIDIA.", None)
    } else {
        let detail = "Sem NVIDIA disponível: o vídeo usa o processador. Funciona, mas pesa mais. \
                      Se ficar lento, use 720p na qualidade.";
        check("Placa de vídeo", Level::Warn, detail, None)
    };
    vec![
        check("Captura de tela", Level::Ok, "FFmpeg pronto.", None),
        encoder,
    ]
}

/// Interpreta `tailscale status --json` e `tailscale serve status`.
fn tailscale_checks(
    status: Option<&str>,
    serve: Option<&str>,
    port: u16,
    serve_command: &str,
) -> Vec<Check> {
    let Some(status) = status else {
        let detail = "Tailscale não encontrado. Ele leva o convite a quem está fora de casa.";
        let fix = Some("winget install Tailscale.Tailscale");
        return vec![check("Acesso dos amigos", Level::Error, detail, fix)];
    };
    let state = serde_json::from_str::<serde_json::Value>(status)
        .ok()
        .and_then(|v| v["BackendState"].as_str().map(str::to_string));
    if state.as_deref() != Some("Running") {
        let detail = "O Tailscale está instalado, mas desconectado.";
        let fix = Some("tailscale up");
        return vec![check("Acesso dos amigos", Level::Error, detail, fix)];
    }
    let target = format!(":{port}");
    if !serve.is_some_and(|s| s.lines().any(|l| l.contains("proxy") && l.trim_end().ends_with(&target))) {
        let detail = "Tailscale conectado, mas o DeixaJogar ainda não está publicado nele.";
        let fix = Some(serve_command);
        return vec![check("Acesso dos amigos", Level::Error, detail, fix)];
    }
    let detail = "Publicado no Tailscale. É só mandar o link.";
    vec![check("Acesso dos amigos", Level::Ok, detail, None)]
}

fn firewall_check(rules: Option<&str>) -> Check {
    let name = "Firewall do Windows";
    match rules {
        Some(r) if r.contains("DeixaJogar") => check(name, Level::Ok, "Vídeo liberado para os amigos.", None),
        _ => check(
            name,
            Level::Warn,
            "Sem regra para o DeixaJogar. Se o amigo entra mas o vídeo não chega, rode este script.",
            Some(r"powershell -ExecutionPolicy Bypass -File .\scripts\liberar-firewall.ps1"),
        ),
    }
}

pub async fn run(vigem_ready: bool, port: u16, serve_command: &str) -> Vec<Check> {
    let nvenc_args = [
        "-hide_banner", "-loglevel", "error", "-f", "lavfi", "-i", "color=s=640x360:r=30",
        "-frames:v", "1", "-c:v", "h264_nvenc", "-f", "null", "-",
    ];
    let firewall_args = ["advfirewall", "firewall", "show", "rule", "name=DeixaJogar (video)"];
    let (filters, nvenc, ts_status, ts_serve, firewall) = tokio::join!(
        output("ffmpeg", &["-hide_banner", "-filters"]),
        output("ffmpeg", &nvenc_args),
        output("tailscale", &["status", "--json"]),
        output("tailscale", &["serve", "status"]),
        output("netsh", &firewall_args),
    );

    let mut list = ffmpeg_checks(filters.as_deref(), nvenc.as_deref());
    list.push(if vigem_ready {
        check("Controle virtual", Level::Ok, "Driver pronto.", None)
    } else {
        check(
            "Controle virtual",
            Level::Error,
            "Sem o driver, o amigo vê o jogo mas não controla nada. Instale e reabra o DeixaJogar.",
            Some("winget install Nefarius.ViGEmBus"),
        )
    });
    list.extend(tailscale_checks(
        ts_status.as_deref(),
        ts_serve.as_deref(),
        port,
        serve_command,
    ));
    list.push(firewall_check(firewall.as_deref()));
    list
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ffmpeg_states() {
        let full = " ... ddagrab           |->V       Grab Windows Desktop images";
        assert_eq!(ffmpeg_checks(None, None)[0].level, Level::Error);
        assert!(ffmpeg_checks(None, None)[0].fix.is_some());
        assert_eq!(ffmpeg_checks(Some(" ... scale V->V"), None)[0].level, Level::Error);
        let nv = ffmpeg_checks(Some(full), Some(""));
        assert!(nv.iter().all(|c| c.level == Level::Ok));
        let cpu = ffmpeg_checks(Some(full), Some("Cannot load nvcuda.dll"));
        assert_eq!(cpu[1].level, Level::Warn);
    }

    #[test]
    fn tailscale_states() {
        let cmd = "tailscale serve --bg --https=8443 http://127.0.0.1:7878";
        let level = |st, sv| {
            let c = tailscale_checks(st, sv, 7878, cmd).remove(0);
            (c.level, c.fix)
        };
        let on = Some(r#"{"BackendState":"Running"}"#);
        let served = "https://seu-pc.sua-tailnet.ts.net:8443 (tailnet only)\n|-- / proxy http://127.0.0.1:7878\n";
        assert_eq!(level(None, None).0, Level::Error);
        assert_eq!(level(Some(r#"{"BackendState":"Stopped"}"#), None).1.as_deref(), Some("tailscale up"));
        assert_eq!(level(on, Some("No serve config")).1.as_deref(), Some(cmd));
        let other_port = served.replace("7878", "3000");
        assert_eq!(level(on, Some(&other_port)).0, Level::Error);
        assert_eq!(level(on, Some(served)), (Level::Ok, None));
    }

    #[test]
    fn firewall_is_only_a_warning() {
        assert_eq!(firewall_check(Some("Rule Name: DeixaJogar (video)")).level, Level::Ok);
        assert_eq!(firewall_check(Some("No rules match")).level, Level::Warn);
        assert_eq!(firewall_check(None).level, Level::Warn);
    }
}
