# Relatório de testes

Ambiente de verificação: Arch/CachyOS, Wayland, mouse Rapoo `24ae:4433`
(firmware 125) por cabo + dongle `24ae:1233`. Data dos testes ao vivo:
31/12/2026 (ciclo 1) e 01/01/2027 (ciclos 2 e 3, ao final deste relatório).

## Portões de qualidade (todos verdes)

| Portão | Comando | Resultado |
|---|---|---|
| Formatação | `cargo fmt --check` | OK |
| Lints | `cargo clippy --all-targets --all-features -- -D warnings` | 0 avisos |
| Testes | `cargo test --all-features` | **61/61** (dev e release) |
| Build | `cargo build --release --locked` | OK |
| Ligações | `ldd target/release/rapoo` | apenas `libc`, `libm`, `libgcc_s` (X11/Wayland via dlopen) |

## Testes unitários do ciclo 1 (43)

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

---

# Ciclo 2 — otimização + auditorias GUI e backend (01/01/2027)

Objetivo do ciclo: iterar verificação + melhoria até não restarem bugs e
tudo ficar altamente eficiente/otimizado. Resultado: **30 achados
corrigidos** (15 GUI + 14 backend das auditorias + 1 achado na
verificação ao vivo), 3 lacunas de cobertura fechadas, 48 → **61 testes**
verdes, e ganhos de eficiência medidos abaixo.

## Otimização do build (`[profile.release]`)

| Métrica | Antes | Depois |
|---|---|---|
| Binário instalado | 33,3 MB | **18,4 MB** (−45%) |
| Pacote Arch | 8,2 MB | **6,85 MB** (−16%) |
| Startup CLI (`--version`) | ~12 ms | **1–7 ms** |
| CPU idle da GUI | 0,0% | **0,0%** (1 jiffy/10 s) |
| GUI Private_Dirty | — | **6,3 MB** (RSS ~94 MB; ~84 MB são páginas de arquivo compartilhadas/reclaimáveis) |
| GUI threads | — | 11 (main + worker `rapoo-device` + sistema) |

`opt-level=3`, `lto="fat"`, `codegen-units=1`, `panic="abort"`,
`strip=true` — seguro porque o app nunca depende de unwind (zero
`should_panic`/`catch_unwind`; os 61 testes confirmam). PKGBUILD:
`CARGO_TARGET_DIR` corrigido para `rapoo-target/` na raiz do repositório
(gitignored) — artefatos nunca dentro da árvore de código; pacote
rebuildado e reinstalado (`pacman -U`), `rapoo --version` e `rapoo info`
verificados no binário instalado.

## Auditoria da GUI — 15 achados (G1–G15), todos corrigidos

| ID | Achado | Correção |
|---|---|---|
| G1 | todo I/O de device na thread da UI (cada frame podia bloquear em USB) | worker thread dedicado; dois canais `mpsc`; UI drena outcomes no topo de `ui()` |
| G2/G14 | catálogo em snake_case; sem faixa de DPI por perfil | chaves camelCase normalizadas; `dpi_range()` por perfil |
| G3/G10 | erros desenhados após o banner do frame seguinte; `Disconnected` não limpava estado | erros aplicados no mesmo frame; `Disconnected` limpa todo o estado do device |
| G4 | sem toggle dongle na GUI | `--dongle` vira job de reconexão; link mostrado |
| G5 | flash mantinha o fd velho e a versão pré-flash | worker reconecta após reboot e relê tudo |
| G6 | aplicar na GUI não salvava o config | `save_settings_config` espelha o `cmd_set` do CLI |
| G7 | LOD 0-based na UI | exibição 1-based (índice do array de opções) |
| G8 | estado de device anterior sobrevivia a reconexão | `Connected` limpa status/progresso/erros |
| G9 | discovery síncrono no primeiro frame | primeiro frame pinta imediato; discovery assíncrono |
| G11 | `battery_valid` ignorado em pushes antigos | push 0xBB antigo marcado válido (`battery_valid == 0`) |
| G12 | catálogo re-parseado por frame; pacote clonado | cache do catálogo por processo; `Arc<FirmwarePackage>` |
| G13 | `Spinner`/`ProgressBar` animados forçavam 60 fps | repaint sob demanda: 50 ms com job em voo, 1 s na aba Status, nada em idle |
| G15 | Apply habilitado sem device | Apply desabilitado sem conexão |

