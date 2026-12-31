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
- [x] Baixa latência medida: `playout-delay` zero, encoder sem fila, controle lido a 250 Hz com repetição e medidor em `tests/e2e/latency.mjs`.
- [x] Visual novo: lobby 3D com controle interativo e TV com minijogo, painel com Controle 2 em 3D e player sem nada que dispute a GPU com o vídeo.
- [x] CI no Windows (clippy + testes) e testes ponta a ponta no Chromium com vídeo sintético.

---

## Falhas conhecidas e limitações atuais

1. **Sem áudio do jogo:** apenas vídeo está sendo transmitido no momento; falta capturar o áudio do Windows (WASAPI loopback) e enviar uma trilha Opus via WebRTC.
2. **Validação pendente em dispositivos móveis reais e jogos em tela cheia exclusivo:** o pipeline WebRTC foi corrigido para IPv4 + múltiplos perfis H.264 (`42001f`, `42e01f`, etc.) + `100dvh`, mas ainda precisa de testes mais amplos em diferentes celulares Android/iOS e jogos que alteram resolução/modo fullscreen.
3. **Firewall do Windows e redes externas (4G/outra casa via Tailscale):** o tráfego UDP WebRTC de entrada pode ser bloqueado pelo Firewall do Windows quando o amigo não está no mesmo Wi-Fi.
4. **Instalação manual do ViGEmBus:** o driver de controle virtual não é instalado automaticamente pelo app; enquanto ausente, o servidor roda em modo telemetria.
5. **Escopo atual de controles:** focado em controles reconhecidos nativamente pelo Windows (XInput / W3C Standard Gamepad). Controles PlayStation (DualShock 4 / DualSense), Nintendo e genéricos sem mapeamento padrão ainda não possuem emulação dedicada (ex.: DS4 virtual) nem retorno de vibração (*rumble*).
6. **Apenas 1 convidado por vez:** o estado atual suporta somente uma sessão ativa (Controle 2).
7. **ViGEmBus aposentado:** o driver [não recebe mais atualizações](https://docs.nefarius.at/projects/ViGEm/End-of-Life/). Continua funcionando, mas é preciso acompanhar alternativas antes de investir em novas emulações sobre ele.
8. **Sem licença definida:** falta um arquivo `LICENSE`; sem ele o código não é formalmente open source.
9. **Sem `Audio`/`Microphone` ou chat de voz integrado:** por enquanto assume-se que os amigos conversam por fora (Discord/WhatsApp).

---

## Próximos objetivos

### Curto prazo
- [ ] **Áudio do jogo em baixa latência:** captura WASAPI loopback + encoder Opus + `TrackLocalStaticRTP` de áudio no WebRTC.
- [ ] **Validar streaming em celulares reais (Android/iOS):** primeiro frame, reconexão ao trocar de rede e opção de ajustar FPS/bitrate pela interface do player.
- [ ] **Orientação/script opcional de Firewall do Windows** para liberar tráfego UDP de entrada do `deixajogar.exe` apenas nas redes necessárias (Tailscale/LAN).
- [ ] **Botão de pausa/mute de imagem (privacidade)** caso o jogo feche ou o anfitrião dê `Alt+Tab` para outro aplicativo.
- [ ] **Validar no Windows real** a troca de resolução/tela cheia com `ddagrab` e NVENC, inclusive em telas acima de 1080p.

### Médio prazo
- [ ] **Suporte a mais controles:** emulação DualShock 4 (para jogos que aproveitam ícones/touchpad PS) e remapeamento customizável de botões no navegador.
- [ ] **Retorno de vibração (rumble):** ler feedback do `ViGEmBus` e enviar de volta pelo DataChannel para `gamepad.vibrationActuation` no navegador.
- [ ] **Múltiplos convidados simultâneos (Controles 2, 3 e 4)** compartilhando o mesmo pipeline de vídeo FFmpeg.
- [ ] **Notificação de pedidos no Discord/Telegram** para aprovar amigos mesmo longe do PC.
- [ ] **Opções de qualidade configuráveis em tempo de execução** pelo Painel do Anfitrião (720p/1080p, 30/60 FPS, bitrate).

### Longo prazo
- [ ] **Captura GPU nativa em Rust (sem depender de FFmpeg externo):** DXGI Desktop Duplication / Windows Graphics Capture + NVENC/AMF/QuickSync em um único executável.
- [ ] **Empacotamento/instalador simples** com checagem guiada de dependências (FFmpeg, ViGEmBus, Tailscale Serve).
- [ ] **Suporte a Linux (Host)** para uso futuro com Wayland/PipeWire + `uinput`.
