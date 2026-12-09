## revannp - TODO!

mantenha esse documento sempre atualizado - RETIRAR o que já foi corrigido/implementado E testado, adicionar algo aqui quando o usuário pedir alguma correção/feature.

### a corrigir: 

- IRs diferentes usam nível diferente de CPU - avaliar o que pode ser (se é duração do arquivo, ou alguma outra coisa).
- Implementar sugestões do header do amXData
	- EQ/ganho implementados, falta deixar equivalente ao original
	- faltam `level` e `mix`

### adiado

- revamp da UI

### a implementar no futuro: 

- Deixar toda a interface em inglês por padrão
	- Inclusive a codebase (comentários, esses arquivos para os agentes e etc.)
- Criar presets de fábrica
- Transpose
- Standalone: lembrar o RIG entre sessões (amp, IR e preset atual), como já será feito com a config de áudio.
- UI com imagens (AMP, delay/reverb como se fossem pedais e na mesma tela)
- Tuner

### a discutir

### quando estiver pronto para release:

- Ajustar range dos knobs, deixar mais intuitivo e "limitar" para controles normalmente usados na guitarra.
- Tirar mensagens de status e erro da barra superior - Talvez esconder atrás de uma opção, ou combinação escondida dentro do App/plugin.
- Trabalhar na qualidade dos efeitos - Delay, Reverb, Drive.
