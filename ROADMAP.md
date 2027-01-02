# Estado e próximos passos

## Funciona

- [x] Entrar por código de 8 letras, com "Aceitar" de quem mostra o jogo. Recados criptografados com o código.
- [x] Programa único com janela própria: o site vai dentro do executável.
- [x] Instalação automática do FFmpeg e do driver do controle, com versão fixa e conferência SHA-256.
- [x] Tela inteira, outra tela ou uma janela só, com miniaturas.
- [x] Som separado por programa, com escolha dos dois lados.
- [x] Teclado e mouse, com liberação de quem mostra.
- [x] Qualidade que se ajusta à internet e imagem que se recupera sozinha.
- [x] 720p a Fonte, de 60 a 240 FPS. Codificação por NVIDIA, AMD, Intel ou processador.
- [x] Até 3 amigos, pausa de privacidade, vibração, controle na tela e assistente para controles genéricos.
- [x] Reconexão automática à mesma partida.

## Limitações conhecidas

1. **Ligação direta nem sempre é possível.** Com CGNAT ou 4G dos dois lados e sem IPv6, a conexão não fecha.
2. **Servidores de recados são públicos e sem garantia.** Usamos três ao mesmo tempo; se todos caírem, ninguém novo entra (quem está jogando continua).
3. **Separar som por programa exige Windows 10 2004+.** Antes disso, o som vai todo junto.
4. **Mais de 6 programas com som ligado ao mesmo tempo:** os excedentes não são enviados.
5. **ViGEmBus foi aposentado** pelo autor. Funciona, mas precisará de substituto.
6. **Sem assinatura digital:** o Windows mostra um aviso ao abrir.
7. **Teclado e mouse não alcançam programas abertos como administrador** nem a tela de confirmação do Windows.
8. **Sem licença definida:** falta um arquivo `LICENSE`, decisão do dono do projeto.
9. **AMD, Intel, NVENC, vibração e monitores de 120 Hz** ainda não foram testados em PC de verdade.

## Ideias

- [ ] Abrir a porta do roteador sozinho (UPnP), para a ligação direta fechar em mais redes.
- [ ] Entrar pelo celular, sem instalar: a página já funciona hospedada, falta publicar.
- [ ] Pausa automática quando o jogo perde o foco.
- [ ] Assinatura digital do executável.
