# DeixaJogar

> **Status: Em desenvolvimento (MVP)**  
> Este projeto foi criado principalmente para **jogar com amigos** — funcionando como um "Controle 2" remoto (estilo *Steam Remote Play Together*), mas com um **lobby social** onde seu amigo pede permissão antes de entrar, direto pelo navegador e sem instalar clientes no PC ou celular dele.

---

## Como funciona

1. Seu amigo acessa o endereço HTTPS do seu PC pelo **Tailscale** direto no navegador (PC ou celular).
2. O lobby identifica automaticamente quem está entrando (via cabeçalhos do `tailscale serve`, ou pede um apelido) e exibe a opção **Tela atual** além dos jogos detectados na sua **Steam** (e jogos extras via `games.json`).
3. Ele clica em **Quero Jogar** e aguarda.
4. No seu PC, o **Painel do Anfitrião** (`http://127.0.0.1:7878/host.html`, acessível **apenas localmente**) toca um alerta para você **Aceitar** ou **Recusar**.
5. Ao aceitar, abre uma tela de vídeo estilo YouTube (`/play.html`) no navegador do amigo via **WebRTC** (captura FFmpeg `ddagrab` + `h264_nvenc` com fallback automático para `libx264`).
6. Os comandos do controle (via **Gamepad API** do navegador ou controle virtual na tela) voltam por um **WebRTC DataChannel (UDP)** direto para um **Controle 2 Xbox 360 virtual** (`ViGEmBus`) no Windows — sem expor mouse ou teclado para o convidado.

---

## Arquitetura

- **Backend (Rust):** `axum` (HTTP + WebSockets), `webrtc` (vídeo RTP + DataChannel), `tokio`, `vigem-client` (Xbox 360 virtual no Windows).
- **Captura de vídeo:** `ffmpeg` (`ddagrab` + `h264_nvenc` para placas NVIDIA, ou `libx264` em fallback).
- **Frontend (`web/`):** HTML5 + CSS3 + JavaScript puro (sem etapa de build `npm`).
- **Rede:** Tailscale (`tailscale serve`) para HTTPS automático, P2P sem abrir portas no roteador e identificação nativa dos amigos.

---

## Pré-requisitos (apenas no PC anfitrião)

