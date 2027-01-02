# webrtc-util 0.17.5, com uma correção

Cópia de https://crates.io/crates/webrtc-util/0.17.5 (MIT ou Apache-2.0), sem exemplos e testes.

Única mudança: `src/conn/conn_udp.rs` ignora `ConnectionReset` nas leituras UDP. Sem isso, no Windows
a conexão entre os amigos falhava ao acaso. Remova esta pasta e o `[patch]` do `Cargo.toml` quando a
versão oficial tratar o caso.
