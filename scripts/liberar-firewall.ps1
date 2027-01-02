<#
.SYNOPSIS
  Libera no Firewall do Windows o video do DeixaJogar, so para os amigos.
.DESCRIPTION
  Cria uma unica regra de entrada: UDP, apenas para o deixajogar.exe, apenas vindo da sua rede
  local e do Tailscale (100.64.0.0/10). Nao abre portas no roteador nem desliga o firewall.
.PARAMETER Remover
  Apaga a regra criada por este script.
.EXAMPLE
  powershell -ExecutionPolicy Bypass -File .\scripts\liberar-firewall.ps1
#>
param([switch]$Remover)
$ErrorActionPreference = 'Stop'

$nome = 'DeixaJogar (video)'
$exe = Join-Path (Split-Path -Parent $PSScriptRoot) 'target\release\deixajogar.exe'

$admin = ([Security.Principal.WindowsPrincipal][Security.Principal.WindowsIdentity]::GetCurrent()).IsInRole(
    [Security.Principal.WindowsBuiltInRole]::Administrator)
if (-not $admin) {
    Write-Host 'O Windows vai pedir permissao de administrador para mudar o firewall.' -ForegroundColor Yellow
    $argumentos = @('-NoExit', '-ExecutionPolicy', 'Bypass', '-File', "`"$PSCommandPath`"")
    if ($Remover) { $argumentos += '-Remover' }
    Start-Process powershell -Verb RunAs -ArgumentList $argumentos
    return
}

$antigas = @(Get-NetFirewallRule -DisplayName $nome -ErrorAction SilentlyContinue)
if ($Remover) {
    $antigas | Remove-NetFirewallRule
    Write-Host "Regras removidas: $($antigas.Count)" -ForegroundColor Green
    return
}
if (-not (Test-Path $exe)) {
    throw "Nao achei $exe. Abra o DeixaJogar uma vez pelo start-host.ps1 para ele ser compilado."
}

Write-Host "Regra:     $nome"
Write-Host "Programa:  $exe"
Write-Host 'Permite:   UDP de entrada, da rede local e do Tailscale (100.64.0.0/10)'
if ((Read-Host 'Criar esta regra? (s/n)') -notmatch '^[sS]') {
    Write-Host 'Nada foi alterado.'
    return
}

$antigas | Remove-NetFirewallRule
New-NetFirewallRule -DisplayName $nome -Direction Inbound -Action Allow -Protocol UDP `
    -Program $exe -RemoteAddress @('LocalSubnet', '100.64.0.0/10') -Profile Any | Out-Null
Write-Host 'Pronto. Para desfazer, rode este script com -Remover.' -ForegroundColor Green