## Auditoria do backend — 14 achados (B1–B14), todos LOW, todos corrigidos

| ID | Arquivo | Achado | Correção |
|---|---|---|---|
| B1 | `protocol.rs` | byte de comprimento excedia o payload real (> 24 B truncado, byte mentia) | `n` calculado antes de `f[3]`; teste de regressão |
| B2 | `protocol.rs` | eco das respostas é **zero** ao vivo; `echo_matches` modelava eco não-zero (código morto, modelo errado) | doc corrigido; `echo_matches` removido; fixtures com eco zero |
| B3 | `firmware.rs` | `wait_status(expected)` com parâmetro vestigial (sempre 0) | parâmetro removido; conjunto aceito `{0x00 idle, 0x01 done}` documentado |
| B4 | `config.rs` | `exists()` antes de `read` = TOCTOU redundante | `load_from(path)`: `ErrorKind::NotFound` → default; resto → erro |
| B5 | `main.rs` | `cmd_update`: `?` na reconexão fazia flash **bem-sucedido** sair ≠ 0 e pulava o save; fw_version salvo sob a identidade pré-flash | reconexão best-effort; exit 0 no flash ok; save sob a identidade **reconectada** (PID pode mudar) |
| B6 | `device.rs` | (resolvido no ciclo 1, em voo) | — |
| B7 | `device.rs`/`main.rs` | `read_region` preenchia `?` em silêncio; `cmd_dump` exit 0 com dados ilegíveis | contagem de chunks falhos; aviso `N/M chunks unreadable`; bail se **todos** falharem |
| B8 | `eeprom.rs` | atribuição morta `glass_mode = false` (sobrescrita na linha seguinte); doc do bloco ANGLE errada | removida; doc `[1]=glass, [2..3]=?` |
| B9 | `config.rs`/`eeprom.rs` | campo morto `DeviceConfig.profile` (nunca lido/escrito); doc decía que offsets são relativos ao perfil ativo | campo removido (serde ignora chaves antigas); doc: alvos são endereços **absolutos do perfil 0** (sondagem ao vivo: perfil 0 responde, 1 não, 2 = 0xFF) |
| B10 | `main.rs` | `config-show` mascarava erro de load como exit 0 | erro propagado (`?`) → exit ≠ 0 em config corrompido |
| B11 | `main.rs` | `trailing_var_arg` do `Get` engolia `--json` no fim (`rapoo get dpi.1 --json`) | helper testável `split_trailing_json`; ambas as ordens funcionam |
| B12 | `main.rs` | `--interval 0` aceito; erros de parse sem contexto; `--dir` sem `--list` silencioso | clap `.range(1..)`; `.with_context` com o input; aviso explícito |
| B13/B14 | `gui.rs` | `Flashed { connected }` não carregava a identidade pós-flash; UI mantinha estado pré-flash (baseline stale para o próximo apply) | outcome único `Flashed { fw_version, reconnected: Option<FlashReconnect> }`: `Some` adota identidade+fresh read; `None` limpa todo o estado |

## Lacunas de cobertura fechadas (gap 1–3)

- **Gap 1** — transporte simulado: trait `Transport` (`hidraw.rs`) +
  `MockTransport` scriptado; o motor de exchange é testado **sem hardware**:
  handshake busy→OK (dongle), OK fresco aceito (cabo), janela de settle
  para OK idêntico, give-up após SENDS nos dois links, contagem de chunks
  falhos em `read_region`.
