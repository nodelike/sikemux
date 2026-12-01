<div align="center">

<picture>
  <source media="(prefers-color-scheme: dark)" srcset="brand/wordmark/lockup-white.svg">
  <img alt="Sikemux" src="brand/wordmark/lockup-black.svg" width="240">
</picture>

### すべてのプロジェクトと AI コーディングエージェントを、ひとつの高速なワークスペースで。

**Claude Code、Codex、Antigravity などを並べて実行 — 自分のサブスクリプションそのままに、内蔵ブラウザ、MacBook のノッチアイランド、ネイティブのスマホアプリを備えています。**

[![Latest release](https://img.shields.io/github/v/release/nodelike/sikemux?display_name=tag&color=a277ff)](https://github.com/nodelike/sikemux/releases/latest)
[![License: MIT](https://img.shields.io/badge/license-MIT-a277ff)](LICENSE)
[![Platforms](<https://img.shields.io/badge/platforms-macOS%20%C2%B7%20Windows%20%C2%B7%20Linux%20%C2%B7%20iOS%20%C2%B7%20Android%20(beta)-6c4ec4>)](#インストール)
[![Native Rust, about 30 MB](https://img.shields.io/badge/native%20Rust-~30%20MB-d97757?logo=rust&logoColor=white)](#速さの理由)
[![Discord](https://img.shields.io/badge/Discord-join-5865F2?logo=discord&logoColor=white)](https://discord.gg/UKfmHpF9kX)

**[ダウンロード](#インストール)** · **[ドキュメント →](https://docs.sikemux.com)** · **[sikemux.com](https://sikemux.com/?utm_source=github&utm_medium=readme)**

<sub>[English](README.md) · [简体中文](README.zh-CN.md) · 日本語 · [한국어](README.ko.md) · [Español](README.es.md) · [Português](README.pt-BR.md) · [Français](README.fr.md) · [Türkçe](README.tr.md) · [Русский](README.ru.md)</sub>

<img src="docs/assets/readme/hero.webp" alt="中央に GPU シマティクスの新規チャット画面と入力欄、左にマルチホストのプロジェクト・ホスト欄、右に並行エージェントを指揮する @Chief とリアルタイム枠バーを配した Sikemux の Rust ネイティブワークベンチ" width="100%">

</div>

## 契約中のエージェントをすべて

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

<p align="center">それぞれが専用のネイティブドライバーで動き、既存のプランでサインインします。OpenCode なら、対応するすべてのプロバイダーのモデルを無料のものも含めて使えます。そのほかの ACP（Agent Client Protocol）エージェントも手動で追加できます。</p>

## 主な機能

<table>
<tr>
<td width="44%" valign="middle">
<h3>Chief と並行 Worktree</h3>
<p><code>@Chief</code> にゴールを伝えると、専用の git worktree とポートを持つ Claude・Codex・Gemini ワーカーに作業を振り分けます。ライブツリーで全ブランチと状態を見渡し、どのワーカーのチャットにもすぐ入れます。</p>
<p><a href="https://docs.sikemux.com/agents/chats#chief">ドキュメント →</a></p>
</td>
<td width="56%" valign="middle">
<a href="https://docs.sikemux.com/agents/chats#chief"><img src="docs/assets/readme/fleet.webp" alt="ライブエージェントツリーの横で、独立した git worktree 上の Claude・Codex・Gemini ワーカーに決済修正を振り分ける @Chief" width="100%"></a>
</td>
</tr>
<tr>
<td width="44%" valign="middle">
<h3>チャット UI と生ターミナルを切り替え</h3>
<p>どの Claude Code や Codex のセッションも、Sikemux の見やすいチャット UI とエージェント本来のターミナル TUI をワンクリックで往復できます。入力中の下書きも会話履歴もそのまま引き継がれます。</p>
<p><a href="https://docs.sikemux.com/agents/chats#gui-and-tui">ドキュメント →</a></p>
</td>
<td width="56%" valign="middle">
<a href="https://docs.sikemux.com/agents/chats#gui-and-tui"><img src="docs/assets/readme/tui.webp" alt="Sikemux の GUI チャットモードと生の Claude Code ターミナル TUI モードの両方で表示した同一の @Wren セッション" width="100%"></a>
</td>
</tr>
<tr>
<td width="44%" valign="middle">
<h3>エージェント間でチャットを引き継ぐ</h3>
<p>修正の途中で上限に当たったときや、別モデルの視点がほしいときに。進行中の会話をコンテキストごと Claude から Gemini、Codex、OpenCode へ、同じスレッドのまま引き継げます。</p>
<p><a href="https://docs.sikemux.com/agents/chats#handing-a-chat-to-another-agent">ドキュメント →</a></p>
</td>
<td width="56%" valign="middle">
<a href="https://docs.sikemux.com/agents/chats#handing-a-chat-to-another-agent"><img src="docs/assets/readme/handoff.webp" alt="claude-opus-5-5 から Gemini 4 Neon への Context handoff 区切り線と、プロパティテストを続行するライブスレッド" width="100%"></a>
</td>
</tr>
<tr>
<td width="44%" valign="middle">
<h3>全アカウントとライブ上限</h3>
<p>追加した個人・仕事・チームのすべてのアカウント（Claude、Codex、Antigravity など）のセッション使用量と週間クォータをリアルタイムに表示。上限に当たる前に作業を移せます。</p>
<p><a href="https://docs.sikemux.com/agents/accounts#limits">上限モニター</a> · <a href="https://docs.sikemux.com/agents/supported">対応エージェント →</a></p>
</td>
<td width="56%" valign="middle">
<a href="https://docs.sikemux.com/agents/accounts#limits"><img src="docs/assets/readme/limits.webp" alt="個人・仕事・チームの Claude アカウント、Codex Pro、Antigravity にまたがるセッションおよび週間クォータバー" width="100%"></a>
</td>
</tr>
<tr>
<td width="44%" valign="middle">
<h3>内蔵ブラウザとプロファイル</h3>
<p>各エージェントのチャットのすぐ横にネイティブ WebKit ブラウザを用意。Work・Personal・QA ごとにサインイン済みプロファイルを分けられ、エージェントはタブを並行操作してコンソールやネットワークログを読めるため、再ログイン不要です。</p>
<p><a href="https://docs.sikemux.com/browser/desk-tabs#browser-profiles">ブラウザプロファイル</a> · <a href="https://docs.sikemux.com/browser/agents-and-pages">ドキュメント →</a></p>
</td>
<td width="56%" valign="middle">
<a href="https://docs.sikemux.com/browser/desk-tabs#browser-profiles"><img src="docs/assets/readme/browser.webp" alt="@Wren チャットの横にある内蔵 WebKit ブラウザで、Default・Work・Personal・Staging QA のプロファイル切替メニューを開いた画面" width="100%"></a>
</td>
</tr>
<tr>
<td width="44%" valign="middle">
<h3>MacBook ノッチアイランド</h3>
<p>作業中のエージェント、承認待ちや質問、ワンクリックの権限許可が MacBook のノッチに常駐。別のアプリを使っていても、集中を切らさずにコマンドを許可したり返答したりできます。</p>
<p><a href="https://docs.sikemux.com/agents/chats#when-the-agent-asks-you-something">ドキュメント →</a></p>
</td>
<td width="56%" valign="middle">
<a href="https://docs.sikemux.com/agents/chats#when-the-agent-asks-you-something"><img src="docs/assets/readme/notch.webp" alt="macOS メニューバー上の MacBook ノッチアイランドアニメーション：@Otter の権限確認、コンパクトなライブ状態、完了通知" width="100%"></a>
</td>
</tr>
<tr>
<td width="44%" valign="middle">
<h3>コネクタと本番承認ゲート</h3>
<p>GitHub、Linear、Slack、AWS、Cloudflare、Jira、Vercel、Bitbucket、SigNoz、Rundeck、そしてあなたのデータベースをネイティブ統合。自分のサインインのまま使え、本番への書き込みには承認ゲートを挟めます。</p>
<p><a href="https://docs.sikemux.com/agents/connectors">コネクタ</a> · <a href="https://docs.sikemux.com/agents/playbook#places">本番ゲート →</a></p>
</td>
<td width="56%" valign="middle">
<a href="https://docs.sikemux.com/agents/connectors"><img src="docs/assets/readme/connectors.webp" alt="接続済みの Cloudflare・Database・GitHub・Jira・Linear・Slack 統合と、ライブの本番デプロイ承認ゲート" width="100%"></a>
</td>
</tr>
<tr>
<td width="44%" valign="middle">
<h3>暗号化 Vault（ブラインド自動入力）</h3>
<p>ログイン情報、2FA コード、API キー、カード、1Password の <code>op://</code> 参照を AES-256-GCM でローカル暗号化保存。承認ゲートを通過するとホストがフォームへ直接入力するため、エージェントに生の秘密情報は一切渡りません。<em>（Nightly ビルド限定）</em></p>
<p><a href="https://docs.sikemux.com/browser/agents-and-pages#the-vault">Vault</a> · <a href="https://docs.sikemux.com/agents/secrets">1Password →</a></p>
</td>
<td width="56%" valign="middle">
<a href="https://docs.sikemux.com/browser/agents-and-pages#the-vault"><img src="docs/assets/readme/vault.webp" alt="ゼロ露出ブラインド入力のために 1Password 参照、封印済み AWS デプロイキー、マスク済み Stripe ログインを保管する暗号化 Vault" width="100%"></a>
</td>
</tr>
<tr>
<td width="44%" valign="middle">
<h3>インタラクティブなアーティファクト</h3>
<p>エージェントがライブ HTML ダッシュボード、レイテンシチャート、構成図、UI モックアップをタブ内に直接生成。チャットの横で実データを確認し、大事なものをピン留めしたりリンクで共有したりできます。</p>
<p><a href="https://docs.sikemux.com/browser/agents-and-pages#artifacts">ドキュメント →</a></p>
</td>
<td width="56%" valign="middle">
<a href="https://docs.sikemux.com/browser/agents-and-pages#artifacts"><img src="docs/assets/readme/artifacts.webp" alt="@Wren チャットの横のタブで開いたインタラクティブな Checkout p95 レイテンシ SigNoz ダッシュボード" width="100%"></a>
</td>
</tr>
<tr>
<td width="44%" valign="middle">
<h3>ネイティブスマホアプリとマルチホスト</h3>
<p>Mac、Linux サーバー、SSH ホストをひとつのワークスペースに連携。エージェントが承認を求めるとネイティブの iPhone・Android アプリに通知が届き、ポケットからタップして承認・開発を続けられます。</p>
<p><a href="https://apps.apple.com/app/sikemux/id6819588876">iOS App Store</a> · <a href="https://docs.sikemux.com/getting-started/phone">スマホアプリ</a> · <a href="https://docs.sikemux.com/getting-started/hosts">ホスト →</a></p>
</td>
<td width="56%" valign="middle">
<a href="https://docs.sikemux.com/getting-started/phone"><img src="docs/assets/readme/phones.webp" alt="Mac と Linux ホストを連携したマルチホストデスクトップの上に、MacBook Pro の保留中 Asks を表示するネイティブ iPhone アプリ" width="100%"></a>
</td>
</tr>
</table>

## インストール

**macOS**（Apple Silicon、macOS 11 以降）：[Releases](https://github.com/nodelike/sikemux/releases/latest) から `.dmg` をダウンロードするか、次のコマンドで入れます。

```bash
brew install --cask nodelike/tap/sikemux
```

**Windows**（10 22H2 以降、x64 と arm64）：[Releases](https://github.com/nodelike/sikemux/releases/latest) の `-setup.exe`、または [Scoop](https://scoop.sh) で入れます。

```powershell
scoop bucket add sikemux https://github.com/nodelike/scoop-bucket
scoop install sikemux/sikemux
```

インストーラーはまだコード署名されていないため、SmartScreen が警告を出すことがあります。**詳細情報** を選び、**実行** を押してください。

**Linux**（x86_64 と arm64）：スクリプトが `.deb`、Arch のパッケージ、AppImage から合うものを選びます。どれも [Releases](https://github.com/nodelike/sikemux/releases/latest) にもあります。

```bash
curl -fsSL https://sikemux.com/install | sh
```

同じコマンドで Mac にも入れられます。画面のないサーバーには、`sh -s -- --host` でコアだけを入れられます。

**スマホ**：[App Store の iPhone 版](https://apps.apple.com/app/sikemux/id6819588876)。Android 版は Google Play でテスト中（beta）で、まだ公開されていません。

## 速さの理由

- **ネイティブ Rust 製、ブラウザの詰め合わせではない。** GPUI による GPU 描画で、ダウンロードは約 30 MB。Electron も同梱 Chromium もなく、数十体のエージェントが同時にストリーミングしても軽快です。
- **閉じても何も止まらない。** ターミナル、エージェント、開発プロセスはバックグラウンドのコアで動き続け、戻ってきたときには元の場所にあります。
- **まわりには本物のワークベンチ。** ネイティブコードエディタ、ターミナル、Git diff、プロジェクト検索、`@` エージェント / `#` issue / `!` PR / `+` ファイルのメンション、そして 450 種類以上のテーマをひとつのウィンドウに収めています。

## 無料ですか？

はい。Sikemux は無料で MIT ライセンスです。自分のパソコンで使うだけならアカウントも要りません。すでに支払っている Claude Code、Codex、Antigravity などのサブスクリプションをそのまま使い、何も契約していなければ無料のモデルも使えます。私たちはモデルを再販せず、手数料も取りません。

**どうやって続けていくの？** 今のところ売っているものはありません。Sikemux は、毎日一日中これを使っている人たちが作っています。将来お金をいただくとしたら、私たちに運用コストがかかるもの、たとえばエージェント用にこちらでホストするマシン、パソコン間の同期、チーム向けの機能です。ダウンロードするアプリは無料で MIT のままで、ライセンスがある以上、誰にも（私たち自身にも）それを取り消すことはできません。

## ソースからビルド

[Rust](https://www.rust-lang.org/tools/install)、Node.js 22 以降、[pnpm](https://pnpm.io/) が必要です。

```bash
git clone git@github.com:nodelike/sikemux.git && cd sikemux
pnpm install
make dev     # Sikemux Dev, beside the installed app
```

構成とチェックの方法は [CONTRIBUTING.md](CONTRIBUTING.md) を見てください。

## ライセンス

[MIT](LICENSE) © nodelike。「Sikemux」の名称とロゴは nodelike の商標です。
