# rapoo — port Rust do RapooGameDev

Port completo e nativo em Rust do software Windows **RapooGameDev** (v1.6.29),
para Linux. Configura mouses e teclados gamers Rapoo via USB HID, tanto pelo
cabo quanto pelo dongle 2.4 GHz, com paridade funcional verificada em hardware
real (VID `24AE`).

O projeto substitui o executável Qt5 por uma implementação 100% Rust:
hidraw via `libc` (ioctls), GUI com egui/eframe, catálogo de 75 modelos
embutido, atualização de firmware e persistência de configurações em JSON.

## Funcionalidades

- **Descoberta automática** — enumera nós hidraw, identifica dispositivos Rapoo
  pelo descritor HID (páginas de relatório vendor `0xFF00` config e `0xFF0B`
  firmware) e resolve o modelo no catálogo de 75 perfis (48 com capacidades,
  72 com configuração de fábrica).
- **Link cabo ou dongle** — motor de troca de quadros dedicado por tipo de
  vínculo (wired: resposta direta em ~1–9 ms; dongle: handshake busy→OK com
  reenvio), verificação de leitura após cada escrita.
- **Configurações completas** — DPI (7 estágios, X e Y), estágio ativo,
  polling sem fio/com cabo (125–8000 Hz), scan rate, LOD, motion sync,
  straight line (snap), corrugation (ripple), glass mode, angle skew,
  debounce de clique (press/release), tempo de suspensão, RF máximo,
  luz de bateria fraca e protocolo de comunicação.
- **Bateria e firmware** — nível/carga da bateria, versão de firmware,
  atualização de firmware a partir dos pacotes `*_Update.zip` originais
  (manifest + bin + dat com verificação CRC-32).
- **Monitor ao vivo** — reports de status empurrados pelo dispositivo
  (conexão, bateria, estágio, polling).
- **GUI gráfica** — interface egui com tema escuro moderno (cards
  arredondados, barra lateral de navegação e pills de status ao vivo),
  leitura/edição de todas as opções, capacidades do modelo,
  bateria/firmware e botão de firmware de fábrica.
- **Configurações persistentes** — JSON em `$XDG_CONFIG_HOME/rapoo/config.json`,
  por dispositivo (vid:pid), gravado a cada `set`.
- **CLI completa** — `list`, `info`, `get`, `set`, `monitor`, `gui`,
  `update`, `dump`, `config-show`, com flag global `--dongle`.

## Requisitos

- Linux com hidraw (`CONFIG_HIDRAW`) — qualquer distribuição moderna.
- Uma sessão gráfica (X11 ou Wayland) para o modo `gui`; a CLI funciona sem.
- Rust/cargo **apenas para compilar** (ou use o pacote Arch pronto).
- A GUI usa bibliotecas X11/Wayland carregadas em tempo de execução
  (dlopen) — presentes em qualquer ambiente de desktop.

## Instalação

### Arch Linux / CachyOS (pacote)

```sh
sudo pacman -U rapoo-1.0.0-1-x86_64.pkg.tar.zst
```

### Script de instalação (qualquer distro com cargo)

```sh
./install.sh            # instala em /usr/local
PREFIX=/opt ./install.sh
./uninstall.sh          # remoção (config de usuário é preservada)
```

### Manual

```sh
cargo build --release --locked
sudo install -Dm755 target/release/rapoo /usr/local/bin/rapoo
sudo install -Dm644 packaging/99-rapoo.rules /etc/udev/rules.d/99-rapoo.rules
sudo udevadm control --reload-rules && sudo udevadm trigger
```

### Permissões (udev)

A regra `packaging/99-rapoo.rules` concede acesso à sessão ativa via
`TAG+="uaccess"` (ACLs, sem grupos extras). Desconecte e reconecte o
dispositivo após instalar a regra. Alternativa sem udev: executar como root
(não recomendado para a GUI).

## Utilização

```sh
rapoo list                          # nós hidraw Rapoo conectados
rapoo info                          # modelo, firmware, bateria, settings
rapoo info --json                   # idem, JSON
rapoo get                           # todos os campos
rapoo get dpi.3 polling.cable       # campos específicos
rapoo set dpi.3 1600                # escrever (verificado por leitura)
rapoo set polling.cable 4000
rapoo set debounce.press 8
rapoo monitor                       # status ao vivo (Ctrl-C)
rapoo gui                           # interface gráfica
rapoo update --list <dir>           # listar pacotes de firmware
rapoo update <pacote.zip>           # atualizar firmware
rapoo dump 0x600 64                 # dump bruto de EEPROM (hex ou decimal)
rapoo config-show                   # configuração salva do usuário
rapoo --dongle info                 # forçar o link do dongle
```

Campos aceitos em `get`/`set`: `dpi.1..dpi.7`, `dpi.y.1..dpi.y.7`,
`dpi.active`, `polling.wireless`, `polling.cable`, `scan`, `lod`, `motion`,
`snap`, `ripple`, `glass`, `angle`, `debounce.press`, `debounce.release`,
`sleep`.

## Firmware

Os pacotes originais em `Update/Local/<modelo>/*_Update.zip` são aceitos
diretamente (o diretório original nunca é modificado):

```sh
rapoo update --list /caminho/para/Update/Local   # inspeciona manifests/CRC
rapoo update /caminho/para/Update/Local/vt350s/VT350S_Update.zip
```

## Compilação a partir do código

```sh
cargo build --release --locked
cargo test --all-features
cargo clippy --all-targets --all-features -- -D warnings
cargo fmt --check
```

## Documentação

- `docs/TECNICO.md` — arquitetura, protocolo, temporização, EEPROM.
- `docs/COMPATIBILIDADE.md` — relatório de paridade com o original 1.6.29.
- `docs/TESTES.md` — relatório de testes (unitários, hardware, qualidade).

## Limitações conhecidas

- Com o mouse plugado no cabo, o link do dongle recebe ACK busy mas o
  mouse só responde pelo cabo — para configurar por RF, desconecte o
  cabo (o aplicativo original se comporta igual).
- Modelos fora do catálogo do original (ex.: `24ae:4433`) usam um perfil
  genérico com detecção ao vivo do layout de EEPROM.
- O handshake do bootloader de firmware não foi completamente revertido; a
  gravação é best-effort sobre os reports 0x2A–0x2D, com lacunas documentadas.
- Regiões de EEPROM fora da janela de blocos do driver podem não responder
  (o `dump` marca esses bytes com `?`).

## Licença

MIT — veja `LICENSE`.