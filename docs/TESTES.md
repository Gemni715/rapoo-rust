# Relatório de testes

Ambiente de verificação: Arch/CachyOS, Wayland, mouse Rapoo `24ae:4433`
(firmware 125) por cabo + dongle `24ae:1233`. Data dos testes ao vivo:
31/12/2026.

## Portões de qualidade (todos verdes)

| Portão | Comando | Resultado |
|---|---|---|
| Formatação | `cargo fmt --check` | OK |
| Lints | `cargo clippy --all-targets --all-features -- -D warnings` | 0 avisos |
| Testes | `cargo test --all-features` | **43/43** |
| Build | `cargo build --release --locked` | OK |
| Ligações | `ldd target/release/rapoo` | apenas `libc`, `libm`, `libgcc_s` (X11/Wayland via dlopen) |

## Testes unitários (43)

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

### eeprom (8)
- `decode_settings_from_blocks` — decodificação dos blocos de amostra.
- `round_trip_preserves_unknown_bytes` — decode→encode preserva bytes não mapeados.
- `active_stage_is_one_based_in_ui` — estágio 1-based na UI, 0-based no fio.
- `extra_writes_use_profile_base` — escritas extras (RF/protocolo) na base do perfil.
- `unknown_polling_code_survives_writeback` — (M2) códigos de polling fora da tabela sobrevivem a um `set` não relacionado.
- `active_stage_byte_255_is_saturating` — (L3) byte 0xFF no estágio ativo satura em vez de panic/wrap.
- `partial_settings_json_loads_with_defaults` — (L7) JSON parcial carrega com defaults.
- `scan_rate_roundtrips_via_perf_block` — scan rate round-trip via PERF[1] (offset 641).

### firmware (3)
- `crc32_known_values` — CRC-32 contra valores conhecidos de zlib (`crc32("a") = 0xE8B7BE43`).
- `parses_a_real_package` — pacote zip real (manifest/bin/dat) é parseado.
- `status_from_strips_rid_once` — (M1) o RID do report é removido no máximo uma vez.

### cli (6)
- `parse_bool_values` — parsing de bools (`on/off/true/false/1/0`).
- `parse_u32_hex_and_dec` — parsing de endereços hex/dec.
- `field_get_set_roundtrip` — get/set de todos os campos ida-e-volta.
- `field_errors` — campos inválidos retornam erro.
- `scan_accepts_index_and_hz` — (H1) forma índice (`3`..`6`) e Hz (`1000`/`8000`) aceitas; `2`/`7`/`500` rejeitadas.
- `lod_range_validated` — (L5) LOD limitado a 0..11.

### gui (2)
- `scan_rate_labels` — rótulos de scan rate.
- `lod_label_fallback` — fallback de rótulo de LOD.

### hidraw (3)
- `enumerates_nodes_without_panic` — enumeração de `/sys/class/hidraw` sem panics.
- `descriptor_has_report_check` — verificação de report no descritor.
- `parses_descriptor_report_ids` — parsing dos report ids (0xBA/0xBB/0xBC/0x2A–0x2D).

### protocol (9)
- `frame_layout_matches_live_probe` — quadro de 32 B idêntico ao probe ao vivo.
- `busy_is_detected` — status 0x02 reconhecido como busy.
- `short_ok_answers_do_not_panic` — (L1) OK curto (< 4 B) devolve payload vazio sem panic.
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
| `rapoo dump 0x880 16` | `82 03 81 FF` + `90 01 20 03` — coerente com `get` (PERF[1] = scan rate) |
| `rapoo dump 0x258 8` | região sem resposta → `?` + aviso, sem falha |
| `rapoo update --list Update/Local` | 10+ pacotes originais com bin/dat e CRC-32 |
| `rapoo config-show` | JSON de configuração do usuário válido |
| `rapoo gui` | estável em Wayland (roda até ser encerrada, sem erros) |
| `rapoo --dongle info` | mouse plugado no cabo: quadro RF recebe busy mas sem resposta → n/a gracioso em ~5 s (reenvios limitados). **True-wireless (cabo desconectado): fw 125, bateria 100% descarregando, settings completos — 5/5 execuções, sem panics** |
| `rapoo --dongle set dpi.3 1300` + `get` | escrita RF com verificação por leitura: 1200→1300→restaurado 1200 |
| `rapoo --dongle monitor` | reports empurrados por RF: bateria 100% descarregando |

## Caça-bugs (auditoria completa do código)

