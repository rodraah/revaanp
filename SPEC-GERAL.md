## App "Revaanp" - Escrito em Rust puro (o mais puro que der) 

UI - egui

O que você vai entregar: Um app standalone (nesse caso precisa de uma tela de configuração para colocar as configs. de áudio como entrada e saída) e um plugin VS3 (que é a mesma coisa do app), fazer rodar de forma nativa em Linux, Windows e macOS. (Focar primeiro em Linux). 

## Especificação inicial 

Plugin de processamento de guitarra com base em arquivo amX (ANN).

## 1. Objetivo e organização

A interface permite montar e ajustar um timbre de guitarra por meio de módulos de efeitos, amplificadores, gabinetes (só IRs) e processamento de estúdio. As seções principais são acessadas pela navegação no topo. A organização segue o fluxo de sinal: amplificador, gabinete (escolha do IR e EQ básica [filtros hi-pass e low-pass]) e efeitos posteriores (delay e reverb).

## 2. Componentes da interface

### 2.1 Barra superior: navegação e presets

- **Navegação de módulos:** abre as diferentes seções do plugin.
- **Seletor de preset:** carrega presets e permite avançar ou retroceder entre eles.
- **Favoritos:** marca o preset atual para acesso rápido.
- **Navegador de presets:** permite organizar, buscar e filtrar presets.
- **Salvar / Salvar como:** atualiza um preset de usuário ou grava a configuração atual como um novo preset.
- **Editar / Excluir:** disponíveis para presets do usuário; presets de fábrica não podem ser excluídos.
- **Tags:** presets de usuário podem receber tags de categoria, caráter sonoro e estilo musical. 

### 2.2 Amplificadores

A seção **Amp** oferece os controles do amplificador (módulo amX):

- Permite carregar arquivos amX personalizados.
- Percorrer amX disponíveis.
- Ganho do amplificador
- Equialização semi-paramétrica de 3 bandas
- Volume de saída do amplificador

### 2.3 Gabinete

A seção **Cab** permite:

- Carregar arquivos de IR personalizados.
- Percorrer IRs disponíveis.
- Enviar o sinal do microfone para a ambiência de sala e ajustar o nível desse envio.
- Selecionar o tamanho da sala entre Small, Medium e Large.

### 2.4 Efeitos pós-amplificador

- **Delay:** seleção de modo de sincronização, ping-pong, mix, dureza/timbre das repetições, feedback, tempo, ativação e tap tempo.
- **Reverb:** modos Hall e Plate, com controles de mix, pré-delay, decaimento, corte de graves e agudos e ativação.

### 2.5 Barra de utilidades (Barra inferior)

A barra global oferece:

- **Input:** nível de entrada do App/Plugin.
- **Gate:** redução de ruído abaixo de um limiar ajustável. (Pré-amp)
- **Transpose:** transposição de −12 a +12 semitons. (podemos postergar isso se for difícil)
- **Tuner:** nota mais próxima e desvio em cents do sinal de entrada (pré-FX), com A4 = 440 Hz.
- **Input mode:** processamento mono ou estéreo.
- **Output:** nível de saída. (Pós-amp, pré ambiências).
- **Undo/Redo e histórico:** desfaz, refaz ou recupera estados anteriores.
- **Lock:** preserva controles da barra superior ao trocar de preset. 

## 3. Comportamentos e critérios de aceitação

1. O usuário consegue abrir cada módulo pela navegação superior.
2. Efeitos com comando de ativação podem ser ligados ou contornados sem remover seus ajustes.
3. Os controles de parâmetros permitem ajustar o processamento diretamente na interface.
4. O usuário consegue carregar, favoritar, salvar, editar e organizar presets conforme as permissões de cada tipo de preset.
5. O usuário consegue carregar IRs personalizados e ajustar nível.
6. A barra de utilidades pode manter controles bloqueados ao alternar entre presets.
7. As ações de edição podem ser revertidas ou refeitas pelo histórico. 
