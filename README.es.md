<div align="center">

<picture>
  <source media="(prefers-color-scheme: dark)" srcset="brand/wordmark/lockup-white.svg">
  <img alt="Sikemux" src="brand/wordmark/lockup-black.svg" width="240">
</picture>

### Un único espacio de trabajo rápido para todos tus proyectos y agentes de programación con IA.

**Ejecuta Claude Code, Codex, Antigravity y más lado a lado — usando tus propias suscripciones, con navegador integrado, isla en el notch del MacBook y apps nativas para el móvil.**

[![Latest release](https://img.shields.io/github/v/release/nodelike/sikemux?display_name=tag&color=a277ff)](https://github.com/nodelike/sikemux/releases/latest)
[![License: MIT](https://img.shields.io/badge/license-MIT-a277ff)](LICENSE)
[![Platforms](<https://img.shields.io/badge/platforms-macOS%20%C2%B7%20Windows%20%C2%B7%20Linux%20%C2%B7%20iOS%20%C2%B7%20Android%20(beta)-6c4ec4>)](#instalación)
[![Native Rust, about 30 MB](https://img.shields.io/badge/native%20Rust-~30%20MB-d97757?logo=rust&logoColor=white)](#por-qué-se-siente-rápido)
[![Discord](https://img.shields.io/badge/Discord-join-5865F2?logo=discord&logoColor=white)](https://discord.gg/UKfmHpF9kX)

**[Descargar](#instalación)** · **[Docs →](https://docs.sikemux.com)** · **[sikemux.com](https://sikemux.com/?utm_source=github&utm_medium=readme)**

<sub>[English](README.md) · [简体中文](README.zh-CN.md) · [日本語](README.ja.md) · [한국어](README.ko.md) · Español · [Português](README.pt-BR.md) · [Français](README.fr.md) · [Türkçe](README.tr.md) · [Русский](README.ru.md)</sub>

<img src="docs/assets/readme/hero.webp" alt="Entorno nativo en Rust de Sikemux con el lienzo GPU de bienvenida y compositor en el centro, proyectos y hosts en el panel izquierdo, y @Chief coordinando agentes en paralelo con barras de cuota en el derecho" width="100%">

</div>

## Todos los agentes que ya pagas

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

<p align="center">Cada uno corre con su propio driver nativo usando tu plan actual. OpenCode trae todos los proveedores que admite, incluidos modelos gratuitos, y cualquier otro agente ACP (Agent Client Protocol) puede añadirse a mano.</p>

## Funciones

<table>
<tr>
<td width="44%" valign="middle">
<h3>Chief y worktrees en paralelo</h3>
<p>Dale un objetivo a <code>@Chief</code> y deja que reparta el trabajo entre workers de Claude, Codex y Gemini en git worktrees aislados con sus propios puertos. Sigue cada rama y estado en un árbol en vivo o entra al chat de cualquier worker.</p>
<p><a href="https://docs.sikemux.com/agents/chats#chief">Docs →</a></p>
</td>
<td width="56%" valign="middle">
<a href="https://docs.sikemux.com/agents/chats#chief"><img src="docs/assets/readme/fleet.webp" alt="@Chief repartiendo correcciones de checkout entre workers de Claude, Codex y Gemini en git worktrees aislados junto al árbol de agentes en vivo" width="100%"></a>
</td>
</tr>
<tr>
<td width="44%" valign="middle">
<h3>Interfaz de chat o terminal nativo</h3>
<p>Alterna cualquier sesión de Claude Code o Codex entre la interfaz limpia de Sikemux y la TUI nativa del agente en un clic: tu borrador sin enviar y toda la conversación viajan contigo.</p>
<p><a href="https://docs.sikemux.com/agents/chats#gui-and-tui">Docs →</a></p>
</td>
<td width="56%" valign="middle">
<a href="https://docs.sikemux.com/agents/chats#gui-and-tui"><img src="docs/assets/readme/tui.webp" alt="La misma sesión de @Wren mostrada tanto en modo chat GUI de Sikemux como en modo terminal TUI nativo de Claude Code" width="100%"></a>
</td>
</tr>
<tr>
<td width="44%" valign="middle">
<h3>Traspasa chats entre agentes</h3>
<p>¿Llegaste al límite a mitad de un arreglo o quieres la opinión de otro modelo? Pasa una conversación activa de Claude a Gemini, Codex u OpenCode con todo el contexto intacto, dentro del mismo hilo.</p>
<p><a href="https://docs.sikemux.com/agents/chats#handing-a-chat-to-another-agent">Docs →</a></p>
</td>
<td width="56%" valign="middle">
<a href="https://docs.sikemux.com/agents/chats#handing-a-chat-to-another-agent"><img src="docs/assets/readme/handoff.webp" alt="Un hilo de chat en vivo mostrando el separador Context handoff de claude-opus-5-5 a Gemini 4 Neon continuando con pruebas de propiedades" width="100%"></a>
</td>
</tr>
<tr>
<td width="44%" valign="middle">
<h3>Todas tus cuentas y límites en vivo</h3>
<p>Controla en tiempo real las barras de cuota por sesión y semanal de cada cuenta Personal, de Trabajo y de Equipo que hayas añadido —Claude, Codex, Antigravity y más— para mover el trabajo antes de chocar con el límite.</p>
<p><a href="https://docs.sikemux.com/agents/accounts#limits">Límites</a> · <a href="https://docs.sikemux.com/agents/supported">Agentes compatibles →</a></p>
</td>
<td width="56%" valign="middle">
<a href="https://docs.sikemux.com/agents/accounts#limits"><img src="docs/assets/readme/limits.webp" alt="Barras en vivo de cuota por sesión y semanal para cuentas Personal, Work y Team de Claude, Codex Pro y Antigravity" width="100%"></a>
</td>
</tr>
<tr>
<td width="44%" valign="middle">
<h3>Navegador integrado y perfiles</h3>
<p>Cada agente tiene un navegador WebKit nativo justo al lado de su chat, con perfiles separados y sesiones iniciadas para Trabajo, Personal y QA. Los agentes controlan pestañas en paralelo, leen consola y red, y nunca te piden volver a iniciar sesión.</p>
<p><a href="https://docs.sikemux.com/browser/desk-tabs#browser-profiles">Perfiles del navegador</a> · <a href="https://docs.sikemux.com/browser/agents-and-pages">Docs →</a></p>
</td>
<td width="56%" valign="middle">
<a href="https://docs.sikemux.com/browser/desk-tabs#browser-profiles"><img src="docs/assets/readme/browser.webp" alt="Navegador WebKit integrado en vivo junto al chat de @Wren con el selector de perfiles mostrando Default, Work, Personal y Staging QA" width="100%"></a>
</td>
</tr>
<tr>
<td width="44%" valign="middle">
<h3>Isla en el notch del MacBook</h3>
<p>La actividad en vivo de los agentes, las aprobaciones y preguntas pendientes y los permisos en un clic viven en el notch de tu MacBook: aprueba un comando o responde desde cualquier app sin perder el foco.</p>
<p><a href="https://docs.sikemux.com/agents/chats#when-the-agent-asks-you-something">Docs →</a></p>
</td>
<td width="56%" valign="middle">
<a href="https://docs.sikemux.com/agents/chats#when-the-agent-asks-you-something"><img src="docs/assets/readme/notch.webp" alt="Isla animada en el notch del MacBook mostrando permiso de @Otter, estado compacto en vivo y aviso de tarea terminada en la barra de menús" width="100%"></a>
</td>
</tr>
<tr>
<td width="44%" valign="middle">
<h3>Conectores y controles de producción</h3>
<p>Herramientas nativas para GitHub, Linear, Slack, AWS, Cloudflare, Jira, Vercel, Bitbucket, SigNoz, Rundeck y tus bases de datos, con tu propio inicio de sesión y puertas de aprobación en escrituras a producción.</p>
<p><a href="https://docs.sikemux.com/agents/connectors">Conectores</a> · <a href="https://docs.sikemux.com/agents/playbook#places">Controles de producción →</a></p>
</td>
<td width="56%" valign="middle">
<a href="https://docs.sikemux.com/agents/connectors"><img src="docs/assets/readme/connectors.webp" alt="Integraciones conectadas de Cloudflare, Database, GitHub, Jira, Linear y Slack junto a una puerta de aprobación de despliegue en producción" width="100%"></a>
</td>
</tr>
<tr>
<td width="44%" valign="middle">
<h3>Vault cifrado (relleno a ciegas)</h3>
<p>Guarda inicios de sesión, códigos 2FA, claves de API, tarjetas y referencias <code>op://</code> de 1Password cifrados localmente con AES-256-GCM. Los agentes rellenan formularios web pasando por tu aprobación sin ver jamás los secretos en claro. <em>(Builds nightly)</em></p>
<p><a href="https://docs.sikemux.com/browser/agents-and-pages#the-vault">El Vault</a> · <a href="https://docs.sikemux.com/agents/secrets">1Password →</a></p>
</td>
<td width="56%" valign="middle">
<a href="https://docs.sikemux.com/browser/agents-and-pages#the-vault"><img src="docs/assets/readme/vault.webp" alt="Vault cifrado con referencias de 1Password, claves selladas de AWS y accesos enmascarados de Stripe para autorrelleno sin exposición" width="100%"></a>
</td>
</tr>
<tr>
<td width="44%" valign="middle">
<h3>Artefactos interactivos</h3>
<p>Los agentes crean paneles HTML en vivo, gráficas de latencia, diagramas de arquitectura y maquetas de interfaz directamente en una pestaña: inspecciona datos reales junto al chat, fija lo importante o comparte un enlace.</p>
<p><a href="https://docs.sikemux.com/browser/agents-and-pages#artifacts">Docs →</a></p>
</td>
<td width="56%" valign="middle">
<a href="https://docs.sikemux.com/browser/agents-and-pages#artifacts"><img src="docs/assets/readme/artifacts.webp" alt="Panel interactivo de latencia p95 de Checkout en SigNoz abierto en una pestaña junto al chat de @Wren" width="100%"></a>
</td>
</tr>
<tr>
<td width="44%" valign="middle">
<h3>Apps móviles nativas y multihost</h3>
<p>Vincula tu Mac, servidores Linux y hosts SSH en un solo espacio de trabajo. Recibe avisos en las apps nativas de iPhone y Android cuando un agente necesite tu aprobación, responde solicitudes y sigue avanzando desde el bolsillo.</p>
<p><a href="https://apps.apple.com/app/sikemux/id6819588876">iOS App Store</a> · <a href="https://docs.sikemux.com/getting-started/phone">Móvil</a> · <a href="https://docs.sikemux.com/getting-started/hosts">Hosts →</a></p>
</td>
<td width="56%" valign="middle">
<a href="https://docs.sikemux.com/getting-started/phone"><img src="docs/assets/readme/phones.webp" alt="App nativa de iPhone mostrando solicitudes pendientes de MacBook Pro sobre un espacio multihost con equipos Mac y Linux enlazados" width="100%"></a>
</td>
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

**Móvil**: [iPhone en el App Store](https://apps.apple.com/app/sikemux/id6819588876). Android está en pruebas en Google Play (beta) y aún no es público.

## Por qué se siente rápido

- **Rust nativo, no un navegador en una caja.** Renderizado en GPU con GPUI, unos 30 MB de descarga: sin Electron, sin Chromium incluido y ágil incluso con decenas de agentes transmitiendo a la vez.
- **Nada se detiene al salir.** Terminales, agentes y procesos de desarrollo siguen corriendo en el núcleo en segundo plano y vuelven justo donde los dejaste.
- **Un entorno completo alrededor.** Editor de código nativo, terminales, diffs de Git, búsqueda en el proyecto, menciones `@` agente / `#` issue / `!` PR / `+` archivo y más de 450 temas, sin salir de la ventana.

## ¿Es gratis?

Sí. Sikemux es gratuito y con licencia MIT, y no necesita cuenta en tu propio ordenador. Usa las suscripciones de Claude Code, Codex, Antigravity y otras que ya pagas, o modelos gratuitos si no tienes ninguna. No revendemos modelos ni nos quedamos con una comisión.

**¿Cómo se mantiene?** Hoy no hay nada a la venta. Sikemux lo hacen personas que lo usan todo el día. Si más adelante cobramos, será por cosas que nos cuesta dinero mantener, como máquinas alojadas para tus agentes, sincronización entre tus ordenadores y funciones para equipos. La app que descargas sigue siendo gratuita y MIT, y la licencia significa que nadie puede quitártelo, ni siquiera nosotros.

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
