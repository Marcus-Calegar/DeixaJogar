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

function Write-Check {
    param(
        [string]$Label,
        [bool]$Ok,
        [string]$Detail,
        [string]$Hint = ''
    )
    $tag = if ($Ok) { '[OK]   ' } else { '[FALTA]' }
    $color = if ($Ok) { 'Green' } else { 'Red' }
    Write-Host "$tag $Label - $Detail" -ForegroundColor $color
    if (-not $Ok -and $Hint) {
        Write-Host "        Como resolver: $Hint" -ForegroundColor Yellow
    }
}

Write-Host '============================================================'
Write-Host '  DeixaJogar - Diagnostico do Ambiente (Windows)'
Write-Host '============================================================'

# 1. Cargo / Rust
$cargoCmd = Get-Command cargo -ErrorAction SilentlyContinue
if ($cargoCmd) {
    $cargoVer = (& cargo --version 2>&1) -join ' '
    Write-Check 'Cargo (Rust)' $true $cargoVer
} else {
    Write-Check 'Cargo (Rust)' $false 'Nao encontrado no PATH' 'Instale em https://rustup.rs'
}

# 2. FFmpeg + ddagrab + h264_nvenc
$ffmpegCmd = Get-Command ffmpeg -ErrorAction SilentlyContinue
$hasDdagrab = $false
$hasNvenc = $false
if ($ffmpegCmd) {
    $ffVer = (& ffmpeg -hide_banner -version 2>&1 | Select-Object -First 1)
    Write-Check 'FFmpeg' $true "$ffVer"

    $filtersOut = (& ffmpeg -hide_banner -filters 2>&1 | Out-String)
    $hasDdagrab = $filtersOut -match '\bddagrab\b'
    Write-Check 'FFmpeg ddagrab' $hasDdagrab ($(if ($hasDdagrab) { 'Disponivel' } else { 'Ausente' })) 'Instale um FFmpeg completo (ex.: winget install Gyan.FFmpeg)'

    $encodersOut = (& ffmpeg -hide_banner -encoders 2>&1 | Out-String)
    $hasNvenc = $encodersOut -match '\bh264_nvenc\b'
    Write-Check 'FFmpeg h264_nvenc' $hasNvenc ($(if ($hasNvenc) { 'Disponivel' } else { 'Ausente (vai usar libx264)' })) 'Atualize o driver NVIDIA ou use FFmpeg completo'

    if ($hasDdagrab -and $hasNvenc) {
        $prevEap = $ErrorActionPreference
        $ErrorActionPreference = 'Continue'
        & ffmpeg -hide_banner -loglevel error -f lavfi -i 'ddagrab=output_idx=0:framerate=30' -frames:v 30 -c:v h264_nvenc -f null - 2>&1 | Out-Null
        $encExit = $LASTEXITCODE
        $ErrorActionPreference = $prevEap
        Write-Check 'Teste captura 30 quadros (ddagrab+nvenc)' ($encExit -eq 0) "exit=$encExit" 'Verifique o driver de video ou se ha monitor ativo (output_idx=0)'
    }
} else {
    Write-Check 'FFmpeg' $false 'Nao encontrado no PATH' 'Instale com: winget install Gyan.FFmpeg'
}

# 3. ViGEmBus
$vigemSvc = Get-Service -Name 'ViGEmBus' -ErrorAction SilentlyContinue
$vigemWinget = $false
if (Get-Command winget -ErrorAction SilentlyContinue) {
    $wgOut = (& winget list --id ViGEm.ViGEmBus 2>&1 | Out-String)
    $vigemWinget = $wgOut -match 'ViGEm\.ViGEmBus'
}
$vigemOk = ($null -ne $vigemSvc) -and ($vigemSvc.Status -eq 'Running')
$vigemDetail = if ($vigemSvc) {
    "Servico=$($vigemSvc.Status), StartType=$($vigemSvc.StartType), Winget=$vigemWinget"
} else {
    "Servico ausente, Winget=$vigemWinget"
}
Write-Check 'ViGEmBus (controle virtual)' $vigemOk $vigemDetail 'Abra PowerShell como Administrador, rode "winget install ViGEm.ViGEmBus" e reinicie o PC'

