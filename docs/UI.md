# UI do revaanp — direção visual e plano

Brief de design (§1–§4) e plano de implementação (§5) da reformulação da UI
(egui 0.31), compartilhada entre `revaanp-standalone` e o editor do plugin.
O item do `TODO.md` é "UI bonita".

Status: estrutura escolhida — **A′: trilho de seções + uma seção por tela**
(§3), a implementar em fases (§5).

---

## 1. Problema atual

A UI funciona, mas não tem cara de produto:

- Visual padrão do egui: cinza `#1E1E1E`, acento azul, raios default.
- Só **1 dos 4 módulos** visível por vez (abas Amp / Cab / Delay / Reverb), sem
  mapa da cadeia: não se vê o que vem antes nem o que vem depois do módulo
  aberto.
- 28 controles em linhas de `label + Slider`, todos com o mesmo peso visual:
  sem hierarquia, sem agrupamento por estágio.
- Escalas literais: freqüência da EQ em `40..12000 Hz` linear (metade do curso
  inútil), sem indicação de unidade além do `suffix`.
- O valor do slider muda de largura enquanto é arrastado (o texto "pula").
- Metadados e estado ficam em strings com separadores (`·`), misturados com
  valores que o usuário precisa ler.

O objetivo não é "enfeitar": é dar **identidade** (parecer um equipamento de
guitarra) e **leitura** (saber onde o sinal está e o que está ligado).

## 2. Direção: "Bancada"

Metáfora: a bancada de um técnico de amplificadores — um chassi de metal com
placas de módulo parafusadas sobre um trilho de sinal.

Conseqüências concretas:

- A **cadeia** vira um trilho de seções no topo (`PRE-FX · AMP · CAB ·
  EFFECTS`), que é também a navegação: uma seção por tela. *(O fio de sinal
  desenhado de IN a OUT, com 1 fio no núcleo e 2 na ambiência, foi descartado
  na revisão de 19/10 — ver §3.)*
- **Um único acento âmbar** (`#F0A63C`) = sinal aceso: LED do módulo ligado,
  arco do knob, valor em arrasto. Nada mais é colorido (erro fica vermelho).
- Cada módulo é uma **placa** com LED + nome gravado (silkscreen em caixa alta).
- **Bypass honesto**: LED apagado + paddle; a placa desce um degrau e os
  controles continuam vivos (preservados), nunca cinza-e-bloqueado.
- Controles: **knob** (não slider) com arco bipolar/unipolar, escala log onde
  faz sentido (freqüência, Q), leitura em **mono de largura fixa** (não "pula"
  ao arrastar). Arrasto vertical, Shift = fino, duplo-clique = default,
  clique na leitura = digitar.

## 3. Estrutura escolhida: A′ — trilho de seções + uma seção por tela

A pele foi decidida na exploração (mockups A/B/C em `docs/img/`); a **estrutura**
foi decidida depois, na revisão do documento vetorial (19/10), quando o usuário
preferiu voltar a navegar por seção — como as abas do plugin hoje.

```
topo   | preset                                      undo/redo  salvar |
trilho | [ PRE-FX ] [ AMP ] [ CAB ] [ EFFECTS ]                        |
       | barra de seções: clicar troca o miolo; ativa = placa + risco  |
seção  | [ AMP                                                         ]|
       |  ganho · saída · EQ · captura · curva                         |
global | ENTRADA    GATE    [medidas]    SAÍDA   ← fixo em toda tela   |
status | IR · taps · taxas                                             |
```

- **Uma seção por tela**, trocada ao clicar no trilho. A seção ocupa o miolo
  inteiro (1096×564): cabem os knobs no tamanho primário (Ø44) e os painéis
  grandes (curva da EQ, envelope do IR).
- **Seções: `PRE-FX` · `AMP` · `CAB` · `EFFECTS`.** O GATE saiu do trilho (não é
  clicável) e continua na barra inferior, que fica igual; o `PRE-FX`
  (compressor + drive) já existe no DSP — por enquanto como uma aba
  a mais na barra atual, antes da fase 3 (§7).
- **`EFFECTS` = delay + reverb lado a lado** na mesma tela (adiante os dois
  viram pedais).
- **Fixos em todas as telas**: barra de preset, trilho, barra inferior
  (`ENTRADA · GATE · MEDIDAS · SAÍDA`) e rodapé de status. Só o miolo troca.
- A topologia mono→estéreo (núcleo mono no amp/IR, ambiência sempre estéreo)
  deixou de ser desenhada: fica documentada aqui e em §7, não na tela.

### Documento vetorial (FigCraft) — a referência visual

`docs/figcraft/ui-revaanp.figcraft` (abre no FigCraft), **4 telas de 1120×780**,
uma por seção:

| Tela | Arquivo | Conteúdo |
|------|---------|----------|
| 01 pré-fx | `docs/img/ui-01-prefx.png` | a seção reservada (sem controle inventado) |
| 02 amp | `docs/img/ui-02-amp.png` | ganho, saída, EQ semiparamétrica, captura e curva |
| 03 cab | `docs/img/ui-03-cab.png` | IR, cortes, envio sala, tamanho da sala e envelope |
| 04 effects | `docs/img/ui-04-effects.png` | delay (desligado) e reverb lado a lado |

