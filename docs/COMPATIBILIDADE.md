# Relatório de compatibilidade — RapooGameDev 1.6.29 × rapoo (Rust)

Comparação entre o software Windows original (`RapooGameDev.exe` v1.6.29,
Qt5) e este port Rust, com verificação em hardware real (mouse `24ae:4433`,
firmware 125, dongle `24ae:1233`).

## Metodologia

1. **Auditoria estática do original** (diretório intocado):
   - 349 classes extraídas por RTTI do executável;
   - strings de UI (edição de macros, modos de luz, DPI, polling, bateria,
     bootloader etc.);
   - recursos QRC (ícones, imagens de bateria/luz);
   - 75 esquemas de configuração de fábrica → `data/catalog.json`;
   - pacotes de firmware `Update/Local/*/**_Update.zip` (manifest + bin + dat).
2. **Verificação do protocolo** em hardware vivo com sondas Python
   (`probe.py`…`probe6.py`), cruzando o PROTOCOL.md do
   pedro3z0/rapoo-software-linux e o rapoo_vt3pro.py do
   D3m0nZOnFire/mousectl.
3. **Testes funcionais** do binário Rust (CLI e GUI) no mesmo hardware,
   comparando campo a campo com as respostas do original e das sondas.

## Áreas em paridade total

| Área | Original (1.6.29) | Port Rust | Evidência |
|---|---|---|---|
| Descoberta de dispositivos | varredura HID com vid 24AE | enumeração hidraw + parse do descritor (páginas vendor `0xFF00`/`0xFF0B`) | `list` acha `/dev/hidraw3` |
| Link cabo (USB) | alvo 0xFF, respostas rápidas | motor dedicado com regra de stale/settle | respostas em ~1–9 ms |
| Link dongle (RF) | alvo 0xA5, handshake busy→OK | handshake de referência com reenvio | true-wireless: `--dongle info` 5/5 + round-trip de escrita |
| DPI (7 estágios, X e Y) | edição por estágio | leitura/escrita verificada | round-trip `dpi.3` 1200→1300→1200 |
| Estágio DPI ativo | seleção de estágio | leitura/escrita (base 0 no fio) | `dpi.active` |
| Polling cabo/sem fio | 125–8000 Hz (tabela do driver) | tabela completa (0x08…0x81) | round-trip `polling.cable` 8000→4000→8000 |
| Scan rate | opção do driver | leitura/escrita | `scan` |
| LOD (lift-off) | leitura/escrita | leitura/escrita | `lod` |
| Motion sync / straight line / ripple / glass | opções do driver | leitura/escrita (byte de bits em TIMING) | `motion`, `snap`, `ripple`, `glass` |
| Ângulo do sensor (skew) | leitura/escrita | leitura/escrita (i8) | `angle` |
| Debounce press/release | tabela [1,2,4,8,16,24,32] ms | mesma tabela | `debounce.press/release` |
| Suspensão (sleep) | minutos | leitura/escrita | `sleep` |
| RF máximo / luz bateria fraca / protocolo | campos extras do perfil | escritas extras (perfil+728/729/730, offset 96) | `extra_writes` |
| Bateria | nível + estado | leitura (estado 1=descarregando, 2=carregando) | `100% charging` |
| Versão de firmware | exibida | leitura (opcode 0xA3) | `fw ver: 125` |
| Monitor de status | reports empurrados | report 0x07 decodificado | `monitor` ao vivo |
| Atualização de firmware | pacotes zip originais | manifest+bin+dat com CRC-32 próprio | `update --list` sobre `Update/Local` |
| Catálogo de modelos | 75 perfis embutidos no exe | `catalog.json` embutido (`include_str!`) | capacidades, funções de botão, config de fábrica |
| GUI | Qt5 multi-página | egui: Status, DPI, Performance, Timing, Device, Firmware | roda em Wayland |
| Configuração do usuário | arquivo de config por dispositivo | JSON em `$XDG_CONFIG_HOME/rapoo/config.json` | `config-show` |
| Perfis onboard | 8 perfis, passo +1024 | BlockMap com base por perfil | dump 0x600/0x880 |

## Parciais / lacunas documentadas

| Área | Estado no port | Motivo |
|---|---|---|
| Luz RGB (edição ao vivo) | parcial: tabela de luz de fábrica exibida na GUI; `backlight_mode` lido do report de status | o dispositivo de teste não tem luz; o protocolo de escrita de luz dos demais modelos não foi completamente revertido |
| Macros | parcial: funções de botão lidas do catálogo (somente leitura) | editor de macros do original não tem equivalente de protocolo revertido nesta geração |
| Atribuição de botões (ex.: trocar DPI por botão) | somente leitura | idem |
| Teclados | detecção no catálogo; edição completa de key-light não implementada | foco do hardware de teste (mouse) |
| Bandeira de sistema / inicialização automática | não portado | GUI standalone; systemd opcional documentado |
| UI multilíngue | GUI em inglês único | original tinha vários idiomas; strings não migradas |
| Modelos fora do catálogo | perfil genérico com detecção ao vivo do layout | `24ae:4433` não está no catálogo do original |
| Handshake do bootloader | gravação best-effort (reports 0x2A–0x2D) | sequência completa não revertida; `update` lista/valida e grava com verificação de estado |

## Evidências de paridade verificadas em hardware

- `rapoo info`: **fw 125, bateria 100% carregando**, settings completos —
  idêntico ao exibido pelo original e às sondas Python.
- Round-trip de escrita com verificação por leitura:
  `set dpi.3 1300` → `get dpi.3` = 1300 → `set dpi.3 1200` → 1200
  (cabo) e o mesmo round-trip via dongle em modo true-wireless.
- `set polling.cable 4000` → 4000 → restaurado para 8000.
- `dump 0x880 16` → `82 01 81 FF` (polling cabo 8000 / sem fio 4000) e
  `90 01 20 03` (DPI 400/800) — coerente byte a byte com `get`.
- `dump 0x600 64` → blocos de perfil decodificáveis; região sem resposta
  (0x258) marcada com `?` sem falhar.
- `update --list` sobre o diretório original: 10+ pacotes com bin/dat e
  CRC-32 validados (ex.: `V300PRO bin 165392 crc32 85fb8fa1`).
- GUI estável em Wayland sem erros de renderização.

## Veredicto

Todos os recursos de configuração do original para a classe de dispositivos
testada (mouses 0xBA, link cabo e dongle) estão em paridade funcional, com
verificação em hardware. As lacunas restantes (luz, macros, teclados,
bootloader completo) são especificamente listadas e decorrem de protocolos
não revertidos a partir dos artefatos disponíveis — nenhuma é placeholder
no código: cada item ou está implementado, ou está documentado como limite
conhecido em `README.md`.