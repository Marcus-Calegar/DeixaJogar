# AGENTS.md — guia para IAs e contribuidores

Leia o [ROADMAP.md](./ROADMAP.md) antes de planejar mudanças.

## O que é

App de Windows para jogar co-op local à distância. Quem tem o jogo clica em **Mostrar meu jogo** e passa um código de 8 letras; o amigo digita e joga com o próprio controle.

**Duas regras acima de todas:**

1. **O menor atraso possível.** Meça antes e depois com `node tests/e2e/latency.mjs`.
2. **Só cliques.** Nada de comando, arquivo de configuração, conta ou copiar e colar. Se a pessoa precisa saber o que é uma porta, está errado.

## Mapa

| Caminho | Responsabilidade |
| :--- | :--- |
| `src/main.rs` | Abertura: porta local, registro, janela |
| `src/window.rs` | Janela do app (Edge em modo aplicativo) e encerramento |
| `src/room.rs` | Sala: código, criptografia, pedidos e convites de conexão |
| `src/mqtt.rs` | MQTT mínimo sobre WebSocket |
| `src/state.rs` | Estado: vagas, pedidos, ajustes de transmissão |
| `src/rtc.rs` | Uma conexão WebRTC por amigo |
| `src/capture.rs` | FFmpeg: captura, codificadores, reinício, pausa |
| `src/sources.rs` | Telas, janelas e programas com som (API do Windows) |
| `src/audio.rs` | Som por programa (WASAPI) em Opus, uma faixa por programa |
| `src/input.rs` | Teclado e mouse do amigo neste PC |
| `src/network.rs` | Qualidade conforme a internet de cada amigo |
| `src/gamepad.rs` | Controles virtuais (ViGEmBus) e vibração |
| `src/setup.rs` | Baixa e instala FFmpeg e driver |
| `src/api.rs` + `src/security.rs` | Ponte local entre a janela e o motor |
| `web/index.html`, `web/app.js` | Telas: início, mostrar e entrar |
| `web/play.html`, `web/player.js` | Partida, do lado de quem entra |
| `web/room.js` | A sala, do lado de quem entra (espelho de `room.rs` e `mqtt.rs`) |
| `web/keyboard.js` | Captura do teclado e mouse de quem joga |
| `web/gamepad.js`, `web/pad-setup.js` | Leitura de controles e assistente |
| `web/scene.js` | Cena 3D |
| `tests/e2e/run.mjs` | Ponta a ponta com vídeo sintético (Linux) |
| `tests/e2e/windows.mjs` | Ensaio com tudo real (Windows do GitHub) |

## Regras

- **Testes primeiro.** Todo defeito corrigido ganha um teste que falha sem a correção.
- **Nada pessoal no repositório:** nomes, IPs, caminhos de usuário.
- **120 FPS é o padrão.** 60 existe para quem tem monitor comum.

### Segurança e privacidade

- O código nunca sai do PC: só o endereço e a chave derivados dele. Não registre código, token nem recado aberto.
- O token da vaga só vai para o amigo aceito; nunca para a janela (`#[serde(skip)]`).
- A ponte local só responde à própria janela (`security::guard`). A página nunca escolhe o que capturar ou executar por texto livre: só itens que existem agora.
- Downloads têm versão e SHA-256 fixos. O driver roda como administrador.
- Mostrando uma janela, a tela inteira não pode ser capturada. Com a pausa ligada, nada é (`build_blank_args`).
- Navegador e apps de conversa começam sem som (`is_private_sound`).

- **Teclado e mouse** começam desligados, só o dono do PC libera, e a permissão é conferida a cada evento. Ao sair, cair, pausar ou perder a permissão, tudo é solto. Mostrando uma janela, nada é digitado em outra.

### Cuidados técnicos

- **Entrada do vídeo com espaço de sobra** (`open_video_socket`). O padrão do Windows é 64 KB e cada quadro completo passa disso: a imagem sumia com o som tocando.
- **O app só fecha com certeza** (`window::is_abandoned`). Toda página precisa ficar ligada a `/ws/app`.
- **Reinício da captura repete a mesma combinação.** Um tropeço ao trocar de tela cheia não pode jogar a partida para o processador.

- **RTP contínuo:** vídeo passa por `RtpContinuity` e som por `LaneClock`. Numeração que volta atrás congela o navegador.
- **Exibição imediata:** extensão `playout-delay` em zero. Som em elementos separados do vídeo, senão o navegador atrasa a imagem para sincronizar.
- **Durante a partida nada anima:** sem 3D, desfoque ou transição em `play.html`, e a barra não muda de altura.
- **Cada conexão tem um id.** Só a atual mexe no controle; quedas guardam a vaga por 30 s.
- **Controle:** pacotes numerados; 300 ms de silêncio soltam tudo. Eixo Y do navegador é invertido em relação ao XInput.
- **`gfxcapture` não gera quadros com a janela parada.** Por isso `Health.steady` e `refresh_if_still`.
- **`room.js` e `room.rs` fazem a mesma conta.** O valor em `tests/topic-ABCDEFGH.txt` prende os dois.
- Os `BIT_*` de `gamepad.rs` são os mesmos de `gamepad.js`, `scene.js` e `play.html`.
- **`vendor/webrtc-util`** corrige a leitura UDP no Windows (`ConnectionReset`). Sem ela, a conexão falha ao acaso.
- **`webrtc` 0.17:** a 0.20+ mudou de arquitetura; não atualize às cegas.
