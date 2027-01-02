# AGENTS.md — Guia de Contexto e Customização para IAs

> **Importante:** Antes de planejar ou implementar qualquer alteração, leia **[ROADMAP.md](./ROADMAP.md)** para conhecer o estado atual, as **falhas conhecidas** e os **próximos objetivos** do projeto.

---

## 1. Contexto, escopo e objetivo

- **Nome:** DeixaJogar
- **Objetivo:** Plataforma open source (**em desenvolvimento**) feita para jogar **jogos offline e co-op local com amigos** (como um "Controle 2" remoto), sem que os convidados precisem instalar clientes no PC ou celular.
- **Escopo atual (MVP):**
  - **Host (Windows):** único binário em Rust que serve a interface web, gerencia pedidos de acesso com aprovação manual, captura a tela via FFmpeg, transmite vídeo via WebRTC e injeta apenas **Controle 2** via `ViGEmBus`.
  - **Convidado (Navegador):** acessa via HTTPS pelo Tailscale (`tailscale serve`), escolhe a tela atual ou um jogo do catálogo, aguarda aprovação e joga em `/play.html` usando a **Gamepad API** (ou controle virtual touch).
  - **Fora de escopo por enquanto:** jogos competitivos com anti-cheat de kernel, controle remoto de teclado/mouse do host e clientes nativos instalados no convidado.

---

## 2. Mapa do projeto (onde customizar cada coisa)

O projeto foi organizado em módulos pequenos e frontend sem build para facilitar customizações rápidas por humanos ou IAs:

| Caminho | Responsabilidade | O que customizar aqui |
| :--- | :--- | :--- |
| `src/config.rs` | Leitura de `.env` e `AppConfig` | Novas variáveis de ambiente, defaults seguros e validação |
| `src/main.rs` | Bootstrap, banner e bind TCP | Inicialização, filtros de log (`RUST_LOG`) |
| `src/state.rs` | Estado compartilhado (`AppState`), eventos broadcast e `is_local_host` | Regras de sessão, eventos WS e regras de segurança |
| `src/api.rs` | Rotas REST e WebSockets (`axum 0.8`) | Novos endpoints, fluxo de aprovação/recusa, headers |
| `src/games.rs` | Descoberta de jogos Steam + `games.json` | Novos launchers (Epic/GOG), filtros, `launch_game` |
| `src/capture.rs` | Pipeline FFmpeg (`ddagrab` + `h264_nvenc` / `libx264`) | Resolução, codec, GOP, bitrate, reinício automático, áudio futuro |
| `src/audio.rs` | Som do jogo: WASAPI loopback, Opus e distribuição | Bitrate, tamanho do bloco, fonte |
| `src/diagnostics.rs` | Checagem de FFmpeg, NVENC, driver, Tailscale e firewall | Novas dependências e textos de correção |
| `src/requests.rs` | Fila de pedidos, segredo de cada pedido, expiração e cancelamento | Prazo e tamanho da fila |
| `src/security.rs` | Validação de `Host`/`Origin` e cabeçalhos de proteção | Regras contra CSRF e DNS rebinding |
| `src/rtc.rs` | Negociação WebRTC (`webrtc 0.17`), ICE IPv4 e DataChannel `"gamepad"` | Perfis H.264/Opus, `SettingEngine`, canais de dados (ex.: rumble) |
| `src/gamepad.rs` | Mapeamento W3C Gamepad -> `vigem-client` (Xbox 360) | Layout de botões, deadzones, futuros perfis DS4 |
| `web/index.html` + `web/lobby.js` | Página do lobby (convidado) | Textos, filtros, visual dos cards de jogos, fluxo de espera |
| `web/play.html` + `web/player.js` | Player WebRTC (estilo YouTube) | Controles na tela, overlay, métricas, reconexão |
| `web-host/host.html` + `web-host/host.js` | Painel do Anfitrião (somente local) | Alerta sonoro, controles de sessão, visualizador do Controle 2 |
| `web/gamepad.js` + `web/pad-setup.js` | Leitura de qualquer controle e assistente de configuração | Mapeamentos, passos do assistente |
| `web/scene.js` | Cena 3D do lobby e controle 3D do painel (three.js em `web/vendor/`) | Modelos, luz, câmera, minijogo da TV |
| `web/styles.css` | Visual das três páginas e layout responsivo (`100dvh`) | Cores, tipografia, responsividade mobile |
| `src/api_tests.rs` + `tests/e2e/` | Testes das rotas e ponta a ponta (servidor real + Chromium) | Novo cenário para cada defeito corrigido |
| `scripts/liberar-firewall.ps1` | Regra de firewall restrita e reversível | Redes permitidas |
| `scripts/start-host.ps1` | Script de execução local (lê `.env`) | Automação de inicialização no Windows |
| `.env.example` | Modelo de variáveis de ambiente | Documentar toda nova env var adicionada em `src/config.rs` |
| `ROADMAP.md` | Estado, falhas conhecidas e próximos passos | Atualizar sempre que corrigir um bug ou concluir um objetivo |

