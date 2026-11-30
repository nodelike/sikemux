<div align="center">

<picture>
  <source media="(prefers-color-scheme: dark)" srcset="brand/wordmark/lockup-white.svg">
  <img alt="Sikemux" src="brand/wordmark/lockup-black.svg" width="300">
</picture>

### Нативное приложение на Rust весом 30 МБ для Claude Code, Codex, Antigravity и всей вашей команды агентов.

**Никакого Electron. Ваши собственные подписки. Островок в вырезе MacBook и нативные мобильные приложения.**

*Своя фабрика софта.*

[![Latest release](https://img.shields.io/github/v/release/nodelike/sikemux?display_name=tag&color=a277ff)](https://github.com/nodelike/sikemux/releases/latest)
[![License: MIT](https://img.shields.io/badge/license-MIT-a277ff)](LICENSE)
[![Platforms](https://img.shields.io/badge/macOS%20·%20Windows%20·%20Linux%20·%20iOS%20·%20Android-16141c)](#установка)
[![Native Rust, about 30 MB](https://img.shields.io/badge/native%20Rust-~30%20MB-d97757?logo=rust&logoColor=white)](#почему-он-такой-быстрый)
[![Discord](https://img.shields.io/badge/Discord-join-5865F2?logo=discord&logoColor=white)](https://discord.gg/UKfmHpF9kX)

[English](README.md) · [简体中文](README.zh-CN.md) · [日本語](README.ja.md) · [한국어](README.ko.md) · [Español](README.es.md) · [Português](README.pt-BR.md) · [Français](README.fr.md) · [Türkçe](README.tr.md) · Русский

<img src="docs/assets/readme/hero.webp" alt="Sikemux с работающим агентом Antigravity и командой его шефа на боковой панели" width="100%">

[sikemux.com](https://sikemux.com/?utm_source=github&utm_medium=readme) · [Документация](https://docs.sikemux.com) · [Скачать](https://github.com/nodelike/sikemux/releases/latest) · [Discord](https://discord.gg/UKfmHpF9kX)

</div>

## Все агенты, за которые вы уже платите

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

<p align="center">Каждый работает на своём нативном драйвере и входит под вашим собственным тарифом. OpenCode приносит модели всех провайдеров, которых поддерживает, включая бесплатные, а любой другой ACP-агент можно добавить вручную.</p>

## В деле

<table>
<tr>
<td width="50%" valign="top"><b>Передайте чат другому агенту.</b> Закончился Claude? Тот же чат продолжится в Gemini, Codex или любом другом, вместе с контекстом.<br><br><img src="docs/assets/readme/handoff.webp" alt="Чат Claude, переданный Gemini 4 Neon, который продолжает исправление" width="100%"></td>
<td width="50%" valign="top"><b>Любая обвязка, любой аккаунт.</b> Выбирайте агента, модель и уровень усилий для каждого чата, на том из ваших аккаунтов, где ещё есть запас.<br><br><img src="docs/assets/readme/models.webp" alt="Меню моделей переключается с Claude на модели Gemini в Antigravity" width="100%"></td>
</tr>
<tr>
<td width="50%" valign="top"><b>Команда с шефом.</b> @Chief набирает исполнителей, каждого в своём worktree, и держит их дерево на боковой панели.<br><br><p align="center"><img src="docs/assets/readme/fleet.webp" alt="Боковая панель с @Chief, его исполнителями под ним и работающими агентами" width="62%"></p></td>
<td width="50%" valign="top"><b>Лимиты по всем аккаунтам.</b> Расход за сессию и за неделю для каждого добавленного тарифа, чтобы перенести работу до того, как упрётесь в стену.<br><br><p align="center"><img src="docs/assets/readme/limits.webp" alt="Лимиты Claude, Codex и Antigravity на трёх аккаунтах" width="62%"></p></td>
</tr>
<tr>
<td width="50%" valign="top"><b>В вырезе MacBook.</b> Работающие агенты, вопросы и запросы разрешений ждут на островке, в одном клике от ответа.<br><br><img src="docs/assets/readme/notch.webp" alt="Островок в вырезе: агенты за работой, вопросы в ожидании, запрос разрешения, завершённый запуск" width="100%"></td>
<td width="50%" valign="top"><b>Нативные мобильные приложения.</b> Все хосты, чаты и вопросы у вас в кармане, ответ одним касанием.<br><br><img src="docs/assets/readme/phones.webp" alt="Sikemux на iPhone: команда, устройство, чат и страница" width="100%"></td>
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

**Телефон**: [iPhone в App Store](https://apps.apple.com/app/sikemux/id6819588876). Android проходит тестирование в Google Play и пока не публичен.

## Почему он такой быстрый

- **Нативное приложение, а не браузер в коробке.** Rust, отрисованный на GPU, около 30 МБ на загрузку, без Electron и встроенного Chromium.
- **Ничего не останавливается, когда вы выходите.** Терминалы, агенты и процессы продолжают работать в ядре и возвращаются туда, где вы их оставили.
- **Любая машина.** Запускайте чаты и терминалы на любом хосте вашего аккаунта. Превратите SSH-хост в такой хост одним кликом.

## Что ещё внутри

- **Агенты видят вашу работу.** `@` агент, `#` issue, `!` PR, `+` файл, `&` что-то из stash, передайте выделение из терминала или лог. Дайте чату собственный worktree.
- **Ваши инструменты уже подключены.** GitHub, GitLab, Jira, Linear, Slack, Vercel, AWS, ваши базы данных. Войдите один раз, и ими сможет пользоваться любой агент.
- **Браузер на каждом рабочем столе.** Каждый агент открывает, тестирует и показывает страницы в своих вкладках.
- **Заполнение форм без раскрытия секретов.** Vault хранит логины, API-ключи, коды 2FA, карты и документы в зашифрованном виде на вашем хосте и подставляет их в страницы так, что агент их не видит. Пока только в nightly-сборках.
- **Полноценный редактор вокруг.** Редактор кода, терминалы, Git и поиск, более 450 тем.

## Это бесплатно?

Да. Sikemux бесплатен, распространяется под лицензией MIT и не требует аккаунта на вашем собственном компьютере. Он работает с подписками Claude Code, Codex и другими, за которые вы уже платите, или с бесплатными моделями, если подписок нет. Мы не перепродаём модели и не берём комиссию.

**На что он живёт?** Сегодня ничего не продаётся. Sikemux делают люди, которые пользуются им весь день. Если мы когда-нибудь начнём брать деньги, то за то, что стоит нам денег в работе: например, машину, которую мы держим для ваших агентов, синхронизацию между вашими компьютерами и командные функции. Приложение, которое вы скачиваете, остаётся бесплатным и под MIT, а лицензия означает, что никто не сможет это отнять, включая нас.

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