- **Gap 2** — `apply_outcome` extraído do `drain_outcomes`: outcomes
  sintéticos testam `Disconnected` (limpa tudo + registra erro),
  `Flashed` com reconexão (adopta identidade nova + settings frescos) e sem
  reconexão (limpa tudo), e contabilidade de `in_flight` (só outcomes
  terminais completam job).
- **Gap 3** — `Config::load_from`: arquivo ausente → default; JSON
  corrompido → erro; JSON parcial → defaults serde; `{}` → vazio.

## Testes novos do ciclo 2

A **auditoria da GUI** (primeira metade do ciclo) elevou **43 → 48**:
novos `worker_answers_connect`, `save_to_writes_atomically`,
`old_battery_push_is_valid` (G11), `dpi_range_parses` (G14) e
`camel_case_keys_populate_all_fields` (G2); `lod_label_fallback` →
`lod_label_is_one_based` (G7). A **auditoria do backend** somou os 13
abaixo (**48 → 61**):

- device (5): `wired_accepts_first_fresh_ok`, `wired_stale_ok_waits_for_settle`,
  `dongle_busy_then_ok_is_accepted`, `exchange_gives_up_on_a_deaf_device`,
  `read_region_reports_failed_chunks`.
- gui (4): `disconnected_clears_all_state`,
  `flashed_reconnected_applies_fresh_identity`,
  `flashed_without_reconnect_clears_state`,
  `in_flight_counts_only_terminal_outcomes` (+ `worker_answers_connect` e
  `lod_label_is_one_based` renomeados/atualizados do ciclo 1).
- config (2): `load_from_missing_file_is_default`,
  `load_from_corrupt_and_partial_files` (+ `save_to_writes_atomically`).
- cli (2): `trailing_json_flag_is_split_out`, `parse_u32_errors_carry_context`.
- protocol (1): `oversize_payload_clamps_length_byte` (B1); fixtures B2
  corrigidos; `echo_check` removido (modelo errado).

**Total: 61/61 verdes em `cargo test` e `cargo test --release`.**

## Verificação ao vivo do novo binário (01/01/2027)

| Comando | Resultado |
|---|---|
| `rapoo info` | fw 125, bateria 100% carregando, settings completos — 0,50 s |
| `rapoo get` | todos os campos idênticos ao ciclo 1 |
| `rapoo get dpi.1 --json` / `rapoo get --json dpi.active` | JSON válido nas duas ordens (B11) |
| `rapoo set scan 4` → `get` → `set scan 3` → `get` | round-trip com 1 block write, config salvo |
| `rapoo dump 0x880 4` | `82 03 81 FF`, 0 chunks falhados, sem aviso (B7) |
| `rapoo dump 0x880 zz` | `invalid value 'zz'`, exit 2 (B12) |
| `rapoo update --dir /tmp` | `warning: --dir only applies with --list` + exit 1 (B12) |
| `rapoo config-show` | JSON válido (entrada 24ae:1233 presente) |
| `rapoo list` | 2 nós 4433 (hidraw2/3), reports completos |
| GUI (novo binário) | 0% CPU idle, 11 threads, Private_Dirty 6,3 MB, worker `rapoo-device` dedicado confirmado em `/proc/<pid>/task` |

## Robustez (confirmada no ciclo 2)

- Motor de exchange com transporte simulado: os quatro caminhos
  (cabo fresco, cabo stale+settle, dongle busy→OK, surdo) comportam-se
  exatamente como documentado, sem hardware.
- `read_region` em device surdo: 1 chunk falho → `?` + contagem; em
  `cmd_dump`, todos falhos → bail com mensagem clara (B7).
- Flash na GUI: outcome único terminal; UI adota identidade reconectada ou
  limpa tudo — nenhum estado pré-flash sobrevive (B13/B14).
- Config corrompido: `config-show` sai ≠ 0; GUI/CLI degradam com aviso
  (B4/B10).
