<div align="center">

<picture>
  <source media="(prefers-color-scheme: dark)" srcset="brand/wordmark/lockup-white.svg">
  <img alt="Sikemux" src="brand/wordmark/lockup-black.svg" width="240">
</picture>

### Um workspace rápido para todos os seus projetos e agentes de código com IA.

**Execute Claude Code, Codex, Antigravity e mais lado a lado — usando suas próprias assinaturas, com navegador integrado, ilha no notch do MacBook e apps nativos para celular.**

[![Latest release](https://img.shields.io/github/v/release/nodelike/sikemux?display_name=tag&color=a277ff)](https://github.com/nodelike/sikemux/releases/latest)
[![License: MIT](https://img.shields.io/badge/license-MIT-a277ff)](LICENSE)
[![Platforms](<https://img.shields.io/badge/platforms-macOS%20%C2%B7%20Windows%20%C2%B7%20Linux%20%C2%B7%20iOS%20%C2%B7%20Android%20(beta)-6c4ec4>)](#instalação)
[![Native Rust, about 30 MB](https://img.shields.io/badge/native%20Rust-~30%20MB-d97757?logo=rust&logoColor=white)](#por-que-é-tão-rápido)
[![Discord](https://img.shields.io/badge/Discord-join-5865F2?logo=discord&logoColor=white)](https://discord.gg/UKfmHpF9kX)

**[Baixar](#instalação)** · **[Docs →](https://docs.sikemux.com)** · **[sikemux.com](https://sikemux.com/?utm_source=github&utm_medium=readme)**

<sub>[English](README.md) · [简体中文](README.zh-CN.md) · [日本語](README.ja.md) · [한국어](README.ko.md) · [Español](README.es.md) · Português · [Français](README.fr.md) · [Türkçe](README.tr.md) · [Русский](README.ru.md)</sub>

<img src="docs/assets/readme/hero.webp" alt="Bancada nativa em Rust do Sikemux com a tela de boas-vindas GPU e compositor ao centro, projetos e hosts à esquerda e @Chief coordenando agentes em paralelo com barras de cota à direita" width="100%">

</div>

## Todos os agentes que você já paga

<p align="center">
  <img src="docs/assets/readme/agents/claude.svg" width="32" height="32" alt="Claude Code" title="Claude Code">&nbsp;&nbsp;&nbsp;&nbsp;
  <img src="docs/assets/readme/agents/codex.svg" width="32" height="32" alt="Codex" title="Codex">&nbsp;&nbsp;&nbsp;&nbsp;
  <img src="docs/assets/readme/agents/antigravity.svg" width="32" height="32" alt="Antigravity" title="Antigravity">&nbsp;&nbsp;&nbsp;&nbsp;
  <picture><source media="(prefers-color-scheme: dark)" srcset="docs/assets/readme/agents/opencode-dark.svg"><img src="docs/assets/readme/agents/opencode-light.svg" width="32" height="32" alt="OpenCode" title="OpenCode"></picture>&nbsp;&nbsp;&nbsp;&nbsp;
  <picture><source media="(prefers-color-scheme: dark)" srcset="docs/assets/readme/agents/grok-dark.svg"><img src="docs/assets/readme/agents/grok-light.svg" width="32" height="32" alt="Grok" title="Grok"></picture>&nbsp;&nbsp;&nbsp;&nbsp;
  <picture><source media="(prefers-color-scheme: dark)" srcset="docs/assets/readme/agents/hermes-dark.svg"><img src="docs/assets/readme/agents/hermes-light.svg" width="32" height="32" alt="Hermes" title="Hermes"></picture>&nbsp;&nbsp;&nbsp;&nbsp;
  <picture><source media="(prefers-color-scheme: dark)" srcset="docs/assets/readme/agents/pi-dark.svg"><img src="docs/assets/readme/agents/pi-light.svg" width="32" height="32" alt="Pi" title="Pi"></picture>&nbsp;&nbsp;&nbsp;&nbsp;
  <img src="docs/assets/readme/agents/omp.svg" width="32" height="32" alt="OMP" title="OMP">&nbsp;&nbsp;&nbsp;&nbsp;
  <img src="docs/assets/readme/agents/muse.svg" width="32" height="32" alt="Muse" title="Muse">
</p>

<p align="center"><b>Claude Code</b> · <b>Codex</b> · <b>Antigravity</b> · <b>OpenCode</b> · <b>Grok</b> · <b>Hermes</b> · <b>Pi</b> · <b>OMP</b> · <b>Muse</b></p>

<p align="center">Cada um roda no seu próprio driver nativo com o plano que você já tem. O OpenCode traz todos os provedores que suporta, inclusive modelos gratuitos, e qualquer outro agente ACP (Agent Client Protocol) pode ser adicionado manualmente.</p>

## Recursos

<table>
<tr>
<td width="44%" valign="middle">
<h3>Chief e worktrees em paralelo</h3>
<p>Dê um objetivo ao <code>@Chief</code> e deixe que ele divida o trabalho entre workers de Claude, Codex e Gemini em git worktrees isolados com portas próprias. Acompanhe cada branch e status em uma árvore ao vivo ou entre no chat de qualquer worker.</p>
<p><a href="https://docs.sikemux.com/agents/chats#chief">Docs →</a></p>
</td>
<td width="56%" valign="middle">
<a href="https://docs.sikemux.com/agents/chats#chief"><img src="docs/assets/readme/fleet.webp" alt="@Chief dividindo correções de checkout entre workers de Claude, Codex e Gemini em git worktrees isolados ao lado da árvore de agentes" width="100%"></a>
</td>
</tr>
<tr>
<td width="44%" valign="middle">
<h3>Chat visual ou terminal puro</h3>
<p>Alterne qualquer sessão do Claude Code ou Codex entre a interface de chat limpa do Sikemux e a TUI nativa do agente em um clique — seu rascunho não enviado e toda a conversa vão junto com você.</p>
<p><a href="https://docs.sikemux.com/agents/chats#gui-and-tui">Docs →</a></p>
</td>
<td width="56%" valign="middle">
<a href="https://docs.sikemux.com/agents/chats#gui-and-tui"><img src="docs/assets/readme/tui.webp" alt="A mesma sessão do @Wren exibida no modo chat GUI do Sikemux e no modo terminal TUI nativo do Claude Code" width="100%"></a>
</td>
</tr>
<tr>
<td width="44%" valign="middle">
<h3>Transfira chats entre agentes</h3>
<p>Bateu no limite no meio de uma correção ou quer a opinião de outro modelo? Passe uma conversa em andamento do Claude para Gemini, Codex ou OpenCode com o contexto inteiro intacto, na mesma thread.</p>
<p><a href="https://docs.sikemux.com/agents/chats#handing-a-chat-to-another-agent">Docs →</a></p>
</td>
<td width="56%" valign="middle">
<a href="https://docs.sikemux.com/agents/chats#handing-a-chat-to-another-agent"><img src="docs/assets/readme/handoff.webp" alt="Thread ao vivo mostrando a divisória Context handoff de claude-opus-5-5 para Gemini 4 Neon continuando com testes de propriedade" width="100%"></a>
</td>
</tr>
<tr>
<td width="44%" valign="middle">
<h3>Todas as contas e limites ao vivo</h3>
<p>Acompanhe em tempo real as barras de cota por sessão e semanal de cada conta Pessoal, Trabalho e Time adicionada — Claude, Codex, Antigravity e mais — para trocar o trabalho antes de bater no teto.</p>
<p><a href="https://docs.sikemux.com/agents/accounts#limits">Limites</a> · <a href="https://docs.sikemux.com/agents/supported">Agentes suportados →</a></p>
</td>
<td width="56%" valign="middle">
<a href="https://docs.sikemux.com/agents/accounts#limits"><img src="docs/assets/readme/limits.webp" alt="Barras ao vivo de cota por sessão e semanal para contas Personal, Work e Team do Claude, Codex Pro e Antigravity" width="100%"></a>
</td>
</tr>
<tr>
<td width="44%" valign="middle">
<h3>Navegador integrado e perfis</h3>
<p>Cada agente ganha um navegador WebKit nativo ao lado do chat, com perfis separados e já logados para Trabalho, Pessoal e QA. Os agentes operam abas em paralelo, leem console e rede e nunca pedem para você fazer login de novo.</p>
<p><a href="https://docs.sikemux.com/browser/desk-tabs#browser-profiles">Perfis de navegador</a> · <a href="https://docs.sikemux.com/browser/agents-and-pages">Docs →</a></p>
</td>
<td width="56%" valign="middle">
<a href="https://docs.sikemux.com/browser/desk-tabs#browser-profiles"><img src="docs/assets/readme/browser.webp" alt="Navegador WebKit integrado ao lado do chat do @Wren com o seletor de perfis mostrando Default, Work, Personal e Staging QA" width="100%"></a>
</td>
</tr>
<tr>
<td width="44%" valign="middle">
<h3>Ilha no notch do MacBook</h3>
<p>Atividade dos agentes ao vivo, aprovações e perguntas pendentes e permissões em um clique ficam no notch do seu MacBook — aprove um comando ou responda de qualquer app sem quebrar o ritmo.</p>
<p><a href="https://docs.sikemux.com/agents/chats#when-the-agent-asks-you-something">Docs →</a></p>
</td>
<td width="56%" valign="middle">
<a href="https://docs.sikemux.com/agents/chats#when-the-agent-asks-you-something"><img src="docs/assets/readme/notch.webp" alt="Ilha animada no notch do MacBook mostrando aprovação do @Otter, status compacto ao vivo e notificação de conclusão na barra de menus" width="100%"></a>
</td>
</tr>
<tr>
<td width="44%" valign="middle">
<h3>Conectores e aprovações de produção</h3>
<p>Ferramentas nativas para GitHub, Linear, Slack, AWS, Cloudflare, Jira, Vercel, Bitbucket, SigNoz, Rundeck e seus bancos de dados — usando seu próprio login, com travas de aprovação em gravações de produção.</p>
<p><a href="https://docs.sikemux.com/agents/connectors">Conectores</a> · <a href="https://docs.sikemux.com/agents/playbook#places">Aprovações de produção →</a></p>
</td>
<td width="56%" valign="middle">
<a href="https://docs.sikemux.com/agents/connectors"><img src="docs/assets/readme/connectors.webp" alt="Integrações conectadas de Cloudflare, Database, GitHub, Jira, Linear e Slack ao lado de uma trava de aprovação de deploy em produção" width="100%"></a>
</td>
</tr>
<tr>
<td width="44%" valign="middle">
<h3>Vault criptografado (preenchimento cego)</h3>
<p>Guarde logins, códigos 2FA, chaves de API, cartões e referências <code>op://</code> do 1Password criptografados localmente com AES-256-GCM. Os agentes preenchem formulários passando pela sua aprovação sem nunca ver os segredos. <em>(Builds nightly)</em></p>
<p><a href="https://docs.sikemux.com/browser/agents-and-pages#the-vault">O Vault</a> · <a href="https://docs.sikemux.com/agents/secrets">1Password →</a></p>
</td>
<td width="56%" valign="middle">
<a href="https://docs.sikemux.com/browser/agents-and-pages#the-vault"><img src="docs/assets/readme/vault.webp" alt="Vault criptografado armazenando referências do 1Password, chaves seladas da AWS e logins mascarados do Stripe para preenchimento sem exposição" width="100%"></a>
</td>
</tr>
<tr>
<td width="44%" valign="middle">
<h3>Artefatos interativos</h3>
<p>Os agentes montam dashboards HTML ao vivo, gráficos de latência, diagramas de arquitetura e mockups de UI direto em uma aba — inspecione dados reais ao lado do chat, fixe o essencial ou compartilhe por link.</p>
<p><a href="https://docs.sikemux.com/browser/agents-and-pages#artifacts">Docs →</a></p>
</td>
<td width="56%" valign="middle">
<a href="https://docs.sikemux.com/browser/agents-and-pages#artifacts"><img src="docs/assets/readme/artifacts.webp" alt="Dashboard interativo de latência p95 do Checkout no SigNoz aberto em uma aba ao lado do chat do @Wren" width="100%"></a>
</td>
</tr>
<tr>
<td width="44%" valign="middle">
<h3>Apps móveis nativos e multi-host</h3>
<p>Conecte seu Mac, servidores Linux e hosts SSH em um único workspace. Receba alertas nos apps nativos de iPhone e Android quando um agente precisar da sua aprovação, responda solicitações e siga entregando do bolso.</p>
<p><a href="https://apps.apple.com/app/sikemux/id6819588876">iOS App Store</a> · <a href="https://docs.sikemux.com/getting-started/phone">Celular</a> · <a href="https://docs.sikemux.com/getting-started/hosts">Hosts →</a></p>
</td>
<td width="56%" valign="middle">
<a href="https://docs.sikemux.com/getting-started/phone"><img src="docs/assets/readme/phones.webp" alt="App nativo de iPhone exibindo solicitações pendentes do MacBook Pro sobre um workspace multi-host com máquinas Mac e Linux conectadas" width="100%"></a>
</td>
</tr>
</table>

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

**Celular**: [iPhone na App Store](https://apps.apple.com/app/sikemux/id6819588876). O Android está em testes no Google Play (beta) e ainda não é público.

## Por que é tão rápido

- **Rust nativo, não um navegador numa caixa.** Renderizado na GPU com GPUI, cerca de 30 MB para baixar — sem Electron, sem Chromium embutido e sempre ágil mesmo com dezenas de agentes transmitindo ao mesmo tempo.
- **Nada para quando você fecha o app.** Terminais, agentes e processos de desenvolvimento continuam rodando no núcleo em segundo plano e voltam exatamente de onde você parou.
- **Uma bancada de verdade em volta.** Editor de código nativo, terminais, diffs do Git, busca no projeto, menções `@` agente / `#` issue / `!` PR / `+` arquivo e mais de 450 temas — tudo sem sair da janela.

## É grátis?

Sim. O Sikemux é gratuito e tem licença MIT, e não precisa de conta no seu próprio computador. Ele usa as assinaturas do Claude Code, Codex, Antigravity e outras que você já paga, ou modelos gratuitos se você não tiver nenhuma. Não revendemos modelos nem ficamos com comissão.

**Como ele se mantém?** Hoje nada está à venda. O Sikemux é feito por pessoas que o usam o dia todo. Se cobrarmos no futuro, será por coisas que custam dinheiro para mantermos, como máquinas hospedadas para os seus agentes, sincronização entre os seus computadores e recursos para times. O app que você baixa continua gratuito e MIT, e a licença garante que ninguém pode tirar isso, nem nós.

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