# 4. Firewall do Windows (necessario para amigos em outro dispositivo/Tailscale)
$fwRules = @()
$fwFilters = @(Get-NetFirewallApplicationFilter -ErrorAction SilentlyContinue |
    Where-Object { $_.Program -like '*deixajogar*' })
foreach ($flt in $fwFilters) {
    $rule = $flt | Get-NetFirewallRule -ErrorAction SilentlyContinue
    if ($rule -and $rule.Direction -eq 'Inbound' -and $rule.Action -eq 'Allow' -and $rule.Enabled -eq 'True') {
        $fwRules += $rule
    }
}
if ($fwRules.Count -eq 0) {
    $namedRule = Get-NetFirewallRule -DisplayName 'DeixaJogar (video)' -ErrorAction SilentlyContinue |
        Where-Object { $_.Direction -eq 'Inbound' -and $_.Action -eq 'Allow' -and $_.Enabled -eq 'True' }
    if ($namedRule) { $fwRules += $namedRule }
}
$fwOk = $fwRules.Count -gt 0
$fwDetail = if ($fwOk) {
    "Regra(s) ativa(s): $(($fwRules.DisplayName | Sort-Object -Unique) -join ', ')"
} else {
    'Nenhuma regra Inbound Allow para deixajogar.exe'
}
Write-Check 'Firewall do Windows (UDP WebRTC)' $fwOk $fwDetail 'Abra PowerShell como Administrador e rode: powershell -ExecutionPolicy Bypass -File .\scripts\liberar-firewall.ps1 (necessario para amigos em outro dispositivo/Tailscale verem a imagem)'

# 5. Tailscale
$tsCmd = Get-Command tailscale -ErrorAction SilentlyContinue
if ($tsCmd) {
    $tsVer = (& tailscale version 2>&1 | Select-Object -First 1)
    Write-Check 'Tailscale' $true "$tsVer"
} else {
    Write-Check 'Tailscale' $false 'Nao encontrado no PATH (opcional para uso local)' 'Instale em https://tailscale.com/download'
}

# 6. Servidor em execucao + /api/me
$srvProc = Get-Process -Name 'deixajogar' -ErrorAction SilentlyContinue
if ($srvProc) {
    Write-Check 'Processo deixajogar' $true "PID: $($srvProc.Id -join ', ')"
} else {
    Write-Check 'Processo deixajogar' $false 'Nao esta rodando' 'Execute Iniciar.cmd (ou .\scripts\iniciar.ps1)'
}

try {
    $me = Invoke-RestMethod -Uri "http://127.0.0.1:$port/api/me" -TimeoutSec 2
    Write-Check "API /api/me (porta $port)" $true "status=$($me.status), vigem_ready=$($me.vigem_ready)"
} catch {
    Write-Check "API /api/me (porta $port)" $false 'Sem resposta' 'Inicie o servidor com Iniciar.cmd'
}

# 6. Ultimas linhas dos logs
$logsDir = Join-Path $projectRoot 'logs'
if (Test-Path $logsDir) {
    $logFiles = @(Get-ChildItem -Path $logsDir -Filter 'deixajogar*.log' -ErrorAction SilentlyContinue)
    foreach ($lf in $logFiles) {
        Write-Host ''
        Write-Host "--- Ultimas 30 linhas de logs\$($lf.Name) ---" -ForegroundColor Cyan
        Get-Content $lf.FullName -Tail 30
    }
} else {
    Write-Host ''
    Write-Host 'Nenhum log em logs\ ainda.' -ForegroundColor DarkGray
}
