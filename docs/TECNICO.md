# Documentação técnica

Port Rust do RapooGameDev (v1.6.29) para Linux. Este documento descreve a
arquitetura, o protocolo serializado, a temporização dos links e o formato
dos pacotes de firmware — tudo verificado em hardware real (VID `24AE`,
PID `4433`, firmware 125).

## Arquitetura

| Módulo | Responsabilidade |
|---|---|
| `src/main.rs` | CLI (clap): `list`, `info`, `get`, `set`, `monitor`, `gui`, `update`, `dump`, `config-show`; mapeamento campo↔EEPROM; persistência |
| `src/catalog.rs` | Catálogo de 75 modelos (`data/catalog.json`, embutido via `include_str!`); resolução vid/pid → perfil; capacidades; configuração de fábrica |
| `src/hidraw.rs` | Enumeração de `/sys/class/hidraw`; parsing do descritor HID; ioctls `HIDIOCGDESC`/`HIDIOCGINPUT`/write; `get_report_input` |
| `src/protocol.rs` | Quadros de 32 B, opcodes, respostas, status reports empurrados, tabela de polling |
| `src/device.rs` | Descoberta e escolha de link; motor de troca (`request_wired`/`request_dongle`); leitura/escrita de blocos com verificação; bateria; versão de firmware |
| `src/eeprom.rs` | `BlockMap` (blocos do driver); `Settings` decode/encode; escritas extras (RF, protocolo) |
| `src/config.rs` | Configuração JSON do usuário em `$XDG_CONFIG_HOME/rapoo/config.json` |
| `src/firmware.rs` | Pacotes `*_Update.zip` (manifest/bin/dat), CRC-32, gravação best-effort |
| `src/gui.rs` | GUI egui/eframe: página de dispositivo, edição de settings, bateria/firmware, luz de fábrica, funções de botão |

Stack: `libc` (ioctls hidraw), `clap`, `serde_json`, `dirs`, `env_logger`,
`zip`, `eframe`/`egui` 0.38. Sem dependências nativas externas além do
kernel (hidraw) e das bibliotecas X11/Wayland carregadas por dlopen.

## Protocolo

### Quadros (32 bytes no fio)

```
[0]  0xBA        report id (a write via hidraw prepend o RID)
[1]  target      0xFF = cabo, 0xA5 = dongle
[2]  opcode      0xA4 leitura, 0xA5 escrita, 0xAA bateria, 0xA3 versão FW
[3]  count       comprimento do payload (leitura: bytes pedidos)
[4]  addr        endereço u32 LE
[8]  data        payload (escritas)
```

Payload máximo por quadro: 24 bytes. Leituras de blocos maiores são
feitas em pedaços.

### Respostas (GET_REPORT do report 0xBA)

`[status, echo×3, data...]` — status `0x01` OK, `0x02` busy.
- Bateria (0xAA): `[0x01, estado, pct]` — estado 1 = descargando, 2 = carregando.
- Versão FW (0xA3): `[0x01, u32 LE]` — ex.: `01 7d 00 00 00` = 125.
- O report de entrada **retém** a última resposta (inclusive entre processos).

### Status report empurrado (0x07)

≥18 bytes: `[0]` conexão (nibble inferior 2 = cabo), `[1]` estágio DPI,
`[2..6]` DPI x/y (u16 LE), `[7]` bateria %, `[10]` código de polling,
`[17]` estado RF/RSSI. O campo `backlight_mode` vive no payload[8].

### Status report empurrado — gerações antigas (0xBB)

O device de teste (fw 125, `24ae:4433`) empurra o report antigo `0xBB`
(~1,5 s), ex.: `bb b0 71 b0 04 02 64`. Layout verificado ao vivo:
`payload[0]` é um **marker fixo** (`0xB0`), **não** o nível de bateria —
a bateria vive no **par final**: `payload[len-2]` = estado de carga
(1 = descarregando, 2 = carregando) e `payload[len-1]` = percentual
(0x64 = 100%). O parser decodifica exatamente esse par
(`charge_state`/`battery_pct`) e marca o report como **parcial** (apenas a
bateria é confiável; CLI e GUI não apresentam os campos default como
estado real). Push com < 2 bytes não é decodificado
(`battery_valid = 1` = nível não usável).

### Tabela de polling (código ↔ Hz)

| Hz | 125 | 250 | 500 | 1000 | 2000 | 4000 | 8000 |
|---|---|---|---|---|---|---|---|
| código | 0x08 | 0x04 | 0x02 | 0x01 | 0x84 | 0x82 | 0x81 |

8000 Hz existe apenas em dispositivos HSDM.

### Blocos do driver (EEPROM)

Base do perfil 0: `0x600`; perfil N: `0x600 + 1024·N` (8 perfis).

| Bloco | Endereço | Tam | Conteúdo |
|---|---|---|---|
| PERF | 0x880 | 4 | [0] polling sem fio, [1] key scan rate, [2] polling cabo, [3] desconhecido |
| SENSOR | 0x884 | 4 | [0] LOD |
| DPI_X | 0x888 | 16 | 7× u16 LE (X) |
| DPI_CUR | 0x898 | 4 | estágio ativo (base 0) |
| TIMING | 0x8C0 | 4 | [1] debounce release, [2] suspensão (min), [3] bits (motion/snap/ripple) |
| ANGLE | 0x8C4 | 4 | [0] skew do ângulo (i8), [1] glass mode |
| DPI_Y | 0x8C8 | 16 | 7× u16 LE (Y) |

