<div align="center">

<picture>
  <source media="(prefers-color-scheme: dark)" srcset="brand/wordmark/lockup-white.svg">
  <img alt="Sikemux" src="brand/wordmark/lockup-black.svg" width="300">
</picture>

### Um app nativo em Rust de 30 MB para Claude Code, Codex, Antigravity e todo o seu time de agentes.

**Zero Electron. Suas próprias assinaturas. Uma ilha no notch do MacBook e apps nativos para celular.**

_Sua própria fábrica de software._

[![Latest release](https://img.shields.io/github/v/release/nodelike/sikemux?display_name=tag&color=a277ff)](https://github.com/nodelike/sikemux/releases/latest)
[![License: MIT](https://img.shields.io/badge/license-MIT-a277ff)](LICENSE)
[![Platforms](https://img.shields.io/badge/macOS%20·%20Windows%20·%20Linux%20·%20iOS%20·%20Android-16141c)](#instalação)
[![Native Rust, about 30 MB](https://img.shields.io/badge/native%20Rust-~30%20MB-d97757?logo=rust&logoColor=white)](#por-que-é-tão-rápido)
[![Discord](https://img.shields.io/badge/Discord-join-5865F2?logo=discord&logoColor=white)](https://discord.gg/UKfmHpF9kX)

[English](README.md) · [简体中文](README.zh-CN.md) · [日本語](README.ja.md) · [한국어](README.ko.md) · [Español](README.es.md) · Português · [Français](README.fr.md) · [Türkçe](README.tr.md) · [Русский](README.ru.md)

<img src="docs/assets/readme/hero.webp" alt="Sikemux com um agente do Antigravity trabalhando e o time do seu chefe na barra lateral" width="100%">

[sikemux.com](https://sikemux.com/?utm_source=github&utm_medium=readme) · [Documentação](https://docs.sikemux.com) · [Baixar](https://github.com/nodelike/sikemux/releases/latest) · [Discord](https://discord.gg/UKfmHpF9kX)

</div>

## Todos os agentes que você já paga

<table align="center">
<tr>
<td align="center" width="88"><img src="docs/assets/readme/agents/claude.svg" width="36" height="36" alt=""><br><sub><b>Claude&nbsp;Code</b></sub></td>
<td align="center" width="88"><img src="docs/assets/readme/agents/codex.svg" width="36" height="36" alt=""><br><sub><b>Codex</b></sub></td>
<td align="center" width="88"><img src="docs/assets/readme/agents/antigravity.svg" width="36" height="36" alt=""><br><sub><b>Antigravity</b></sub></td>
<td align="center" width="88"><picture><source media="(prefers-color-scheme: dark)" srcset="docs/assets/readme/agents/opencode-dark.svg"><img src="docs/assets/readme/agents/opencode-light.svg" width="36" height="36" alt=""></picture><br><sub><b>OpenCode</b></sub></td>
<td align="center" width="88"><picture><source media="(prefers-color-scheme: dark)" srcset="docs/assets/readme/agents/grok-dark.svg"><img src="docs/assets/readme/agents/grok-light.svg" width="36" height="36" alt=""></picture><br><sub><b>Grok</b></sub></td>
<td align="center" width="88"><picture><source media="(prefers-color-scheme: dark)" srcset="docs/assets/readme/agents/hermes-dark.svg"><img src="docs/assets/readme/agents/hermes-light.svg" width="36" height="36" alt=""></picture><br><sub><b>Hermes</b></sub></td>
<td align="center" width="88"><picture><source media="(prefers-color-scheme: dark)" srcset="docs/assets/readme/agents/pi-dark.svg"><img src="docs/assets/readme/agents/pi-light.svg" width="36" height="36" alt=""></picture><br><sub><b>Pi</b></sub></td>
<td align="center" width="88"><img src="docs/assets/readme/agents/omp.svg" width="36" height="36" alt=""><br><sub><b>OMP</b></sub></td>
<td align="center" width="88"><img src="docs/assets/readme/agents/muse.svg" width="36" height="36" alt=""><br><sub><b>Muse</b></sub></td>
</tr>
</table>

<p align="center">Cada um roda no seu próprio driver nativo, conectado ao seu próprio plano. O OpenCode traz os modelos de todos os provedores que suporta, inclusive os gratuitos, e qualquer outro agente ACP pode ser adicionado manualmente.</p>

## Veja funcionando

### Passe um chat para outro agente

Acabou o Claude? O mesmo chat continua no Gemini, no Codex ou em qualquer outro, com o contexto.

<img src="docs/assets/readme/handoff.webp" alt="Um chat do Claude passado para o Gemini 4 Neon, que continua a correção" width="100%">

### Limites de todas as contas

Uso por sessão e semanal de cada plano que você adicionou, para mover o trabalho antes de bater no limite.

<img src="docs/assets/readme/limits.webp" alt="Limites do Claude, Codex e Antigravity em três contas" width="100%">

### No notch do MacBook

Agentes trabalhando, perguntas e permissões esperam na ilha, a um clique de uma resposta.

<img src="docs/assets/readme/notch.webp" alt="A ilha do notch: agentes trabalhando, perguntas esperando, uma permissão e uma execução concluída" width="100%">

### Apps nativos para celular

Todo host, chat e pergunta no seu bolso, respondidos com um toque.

<img src="docs/assets/readme/phones.webp" alt="Sikemux no iPhone: o time, um dispositivo, um chat e uma página" width="100%">

## Instalação

**macOS** (Apple Silicon, macOS 11+): baixe o `.dmg` em [Releases](https://github.com/nodelike/sikemux/releases/latest), ou

```bash
brew install --cask nodelike/tap/sikemux
```

**Windows** (10 22H2+, x64 e arm64): o `-setup.exe` em [Releases](https://github.com/nodelike/sikemux/releases/latest), ou [Scoop](https://scoop.sh):

```powershell
scoop bucket add sikemux https://github.com/nodelike/scoop-bucket
scoop install sikemux/sikemux
```

O instalador ainda não tem assinatura de código, então o SmartScreen pode exibir um aviso: escolha **Mais informações** e depois **Executar assim mesmo**.

**Linux** (x86_64 e arm64): o script escolhe o `.deb`, o pacote do Arch ou o AppImage, todos também em [Releases](https://github.com/nodelike/sikemux/releases/latest).

```bash
curl -fsSL https://sikemux.com/install | sh
```

A mesma linha instala em um Mac. Em um servidor sem interface gráfica, instale só o núcleo com `sh -s -- --host`.

**Celular**: [iPhone na App Store](https://apps.apple.com/app/sikemux/id6819588876). O Android está em testes no Google Play e ainda não é público.

## Por que é tão rápido

- **Nativo, não um navegador numa caixa.** Rust desenhado na GPU, cerca de 30 MB para baixar, sem Electron e sem Chromium embutido.
- **Nada para quando você fecha o app.** Terminais, agentes e processos continuam rodando no núcleo e voltam de onde você parou.
- **Qualquer máquina.** Rode chats e terminais em qualquer host da sua conta. Transforme um host SSH em um com um clique.

## O que mais vem junto

- **Agentes que veem o seu trabalho.** `@` um agente, `#` uma issue, `!` um PR, `+` um arquivo, `&` algo do stash, ou passe uma seleção do terminal ou um log. Dê a um chat o seu próprio worktree.
- **Suas ferramentas, já conectadas.** GitHub, GitLab, Jira, Linear, Slack, Vercel, AWS, seus bancos de dados. Entre uma vez; todos os agentes podem usá-las.
- **Um navegador em cada mesa.** Cada agente abre, testa e mostra páginas nas suas próprias abas.
- **Preencha formulários sem compartilhar segredos.** O Vault guarda logins, chaves de API, códigos 2FA, cartões e documentos criptografados no seu host e os preenche nas páginas sem que o agente os veja. Por enquanto, nas builds nightly.
- **Um editor de verdade em volta.** Editor de código, terminais, Git e busca, com mais de 450 temas.

## É grátis?

Sim. O Sikemux é gratuito e tem licença MIT, e não precisa de conta no seu próprio computador. Ele usa as assinaturas do Claude Code, do Codex e outras que você já paga, ou modelos gratuitos se você não tiver nenhuma. Não revendemos modelos nem ficamos com comissão.

**Como ele se mantém?** Hoje nada está à venda. O Sikemux é feito por pessoas que o usam o dia todo. Se cobrarmos no futuro, será por coisas que custam dinheiro para mantermos, como uma máquina que hospedamos para os seus agentes, sincronização entre os seus computadores e recursos para times. O app que você baixa continua gratuito e MIT, e a licença garante que ninguém pode tirar isso, nem nós.

## Compilar a partir do código-fonte

Requer [Rust](https://www.rust-lang.org/tools/install), Node.js 22+ e [pnpm](https://pnpm.io/).

```bash
git clone git@github.com:nodelike/sikemux.git && cd sikemux
pnpm install
make dev     # Sikemux Dev, beside the installed app
```

Veja [CONTRIBUTING.md](CONTRIBUTING.md) para a estrutura e as verificações.

## Licença

[MIT](LICENSE) © nodelike. "Sikemux" e seu logotipo são marcas registradas da nodelike.