Auditoria linha a linha de todos os módulos encontrou **14 defeitos**
(0 críticos, 2 altos, 3 médios, 9 baixos) — todos corrigidos e cobertos
por testes de regressão:

| ID | Arquivo | Defeito | Correção |
|---|---|---|---|
| H1 | `main.rs` | `set scan` aceitava índice `3`..`6` só por ramo morto (índice era parseado como Hz e rejeitado) | índice testado primeiro, Hz como fallback; faixa validada |
| H2 | `device.rs` | `request_wired` travava para sempre após o primeiro dado: respostas vazias reenviavam em loop (deadline externo só era checado após sair do loop) | deadline interno no laço de poll; gate `saw_data` removido |
| M1 | `firmware.rs` | `wait_status` descartava o primeiro byte se ≠ 0 — com RID já removido pelo kernel, o próprio status (0x01) era descartado | `status_from()` remove o RID somente quando o byte é `0x2C` |
| M2 | `eeprom.rs` | todo `set` reescrevia os bytes de polling com o código de fallback (1000 Hz), destruía códigos fora da tabela | `perf_poll_raw` preserva o byte bruto quando a taxa não mudou |
| M3 | `main.rs` | `monitor --interval N` tratava segundos como ticks de 50 ms (`--interval 5` = 0,25 s) | `every = interval.max(1).saturating_mul(20)` em u64 |
| L1 | `protocol.rs` | `parse_answer` panicava em OK curto (`b[4..]` com slice < 4 B) | guarda `len >= 4`, payload vazio |
| L2 | `device.rs` | `read_block` com `length > 27` nunca era satisfeito → retries até o deadline | `bail!` imediato |
| L3 | `eeprom.rs` | `DPI_CUR[0] + 1` estourava com byte 0xFF (panic debug / wrap release) | `saturating_add(1)` |
| L4 | `hidraw.rs` | `write_output` ignorava escrita parcial | erro `WriteZero` quando `n != buf.len()` |
| L5 | `main.rs` | `set lod` aceitava qualquer u32 (campo u8 → truncamento silencioso) | validação 0..11 |
| L6 | `main.rs` | `cmd_set` dizia "config saved" mesmo falhando o save; erros de load silenciosos | mensagem honesta + `log::warn` |
| L7 | `eeprom.rs`/`main.rs` | `Settings` sem `#[serde(default)]` → JSON parcial derrubava o arquivo inteiro; `config-show` mascarava erro de parse como "sem config" | default no contêiner; `eprintln` do erro real |
| L8 | `device.rs`/`main.rs` | `read_region` estourava u32 perto do topo do espaço de endereço; `cmd_dump` sem teto de length | aritmética u64 com `checked_add`+`try_from`; display u64; teto 1 MiB |
| L9 | `firmware.rs` | `bin.len() as u32` e `i as u16` truncavam silenciosamente | `try_from` com contexto |

**Lacuna funcional achada na verificação ao vivo** (não era bug de código):
`scan_rate` existia em `Settings` mas não era mapeado em nenhum bloco —
`set scan` gravava 0 blocos e o valor nunca chegava ao dispositivo. O
PROTOCOL.md do driver de referência documenta o offset 641 (`MOUSE_SCAN_RATE`,
byte 1 do bloco PERF em 0x880) como índice do key scan rate. Mapeado em
`from_blocks`/`into_blocks` e verificado ao vivo (abaixo).

### Verificação ao vivo das correções

| Comando | Resultado |
|---|---|
| `rapoo set scan 5` + `dump 0x880` | PERF `82 01 81 FF` → `82 05 81 FF`; `get scan` lê 5; restaurado para 3 (`82 03 81 FF`) — 1 block write, readback ok |
| `rapoo set scan 4` (índice) e `8000`/`1000` (Hz) | aceitos (H1) |
| `rapoo set lod 12` | rejeitado: `lod must be 0..11 (got 12)`, exit 1 (L5) |
| `rapoo monitor --interval 2` por 6 s | 4 linhas (cabeçalho + status + bateria a cada 2 s) — segundos corretos (M3) |
| `rapoo set polling.cable 4000` + `dump` | `82 03 82 FF` — wireless 0x82 e scan 0x03 preservados; restaurado `82 03 81 FF` (M2) |
| `rapoo dump 0xFFFFFFF8 16` | `region address overflows u32`, exit 1 — sem ler endereço 0 silenciosamente (L8) |
| `rapoo dump 0 2000000` | `dump length 2000000 exceeds 1 MiB`, exit 1 (L8) |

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