Os PNGs são exportações 2× (2240×1560). Para reexportar em outra escala:

```
flatpak run --command=figcraft-cli ai.storyteller.figcraft \
  export docs/figcraft/ui-revaanp.figcraft -o /tmp/ui-fig --scale 2
```

Diferenças em relação ao app real, de propósito: o desenho usa **Inter** (a
Plex não está disponível para o FigCraft) e mostra o preset `JCM800 crunch` no
estado "fábrica editado" (Salvar apagado, ponto âmbar de editado). As telas
mostram **só a UI**: as notas de comportamento (bug aberto, "desligado preserva
ajustes" etc.) saíram do desenho e vivem em §7.

### Alternativas descartadas

**C — tudo visível + trilho de sinal.** Os 4 módulos em colunas e o fio de
sinal de IN a OUT. Foi a escolha inicial; caiu na revisão porque a seção inteira
dá mais espaço para knobs e painéis e porque a navegação por seção é a que o
plugin já usa. Mockup: `ui-c-tudo-visivel-trilho.png`.

**B — tudo visível, sem trilho.** Os 28 controles de uma vez, na ordem do
sinal, sem cliques; perde o mapa da cadeia. Mockup: `ui-b-tudo-visivel.png`.

**A — trilho + detalhe do módulo selecionado.** É a base do A′: o que mudou foi
o trilho deixar de desenhar a cadeia (fio + LEDs) e passar a ser a barra de
seções. Mockup: `ui-a-trilho-detalhe.png`.

## 4. Fundamentos (valem para qualquer estrutura)

### Paleta

| Papel           | Hex       | Uso                                            |
|-----------------|-----------|------------------------------------------------|
| chassi          | `#1E2126` | fundo da janela                                |
| placa           | `#262B33` | fundo de módulo                                |
| placa elevada   | `#2E343D` | placa selecionada, corpo de knob               |
| rasgo           | `#15181C` | recessos, trilhos, tracks (também texto inativo)|
| fio             | `#333A44` | hairlines de 1 px, bordas                      |
| sinal (âmbar)   | `#F0A63C` | LED ligado, arco de valor, valor em arrasto    |
| sinal apagado   | `#4A3A22` | LED desligado                                  |
| tinta           | `#E6EAF0` | texto primário, valores                        |
| tinta 2         | `#99A3B0` | rótulos                                        |
| tinta 3         | `#667080` | legendas, unidades, estado desabilitado        |
| erro            | `#D2604F` | só erro                                        |

### Tipografia

- **3 passos**: `silkscreen` 11 px caixa alta com tracking nos nomes de módulo;
  `rótulo` 11 px; `valor/leitura` 12 px em mono de largura fixa; `título` 15 px
  só no nome do preset.
- Sugestão do brief: IBM Plex Sans + Plex Mono (OFL, embutir via
  `FontDefinitions`). Alternativa local sem download: **Inter** (também OFL,
  já instalada na máquina) + uma mono (JetBrains Mono / Plex Mono).
- Unidades alinhadas em coluna própria de 34–38 px para as leituras não
  deslocarem ao mudar o número.

### Espaçamento

- Módulo de 4 px; padding de placa 12–16 px; gap entre placas 12 px.
- Alturas canônicas: knob primário `Ø44`, secundário `Ø34`, cell 54/64 px.
- Haarline de 1 px `#333A44` separa blocos — sem sombras, sem gradientes.

### Estados

- hover: borda da placa clareia um passo; active/focus: borda âmbar.
- aba do trilho: ativa = placa elevada `#2E343D` + risco âmbar de 2 px na base +
  texto em tinta; inativas = chassi + borda e texto em tinta 2. À esquerda do
  nome, o **LED de estado** do módulo (em `EFFECTS`, dois LEDs: delay e reverb).
- arrasto: leitura e arco em âmbar; o número não muda de largura.
- editado (dirty): ponto âmbar ao lado do nome do preset.
- fábrica vs usuário: marcador textual discreto ao lado do nome.
- bypass: LED apagado + paddle; placa um degrau mais escura, controles vivos.
- "Lock amp/IR": cadeado no cabeçalho de AMP e CAB.
- status/erro: faixa de 26 px no rodapé, spans separados por espaçamento e cor
  (sem `·`), erro em `#D2604F`.

## 5. Plano de implementação

| Fase | O que entra | Onde | Esforço | Estado |
|------|-------------|------|---------|--------|
| 0 | Paleta + `Visuals` + `Spacing` + escala tipográfica + fontes embutidas | `crates/ui/src/style.rs`, `crates/ui/assets/fonts/` | 0,5–1 d | **feito** |
| 1 | Ícones desenhados (chevron, estrela, undo/redo) no lugar de glifos unicode | `crates/ui/src/icons.rs` | 1 d | **feito** |
| 2 | Primitivas: placa, LED, paddle, knob, leitura mono, segmented, knob log | `crates/ui/src/widgets.rs` | 2–3 d | a fazer |
| 3 | Trilho de seções + uma tela por seção (§3), com as primitivas | `crates/ui/src/lib.rs` | 2–4 d | a fazer |
| 4 | Cara: curva da EQ, envelope do IR, medição (se houver DSP), refinamentos | `crates/dsp` + ui | 2–5 d | a fazer |

### Fase 0 — o que entrou

- `crates/ui/src/style.rs`: paleta do §4 em constantes, `install(ctx)` (paleta +
  `Visuals` + `Spacing` + escala tipográfica), `fonte_mono`, `fonte_forte`.
- `crates/ui/assets/fonts/`: IBM Plex Sans (Regular, SemiBold) e Plex Mono
  (Regular) embutidas via `include_bytes!`, com `OFL.txt`. A Plex entra na
  frente e as fontes do egui ficam como reserva (glifos que ela não tem, como
  emoji, continuam aparecendo).
- `install` é idempotente e barata e é chamada pelos dois hosts **e** por
  `show()` — se o host trocar o tema (tema do sistema no eframe, load do
  projeto no DAW), o estilo volta no frame seguinte.

### Fase 1 — o que entrou

- `crates/ui/src/icons.rs`: `IconButton` + `Icon` (`Anterior`, `Proximo`,
  `Desfazer`, `Refazer`, `Favorito`) desenhados com o `Painter`, com realce só
  no hover/seleção. Substituíram os glifos `⏮ ⏭ ★ ⤺ ⤻` nas três telas e na
  barra de preset. `Icon::Favorito` fica cheio em âmbar quando marcado.
- `Cadeado` e o botão `TAP` ficam para a fase 3 (onde ganham lugar nas placas).

Depois destas duas fases a UI deixa de parecer "egui default" — sem mudar
layout nenhum — e é o primeiro ponto visível para comparar com os mockups.

Estado no fim das fases 0–1 (mesmo layout de antes, pele nova):
`docs/img/ui-fase1.png`.

## 6. Armadilhas do egui 0.31 (levantadas no código)

- **Fontes só valem no pass seguinte.** `ctx.set_fonts` agenda as definições para
  o começo do próximo pass. Se o estilo do pass atual apontar para uma família
  que ainda não existe, o epaint dá `panic!("FontFamily::Name(..) is not bound
  to any fonts")`. Por isso `style::install` guarda o pass em que as fontes foram
  pedidas (`install_fonts`) e `fontes_carregadas` decide se já pode usar a
  família Plex-SemiBold; `fonte_forte` cai para a proporcional enquanto não
  pode. **Regra para a fase 3:** usar `style::fonte_forte(ctx, ..)`, nunca
  `familia_forte()` direto.
- O host pode trocar o estilo por conta própria (tema do sistema no eframe,
  load do projeto no DAW): reafirmar o estilo a cada frame é mais barato que
  descobrir isso em campo. Só as fontes são instaladas uma vez.
- `ui.slider` com `suffix` muda de largura conforme o texto; knob + leitura mono
  resolve. O preenchimento do `Slider` sai de `selection.bg_fill` (âmbar
  translúcido = tom oliva) — na fase 2 o knob desenha o próprio arco.
- `FontDefinitions` + `ctx.set_fonts`, e cuidado com o `pixels_per_point` do
  host (o plugin pode abrir em 1.25/1.5).
- Não usar `Grid` para o alinhamento principal (as colunas mudam de largura);
  layout explícito com `allocate_ui_at_rect`/`Ui::horizontal` com larguras fixas.
- `Slider` com `logarithmic(true)` só funciona com range positivo; para freq/Q
  é o caminho mais barato antes do knob custom.
- Para conferir a cara durante as próximas fases sem abrir o Reaper:
  `cargo run -p revaanp-standalone --example preview_ui` (abre a UI direto, sem
  a tela de config, e fecha sozinha em 8 s).

## 7. Achados no código (bugs/decisões, não são design)

Encontrados ao mapear a UI para o redesign:

1. `amp_on` **não está no `Preset`** — só existe por lane no DSP; o bypass do
   amp não é salvo/desfeito e em estéreo pode ficar assimétrico L/R.
2. `room_send` está dentro do ramo `if cab.on` — desligar o CAB também corta a
   sala.
3. `output_db` + `tanh` ficam depois da ambiência, divergindo da spec
   (`SPEC-GERAL.md`, linha 59: "pós-amp, pré ambiências").
4. O gate não tem on/off (a spec trata como módulo).
5. `Transpose` existe no TODO e não existe no DSP.
6. Não há medidor no DSP (qualquer VU exige um `AtomicU32` novo no
   `Chain::process`). O afinador já usa esse caminho fora do `Chain` — um
   `AtomicU64` no host, escrito no áudio e lido pela UI —, então um VU pode
   seguir o mesmo padrão.
7. `store.list_names()` aloca um `Vec<String>` **todo frame**.
