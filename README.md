# DeixaJogar

Seu amigo abre o jogo no PC dele, você digita um código de 8 letras e joga junto, com o seu controle. Sem conta, sem configurar rede, sem comando.

## Como usar

**Quem tem o jogo**

1. Abra o `DeixaJogar.exe` e clique em **Mostrar meu jogo**.
2. Passe o código para o amigo.
3. Clique em **Aceitar** quando ele pedir para entrar.

**Quem quer jogar**

1. Abra o `DeixaJogar.exe` e clique em **Entrar com código**.
2. Digite o código.

Na primeira vez, o app de quem mostra o jogo baixa o que precisa para o vídeo (uns 110 MB) e oferece instalar o controle virtual. São dois cliques.

O Windows pode avisar que o aplicativo não é reconhecido, porque ele não tem assinatura digital: **Mais informações > Executar assim mesmo**.

## O que dá para ajustar

- **Tela ou janela:** mostre só o jogo ou a tela inteira, com miniaturas para escolher. Mostrando uma janela, o resto do PC não aparece.
- **Som por programa, dos dois lados:** quem mostra escolhe quais programas saem do PC; quem joga escolhe quais quer ouvir e o volume de cada um. Navegador e apps de conversa começam desligados.
- **Qualidade:** 720p, 1080p, 1440p ou Fonte (tamanho original), em 60, 120, 144 ou 240 FPS. Se a internet não aguentar, a qualidade baixa e volta sozinha.
- **Teclado e mouse:** o amigo pede, você libera, e tira quando quiser. **Ctrl+Alt+Q** devolve o teclado para quem está jogando.
- **Esconder a tela:** para de capturar de verdade, cala o som e solta os controles até você voltar.
- **Até 3 amigos** ao mesmo tempo, como controles 2, 3 e 4.

Para os 120 FPS valerem, as duas telas precisam estar em 120 Hz ou mais. Uma placa NVIDIA, AMD ou Intel faz o vídeo sem pesar no jogo; sem ela, o processador assume.

## Como funciona

Os dois PCs se encontram por servidores públicos de recados (MQTT), usando um endereço e uma chave que saem do código. Quem olha esses servidores vê só texto embaralhado. Depois disso, vídeo, som e controle vão **direto de um PC para o outro** (WebRTC), sem nuvem no meio.

Se as duas internets bloquearem ligação direta (comum com 4G dos dois lados), a conexão não fecha: tente outra rede em um dos lados.

Requisitos: Windows 10 versão 2004 ou mais novo. O registro para investigar problemas fica em `%LOCALAPPDATA%\DeixaJogar\registro.txt`.

## Para desenvolver

```powershell
cargo run --release
```

```bash
# Testes ponta a ponta (Linux, com ffmpeg e Node.js)
cargo build && cd tests/e2e && npm install && npx playwright install chromium && npm test
```

Para medir a latência: `node tests/e2e/latency.mjs`. Estado e próximos passos: [ROADMAP.md](./ROADMAP.md). Guia para contribuir: [AGENTS.md](./AGENTS.md).
