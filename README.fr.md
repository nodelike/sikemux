<div align="center">

<picture>
  <source media="(prefers-color-scheme: dark)" srcset="brand/wordmark/lockup-white.svg">
  <img alt="Sikemux" src="brand/wordmark/lockup-black.svg" width="240">
</picture>

### Un seul espace de travail rapide pour tous vos projets et agents de code IA.

**Exécutez Claude Code, Codex, Antigravity et d'autres côte à côte — avec vos propres abonnements, un navigateur intégré, un îlot dans l'encoche du MacBook et des apps mobiles natives.**

[![Latest release](https://img.shields.io/github/v/release/nodelike/sikemux?display_name=tag&color=a277ff)](https://github.com/nodelike/sikemux/releases/latest)
[![License: MIT](https://img.shields.io/badge/license-MIT-a277ff)](LICENSE)
[![Platforms](<https://img.shields.io/badge/platforms-macOS%20%C2%B7%20Windows%20%C2%B7%20Linux%20%C2%B7%20iOS%20%C2%B7%20Android%20(beta)-6c4ec4>)](#installation)
[![Native Rust, about 30 MB](https://img.shields.io/badge/native%20Rust-~30%20MB-d97757?logo=rust&logoColor=white)](#pourquoi-cest-si-rapide)
[![Discord](https://img.shields.io/badge/Discord-join-5865F2?logo=discord&logoColor=white)](https://discord.gg/UKfmHpF9kX)

**[Télécharger](#installation)** · **[Docs →](https://docs.sikemux.com)** · **[sikemux.com](https://sikemux.com/?utm_source=github&utm_medium=readme)**

<sub>[English](README.md) · [简体中文](README.zh-CN.md) · [日本語](README.ja.md) · [한국어](README.ko.md) · [Español](README.es.md) · [Português](README.pt-BR.md) · Français · [Türkçe](README.tr.md) · [Русский](README.ru.md)</sub>

<img src="docs/assets/readme/hero.webp" alt="Atelier natif en Rust de Sikemux présentant le canevas d'accueil GPU et le compositeur au centre, les projets et hôtes à gauche, et @Chief orchestrant des agents en parallèle avec leurs quotas à droite" width="100%">

</div>

## Tous les agents que vous payez déjà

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

<p align="center">Chacun tourne sur son propre pilote natif avec votre abonnement existant. OpenCode apporte tous les fournisseurs qu'il prend en charge, modèles gratuits compris, et tout autre agent ACP (Agent Client Protocol) peut être ajouté à la main.</p>

## Fonctionnalités

<table>
<tr>
<td width="44%" valign="middle">
<h3>Chief et worktrees en parallèle</h3>
<p>Donnez un objectif à <code>@Chief</code> et laissez-le répartir le travail entre des workers Claude, Codex et Gemini dans des git worktrees isolés avec leurs propres ports. Suivez chaque branche et statut dans un arbre en direct ou ouvrez n'importe quel chat.</p>
<p><a href="https://docs.sikemux.com/agents/chats#chief">Docs →</a></p>
</td>
<td width="56%" valign="middle">
<a href="https://docs.sikemux.com/agents/chats#chief"><img src="docs/assets/readme/fleet.webp" alt="@Chief répartissant des correctifs checkout entre des workers Claude, Codex et Gemini dans des git worktrees isolés à côté de l'arbre d'agents en direct" width="100%"></a>
</td>
</tr>
<tr>
<td width="44%" valign="middle">
<h3>Interface de chat ou terminal brut</h3>
<p>Basculez n'importe quelle session Claude Code ou Codex entre l'interface de chat épurée de Sikemux et la TUI terminal native de l'agent en un clic — votre brouillon non envoyé et toute la conversation suivent aussitôt.</p>
<p><a href="https://docs.sikemux.com/agents/chats#gui-and-tui">Docs →</a></p>
</td>
<td width="56%" valign="middle">
<a href="https://docs.sikemux.com/agents/chats#gui-and-tui"><img src="docs/assets/readme/tui.webp" alt="La même session @Wren affichée en mode chat GUI de Sikemux et en mode terminal TUI natif de Claude Code" width="100%"></a>
</td>
</tr>
<tr>
<td width="44%" valign="middle">
<h3>Passez le relais entre agents</h3>
<p>Limite atteinte en plein correctif ou envie d'un second avis ? Transférez une conversation en cours de Claude vers Gemini, Codex ou OpenCode avec tout le contexte intact, dans le même fil.</p>
<p><a href="https://docs.sikemux.com/agents/chats#handing-a-chat-to-another-agent">Docs →</a></p>
</td>
<td width="56%" valign="middle">
<a href="https://docs.sikemux.com/agents/chats#handing-a-chat-to-another-agent"><img src="docs/assets/readme/handoff.webp" alt="Fil de chat en direct montrant le séparateur Context handoff de claude-opus-5-5 vers Gemini 4 Neon poursuivant avec des tests de propriétés" width="100%"></a>
</td>
</tr>
<tr>
<td width="44%" valign="middle">
<h3>Tous vos comptes et limites en direct</h3>
<p>Suivez en temps réel les barres de quota par session et par semaine de tous vos comptes Personnel, Travail et Équipe — Claude, Codex, Antigravity et plus — pour déplacer le travail avant de buter sur un mur.</p>
<p><a href="https://docs.sikemux.com/agents/accounts#limits">Limites</a> · <a href="https://docs.sikemux.com/agents/supported">Agents pris en charge →</a></p>
</td>
<td width="56%" valign="middle">
<a href="https://docs.sikemux.com/agents/accounts#limits"><img src="docs/assets/readme/limits.webp" alt="Barres en direct de quota par session et par semaine pour les comptes Personal, Work et Team de Claude, Codex Pro et Antigravity" width="100%"></a>
</td>
</tr>
<tr>
<td width="44%" valign="middle">
<h3>Navigateur intégré et profils</h3>
<p>Chaque agent dispose d'un navigateur WebKit natif juste à côté de son chat, avec des profils connectés distincts pour Travail, Personnel et QA. Les agents pilotent les onglets en parallèle, lisent console et réseau, sans jamais redemander de connexion.</p>
<p><a href="https://docs.sikemux.com/browser/desk-tabs#browser-profiles">Profils navigateur</a> · <a href="https://docs.sikemux.com/browser/agents-and-pages">Docs →</a></p>
</td>
<td width="56%" valign="middle">
<a href="https://docs.sikemux.com/browser/desk-tabs#browser-profiles"><img src="docs/assets/readme/browser.webp" alt="Navigateur WebKit intégré à côté du chat @Wren avec le sélecteur de profils affichant Default, Work, Personal et Staging QA" width="100%"></a>
</td>
</tr>
<tr>
<td width="44%" valign="middle">
<h3>Îlot dans l'encoche du MacBook</h3>
<p>Activité des agents en direct, validations et questions en attente, et autorisations en un clic siègent dans l'encoche de votre MacBook — autorisez une commande ou répondez depuis n'importe quelle app sans casser votre rythme.</p>
<p><a href="https://docs.sikemux.com/agents/chats#when-the-agent-asks-you-something">Docs →</a></p>
</td>
<td width="56%" valign="middle">
<a href="https://docs.sikemux.com/agents/chats#when-the-agent-asks-you-something"><img src="docs/assets/readme/notch.webp" alt="Îlot animé dans l'encoche du MacBook affichant une autorisation @Otter, un état compact en direct et une notification de fin dans la barre de menus" width="100%"></a>
</td>
</tr>
<tr>
<td width="44%" valign="middle">
<h3>Connecteurs et validations production</h3>
<p>Outils natifs pour GitHub, Linear, Slack, AWS, Cloudflare, Jira, Vercel, Bitbucket, SigNoz, Rundeck et vos bases de données — avec votre propre connexion et des portes de validation sur les écritures en production.</p>
<p><a href="https://docs.sikemux.com/agents/connectors">Connecteurs</a> · <a href="https://docs.sikemux.com/agents/playbook#places">Validations prod →</a></p>
</td>
<td width="56%" valign="middle">
<a href="https://docs.sikemux.com/agents/connectors"><img src="docs/assets/readme/connectors.webp" alt="Intégrations connectées Cloudflare, Database, GitHub, Jira, Linear et Slack associées à une porte de validation de déploiement en production" width="100%"></a>
</td>
</tr>
<tr>
<td width="44%" valign="middle">
<h3>Coffre chiffré (remplissage aveugle)</h3>
<p>Stockez identifiants, codes 2FA, clés d'API, cartes et références <code>op://</code> 1Password chiffrés localement en AES-256-GCM. Les agents remplissent les formulaires web via votre validation sans jamais voir les secrets en clair. <em>(Builds nightly)</em></p>
<p><a href="https://docs.sikemux.com/browser/agents-and-pages#the-vault">Le coffre</a> · <a href="https://docs.sikemux.com/agents/secrets">1Password →</a></p>
</td>
<td width="56%" valign="middle">
<a href="https://docs.sikemux.com/browser/agents-and-pages#the-vault"><img src="docs/assets/readme/vault.webp" alt="Coffre chiffré contenant des références 1Password, des clés de déploiement AWS scellées et des identifiants Stripe masqués pour le remplissage sans exposition" width="100%"></a>
</td>
</tr>
<tr>
<td width="44%" valign="middle">
<h3>Artefacts interactifs</h3>
<p>Les agents construisent des tableaux de bord HTML en direct, graphiques de latence, schémas d'architecture et maquettes UI directement dans un onglet — inspectez de vraies données à côté du chat, épinglez l'essentiel ou partagez un lien.</p>
<p><a href="https://docs.sikemux.com/browser/agents-and-pages#artifacts">Docs →</a></p>
</td>
<td width="56%" valign="middle">
<a href="https://docs.sikemux.com/browser/agents-and-pages#artifacts"><img src="docs/assets/readme/artifacts.webp" alt="Tableau de bord interactif SigNoz de latence p95 Checkout ouvert dans un onglet à côté du chat @Wren" width="100%"></a>
</td>
</tr>
<tr>
<td width="44%" valign="middle">
<h3>Apps mobiles natives et multi-hôtes</h3>
<p>Reliez votre Mac, vos serveurs Linux et vos hôtes SSH dans un même espace. Recevez une alerte sur les apps natives iPhone et Android dès qu'un agent attend votre feu vert, répondez aux demandes et continuez à livrer depuis votre poche.</p>
<p><a href="https://apps.apple.com/app/sikemux/id6819588876">iOS App Store</a> · <a href="https://docs.sikemux.com/getting-started/phone">Mobile</a> · <a href="https://docs.sikemux.com/getting-started/hosts">Hôtes →</a></p>
</td>
<td width="56%" valign="middle">
<a href="https://docs.sikemux.com/getting-started/phone"><img src="docs/assets/readme/phones.webp" alt="App iPhone native affichant les demandes en attente de MacBook Pro au-dessus d'un espace multi-hôtes reliant Mac et serveurs Linux" width="100%"></a>
</td>
</tr>
</table>

## Installation

**macOS** (Apple Silicon, macOS 11+) : téléchargez le `.dmg` depuis les [Releases](https://github.com/nodelike/sikemux/releases/latest), ou

```bash
brew install --cask nodelike/tap/sikemux
```

**Windows** (10 22H2+, x64 et arm64) : le `-setup.exe` depuis les [Releases](https://github.com/nodelike/sikemux/releases/latest), ou [Scoop](https://scoop.sh) :

```powershell
scoop bucket add sikemux https://github.com/nodelike/scoop-bucket
scoop install sikemux/sikemux
```

L'installateur n'est pas encore signé, donc SmartScreen peut afficher un avertissement : choisissez **Informations complémentaires**, puis **Exécuter quand même**.

**Linux** (x86_64 et arm64) : le script choisit le `.deb`, le paquet Arch ou l'AppImage, tous aussi disponibles sur les [Releases](https://github.com/nodelike/sikemux/releases/latest).

```bash
curl -fsSL https://sikemux.com/install | sh
```

La même ligne installe aussi sur Mac. Sur un serveur sans écran, installez seulement le cœur avec `sh -s -- --host`.

**Téléphone** : [iPhone sur l'App Store](https://apps.apple.com/app/sikemux/id6819588876). Android est en test sur Google Play (bêta) et pas encore public.

## Pourquoi c'est si rapide

- **Rust natif, pas un navigateur dans une boîte.** Rendu GPU avec GPUI, environ 30 Mo à télécharger — sans Electron ni Chromium embarqué, et toujours fluide avec des dizaines d'agents qui répondent en même temps.
- **Rien ne s'arrête quand vous quittez.** Terminaux, agents et processus de dev continuent de tourner dans le cœur en arrière-plan et reviennent exactement là où vous les avez laissés.
- **Un vrai atelier autour.** Éditeur de code natif, terminaux, diffs Git, recherche dans le projet, mentions `@` agent / `#` issue / `!` PR / `+` fichier et plus de 450 thèmes — le tout sans quitter la fenêtre.

## C'est gratuit ?

Oui. Sikemux est gratuit et sous licence MIT, et ne demande aucun compte sur votre propre ordinateur. Il fait tourner les abonnements Claude Code, Codex, Antigravity et autres que vous payez déjà, ou des modèles gratuits si vous n'en avez aucun. Nous ne revendons pas de modèles et ne prenons pas de commission.

**Comment le projet tient-il ?** Rien n'est à vendre aujourd'hui. Sikemux est construit par des gens qui s'en servent toute la journée. Si nous faisons payer un jour, ce sera pour ce qui nous coûte de l'argent à faire tourner, comme des machines hébergées pour vos agents, la synchronisation entre vos ordinateurs et les fonctions d'équipe. L'app que vous téléchargez reste gratuite et sous MIT, et la licence garantit que personne ne peut revenir là-dessus, nous compris.

## Compiler depuis les sources

Nécessite [Rust](https://www.rust-lang.org/tools/install), Node.js 22+ et [pnpm](https://pnpm.io/).

```bash
git clone git@github.com:nodelike/sikemux.git && cd sikemux
pnpm install
make dev     # Sikemux Dev, beside the installed app
```

Voir [CONTRIBUTING.md](CONTRIBUTING.md) pour l'organisation du code et les vérifications.

## Licence

[MIT](LICENSE) © nodelike. « Sikemux » et son logo sont des marques de nodelike.