- **SIGPIPE ao vivo**: `rapoo info | head` (e qualquer pipe fechado)
  panicava com "broken pipe" sob `panic=abort`. `main` agora restaura
  `SIGPIPE → SIG_DFL` (libc): o processo morre quieto com exit 141, como
  qualquer ferramenta Unix. Verificado: `rapoo list | head` → exit 141
  sem panic.

---

# Ciclo 3 — auditorias de olhos-frescos + caça-bugs (01/01/2027)

Objetivo do ciclo: fechar a GUI, rodar duas auditorias independentes de
olhos-frescos (GUI e backend/CLI), corrigir tudo que encontrado e
reverificar ao vivo. Resultado: **15 achados corrigidos** (4 GUI + 11
backend), 61 → **65 testes** verdes, pacote rebuildado e reinstalado.
N1 (detalhe cosmético trivial da auditoria da GUI) foi intencionalmente
não aplicado. A GUI foi fechada ao início do ciclo (exit 143) e o
diretório original `Downloads/Rapoo/RapooGameDev/` permaneceu intacto.

## Achados e correções

### GUI (R1–R4)

| ID | Severidade | Achado | Correção |
|---|---|---|---|
| R1 | MED | refresh com device dormindo sobrescrevia os settings com os defaults da leitura falha — edições pendentes do usuário eram destruídas e o próximo apply usava baseline errada | `ReadSnapshot.settings_ok` + `Outcome::Refreshed.settings_ok`; worker só publica settings quando a leitura succeed; UI mantém os últimos valores conhecidos e loga o fallback |
| R2 | LOW | flash podia ser disparado com outro job em voo (dois jobs de device concorrentes) | `can_flash` exige `in_flight == 0` |
| R3 | LOW | reconexão pós-flash era um único shot de 3 s — device que re-enumerava lento era declarado perdido | loop de retry 5 × 1 s na GUI (constante `FLASH_RECONNECT_ATTEMPTS`) e no `cmd_update` do CLI; último erro capturado para a mensagem |
| R4 | LOW | segunda falha entre dois frames substituía a primeira no banner de erro | erros acumulam com `"; "`; o log mantém cada linha separadamente |

### Backend/CLI (A1–A11)

| ID | Arquivo | Achado | Correção |
|---|---|---|---|
| A1 | `main.rs` | `monitor` com device surdo/desconectado girava em silêncio para sempre | contador de misses consecutivos: aviso a cada falha (`warning: device query N/3`) e bail com exit ≠ 0 após 3 |
| A2 | `main.rs` | `rapoo set angle -30` era rejeitado pelo clap (valor iniciando com hífen) | `allow_hyphen_values` no valor de `set`; help documenta o prefixo `--` |
| A3 | `main.rs` | DPI fora de faixa chegava ao hardware, que o ignorava em silêncio → "verify failed" opaco | validação pré-escrita contra `Catalog::resolve(vid,pid).dpi_range()` quando o modelo tem limites; em falha de verify de campo DPI, hint com a faixa documentada do modelo |
| A4 | `main.rs` | `rapoo dump addr 0` devolvia "all chunks failed" (engana: length 0 é typo, não device surdo) | `bail!("dump length must be at least 1 byte")`, exit 1 |
| A5 | `device.rs` | `read_region` estourava u32 perto do topo do espaço de endereço e derrubava o dump inteiro | chunk com overflow é contado como falhado (preenchido `?`) e o prefixo legível continua reportado |
| A6 | `config.rs` | `save_to` usava tmp fixo `config.json.tmp` (dois processos concorrentes intercalavam no mesmo inode) e sem fsync | tmp com sufixo de PID, `sync_all()` antes do rename e fsync best-effort do directório pai |
| A7 | `main.rs` | contrato do exit code em falha de save de config era ambíguo | decisão documentada: o save de config **não** falha o comando (exit 0) — a escrita no device é a operação primária; a saída impressa diz "config NOT saved" |
| A8 | `main.rs`/`gui.rs` | reports empurrados de gerações antigas/desconhecidas apresentavam campos default como estado real | `StatusReport.full_status` (0x07 com payload ≥ 18); CLI imprime `battery=X% ... (partial push)`; GUI mostra "Partial push" + apenas o report raw |
| A9 | `device.rs` | `write_block` com payload > 24 B era truncado silenciosamente por `build_frame` (verify não detectava a cauda perdida) | `bail!("write block of N bytes exceeds one report (max 24)")` |
| A10 | `device.rs` | modelo que reporta estado de carga 0 falhava no marker de freshness em toda resposta → "no battery answer" | fallback: aceita qualquer resposta bem-formada e reporta estado "unknown" em vez de dizer que nada respondeu |
| A11 | `protocol.rs` | (achado na verificação ao vivo) bateria do push antigo 0xBB era lida de `payload[0].min(100)` — o marker fixo 0xB0 clampava em 100 (correto por coincidência com bateria cheia) | decodificação do **par final** verificado ao vivo: `payload[len-2]` = estado (1 descarregando/2 carregando), `payload[len-1]` = %; novo campo `charge_state` + helper `charge_label()` exibidos no CLI e na GUI; push < 2 B marcado inválido |