---

## 3. Regras e convenções obrigatórias

1. **TDD (Testes primeiro):**
   - Antes de implementar uma nova função ou corrigir um bug de lógica, escreva o teste unitário (ou de integração) descrevendo o comportamento esperado, confirme a falha e só depois implemente a correção.
   - Mantenha a suíte verde com `cargo test`.
2. **Zero dados reais / pessoais no repositório:**
   - Nunca faça commit de nomes reais de hosts Tailscale, IPs pessoais/LAN reais, caminhos absolutos de pastas do usuário, `.env` ou `games.json`.
   - Qualquer configuração específica do ambiente deve entrar em `src/config.rs` e ser documentada em `.env.example`.
   - Nos testes, use apenas endereços de exemplo/documentação (ex.: `100.64.0.10`, `192.168.1.10`, `198.51.100.10`, `seu-pc.sua-tailnet.ts.net`).
3. **Segurança do Painel do Anfitrião:**
   - Mantenha `/host`, `/host.html`, `/host.js`, `/api/host/*` e `/ws/host` protegidos por `is_local_host` (loopback puro **sem** `Tailscale-User-Login`, `Tailscale-User-Name`, `X-Forwarded-For` ou `Forwarded`).
   - Os arquivos do painel ficam em `web-host/`, **fora** de `web/`: o `ServeDir` decodifica URLs e serviria `/host%2Ehtml` sem passar pela guarda.
   - Toda rota passa por `security::guard`. Não a remova nem aceite `Origin` diferente do `Host`.
   - Credenciais (token da sessão, segredo do pedido) nunca entram em `HostEvent`, `LobbyEvent`, URL ou log.
   - Nunca execute comandos arbitrários vindos do cliente; `launch_game` só pode abrir entradas confiáveis do catálogo do host.
4. **Cuidados técnicos já aprendidos (evitar regressões):**
   - **`axum 0.8`:** parâmetros de rota usam `{id}`, nunca `:id`.
   - **`webrtc 0.17`:** não atualizar às cegas para `0.21+` (API Sans-I/O incompatível). Mantenha sanitização de `sdpMid: ""`, filtro `NetworkType::Udp4` + `is_usable_ice_ipv4` e `gathering_complete_promise()` na `SDP Answer`.
   - **Gamepad W3C → XInput:** na Web Gamepad API, eixo Y `-1.0` é **cima**; no XInput, `thumb_ly/ry` positivo é **cima** (mantenha a inversão em `src/gamepad.rs`).
   - **Mobile CSS:** preserve `height: 100dvh` e os botões de recuperação no overlay de `/play.html` para que o usuário nunca fique preso no celular.
   - **Latência é o objetivo do projeto:** nada de 3D, animação ou desfoque em `/play.html` com o vídeo rodando. No painel, o 3D só desenha quando o controle muda (ele usa a GPU do jogo), e sem placa de vídeo o 3D nem liga. Meça antes e depois com `node tests/e2e/latency.mjs`.
   - **Exibição imediata:** mantenha a extensão `playout-delay` (`src/capture.rs` e `src/rtc.rs`) e a leitura do controle a cada 4 ms em `web/player.js`.
   - **Som em `stream` separado:** nunca junte áudio e vídeo no mesmo `stream`/elemento, ou o navegador atrasa a imagem para sincronizar.
   - **Pausa de privacidade:** com `media.paused`, a tela não pode ser lida (`build_blank_args`). Toda troca de captura passa por `reconfigure`, que fecha a passagem antes.
   - **Vagas:** cada sessão tem um `controller` (2 a 4) e só mexe no próprio controle virtual.
   - **Reinício do FFmpeg:** passe todo RTP por `RtpContinuity`. Sem numeração contínua o navegador congela a imagem por dezenas de segundos.
   - **Conexão x sessão:** cada WebSocket tem um id. Só a conexão corrente mexe no controle ou na sessão; uma queda mantém a autorização por `DEIXAJOGAR_RECONNECT_SECS`.
   - **Controle:** os pacotes levam `seq` e o servidor solta tudo após 300 ms de silêncio. Mantenha o envio periódico em `web/player.js`.
   - **Sincronia de bitmask:** as constantes `BIT_*` em `src/gamepad.rs` devem permanecer idênticas aos bits usados em `web/gamepad.js`, `web/scene.js`, `web/play.html` e `web-host/host.html`.
5. **Atualização contínua:**
   - Sempre que adicionar variável de ambiente, atualize `.env.example` e `README.md`.
   - Sempre que resolver uma falha conhecida ou concluir uma etapa, atualize **`ROADMAP.md`**.

---

## 4. Comandos úteis

```powershell
# Rodar todos os testes unitários e de negociação WebRTC
cargo test

# Testes ponta a ponta (Linux/WSL, com ffmpeg e Node.js)
cargo build && node tests/e2e/run.mjs

# Compilar versão otimizada para menor latência
cargo build --release

# Executar localmente carregando .env
powershell -ExecutionPolicy Bypass -File .\scripts\start-host.ps1
```
