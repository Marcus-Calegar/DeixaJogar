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
    # Abre o painel quando o servidor responder (a compilação pode demorar)
    for ($i = 0; $i -lt 600; $i++) {
        try {
            Invoke-WebRequest "http://127.0.0.1:$p/api/me" -UseBasicParsing -TimeoutSec 2 | Out-Null
            Start-Process "http://127.0.0.1:$p/host.html"
            break
        } catch { Start-Sleep -Milliseconds 500 }
    }
} -ArgumentList $port | Out-Null

# Com o Rust instalado, passa sempre pelo cargo: ele so recompila se o codigo mudou e evita
# rodar um executavel antigo sem as correcoes baixadas.
if (Get-Command cargo -ErrorAction SilentlyContinue) {
    Write-Host "Iniciando DeixaJogar (release, compilando se necessario)..." -ForegroundColor Cyan
    cargo run --release --locked
} elseif (Test-Path $releaseExe) {
    Write-Host "Cargo nao encontrado; usando o executavel existente: $releaseExe" -ForegroundColor Yellow
    & $releaseExe
} else {
    throw "Instale o Rust (https://rustup.rs) para compilar o DeixaJogar."
}