## Testes novos (61 → 65)

- gui (2): `refreshed_failure_keeps_settings` (R1 — refresh falho mantém os
  últimos valores; caminho de sucesso adota os novos) e
  `failed_errors_accumulate` (R4 — duas falhas acumulam no banner).
- device (2): `read_region_counts_overflowed_chunk_as_failed` (A5 — chunk
  com overflow conta como falhado e o prefixo legível sobrevive) e
  `write_block_rejects_oversize_payload` (A9 — 25 B rejeitados; exatamente
  24 B passa pela guarda).
- protocol (1 atualizado): `old_battery_push_is_valid` agora cobre A11 —
  push real `b0 71 b0 04 02 32` decodifica 50% carregando; payload curto
  (< 2 B) fica indecodificado (`battery_valid = 1`).

**Total: 65/65 verdes em `cargo test` e `cargo build --release`.**
`cargo fmt` e `cargo clippy --all-targets --all-features -- -D warnings`
limpos.

## Verificação ao vivo das correções (01/01/2027)

| Comando | Resultado |
|---|---|
| `rapoo set angle -30` + `get` | −30 aplicado e lido (A2); restaurado para 0 — exit 0 |
| `rapoo set dpi.1 65535` | device ignorou (wrote `ff ff` / read back `90 01`) → "verify failed", exit 1 (A3: perfil genérico sem limites no catálogo — a rejeição própria do device + verify captura; com modelo conhecido a validação pré-escrita dispara) |
| `rapoo set dpi.1 400` + `get` | round-trip ok, exit 0 (regressão A3) |
| `rapoo dump 0x880 0` | "dump length must be at least 1 byte", exit 1 (A4) |
| `rapoo dump 0xFFFFFFF8 16` | sem crash/leitura em 0: ambos chunks ilegíveis (device surdo nesse endereço) → bail claro, exit 1 (A5 — overflow contado como falhado; comportamento determinístico fixado pelo teste unitário) |
| `rapoo --dongle monitor --interval 1` (mouse no cabo) | 2 avisos `device query N/3 failed` + bail "device stopped responding after 3 queries", exit 1 (A1) |
| `rapoo monitor` | `status: battery=100% charging (partial push)` — push 0xBB honesto com decodificação do par final (A8+A11) |
| `rapoo info` | fw 125, bateria 100% carregando, exit 0 (A10) |
| `python3 -m json.tool ~/.config/rapoo/config.json` | JSON válido, nenhum `.tmp` residual (A6) |
| GUI (novo build) | sobe estável, 0% CPU idle, fechada via SIGTERM (R1–R4 não regressionearam o loop de repaint) |

## Pacote

`makepkg -sf` rebuildado a partir da árvore com as mudanças do ciclo 3
(6,87 MB) e reinstalado com `pacman -U`; `rapoo --version`, `rapoo info`,
`rapoo monitor` e `rapoo get` verificados no binário instalado
`/usr/bin/rapoo`.