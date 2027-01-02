param(
    [switch]$Tailscale
)

$ErrorActionPreference = 'Stop'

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

if ($env:CARGO_HOME) {
    $cargoBin = Join-Path $env:CARGO_HOME 'bin'
    if ((Test-Path $cargoBin) -and ($env:PATH -notlike "*$cargoBin*")) {
        $env:PATH = "$cargoBin;$env:PATH"
    }
}

$port = if ($env:DEIXAJOGAR_PORT) { $env:DEIXAJOGAR_PORT } else { '7878' }
$tsPort = if ($env:DEIXAJOGAR_TAILSCALE_HTTPS_PORT) { $env:DEIXAJOGAR_TAILSCALE_HTTPS_PORT } else { '8443' }
$panelUrl = "http://127.0.0.1:$port/host.html"

$existing = Get-Process -Name 'deixajogar' -ErrorAction SilentlyContinue
if ($existing) {
    Write-Host "DeixaJogar ja esta em execucao (PID: $($existing.Id -join ', '))." -ForegroundColor Yellow
    Write-Host "Abrindo painel: $panelUrl" -ForegroundColor Cyan
    Start-Process $panelUrl
    exit 0
}

$releaseExe = Join-Path $projectRoot 'target\release\deixajogar.exe'
if (Get-Command cargo -ErrorAction SilentlyContinue) {
    Write-Host 'Compilando DeixaJogar (release, se necessario)...' -ForegroundColor Cyan
    cargo build --release --locked
    if ($LASTEXITCODE -ne 0) {
        throw "Falha ao compilar o DeixaJogar (codigo $LASTEXITCODE)."
    }
} elseif (-not (Test-Path $releaseExe)) {
    throw 'Cargo nao encontrado e target\release\deixajogar.exe nao existe. Instale o Rust (https://rustup.rs).'
}

if (-not (Test-Path $releaseExe)) {
    throw "Executavel nao encontrado: $releaseExe"
}

$logsDir = Join-Path $projectRoot 'logs'
if (-not (Test-Path $logsDir)) {
    New-Item -ItemType Directory -Path $logsDir | Out-Null
}
$outLog = Join-Path $logsDir 'deixajogar.log'
$errLog = Join-Path $logsDir 'deixajogar.err.log'

if (-not $env:RUST_LOG) {
    $env:RUST_LOG = 'info,deixajogar=debug'
}

Write-Host 'Iniciando DeixaJogar em segundo plano...' -ForegroundColor Cyan
$proc = Start-Process `
    -FilePath $releaseExe `
    -WorkingDirectory $projectRoot `
    -WindowStyle Hidden `
    -RedirectStandardOutput $outLog `
    -RedirectStandardError $errLog `
    -PassThru

$ready = $false
for ($i = 0; $i -lt 60; $i++) {
    if ($proc.HasExited) {
        break
    }
    try {
        $resp = Invoke-WebRequest -Uri "http://127.0.0.1:$port/api/me" -UseBasicParsing -TimeoutSec 2
        if ($resp.StatusCode -eq 200) {
            $ready = $true
            break
        }
    } catch {
        Start-Sleep -Milliseconds 500
    }
}

if (-not $ready) {
    Write-Host 'O servidor nao respondeu em 30 s.' -ForegroundColor Red
    if (Test-Path $errLog) {
        Write-Host '--- Ultimas linhas de logs\deixajogar.err.log ---' -ForegroundColor Yellow
        Get-Content $errLog -Tail 20
    }
    if (Test-Path $outLog) {
        Write-Host '--- Ultimas linhas de logs\deixajogar.log ---' -ForegroundColor Yellow
        Get-Content $outLog -Tail 20
    }
    exit 1
}

if ($Tailscale) {
    if (Get-Command tailscale -ErrorAction SilentlyContinue) {
        Write-Host "Ativando tailscale serve na porta HTTPS $tsPort..." -ForegroundColor Cyan
        tailscale serve --bg --https=$tsPort "http://127.0.0.1:$port"
    } else {
        Write-Host 'Aviso: tailscale nao encontrado no PATH.' -ForegroundColor Yellow
    }
}

Write-Host "DeixaJogar iniciado com sucesso (PID: $($proc.Id))." -ForegroundColor Green
Write-Host "Painel : $panelUrl"
Write-Host "Logs   : logs\deixajogar.log e logs\deixajogar.err.log"
Write-Host 'Parar  : execute Parar.cmd (ou .\scripts\parar.ps1)'
Start-Process $panelUrl