- **Windows 10/11**
- **Rust** (`cargo` / `rustc`)
- **FFmpeg** no `PATH` (com suporte a `ddagrab`; `h264_nvenc` recomendado para GPU NVIDIA)
- **Tailscale** (opcional para testar localmente em `localhost`, necessário para acesso externo/celular com HTTPS e Gamepad API)
- **Driver ViGEmBus** (para o Controle 2 virar um Xbox 360 real no Windows; rode como Administrador e reinicie o PC depois):
  ```powershell
  winget install ViGEm.ViGEmBus
  ```
  Ou baixe em [nefarius/ViGEmBus Releases](https://github.com/nefarius/ViGEmBus/releases).  
  *(Sem o driver instalado, o servidor ainda sobe normalmente em modo telemetria para testes de vídeo e lobby.)*

---

## Configuração (`.env`)

Nenhum dado pessoal ou endereço real fica fixo no código. Copie `.env.example` para `.env` e ajuste para o seu ambiente:

```powershell
Copy-Item .env.example .env
```

Principais variáveis:

| Variável | Padrão | Descrição |
| :--- | :--- | :--- |
| `DEIXAJOGAR_PORT` | `7878` | Porta HTTP local do servidor |
| `DEIXAJOGAR_BIND` | `127.0.0.1` | Interface de bind (`0.0.0.0` abre para toda a rede local, sem HTTPS) |
| `DEIXAJOGAR_ALLOWED_HOSTS` | *(vazio)* | Nomes extras aceitos no endereço, separados por `;` |
| `DEIXAJOGAR_TAILSCALE_URL` | `https://seu-pc.sua-tailnet.ts.net:8443` | Link HTTPS exibido no Painel do Anfitrião |
| `DEIXAJOGAR_TAILSCALE_HTTPS_PORT` | `8443` | Porta usada no comando sugerido do `tailscale serve` |
| `DEIXAJOGAR_GAMES_FILE` | `games.json` | Arquivo JSON opcional com emuladores/jogos extras |
| `DEIXAJOGAR_STEAM_PATHS` | *(vazio)* | Bibliotecas Steam adicionais separadas por `;` |
| `DEIXAJOGAR_VIDEO_FPS` | `60` | FPS da captura FFmpeg (`15` a `120`) |
| `DEIXAJOGAR_VIDEO_BITRATE` | `6000k` | Bitrate alvo do encoder |
| `DEIXAJOGAR_VIDEO_MAX_HEIGHT` | `1080` | Altura máxima do vídeo (`0` = resolução nativa) |
| `DEIXAJOGAR_AUDIO` | `on` | Som do jogo: `on`, `off` ou `tom` (apito de teste) |
| `DEIXAJOGAR_MAX_GUESTS` | `3` | Amigos ao mesmo tempo, de 1 a 3 |
| `DEIXAJOGAR_RECONNECT_SECS` | `30` | Prazo para o convidado voltar após uma queda |
| `RUST_LOG` | `info,webrtc=warn,...` | Filtro de logs do `tracing` |

---

## Como rodar

### Jeito fácil (clique duplo no Windows)

Na raiz do projeto existem três atalhos:

- **`Iniciar.cmd`** — compila em `release` (se necessário), sobe o servidor em segundo plano gravando logs em `logs\` e abre o Painel do Anfitrião. Para também ligar o `tailscale serve`, rode `powershell -ExecutionPolicy Bypass -File .\scripts\iniciar.ps1 -Tailscale`.
- **`Parar.cmd`** — encerra as sessões ativas, o `deixajogar.exe` e qualquer `ffmpeg.exe` filho dele (com `-Tailscale` em `scripts\parar.ps1` desativa também o `tailscale serve`).
- **`Diagnosticar.cmd`** — verifica Cargo, FFmpeg (`ddagrab` + `h264_nvenc` com teste de 30 quadros), ViGEmBus, regra do Firewall do Windows, Tailscale, status da API e últimas linhas de `logs\`.

### Usando o script auxiliar (primeiro plano)

```powershell
powershell -ExecutionPolicy Bypass -File .\scripts\start-host.ps1
```

### Manualmente

```powershell
cargo run --release
```

Abra **http://127.0.0.1:7878/host.html** no PC anfitrião.

### Expor para amigos via Tailscale Serve

```powershell
tailscale serve --bg --https=8443 http://127.0.0.1:7878
```

*(Usar uma porta dedicada como `8443` evita sobrescrever qualquer rota que você já tenha na porta `443`.)*

Para desativar a rota depois:

```powershell
tailscale serve --https=8443 off
```

---

## Jogos customizados (opcional)

Crie `games.json` na raiz do projeto (ignorado pelo Git) para adicionar emuladores ou jogos fora da Steam:

```json
[
  {
    "name": "RetroArch",
    "executable": "C:\\Caminho\\Para\\retroarch.exe"
  }
]
```

---

## Testes

```powershell
cargo test
```

Os testes ponta a ponta usam o servidor real, Chromium e vídeo sintético. Rodam em Linux (ou WSL) com `ffmpeg` e Node.js:

```bash
cargo build && cd tests/e2e && npm install && npx playwright install chromium && npm test
```

---

## Durante a partida

- **Até 3 amigos:** cada um entra como Controle 2, 3 ou 4. A captura é uma só, mas o upload multiplica: a 6 Mbps, três amigos pedem cerca de 18 Mbps.
- **Esconder a tela:** antes de dar Alt+Tab, use o botão do painel. A captura para de verdade, o som cala e os controles ficam soltos até você liberar.
- **Som:** vai tudo o que o Windows toca, inclusive chamadas do Discord. Se o amigo se ouvir com eco, desligue o som no painel ou use fone e mande a chamada para outra saída.
- **Qualidade:** troque no painel, sem derrubar ninguém.
- **Controles genéricos:** no lobby, **Configurar controle** ensina o navegador botão por botão. Serve também para trocar botões de lugar.
- **Vibração:** chega ao controle do amigo quando o navegador permite (Chrome e Edge).

Se o amigo entra mas o vídeo não chega, libere o vídeo no firewall (regra só para este programa, rede local e Tailscale):

```powershell
powershell -ExecutionPolicy Bypass -File .\scripts\liberar-firewall.ps1
```

Para desfazer, rode com `-Remover`.

---

## Latência

O jogo roda no PC do anfitrião e o vídeo vai direto para o amigo, então o objetivo é não somar atraso no caminho:

- cada quadro é exibido assim que chega (extensão WebRTC `playout-delay` em zero);
- o encoder trabalha sem fila, sem quadros B e com picos de bitrate limitados;
- o controle é lido 250 vezes por segundo e cada mudança é repetida, para uma perda na rede não custar tempo;
- a página do jogo não tem 3D, animação ou desfoque enquanto o vídeo roda.

O player mostra a latência de rede e navegador ao vivo. Para medir o atraso que o app adiciona, da captura até a exibição (Linux/WSL):

```bash
cargo build --release && DEIXAJOGAR_BIN=target/release/deixajogar node tests/e2e/latency.mjs
```

Para um teste ponta a ponta real no Windows (servidor `release`, FFmpeg real e Chromium):

```powershell
cargo build --release
cd tests\e2e
npm install
npx playwright install chromium
node windows-smoke.mjs
```

---

## Segurança e privacidade

- As capas dos jogos Steam são carregadas pelo navegador direto da CDN da Steam. Todo o resto do site é servido pelo seu PC.

- Rotas administrativas (`/host`, `/host.html`, `/host.js`, `/api/host/*`, `/ws/host`) aceitam **somente** conexões diretas em `127.0.0.1` / `::1` **sem** cabeçalhos de proxy (`Tailscale-User-Login`, `Tailscale-User-Name`, `X-Forwarded-For`, `Forwarded`). Qualquer acesso vindo pelo Tailscale recebe `403 Forbidden`.
- O servidor recusa comandos e WebSockets vindos de outros sites (`Origin`) e endereços desconhecidos (`Host`).
- A autorização de jogo vai só para o navegador aprovado, em cookie `HttpOnly`. Não aparece em URL, log ou no canal do lobby.
- Se os pacotes do controle param por 300 ms, todos os botões são soltos.
- O convidado **não** controla mouse nem teclado do Windows — apenas o Controle 2 virtual.
- Botão **Encerrar Sessão (Kill Switch)** no painel fecha imediatamente a conexão WebRTC, encerra o FFmpeg e desplugga o controle virtual.

---

## Documentação adicional

- **[ROADMAP.md](./ROADMAP.md)** — estado atual, **falhas conhecidas** e **próximos objetivos** do projeto.
- **[AGENTS.md](./AGENTS.md)** — contexto técnico, escopo, mapa de customização e convenções para IAs e contribuidores.
