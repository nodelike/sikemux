<div align="center">

<picture>
  <source media="(prefers-color-scheme: dark)" srcset="brand/wordmark/lockup-white.svg">
  <img alt="Sikemux" src="brand/wordmark/lockup-black.svg" width="240">
</picture>

### Tüm projeleriniz ve yapay zeka kodlama ajanlarınız için tek, hızlı bir çalışma alanı.

**Claude Code, Codex, Antigravity ve daha fazlasını yan yana çalıştırın — kendi aboneliklerinizle, yerleşik tarayıcı, MacBook çentik adası ve yerel telefon uygulamalarıyla.**

[![Latest release](https://img.shields.io/github/v/release/nodelike/sikemux?display_name=tag&color=a277ff)](https://github.com/nodelike/sikemux/releases/latest)
[![License: MIT](https://img.shields.io/badge/license-MIT-a277ff)](LICENSE)
[![Platforms](<https://img.shields.io/badge/platforms-macOS%20%C2%B7%20Windows%20%C2%B7%20Linux%20%C2%B7%20iOS%20%C2%B7%20Android%20(beta)-6c4ec4>)](#kurulum)
[![Native Rust, about 30 MB](https://img.shields.io/badge/native%20Rust-~30%20MB-d97757?logo=rust&logoColor=white)](#neden-bu-kadar-hızlı-hissettiriyor)
[![Discord](https://img.shields.io/badge/Discord-join-5865F2?logo=discord&logoColor=white)](https://discord.gg/UKfmHpF9kX)

**[İndir](#kurulum)** · **[Belgeler →](https://docs.sikemux.com)** · **[sikemux.com](https://sikemux.com/?utm_source=github&utm_medium=readme)**

<sub>[English](README.md) · [简体中文](README.zh-CN.md) · [日本語](README.ja.md) · [한국어](README.ko.md) · [Español](README.es.md) · [Português](README.pt-BR.md) · [Français](README.fr.md) · Türkçe · [Русский](README.ru.md)</sub>

<img src="docs/assets/readme/hero.webp" alt="Ortada GPU simatik Yeni Sohbet tuvali ve yazma alanı, solda çoklu sunucu projeleri ve sağda canlı kota çubuklarıyla paralel ajanları yöneten @Chief ile Sikemux yerel Rust çalışma alanı" width="100%">

</div>

## Zaten ödediğiniz her ajan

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

<p align="center">Her biri kendi yerel sürücüsüyle ve mevcut planınızla çalışır. OpenCode, desteklediği tüm sağlayıcıları ücretsiz modeller dâhil getirir; başka herhangi bir ACP (Agent Client Protocol) ajanını da elle ekleyebilirsiniz.</p>

## Özellikler

<table>
<tr>
<td width="44%" valign="middle">
<h3>Chief ve Paralel Worktree'ler</h3>
<p><code>@Chief</code>'e bir hedef verin; işi kendi portlarına sahip izole git worktree'lerindeki Claude, Codex ve Gemini çalışanlarına bölsün. Her dalı ve durumu canlı kenar ağacından izleyin veya istediğiniz çalışanın sohbetine atlayın.</p>
<p><a href="https://docs.sikemux.com/agents/chats#chief">Belgeler →</a></p>
</td>
<td width="56%" valign="middle">
<a href="https://docs.sikemux.com/agents/chats#chief"><img src="docs/assets/readme/fleet.webp" alt="Canlı ajan ağacı yanında izole git worktree'lerindeki Claude, Codex ve Gemini çalışanlarına ödeme düzeltmelerini dağıtan @Chief" width="100%"></a>
</td>
</tr>
<tr>
<td width="44%" valign="middle">
<h3>Sohbet Arayüzü veya Ham Terminal</h3>
<p>Herhangi bir Claude Code veya Codex oturumunu tek tıkla Sikemux'un sade sohbet arayüzü ile ajanın kendi yerel terminal TUI'si arasında değiştirin — gönderilmemiş taslağınız ve tüm sohbet geçmişi sizinle gelir.</p>
<p><a href="https://docs.sikemux.com/agents/chats#gui-and-tui">Belgeler →</a></p>
</td>
<td width="56%" valign="middle">
<a href="https://docs.sikemux.com/agents/chats#gui-and-tui"><img src="docs/assets/readme/tui.webp" alt="Aynı @Wren oturumunun hem Sikemux GUI sohbet modunda hem de ham Claude Code terminal TUI modunda görünümü" width="100%"></a>
</td>
</tr>
<tr>
<td width="44%" valign="middle">
<h3>Ajanlar Arası Devir</h3>
<p>Düzeltmenin ortasında limite mi takıldınız ya da başka bir modelin görüşünü mü istiyorsunuz? Aktif bir sohbeti Claude'dan Gemini, Codex veya OpenCode'a tüm bağlamıyla aynı başlık içinde devredin.</p>
<p><a href="https://docs.sikemux.com/agents/chats#handing-a-chat-to-another-agent">Belgeler →</a></p>
</td>
<td width="56%" valign="middle">
<a href="https://docs.sikemux.com/agents/chats#handing-a-chat-to-another-agent"><img src="docs/assets/readme/handoff.webp" alt="claude-opus-5-5'ten Gemini 4 Neon'a Context handoff ayırıcısını ve özellik testleriyle devam eden canlı sohbeti gösteren ekran" width="100%"></a>
</td>
</tr>
<tr>
<td width="44%" valign="middle">
<h3>Tüm Hesaplar ve Canlı Limitler</h3>
<p>Eklediğiniz tüm Kişisel, İş ve Ekip hesaplarında — Claude, Codex, Antigravity ve daha fazlası — oturum ve haftalık kota çubuklarını canlı izleyin; duvara çarpmadan işi kaydırın.</p>
<p><a href="https://docs.sikemux.com/agents/accounts#limits">Limitler</a> · <a href="https://docs.sikemux.com/agents/supported">Desteklenen Ajanlar →</a></p>
</td>
<td width="56%" valign="middle">
<a href="https://docs.sikemux.com/agents/accounts#limits"><img src="docs/assets/readme/limits.webp" alt="Personal, Work ve Team Claude hesapları, Codex Pro ve Antigravity için canlı oturum ve haftalık kota çubukları" width="100%"></a>
</td>
</tr>
<tr>
<td width="44%" valign="middle">
<h3>Yerleşik Tarayıcı ve Profiller</h3>
<p>Her ajanın sohbetinin hemen yanında, İş, Kişisel ve QA için ayrı oturum açılmış profillere sahip yerel bir WebKit tarayıcısı bulunur. Ajanlar sekmeleri paralel yönetir, konsol ve ağ günlüklerini okur, yeniden giriş istemez.</p>
<p><a href="https://docs.sikemux.com/browser/desk-tabs#browser-profiles">Tarayıcı Profilleri</a> · <a href="https://docs.sikemux.com/browser/agents-and-pages">Belgeler →</a></p>
</td>
<td width="56%" valign="middle">
<a href="https://docs.sikemux.com/browser/desk-tabs#browser-profiles"><img src="docs/assets/readme/browser.webp" alt="@Wren sohbeti yanında Default, Work, Personal ve Staging QA seçeneklerini gösteren profil değiştiricili canlı WebKit tarayıcısı" width="100%"></a>
</td>
</tr>
<tr>
<td width="44%" valign="middle">
<h3>MacBook Çentik Adası</h3>
<p>Canlı ajan etkinliği, bekleyen onaylar ve sorular ile tek tık izinler doğrudan MacBook çentiğinizde durur — akışınızı bozmadan herhangi bir uygulamadan komut onaylayın veya soruyu yanıtlayın.</p>
<p><a href="https://docs.sikemux.com/agents/chats#when-the-agent-asks-you-something">Belgeler →</a></p>
</td>
<td width="56%" valign="middle">
<a href="https://docs.sikemux.com/agents/chats#when-the-agent-asks-you-something"><img src="docs/assets/readme/notch.webp" alt="macOS menü çubuğunda @Otter izin onayını, kompakt canlı durumu ve tamamlandı bildirimini gösteren animasyonlu MacBook çentik adası" width="100%"></a>
</td>
</tr>
<tr>
<td width="44%" valign="middle">
<h3>Bağlayıcılar ve Üretim Onay Kapıları</h3>
<p>GitHub, Linear, Slack, AWS, Cloudflare, Jira, Vercel, Bitbucket, SigNoz, Rundeck ve veritabanlarınız için yerel araçlar — kendi oturumunuzla, üretim yazma işlemlerinde onay kapılarıyla.</p>
<p><a href="https://docs.sikemux.com/agents/connectors">Bağlayıcılar</a> · <a href="https://docs.sikemux.com/agents/playbook#places">Üretim Kapıları →</a></p>
</td>
<td width="56%" valign="middle">
<a href="https://docs.sikemux.com/agents/connectors"><img src="docs/assets/readme/connectors.webp" alt="Bağlı Cloudflare, Database, GitHub, Jira, Linear ve Slack entegrasyonları ile canlı üretim dağıtım onay kapısı" width="100%"></a>
</td>
</tr>
<tr>
<td width="44%" valign="middle">
<h3>Şifreli Vault (Kör Doldurma)</h3>
<p>Giriş bilgilerini, 2FA kodlarını, API anahtarlarını, kartları ve 1Password <code>op://</code> referanslarını AES-256-GCM ile yerel olarak şifreli saklayın. Ajanlar onay kapınızdan geçerek ham sırları hiç görmeden web formlarını doldurur. <em>(Nightly sürümleri)</em></p>
<p><a href="https://docs.sikemux.com/browser/agents-and-pages#the-vault">Vault</a> · <a href="https://docs.sikemux.com/agents/secrets">1Password →</a></p>
</td>
<td width="56%" valign="middle">
<a href="https://docs.sikemux.com/browser/agents-and-pages#the-vault"><img src="docs/assets/readme/vault.webp" alt="Sıfır ifşalı kör otomatik doldurma için 1Password referansları, mühürlü AWS anahtarları ve maskelenmiş Stripe girişleri saklayan şifreli Vault" width="100%"></a>
</td>
</tr>
<tr>
<td width="44%" valign="middle">
<h3>Etkileşimli Artefaktlar</h3>
<p>Ajanlar doğrudan bir sekmede canlı HTML panoları, gecikme grafikleri, mimari diyagramlar ve UI taslakları oluşturur — sohbetin yanında gerçek verileri inceleyin, önemlileri sabitleyin veya bağlantıyla paylaşın.</p>
<p><a href="https://docs.sikemux.com/browser/agents-and-pages#artifacts">Belgeler →</a></p>
</td>
<td width="56%" valign="middle">
<a href="https://docs.sikemux.com/browser/agents-and-pages#artifacts"><img src="docs/assets/readme/artifacts.webp" alt="@Wren sohbeti yanındaki sekmede açılan etkileşimli Checkout p95 latency SigNoz panosu" width="100%"></a>
</td>
</tr>
<tr>
<td width="44%" valign="middle">
<h3>Yerel Telefon Uygulamaları ve Çoklu Makine</h3>
<p>Mac'inizi, Linux sunucularınızı ve SSH makinelerinizi tek çalışma alanında birleştirin. Bir ajan onayınıza ihtiyaç duyduğunda yerel iPhone ve Android uygulamalarından bildirim alın, onay verin ve cebinizden teslimata devam edin.</p>
<p><a href="https://apps.apple.com/app/sikemux/id6819588876">iOS App Store</a> · <a href="https://docs.sikemux.com/getting-started/phone">Telefon</a> · <a href="https://docs.sikemux.com/getting-started/hosts">Makineler →</a></p>
</td>
<td width="56%" valign="middle">
<a href="https://docs.sikemux.com/getting-started/phone"><img src="docs/assets/readme/phones.webp" alt="Bağlı Mac ve Linux makineleri içeren çoklu masaüstü alanı üzerinde MacBook Pro bekleyen Asks listesini gösteren yerel iPhone uygulaması" width="100%"></a>
</td>
</tr>
</table>

## Kurulum

**macOS** (Apple Silicon, macOS 11+): `.dmg` dosyasını [Releases](https://github.com/nodelike/sikemux/releases/latest) sayfasından indirin veya

```bash
brew install --cask nodelike/tap/sikemux
```

**Windows** (10 22H2+, x64 ve arm64): [Releases](https://github.com/nodelike/sikemux/releases/latest) sayfasındaki `-setup.exe` veya [Scoop](https://scoop.sh):

```powershell
scoop bucket add sikemux https://github.com/nodelike/scoop-bucket
scoop install sikemux/sikemux
```

Yükleyici henüz kod imzalı değil, bu yüzden SmartScreen uyarı verebilir: **Ek bilgi**'yi, ardından **Yine de çalıştır**'ı seçin.

**Linux** (x86_64 ve arm64): betik `.deb`, Arch paketi veya AppImage arasından seçim yapar; hepsi [Releases](https://github.com/nodelike/sikemux/releases/latest) sayfasında da var.

```bash
curl -fsSL https://sikemux.com/install | sh
```

Aynı satır Mac'e de kurar. Başsız (headless) bir sunucuda `sh -s -- --host` ile yalnızca çekirdeği kurun.

**Telefon**: [App Store'da iPhone](https://apps.apple.com/app/sikemux/id6819588876). Android, Google Play'de test aşamasında (beta) ve henüz herkese açık değil.

## Neden bu kadar hızlı hissettiriyor

- **Kutuya konmuş bir tarayıcı değil, yerel Rust.** GPUI ile GPU üzerinde çizilir, indirme yaklaşık 30 MB — Electron yok, paketlenmiş Chromium yok, onlarca ajan aynı anda akış yaparken bile tepkisel kalır.
- **Siz çıktığınızda hiçbir şey durmaz.** Terminaller, ajanlar ve geliştirme süreçleri arka plan çekirdeğinde çalışmaya devam eder ve tam bıraktığınız yerden geri gelir.
- **Etrafında gerçek bir çalışma tezgâhı.** Yerel kod düzenleyici, terminaller, Git fark görünümü, proje araması, `@` ajan / `#` issue / `!` PR / `+` dosya bahsetmeleri ve 450'den fazla tema — pencereden hiç çıkmadan.

## Ücretsiz mi?

Evet. Sikemux ücretsiz ve MIT lisanslıdır; kendi bilgisayarınızda herhangi bir hesap gerektirmez. Hâlihazırda ödediğiniz Claude Code, Codex, Antigravity ve diğer abonelikleri veya hiç aboneliğiniz yoksa ücretsiz modelleri çalıştırır. Modelleri yeniden satmıyoruz veya komisyon almıyoruz.

**Nasıl ayakta kalıyor?** Bugün satılık hiçbir şey yok. Sikemux, onu tüm gün kullanan kişiler tarafından geliştiriliyor. Daha sonra ücretlendirme yaparsak bu, ajanlarınız için barındırdığımız makineler, bilgisayarlarınız arasında senkronizasyon ve ekip özellikleri gibi bize çalıştırma maliyeti çıkaran şeyler için olacaktır. İndirdiğiniz uygulama ücretsiz ve MIT lisanslı kalır; lisans, biz dâhil hiç kimsenin bunu geri alamayacağı anlamına gelir.

## Kaynaktan derleme

[Rust](https://www.rust-lang.org/tools/install), Node.js 22+ ve [pnpm](https://pnpm.io/) gerektirir.

```bash
git clone git@github.com:nodelike/sikemux.git && cd sikemux
pnpm install
make dev     # Sikemux Dev, beside the installed app
```

Dizin yapısı ve kontroller için [CONTRIBUTING.md](CONTRIBUTING.md) dosyasına bakın.

## Lisans

[MIT](LICENSE) © nodelike. "Sikemux" ve logosu nodelike'ın ticari markalarıdır.