Decodificação/encodeção preservam todo byte de significado não confirmado
(read-modify-write). Escritas extras: `perfil+728` RF (0 adaptativo,
1 máximo), `perfil+729` luz de bateria fraca, `perfil+730` DC switch,
offset global 96 protocolo de comunicação (0 Turbo, 2 Initial).
Debounce: tabela `[1,2,4,8,16,24,32]` ms.

## Motor de troca (temporização)

Gap de **50 ms** entre trocas (o driver Windows dorme 50 ms após cada
comando). Comportamentos observados e tratados separadamente:

### Dongle (RF, target 0xA5) — handshake do driver de referência

- Busy (`0x02`) aparece em ~0,2–0,5 ms; um OK só vale **após** busy visto.
- OK sem busy = quadro perdido (a resposta é a do comando anterior) →
  reenvio (até 4 envios, deadline de 2 s); silêncio total por 100 ms ou
  busy emperrado por 300 ms também reenviam (o link nunca trava).
- True-wireless (verificado com o cabo desconectado): fw em ~5 ms,
  leituras em ~11 ms, bateria em ~94 ms (mouse dormindo demora a
  responder); o formato de resposta é idêntico ao do cabo
  `[status, echo×3, data]`.
- Mesmo busy→OK limpo pode devolver a resposta anterior (~1 em 200):
  leituras usam uma consulta de bateria (cuja resposta nunca se parece
  com uma resposta de bloco, byte 1 ≠ 0) como marcador de stale.
- Toda escrita é lida de volta e reenviada em divergência.
- **Corrida de resposta curta**: um OK de bateria atrasado (mouse
  dormindo, ~94 ms) pode chegar após o busy do quadro seguinte e ser
  mal atribuído a ele — `read_block` rejeita respostas mais curtas que
  `4 + length` bytes como stale e repete com marcador (sem panic).

### Cabo (USB, target 0xFF) — verificado ao vivo

- Respostas em ~1–9 ms; a fase busy é **intermitente**: markers de ~2 ms
  (menos que um tick de poll) e ausentes em respostas diretas como a de
  versão de firmware.
- O engine aceita o **primeiro OK**; um OK idêntico à resposta retida
  antes do envio pode ser stale e só é aceito após janela de settle de
  50 ms (os bytes são os mesmos de qualquer forma).
- Reenvio apenas quando nada chega (100 ms) ou busy emperra (300 ms);
  até 4 envios, deadline de 2 s.
- **Eventos vs registro retido**: o dispositivo só empilha como evento
  de `read()` o push periódico do report `0xBB` (~1,5 s, ex.:
  `bb b0 71 b0 04 02 64` — bateria 100% carregando no par final). As
  respostas `0xBA` existem **apenas no registro do report retido** —
  por isso o engine consulta via ioctl `HIDIOCGINPUT`; um `read()`
  passivo nunca veria as respostas.

### Cabo plugado × link do dongle — verificado ao vivo

Com o mouse conectado por cabo, um quadro enviado pelo dongle (target
0xA5) recebe ACK busy (`02` em ~0,5 ms) do mouse, mas a resposta **não
é roteada para lugar algum**: o registro do dongle reverte para `00`
(pendente) em ~565 ms e o registro do cabo mantém a resposta anterior.
O mouse ignora configuração RF enquanto está no USB (o original faz o
mesmo — "switch to wired mode"). Para configurar por RF, desconecte o
cabo. O engine limita o exchange (reenvio após 100 ms de silêncio ou
300 ms de busy emperrado, 4 envios, deadline 2 s) e falha graciosamente.

## Descoberta

1. Enumera `/sys/class/hidraw*` e lê vid/pid do sysfs.
2. Faz o parse do descritor HID e aceita nós com o report vendor `0xBA`
   (páginas `0xFF00` configuração e `0xFF0B` firmware).
3. Link: PID `0x1200..0x18FF` → dongle; demais → cabo. `--dongle` inverte
   a preferência.
4. Modelo: resolução no catálogo; PID desconhecido → perfil genérico com
   detecção ao vivo do layout de EEPROM.

## Firmware

Pacotes `*_Update.zip`: `manifest.json` (+ `bin_file`/`dat_file`), binário
e dat com verificação CRC-32 (implementação própria, validada contra zlib:
`crc32("a") = 0xE8B7BE43`). Gravação best-effort sobre a interface de
firmware: reports `0x2A` (60 B in/out), `0x2B` (60 B feature), `0x2C`
(16 B in), `0x2D` (16 B in/out); comandos em `0x2D`: `0x01` start,
`0x02` chunk, `0x03` end; chunks de 56 B de payload em `0x2A`. O handshake
do bootloader não foi completamente revertido (limitação documentada).

## Configuração do usuário

JSON em `$XDG_CONFIG_HOME/rapoo/config.json`:

```json
{ "devices": { "24ae:4433": { "name": "...", "profile": 0, "settings": { ... } } } }
```

Gravado a cada `rapoo set` (e aplicado na GUI via Apply).

## Tratamento de erros e logs

`anyhow` com contextos em toda a cadeia; `log`/`env_logger` com
`RUST_LOG=debug` para diagnóstico do engine (reenvios, markers, verify
falhos). Nenhuma credencial em logs.