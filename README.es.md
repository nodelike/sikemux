<div align="center">

<picture>
  <source media="(prefers-color-scheme: dark)" srcset="brand/wordmark/lockup-white.svg">
  <img alt="Sikemux" src="brand/wordmark/lockup-black.svg" width="300">
</picture>

### Una app nativa en Rust de 30 MB para Claude Code, Codex, Antigravity y todo tu equipo de agentes.

**Cero Electron. Tus propias suscripciones. Una isla en el notch del MacBook y apps nativas para el móvil.**

*Tu propia fábrica de software.*

[![Latest release](https://img.shields.io/github/v/release/nodelike/sikemux?display_name=tag&color=a277ff)](https://github.com/nodelike/sikemux/releases/latest)
[![License: MIT](https://img.shields.io/badge/license-MIT-a277ff)](LICENSE)
[![Platforms](https://img.shields.io/badge/macOS%20·%20Windows%20·%20Linux%20·%20iOS%20·%20Android-16141c)](#instalación)
[![Native Rust, about 30 MB](https://img.shields.io/badge/native%20Rust-~30%20MB-d97757?logo=rust&logoColor=white)](#por-qué-se-siente-rápido)
[![Discord](https://img.shields.io/badge/Discord-join-5865F2?logo=discord&logoColor=white)](https://discord.gg/UKfmHpF9kX)

[English](README.md) · [简体中文](README.zh-CN.md) · [日本語](README.ja.md) · [한국어](README.ko.md) · Español · [Português](README.pt-BR.md) · [Français](README.fr.md) · [Türkçe](README.tr.md) · [Русский](README.ru.md)

<img src="docs/assets/readme/hero.webp" alt="Sikemux con un agente de Antigravity trabajando y el equipo de su jefe en la barra lateral" width="100%">

[sikemux.com](https://sikemux.com/?utm_source=github&utm_medium=readme) · [Documentación](https://docs.sikemux.com) · [Descargar](https://github.com/nodelike/sikemux/releases/latest) · [Discord](https://discord.gg/UKfmHpF9kX)

</div>

## Todos los agentes que ya pagas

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

<p align="center">Cada uno corre con su propio driver nativo y con la sesión iniciada en tu propio plan. OpenCode trae los modelos de todos los proveedores que admite, incluidos los gratuitos, y cualquier otro agente ACP se puede añadir a mano.</p>

## Míralo en acción

<table>
<tr>
<td width="50%" valign="top"><b>Pasa un chat a otro agente.</b> ¿Sin Claude? El mismo chat continúa en Gemini, Codex o cualquier otro, con su contexto.<br><br><img src="docs/assets/readme/handoff.webp" alt="Un chat de Claude pasado a Gemini 4 Neon, que continúa con la corrección" width="100%"></td>
<td width="50%" valign="top"><b>Cada harness, cada cuenta.</b> Elige agente, modelo y esfuerzo por chat, en la cuenta que tenga margen.<br><br><img src="docs/assets/readme/models.webp" alt="El menú de modelos cambiando de Claude a los modelos Gemini de Antigravity" width="100%"></td>
</tr>
<tr>
<td width="50%" valign="top"><b>Un equipo con jefe.</b> @Chief asigna trabajadores, cada uno en su propio worktree, y muestra su árbol en la barra lateral.<br><br><p align="center"><img src="docs/assets/readme/fleet.webp" alt="La barra lateral con @Chief, sus trabajadores debajo y agentes trabajando" width="62%"></p></td>
<td width="50%" valign="top"><b>Límites de todas tus cuentas.</b> Uso por sesión y semanal de cada plan que hayas añadido, para mover el trabajo antes de chocar con el límite.<br><br><p align="center"><img src="docs/assets/readme/limits.webp" alt="Límites de Claude, Codex y Antigravity en tres cuentas" width="62%"></p></td>
</tr>
<tr>
<td width="50%" valign="top"><b>En el notch del MacBook.</b> Agentes trabajando, preguntas y permisos esperan en la isla, a un clic de una respuesta.<br><br><img src="docs/assets/readme/notch.webp" alt="La isla del notch: agentes trabajando, preguntas pendientes, un permiso y una ejecución terminada" width="100%"></td>
<td width="50%" valign="top"><b>Apps nativas para el móvil.</b> Cada host, chat y pregunta en tu bolsillo, respondidos con un toque.<br><br><img src="docs/assets/readme/phones.webp" alt="Sikemux en iPhone: el equipo, un dispositivo, un chat y una página" width="100%"></td>
</tr>
</table>

## Instalación

**macOS** (Apple Silicon, macOS 11+): descarga el `.dmg` desde [Releases](https://github.com/nodelike/sikemux/releases/latest), o

```bash
brew install --cask nodelike/tap/sikemux
```

**Windows** (10 22H2+, x64 y arm64): el `-setup.exe` desde [Releases](https://github.com/nodelike/sikemux/releases/latest), o [Scoop](https://scoop.sh):

```powershell
scoop bucket add sikemux https://github.com/nodelike/scoop-bucket
scoop install sikemux/sikemux
```

El instalador aún no está firmado, así que SmartScreen puede mostrar una advertencia: elige **Más información** y luego **Ejecutar de todas formas**.

**Linux** (x86_64 y arm64): el script elige el `.deb`, el paquete de Arch o la AppImage, todos también en [Releases](https://github.com/nodelike/sikemux/releases/latest).

```bash
curl -fsSL https://sikemux.com/install | sh
```

La misma línea instala en un Mac. En un servidor sin pantalla, instala solo el núcleo con `sh -s -- --host`.

**Móvil**: [iPhone en el App Store](https://apps.apple.com/app/sikemux/id6819588876). Android está en pruebas en Google Play y aún no es público.

## Por qué se siente rápido

- **Nativo, no un navegador en una caja.** Rust dibujado en la GPU, unos 30 MB de descarga, sin Electron y sin Chromium incluido.
- **Nada se detiene al salir.** Terminales, agentes y procesos siguen corriendo en el núcleo y vuelven donde los dejaste.
- **Cualquier máquina.** Ejecuta chats y terminales en cualquier host de tu cuenta. Convierte un host SSH en uno con un clic.

## Qué más trae

- **Agentes que ven tu trabajo.** `@` un agente, `#` un issue, `!` un PR, `+` un archivo, `&` algo del stash, o pasa una selección de la terminal o un log. Dale a un chat su propio worktree.
- **Tus herramientas, ya conectadas.** GitHub, GitLab, Jira, Linear, Slack, Vercel, AWS, tus bases de datos. Inicia sesión una vez; todos los agentes pueden usarlas.
- **Un navegador en cada escritorio.** Cada agente abre, prueba y muestra páginas en sus propias pestañas.
- **Rellena formularios sin compartir secretos.** El Vault guarda inicios de sesión, claves de API, códigos 2FA, tarjetas y documentos cifrados en tu host y los rellena en las páginas sin que el agente los vea. Por ahora, en las builds nightly.
- **Un editor de verdad alrededor.** Editor de código, terminales, Git y búsqueda, con más de 450 temas.

## ¿Es gratis?

Sí. Sikemux es gratuito y con licencia MIT, y no necesita cuenta en tu propio ordenador. Usa las suscripciones de Claude Code, Codex y otras que ya pagas, o modelos gratuitos si no tienes ninguna. No revendemos modelos ni nos quedamos con una comisión.

**¿Cómo se mantiene?** Hoy no hay nada a la venta. Sikemux lo hacen personas que lo usan todo el día. Si más adelante cobramos, será por cosas que nos cuesta dinero mantener, como una máquina que alojamos para tus agentes, la sincronización entre tus ordenadores y funciones para equipos. La app que descargas sigue siendo gratuita y MIT, y la licencia significa que nadie puede quitártelo, ni siquiera nosotros.

## Compilar desde el código fuente

Requiere [Rust](https://www.rust-lang.org/tools/install), Node.js 22+ y [pnpm](https://pnpm.io/).

```bash
git clone git@github.com:nodelike/sikemux.git && cd sikemux
pnpm install
make dev     # Sikemux Dev, beside the installed app
```

Consulta [CONTRIBUTING.md](CONTRIBUTING.md) para la estructura y las comprobaciones.

## Licencia

[MIT](LICENSE) © nodelike. "Sikemux" y su logotipo son marcas comerciales de nodelike.
