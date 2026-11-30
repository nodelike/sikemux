<div align="center">

<picture>
  <source media="(prefers-color-scheme: dark)" srcset="brand/wordmark/lockup-white.svg">
  <img alt="Sikemux" src="brand/wordmark/lockup-black.svg" width="300">
</picture>

### Une app Rust native de 30 Mo pour Claude Code, Codex, Antigravity et toute votre équipe d'agents.

**Zéro Electron. Vos propres abonnements. Un îlot dans l'encoche du MacBook et des apps mobiles natives.**

*Votre usine logicielle, à vous.*

[![Latest release](https://img.shields.io/github/v/release/nodelike/sikemux?display_name=tag&color=a277ff)](https://github.com/nodelike/sikemux/releases/latest)
[![License: MIT](https://img.shields.io/badge/license-MIT-a277ff)](LICENSE)
[![Platforms](https://img.shields.io/badge/macOS%20·%20Windows%20·%20Linux%20·%20iOS%20·%20Android-16141c)](#installation)
[![Native Rust, about 30 MB](https://img.shields.io/badge/native%20Rust-~30%20MB-d97757?logo=rust&logoColor=white)](#pourquoi-cest-si-rapide)
[![Discord](https://img.shields.io/badge/Discord-join-5865F2?logo=discord&logoColor=white)](https://discord.gg/UKfmHpF9kX)

[English](README.md) · [简体中文](README.zh-CN.md) · [日本語](README.ja.md) · [한국어](README.ko.md) · [Español](README.es.md) · [Português](README.pt-BR.md) · Français · [Türkçe](README.tr.md) · [Русский](README.ru.md)

<img src="docs/assets/readme/hero.webp" alt="Sikemux avec un agent Antigravity au travail et l'équipe de son chef dans le rail" width="100%">

[sikemux.com](https://sikemux.com/?utm_source=github&utm_medium=readme) · [Docs](https://docs.sikemux.com) · [Télécharger](https://github.com/nodelike/sikemux/releases/latest) · [Discord](https://discord.gg/UKfmHpF9kX)

</div>

## Tous les agents que vous payez déjà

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

<p align="center">Chacun tourne sur son propre pilote natif, connecté avec votre propre abonnement. OpenCode apporte les modèles de tous les fournisseurs qu'il prend en charge, gratuits compris, et tout autre agent ACP peut être ajouté à la main.</p>

## À l'œuvre

<table>
<tr>
<td width="50%" valign="top"><b>Passez un chat à un autre agent.</b> Plus de Claude ? Le même chat continue dans Gemini, Codex ou un autre, avec son contexte.<br><br><img src="docs/assets/readme/handoff.webp" alt="Un chat Claude passé à Gemini 4 Neon, qui poursuit le correctif" width="100%"></td>
<td width="50%" valign="top"><b>Chaque harnais, chaque compte.</b> Choisissez l'agent, le modèle et l'effort pour chaque chat, sur celui de vos comptes qui a encore de la marge.<br><br><img src="docs/assets/readme/models.webp" alt="Le menu des modèles passant de Claude aux modèles Gemini d'Antigravity" width="100%"></td>
</tr>
<tr>
<td width="50%" valign="top"><b>Une équipe avec un chef.</b> @Chief recrute des workers, chacun dans son propre worktree, et garde leur arbre dans le rail.<br><br><p align="center"><img src="docs/assets/readme/fleet.webp" alt="Le rail avec @Chief, ses workers en dessous et des agents au travail" width="62%"></p></td>
<td width="50%" valign="top"><b>Les limites de tous vos comptes.</b> L'usage par session et par semaine de chaque abonnement ajouté, pour déplacer le travail avant de buter sur un mur.<br><br><p align="center"><img src="docs/assets/readme/limits.webp" alt="Les limites de Claude, Codex et Antigravity sur trois comptes" width="62%"></p></td>
</tr>
<tr>
<td width="50%" valign="top"><b>Dans l'encoche du MacBook.</b> Agents au travail, questions et autorisations attendent sur l'îlot, à un clic d'une réponse.<br><br><img src="docs/assets/readme/notch.webp" alt="L'îlot de l'encoche : agents au travail, questions en attente, une autorisation, une exécution terminée" width="100%"></td>
<td width="50%" valign="top"><b>Des apps mobiles natives.</b> Chaque hôte, chat et question dans votre poche, avec une réponse d'un simple toucher.<br><br><img src="docs/assets/readme/phones.webp" alt="Sikemux sur iPhone : l'équipe, un appareil, un chat et une page" width="100%"></td>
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

**Téléphone** : [iPhone sur l'App Store](https://apps.apple.com/app/sikemux/id6819588876). Android est en test sur Google Play et pas encore public.

## Pourquoi c'est si rapide

- **Natif, pas un navigateur dans une boîte.** Du Rust dessiné sur le GPU, environ 30 Mo à télécharger, sans Electron ni Chromium embarqué.
- **Rien ne s'arrête quand vous quittez.** Terminaux, agents et processus continuent de tourner dans le cœur et reviennent là où vous les avez laissés.
- **N'importe quelle machine.** Lancez chats et terminaux sur n'importe quel hôte de votre compte. Faites d'un hôte SSH l'un d'eux en un clic.

## Et ce n'est pas tout

- **Des agents qui voient votre travail.** `@` un agent, `#` une issue, `!` une PR, `+` un fichier, `&` un élément du stash, passez une sélection de terminal ou un log. Donnez à un chat son propre worktree.
- **Vos outils, déjà branchés.** GitHub, GitLab, Jira, Linear, Slack, Vercel, AWS, vos bases de données. Connectez-vous une fois ; tous les agents peuvent s'en servir.
- **Un navigateur sur chaque bureau.** Chaque agent ouvre, teste et montre des pages dans ses propres onglets.
- **Remplir des formulaires sans partager de secrets.** Le Vault garde identifiants, clés d'API, codes 2FA, cartes et documents chiffrés sur votre hôte, et les remplit dans les pages sans que l'agent les voie. Pour l'instant dans les builds nightly.
- **Un vrai éditeur autour.** Éditeur de code, terminaux, Git et recherche, avec plus de 450 thèmes.

## C'est gratuit ?

Oui. Sikemux est gratuit et sous licence MIT, et ne demande aucun compte sur votre propre ordinateur. Il fait tourner les abonnements Claude Code, Codex et autres que vous payez déjà, ou des modèles gratuits si vous n'en avez aucun. Nous ne revendons pas de modèles et ne prenons pas de commission.

**Comment le projet tient-il ?** Rien n'est à vendre aujourd'hui. Sikemux est construit par des gens qui s'en servent toute la journée. Si nous faisons payer un jour, ce sera pour ce qui nous coûte de l'argent à faire tourner, comme une machine que nous hébergeons pour vos agents, la synchronisation entre vos ordinateurs et les fonctions d'équipe. L'app que vous téléchargez reste gratuite et sous MIT, et la licence garantit que personne ne peut revenir là-dessus, nous compris.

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
