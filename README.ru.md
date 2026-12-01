<div align="center">

<picture>
  <source media="(prefers-color-scheme: dark)" srcset="brand/wordmark/lockup-white.svg">
  <img alt="Sikemux" src="brand/wordmark/lockup-black.svg" width="240">
</picture>

### Одно быстрое рабочее пространство для всех ваших проектов и ИИ-агентов для разработки.

**Запускайте Claude Code, Codex, Antigravity и других агентов бок о бок — по вашим собственным подпискам, со встроенным браузером, островком в вырезе MacBook и нативными мобильными приложениями.**

[![Latest release](https://img.shields.io/github/v/release/nodelike/sikemux?display_name=tag&color=a277ff)](https://github.com/nodelike/sikemux/releases/latest)
[![License: MIT](https://img.shields.io/badge/license-MIT-a277ff)](LICENSE)
[![Platforms](<https://img.shields.io/badge/platforms-macOS%20%C2%B7%20Windows%20%C2%B7%20Linux%20%C2%B7%20iOS%20%C2%B7%20Android%20(beta)-6c4ec4>)](#установка)
[![Native Rust, about 30 MB](https://img.shields.io/badge/native%20Rust-~30%20MB-d97757?logo=rust&logoColor=white)](#почему-он-такой-быстрый)
[![Discord](https://img.shields.io/badge/Discord-join-5865F2?logo=discord&logoColor=white)](https://discord.gg/UKfmHpF9kX)

**[Скачать](#установка)** · **[Документация →](https://docs.sikemux.com)** · **[sikemux.com](https://sikemux.com/?utm_source=github&utm_medium=readme)**

<sub>[English](README.md) · [简体中文](README.zh-CN.md) · [日本語](README.ja.md) · [한국어](README.ko.md) · [Español](README.es.md) · [Português](README.pt-BR.md) · [Français](README.fr.md) · [Türkçe](README.tr.md) · Русский</sub>

<img src="docs/assets/readme/hero.webp" alt="Нативная среда Sikemux на Rust: в центре экран нового чата с GPU-частицами и полем ввода, слева проекты и подключённые хосты, справа @Chief с параллельными агентами и индикаторами квот" width="100%">

</div>

## Все агенты, за которые вы уже платите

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

<p align="center">Каждый работает на своём нативном драйвере с вашим существующим тарифом. OpenCode подключает всех поддерживаемых провайдеров, включая бесплатные модели, а любого другого агента ACP (Agent Client Protocol) можно добавить вручную.</p>

## Возможности

<table>
<tr>
<td width="44%" valign="middle">
<h3>Chief и параллельные worktree</h3>
<p>Поставьте цель <code>@Chief</code>, и он распределит работу между воркерами Claude, Codex и Gemini в изолированных git worktree со своими портами. Следите за ветками и статусами в живом дереве или заходите в чат любого воркера.</p>
<p><a href="https://docs.sikemux.com/agents/chats#chief">Документация →</a></p>
</td>
<td width="56%" valign="middle">
<a href="https://docs.sikemux.com/agents/chats#chief"><img src="docs/assets/readme/fleet.webp" alt="@Chief распределяет исправления checkout между воркерами Claude, Codex и Gemini в изолированных git worktree рядом с живым деревом агентов" width="100%"></a>
</td>
</tr>
<tr>
<td width="44%" valign="middle">
<h3>Чат-интерфейс или чистый терминал</h3>
<p>Переключайте любую сессию Claude Code или Codex между чистым чат-интерфейсом Sikemux и родным терминальным TUI агента в один клик — неотправленный черновик и вся история диалога переходят вместе с вами.</p>
<p><a href="https://docs.sikemux.com/agents/chats#gui-and-tui">Документация →</a></p>
</td>
<td width="56%" valign="middle">
<a href="https://docs.sikemux.com/agents/chats#gui-and-tui"><img src="docs/assets/readme/tui.webp" alt="Одна и та же сессия @Wren в режиме GUI-чата Sikemux и в нативном терминальном TUI-режиме Claude Code" width="100%"></a>
</td>
</tr>
<tr>
<td width="44%" valign="middle">
<h3>Передача чата другому агенту</h3>
<p>Упёрлись в лимит посреди правки или нужен взгляд другой модели? Передайте живой диалог от Claude к Gemini, Codex или OpenCode с полным контекстом прямо в той же ветке.</p>
<p><a href="https://docs.sikemux.com/agents/chats#handing-a-chat-to-another-agent">Документация →</a></p>
</td>
<td width="56%" valign="middle">
<a href="https://docs.sikemux.com/agents/chats#handing-a-chat-to-another-agent"><img src="docs/assets/readme/handoff.webp" alt="Живой чат с разделителем Context handoff от claude-opus-5-5 к Gemini 4 Neon, продолжающим работу с property-тестами" width="100%"></a>
</td>
</tr>
<tr>
<td width="44%" valign="middle">
<h3>Все аккаунты и живые лимиты</h3>
<p>Отслеживайте живые шкалы сессионного и недельного лимита по всем добавленным личным, рабочим и командным аккаунтам — Claude, Codex, Antigravity и другим — чтобы переносить задачи до того, как упрётесь в стену.</p>
<p><a href="https://docs.sikemux.com/agents/accounts#limits">Лимиты</a> · <a href="https://docs.sikemux.com/agents/supported">Поддерживаемые агенты →</a></p>
</td>
<td width="56%" valign="middle">
<a href="https://docs.sikemux.com/agents/accounts#limits"><img src="docs/assets/readme/limits.webp" alt="Живые шкалы сессионных и недельных квот для аккаунтов Personal, Work и Team Claude, Codex Pro и Antigravity" width="100%"></a>
</td>
</tr>
<tr>
<td width="44%" valign="middle">
<h3>Встроенный браузер и профили</h3>
<p>У каждого агента рядом с чатом есть нативный браузер WebKit с отдельными авторизованными профилями для Работы, Личного и QA. Агенты управляют вкладками параллельно, читают консоль и сеть и не просят логиниться заново.</p>
<p><a href="https://docs.sikemux.com/browser/desk-tabs#browser-profiles">Профили браузера</a> · <a href="https://docs.sikemux.com/browser/agents-and-pages">Документация →</a></p>
</td>
<td width="56%" valign="middle">
<a href="https://docs.sikemux.com/browser/desk-tabs#browser-profiles"><img src="docs/assets/readme/browser.webp" alt="Встроенный браузер WebKit рядом с чатом @Wren и открытым переключателем профилей Default, Work, Personal и Staging QA" width="100%"></a>
</td>
</tr>
<tr>
<td width="44%" valign="middle">
<h3>Островок в вырезе MacBook</h3>
<p>Живая активность агентов, ожидающие одобрения и вопросы, а также разрешения в один клик живут прямо в вырезе MacBook — одобряйте команду или отвечайте из любого приложения, не выпадая из потока.</p>
<p><a href="https://docs.sikemux.com/agents/chats#when-the-agent-asks-you-something">Документация →</a></p>
</td>
<td width="56%" valign="middle">
<a href="https://docs.sikemux.com/agents/chats#when-the-agent-asks-you-something"><img src="docs/assets/readme/notch.webp" alt="Анимированный островок в вырезе MacBook в строке меню macOS с запросом разрешения @Otter, компактным статусом и уведомлением о завершении" width="100%"></a>
</td>
</tr>
<tr>
<td width="44%" valign="middle">
<h3>Коннекторы и проверки продакшена</h3>
<p>Нативные инструменты для GitHub, Linear, Slack, AWS, Cloudflare, Jira, Vercel, Bitbucket, SigNoz, Rundeck и ваших баз данных — под вашим собственным входом и с воротами одобрения на запись в продакшен.</p>
<p><a href="https://docs.sikemux.com/agents/connectors">Коннекторы</a> · <a href="https://docs.sikemux.com/agents/playbook#places">Защита продакшена →</a></p>
</td>
<td width="56%" valign="middle">
<a href="https://docs.sikemux.com/agents/connectors"><img src="docs/assets/readme/connectors.webp" alt="Подключённые интеграции Cloudflare, Database, GitHub, Jira, Linear и Slack вместе с карточкой одобрения деплоя в продакшен" width="100%"></a>
</td>
</tr>
<tr>
<td width="44%" valign="middle">
<h3>Шифрованный Vault (слепое заполнение)</h3>
<p>Храните логины, коды 2FA, API-ключи, карты и ссылки 1Password <code>op://</code> локально с шифрованием AES-256-GCM. Агенты заполняют формы через ваше одобрение, никогда не видя сами секреты. <em>(Nightly-сборки)</em></p>
<p><a href="https://docs.sikemux.com/browser/agents-and-pages#the-vault">Vault</a> · <a href="https://docs.sikemux.com/agents/secrets">1Password →</a></p>
</td>
<td width="56%" valign="middle">
<a href="https://docs.sikemux.com/browser/agents-and-pages#the-vault"><img src="docs/assets/readme/vault.webp" alt="Шифрованный Vault со ссылками 1Password, запечатанными ключами деплоя AWS и скрытыми логинами Stripe для безопасного слепого автозаполнения" width="100%"></a>
</td>
</tr>
<tr>
<td width="44%" valign="middle">
<h3>Интерактивные артефакты</h3>
<p>Агенты собирают живые HTML-дашборды, графики задержек, схемы архитектуры и UI-макеты прямо во вкладке — изучайте реальные данные рядом с чатом, закрепляйте важное или делитесь ссылкой.</p>
<p><a href="https://docs.sikemux.com/browser/agents-and-pages#artifacts">Документация →</a></p>
</td>
<td width="56%" valign="middle">
<a href="https://docs.sikemux.com/browser/agents-and-pages#artifacts"><img src="docs/assets/readme/artifacts.webp" alt="Интерактивный дашборд SigNoz задержки p95 Checkout, открытый во вкладке рядом с чатом @Wren" width="100%"></a>
</td>
</tr>
<tr>
<td width="44%" valign="middle">
<h3>Нативные мобильные приложения и мультихост</h3>
<p>Объедините Mac, Linux-серверы и SSH-хосты в одно рабочее пространство. Получайте уведомления в нативных приложениях для iPhone и Android, когда агенту нужно ваше одобрение, подтверждайте запросы и продолжайте деплой с телефона.</p>
<p><a href="https://apps.apple.com/app/sikemux/id6819588876">iOS App Store</a> · <a href="https://docs.sikemux.com/getting-started/phone">Телефон</a> · <a href="https://docs.sikemux.com/getting-started/hosts">Хосты →</a></p>
</td>
<td width="56%" valign="middle">
<a href="https://docs.sikemux.com/getting-started/phone"><img src="docs/assets/readme/phones.webp" alt="Нативное приложение iPhone с ожидающими запросами MacBook Pro поверх мультихост-среды с подключёнными Mac и Linux-хостами" width="100%"></a>
</td>
</tr>
</table>

## Установка

**macOS** (Apple Silicon, macOS 11+): скачайте `.dmg` из [Releases](https://github.com/nodelike/sikemux/releases/latest) или

```bash
brew install --cask nodelike/tap/sikemux
```

**Windows** (10 22H2+, x64 и arm64): `-setup.exe` из [Releases](https://github.com/nodelike/sikemux/releases/latest) или [Scoop](https://scoop.sh):

```powershell
scoop bucket add sikemux https://github.com/nodelike/scoop-bucket
scoop install sikemux/sikemux
```

Установщик пока не подписан, поэтому SmartScreen может выдать предупреждение: нажмите **Подробнее**, затем **Выполнить в любом случае**.

**Linux** (x86_64 и arm64): скрипт сам выберет `.deb`, пакет для Arch или AppImage; все они также есть в [Releases](https://github.com/nodelike/sikemux/releases/latest).

```bash
curl -fsSL https://sikemux.com/install | sh
```

Та же строка работает и на Mac. На сервере без экрана установите только ядро: `sh -s -- --host`.

**Телефон**: [iPhone в App Store](https://apps.apple.com/app/sikemux/id6819588876). Android проходит тестирование в Google Play (beta) и пока не публичен.

## Почему он такой быстрый

- **Нативный Rust, а не браузер в коробке.** GPU-отрисовка на GPUI, около 30 МБ на загрузку — без Electron и встроенного Chromium, работает плавно даже когда десятки агентов стримят одновременно.
- **Ничего не останавливается, когда вы выходите.** Терминалы, агенты и dev-процессы продолжают работать в фоновом ядре и возвращаются точно туда, где вы их оставили.
- **Полноценное рабочее пространство вокруг.** Нативный редактор кода, терминалы, Git-диффы, поиск по проекту, упоминания `@` агент / `#` issue / `!` PR / `+` файл и более 450 тем — не выходя из окна.

## Это бесплатно?

Да. Sikemux бесплатен, распространяется под лицензией MIT и не требует аккаунта на вашем собственном компьютере. Он работает с подписками Claude Code, Codex, Antigravity и другими, за которые вы уже платите, или с бесплатными моделями, если подписок нет. Мы не перепродаём модели и не берём комиссию.

**На что он живёт?** Сегодня ничего не продаётся. Sikemux делают люди, которые пользуются им весь день. Если мы когда-нибудь начнём брать деньги, то за то, что стоит нам денег в работе: например, хостинг машин для ваших агентов, синхронизацию между вашими компьютерами и командные функции. Приложение, которое вы скачиваете, остаётся бесплатным и под MIT, а лицензия означает, что никто не сможет это отнять, включая нас.

## Сборка из исходников

Нужны [Rust](https://www.rust-lang.org/tools/install), Node.js 22+ и [pnpm](https://pnpm.io/).

```bash
git clone git@github.com:nodelike/sikemux.git && cd sikemux
pnpm install
make dev     # Sikemux Dev, beside the installed app
```

Структура проекта и проверки описаны в [CONTRIBUTING.md](CONTRIBUTING.md).

## Лицензия

[MIT](LICENSE) © nodelike. «Sikemux» и его логотип являются товарными знаками nodelike.
