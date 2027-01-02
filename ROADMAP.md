# ROADMAP — Estado Atual, Falhas Conhecidas e Próximos Objetivos

Este documento registra a situação real do **DeixaJogar**, suas limitações conhecidas e o que planejamos evoluir.  
Consulte-o junto com [AGENTS.md](./AGENTS.md) antes de iniciar novas tarefas ou pull requests.

---

## Estado atual (MVP em desenvolvimento)

- [x] Servidor único em Rust (`axum` + `webrtc 0.17` + `tokio`) configurável via `.env`.
- [x] Descoberta automática de jogos da Steam (`libraryfolders.vdf` + `appmanifest_*.acf`) + suporte opcional a `games.json`.
- [x] Lobby web responsivo (`/`) com identificação automática via cabeçalhos do `tailscale serve`.
- [x] Painel do Anfitrião (`/host.html`) restrito a loopback puro (`is_local_host`), com alertas sonoros, aprovação/recusa, Kill Switch e visualizador do Controle 2 em tempo real.
- [x] Captura de tela via FFmpeg (`ddagrab` + `h264_nvenc` com fallback `libx264`), reinício automático com numeração RTP contínua, novas tentativas até a tela voltar, limite de altura configurável e envio RTP H.264.
- [x] Player web (`/play.html`) estilo YouTube com `100dvh`, tela cheia, métricas (Ping/FPS/resolução), aviso de vídeo parado, reconexão automática à mesma partida, botões de recuperação (**Voltar ao Lobby**, **Tentar Novamente**, **Tocar Vídeo**) e controle virtual completo na tela (analógicos, gatilhos, L3/R3).
- [x] Controle 2 virtual Xbox 360 via `vigem-client` em thread OS dedicada (com fallback seguro em modo telemetria se o driver não estiver instalado).
- [x] Testes unitários cobrindo configuração `.env`, parser Steam, mapeamento Gamepad (incluindo inversão de eixo Y), guard `is_local_host`, argumentos FFmpeg e negociação real WebRTC/ICE IPv4.

- [x] Autorização individual por pedido (cookie `HttpOnly`), validação de `Host`/`Origin`, expiração e cancelamento de pedidos.
- [x] Controle neutralizado após 300 ms sem pacotes e descarte de pacotes fora de ordem.
- [x] Som do jogo em Opus, em blocos de 10 ms e sem atrasar o vídeo.
- [x] Até 3 convidados (Controles 2, 3 e 4) com uma captura só.
- [x] Pausa de privacidade, som e qualidade ajustáveis no painel, sem derrubar ninguém.
- [x] Assistente para controles genéricos, troca de botões e vibração.
- [x] Checagem guiada das dependências e script de firewall restrito e reversível.
- [x] Baixa latência medida: `playout-delay` zero, encoder sem fila, controle lido a 250 Hz com repetição e medidor em `tests/e2e/latency.mjs`.
- [x] Visual novo: lobby 3D com controle interativo e TV com minijogo, painel com Controle 2 em 3D e player sem nada que dispute a GPU com o vídeo.
- [x] CI no Windows (clippy + testes) e testes ponta a ponta no Chromium com vídeo sintético.
- [x] ID correto do winget para o ViGEmBus (`ViGEm.ViGEmBus` em vez de `Nefarius.ViGEmBus`).
- [x] Scripts fáceis para Windows (`Iniciar.cmd`, `Parar.cmd`, `Diagnosticar.cmd` e equivalentes em `scripts/`).
- [x] Smoke test ponta a ponta real no Windows (`tests/e2e/windows-smoke.mjs`) validando captura `ddagrab`/`h264_nvenc`, WebRTC e decodificação H.264 no Chromium.

---

## Falhas conhecidas e limitações atuais

1. **Validação pendente no mundo real:** som (WASAPI), vibração, três controles ao mesmo tempo, `ddagrab`/NVENC, celulares e 4G só foram testados por compilação, testes unitários ou simulação. Falta uma partida de verdade em Windows.
2. **Som inclui tudo o que o Windows toca**, inclusive chamadas de voz. Capturar só o processo do jogo fica para depois.
3. **Instalação do ViGEmBus, FFmpeg e Tailscale ainda é manual**, mas o painel verifica cada um e mostra o comando pronto.
4. **ViGEmBus aposentado:** o driver [não recebe mais atualizações](https://docs.nefarius.at/projects/ViGEm/End-of-Life/). Continua funcionando; por isso não investimos em emulação de DualShock 4 sobre ele.
5. **Ordem dos controles:** quem define o número no jogo é o Windows. Sem um controle físico do anfitrião ligado, o primeiro amigo pode virar o jogador 1.
6. **Sem licença definida:** falta um arquivo `LICENSE`, decisão do dono do projeto; sem ele o código não é formalmente open source.
7. **Sem chat de voz integrado:** os amigos conversam por fora (Discord/WhatsApp).
8. **Sem regra no Firewall do Windows, convidados remotos ficam sem imagem:** o tráfego UDP de WebRTC é bloqueado fora do loopback. O `Diagnosticar.cmd` agora detecta a ausência da regra e indica o comando `scripts/liberar-firewall.ps1` (como Administrador).

---

## Próximos objetivos

### Curto prazo
- [ ] **Partida real completa em Windows**, com som, vibração e troca de tela cheia, inclusive em telas acima de 1080p.
- [ ] **Celulares reais (Android/iOS):** primeiro frame, som e reconexão ao trocar de rede.
- [ ] **Som só do jogo** (loopback por processo), para a chamada de voz não vazar.

### Médio prazo
- [ ] **Pausa automática** quando o jogo perde o foco.
- [ ] **Notificação de pedidos no Discord/Telegram** para aprovar amigos mesmo longe do PC.
- [ ] **Alternativa ao ViGEmBus**, que foi aposentado.

### Longo prazo
- [ ] **Captura GPU nativa em Rust (sem depender de FFmpeg externo):** DXGI Desktop Duplication / Windows Graphics Capture + NVENC/AMF/QuickSync em um único executável.
- [ ] **Empacotamento/instalador simples** com checagem guiada de dependências (FFmpeg, ViGEmBus, Tailscale Serve).
- [ ] **Suporte a Linux (Host)** para uso futuro com Wayland/PipeWire + `uinput`.
