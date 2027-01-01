# Relatório de testes

Ambiente de verificação: Arch/CachyOS, Wayland, mouse Rapoo `24ae:4433`
(firmware 125) por cabo + dongle `24ae:1233`. Data dos testes ao vivo:
31/12/2026.

## Portões de qualidade (todos verdes)

| Portão | Comando | Resultado |
|---|---|---|
| Formatação | `cargo fmt --check` | OK |
| Lints | `cargo clippy --all-targets --all-features -- -D warnings` | 0 avisos |
| Testes | `cargo test --all-features` | **35/35** |
| Build | `cargo build --release --locked` | OK |
| Ligações | `ldd target/release/rapoo` | apenas `libc`, `libm`, `libgcc_s` (X11/Wayland via dlopen) |

## Testes unitários (35)

### catalog (5)
- `catalog_loads_with_profiles` — o JSON embutido carrega os 75 perfis.
- `finds_known_model` — resolução vid/pid → perfil (PID único 0x4402).
- `unknown_pid_falls_back_to_generic` — PID desconhecido cai no perfil genérico.
- `base_functions_have_names` — funções de botão dos perfis têm nomes.
- `keyboard_detection` — teclados são identificados no catálogo.

### config (3)
- `key_format` — chave `vid:pid` minúscula.
- `empty_config_has_no_devices` — config vazio não quebra.
- `config_round_trips_through_json` — gravação/leitura JSON idênticas.

### device (4)
- `discovery_finds_the_live_device` — descoberta acha o nó com 0xBA no hardware real.
- `link_targets` — PID de dongle → 0xA5; demais → 0xFF.
- `wired_accept_rules` — regras do motor cabo: busy→aceita; sem resposta
  retida→aceita; divergente→aceita; idêntica+10 ms→espera; idêntica+settle→aceita.
- `hex_format` — formatação hex de dumps.

### eeprom (4)
- `decode_settings_from_blocks` — decodificação dos blocos de amostra.
- `round_trip_preserves_unknown_bytes` — decode→encode preserva bytes não mapeados.
- `active_stage_is_one_based_in_ui` — estágio 1-based na UI, 0-based no fio.
- `extra_writes_use_profile_base` — escritas extras (RF/protocolo) na base do perfil.

### firmware (2)
- `crc32_known_values` — CRC-32 contra valores conhecidos de zlib (`crc32("a") = 0xE8B7BE43`).
- `parses_a_real_package` — pacote zip real (manifest/bin/dat) é parseado.

### gui (2)
- `scan_rate_labels` — rótulos de scan rate.
- `lod_label_fallback` — fallback de rótulo de LOD.

### hidraw (3)
- `enumerates_nodes_without_panic` — enumeração de `/sys/class/hidraw` sem panics.
- `descriptor_has_report_check` — verificação de report no descritor.
- `parses_descriptor_report_ids` — parsing dos report ids (0xBA/0xBB/0xBC/0x2A–0x2D).

### protocol (8)
- `frame_layout_matches_live_probe` — quadro de 32 B idêntico ao probe ao vivo.
- `busy_is_detected` — status 0x02 reconhecido como busy.
- `echo_check` — eco de 3 bytes validado.
- `parses_ok_answer_with_report_id_prefix` / `..._without_report_id` — normalização com/sem RID.
- `polling_code_table` — tabela 125…8000 Hz ↔ códigos (0x08…0x81).
- `status_report_0x07_layout` — layout do report de status empurrado.
- `write_frame_carries_payload_at_offset_8` — payload de escrita em offset 8.

## Testes ao vivo (hardware real)

| Comando | Resultado |
|---|---|
| `rapoo list` | 4 nós: mouse 4433 (hidraw2/3, cabo) + dongle 1233 (hidraw10/11); reports 0xBA/0xBB/0xBC/0x2A–0x2D listados |
| `rapoo info` | **fw 125, bateria 100% carregando**, settings completos — idêntico ao original e às sondas |
| `rapoo info --json` | JSON válido com todos os campos |
| `rapoo get` | todos os campos (dpi 1–7 X/Y, polling, scan, lod, motion, snap, ripple, glass, angle, debounce, sleep) |
| `rapoo set dpi.3 1300` + `get` | 1200→1300 com verificação por leitura; restaurado para 1200 |
| `rapoo set polling.cable 4000` + `get` | 8000→4000; restaurado para 8000 |
| `rapoo monitor` | reports ao vivo: bateria e status (conexão/estágio/polling) |
| `rapoo dump 0x600 64` | blocos do perfil 0 decodificáveis |
| `rapoo dump 0x880 16` | `82 01 81 FF` + `90 01 20 03` — coerente com `get` |
| `rapoo dump 0x258 8` | região sem resposta → `?` + aviso, sem falha |
| `rapoo update --list Update/Local` | 10+ pacotes originais com bin/dat e CRC-32 |
| `rapoo config-show` | JSON de configuração do usuário válido |
| `rapoo gui` | estável em Wayland (roda até ser encerrada, sem erros) |
| `rapoo --dongle info` | mouse plugado no cabo: quadro RF recebe busy mas sem resposta → n/a gracioso em ~5 s (reenvios limitados). **True-wireless (cabo desconectado): fw 125, bateria 100% descarregando, settings completos — 5/5 execuções, sem panics** |
| `rapoo --dongle set dpi.3 1300` + `get` | escrita RF com verificação por leitura: 1200→1300→restaurado 1200 |
| `rapoo --dongle monitor` | reports empurrados por RF: bateria 100% descarregando |

## Robustez observada

- Opcode desconhecido (ex.: 0x04) no cabo devolve `00 00` persistente →
  o engine trata como busy-like, reenvia e falha graciosamente (sem crash).
- Região de EEPROM sem resposta → preenchida com `?` + aviso (exit 0).
- Dispositivo ausente/dormindo → mensagem clara
  (“no answer from the device (asleep? move it / replug and retry)”).
- Leituras do dongle usam consulta de bateria como marcador de resposta
  stale (caso raro ~1/200 do handshake limpo).
- Link dongle surdo (mouse plugado no cabo): o engine não trava —
  reenvio após 100 ms de silêncio ou 300 ms de busy emperrado, 4 envios,
  deadline de 2 s, erro claro. (Sondas `probe7–10.py` confirmaram: ACK
  busy `02` em ~0,5 ms, registro reverte para `00` em ~565 ms, resposta
  nunca roteada enquanto há cabo.)
- Corrida de resposta curta (RF, mouse dormindo): um OK de bateria
  atrasado (~94 ms) pode ser mal atribuído ao quadro seguinte —
  `read_block` rejeita respostas curtas (< 4+len bytes) como stale e
  repete com marcador; 5/5 execuções de estresse sem panics. (Achado
  ao vivo no teste true-wireless.)
- O device só empurra o report `0xBB` como evento; respostas `0xBA`
  vivem no registro retido — o engine Consulta via ioctl `HIDIOCGINPUT`
  (um `read()` passivo nunca veria as respostas).

## Sondas de desenvolvimento (fora do repositório)

As sondas Python em `/tmp/opencode/` (`probe.py`…`probe11.py`,
`desc_dump.py`, `build_catalog.py`) estabilizeram a verdade do protocolo
antes da implementação Rust; `probe6.py` foi a sondagem definitiva de
temporização do link cabo que motivou a divisão wired/dongle do motor, e
`probe11.py` confirmou os formatos/timing das respostas RF em modo
true-wireless (bateria ~94 ms dormindo, fw ~5 ms, leituras ~11 ms).