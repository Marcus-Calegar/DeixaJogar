param(
    [switch]$Tailscale
)

$ErrorActionPreference = 'Continue'

$projectRoot = Split-Path -Parent $PSScriptRoot
Set-Location $projectRoot

# Carrega variaveis locais do arquivo .env (se existir)
$envFile = Join-Path $projectRoot '.env'
if (Test-Path $envFile) {
    Get-Content $envFile | ForEach-Object {
        $line = $_.Trim()
        if ($line -and -not $line.StartsWith('#') -and $line.Contains('=')) {
            $parts = $line.Split('=', 2)
            $key = $parts[0].Trim()
            $val = $parts[1].Trim().Trim('"').Trim("'")
            if ($key -and -not (Test-Path "Env:$key")) {
                Set-Item -Path "Env:$key" -Value $val
            }
        }
    }
}

$port = if ($env:DEIXAJOGAR_PORT) { $env:DEIXAJOGAR_PORT } else { '7878' }
$tsPort = if ($env:DEIXAJOGAR_TAILSCALE_HTTPS_PORT) { $env:DEIXAJOGAR_TAILSCALE_HTTPS_PORT } else { '8443' }

$procs = @(Get-Process -Name 'deixajogar' -ErrorAction SilentlyContinue)
if ($procs.Count -eq 0) {
    Write-Host 'DeixaJogar nao esta em execucao.' -ForegroundColor Yellow
} else {
    $hostPids = @($procs | ForEach-Object { $_.Id })
    Write-Host "Encerrando sessoes ativas em http://127.0.0.1:$port..." -ForegroundColor Cyan
    try {
        Invoke-WebRequest -Uri "http://127.0.0.1:$port/api/host/session/stop" -Method Post -UseBasicParsing -TimeoutSec 3 | Out-Null
    } catch {
        # Servidor pode ja estar saindo ou em outra porta
    }
    Start-Sleep -Milliseconds 300

    # Encontra apenas processos ffmpeg filhos do deixajogar antes de encerra-lo
    $childFfmpeg = @(Get-CimInstance Win32_Process -Filter "Name = 'ffmpeg.exe'" -ErrorAction SilentlyContinue |
        Where-Object { $hostPids -contains $_.ParentProcessId })

    foreach ($p in $procs) {
        try {
            Stop-Process -Id $p.Id -Force -ErrorAction Stop
            Write-Host "DeixaJogar encerrado (PID: $($p.Id))." -ForegroundColor Green
        } catch {
            Write-Host "Nao foi possivel encerrar PID $($p.Id): $($_.Exception.Message)" -ForegroundColor Red
        }
    }

    foreach ($f in $childFfmpeg) {
        try {
            Stop-Process -Id $f.ProcessId -Force -ErrorAction Stop
            Write-Host "FFmpeg filho encerrado (PID: $($f.ProcessId))." -ForegroundColor Green
        } catch {
            # Provavelmente ja encerrou junto com o pai
        }
    }
}

if ($Tailscale) {
    if (Get-Command tailscale -ErrorAction SilentlyContinue) {
        Write-Host "Desativando tailscale serve na porta HTTPS $tsPort..." -ForegroundColor Cyan
        tailscale serve --https=$tsPort off
    } else {
        Write-Host 'Aviso: tailscale nao encontrado no PATH.' -ForegroundColor Yellow
    }
}
