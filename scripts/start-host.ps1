$ErrorActionPreference = 'Stop'

$projectRoot = Split-Path -Parent $PSScriptRoot
Set-Location $projectRoot

# Carrega variáveis locais do arquivo .env (se existir)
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

# Se o Rust estiver instalado em pasta customizada via CARGO_HOME, garante no PATH da sessão
if ($env:CARGO_HOME) {
    $cargoBin = Join-Path $env:CARGO_HOME 'bin'
    if ((Test-Path $cargoBin) -and ($env:PATH -notlike "*$cargoBin*")) {
        $env:PATH = "$cargoBin;$env:PATH"
    }
}

$port = if ($env:DEIXAJOGAR_PORT) { $env:DEIXAJOGAR_PORT } else { '7878' }
$releaseExe = Join-Path $projectRoot 'target\release\deixajogar.exe'

Start-Job -ScriptBlock {
    param($p)
    Start-Sleep -Seconds 2
    Start-Process "http://127.0.0.1:$p/host.html"
} -ArgumentList $port | Out-Null

if (Test-Path $releaseExe) {
    Write-Host "Iniciando DeixaJogar (release): $releaseExe" -ForegroundColor Cyan
    & $releaseExe
} else {
    Write-Host "Binario release nao encontrado; compilando e executando via cargo run..." -ForegroundColor Yellow
    cargo run --release
}
