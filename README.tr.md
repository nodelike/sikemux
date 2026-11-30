<div align="center">

<picture>
  <source media="(prefers-color-scheme: dark)" srcset="brand/wordmark/lockup-white.svg">
  <img alt="Sikemux" src="brand/wordmark/lockup-black.svg" width="300">
</picture>

### Claude Code, Codex, Antigravity ve tüm ajan ekibiniz için 30 MB'lık yerel bir Rust uygulaması.

**Sıfır Electron. Kendi abonelikleriniz. MacBook çentiğinde bir ada ve yerel telefon uygulamaları.**

*Yazılım fabrikanıza kendiniz sahip olun.*

[![Latest release](https://img.shields.io/github/v/release/nodelike/sikemux?display_name=tag&color=a277ff)](https://github.com/nodelike/sikemux/releases/latest)
[![License: MIT](https://img.shields.io/badge/license-MIT-a277ff)](LICENSE)
[![Platforms](https://img.shields.io/badge/macOS%20·%20Windows%20·%20Linux%20·%20iOS%20·%20Android-16141c)](#kurulum)
[![Native Rust, about 30 MB](https://img.shields.io/badge/native%20Rust-~30%20MB-d97757?logo=rust&logoColor=white)](#neden-bu-kadar-hızlı-hissettiriyor)
[![Discord](https://img.shields.io/badge/Discord-join-5865F2?logo=discord&logoColor=white)](https://discord.gg/UKfmHpF9kX)

[English](README.md) · [简体中文](README.zh-CN.md) · [日本語](README.ja.md) · [한국어](README.ko.md) · [Español](README.es.md) · [Português](README.pt-BR.md) · [Français](README.fr.md) · Türkçe · [Русский](README.ru.md)

<img src="docs/assets/readme/hero.webp" alt="Çalışan bir Antigravity ajanıyla Sikemux; şefin ekibi kenar çubuğunda" width="100%">

[sikemux.com](https://sikemux.com/?utm_source=github&utm_medium=readme) · [Belgeler](https://docs.sikemux.com) · [İndir](https://github.com/nodelike/sikemux/releases/latest) · [Discord](https://discord.gg/UKfmHpF9kX)

</div>

## Zaten ödediğiniz her ajan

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

<p align="center">Her biri kendi yerel sürücüsüyle, kendi planınızla oturum açmış olarak çalışır. OpenCode, desteklediği her sağlayıcının modellerini ücretsiz olanlar dâhil getirir; başka herhangi bir ACP ajanını da elle ekleyebilirsiniz.</p>

## Nasıl çalıştığını görün

<table>
<tr>
<td width="50%" valign="top"><b>Sohbeti başka bir ajana devredin.</b> Claude kotanız mı bitti? Aynı sohbet, bağlamıyla birlikte Gemini'de, Codex'te veya başka herhangi birinde devam eder.<br><br><img src="docs/assets/readme/handoff.webp" alt="Gemini 4 Neon'a devredilen ve düzeltmeyi sürdüren bir Claude sohbeti" width="100%"></td>
<td width="50%" valign="top"><b>Her araç, her hesap.</b> Ajanı, modeli ve düşünme düzeyini sohbet başına seçin; hangi hesabınızda yer varsa onda çalıştırın.<br><br><img src="docs/assets/readme/models.webp" alt="Claude'dan Antigravity'nin Gemini modellerine geçen model menüsü" width="100%"></td>
</tr>
<tr>
<td width="50%" valign="top"><b>Şefi olan bir ekip.</b> @Chief, her biri kendi worktree'sinde çalışan işçiler görevlendirir ve onların ağacını kenar çubuğunda tutar.<br><br><p align="center"><img src="docs/assets/readme/fleet.webp" alt="@Chief, altındaki işçiler ve çalışan ajanlarla kenar çubuğu" width="62%"></p></td>
<td width="50%" valign="top"><b>Hesaplar genelinde limitler.</b> Eklediğiniz her planın oturum ve haftalık kullanımı; böylece iş, duvara çarpmadan başka yere geçer.<br><br><p align="center"><img src="docs/assets/readme/limits.webp" alt="Üç hesapta Claude, Codex ve Antigravity limitleri" width="62%"></p></td>
</tr>
<tr>
<td width="50%" valign="top"><b>MacBook çentiğinde.</b> Çalışan ajanlar, sorular ve izinler adada bekler; yanıt bir tık uzaktadır.<br><br><img src="docs/assets/readme/notch.webp" alt="Çentik adası: çalışan ajanlar, bekleyen sorular, bir izin isteği, biten bir çalışma" width="100%"></td>
<td width="50%" valign="top"><b>Yerel telefon uygulamaları.</b> Her ana bilgisayar, sohbet ve soru cebinizde; tek dokunuşla yanıtlayın.<br><br><img src="docs/assets/readme/phones.webp" alt="iPhone'da Sikemux: ekip, bir cihaz, bir sohbet ve bir sayfa" width="100%"></td>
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

**Telefon**: [App Store'da iPhone](https://apps.apple.com/app/sikemux/id6819588876). Android, Google Play'de test aşamasında ve henüz herkese açık değil.

## Neden bu kadar hızlı hissettiriyor

- **Kutuya konmuş bir tarayıcı değil, yerel.** GPU üzerinde çizilen Rust, yaklaşık 30 MB indirme; Electron yok, paketlenmiş Chromium yok.
- **Siz çıktığınızda hiçbir şey durmaz.** Terminaller, ajanlar ve işlemler çekirdekte çalışmaya devam eder ve kaldığınız yerden geri gelir.
- **Herhangi bir makine.** Hesabınızdaki herhangi bir ana bilgisayarda sohbetler ve terminaller çalıştırın. Bir SSH ana bilgisayarını tek tıkla bunlardan birine dönüştürün.

## Kutuda başka neler var

- **Çalışmanızı gören ajanlar.** `@` ile bir ajan, `#` ile bir sorun (issue), `!` ile bir PR, `+` ile bir dosya, `&` ile stash'ten bir öğe ekleyin; bir terminal seçimini veya günlüğü aktarın. Sohbete kendi worktree'sini verin.
- **Araçlarınız zaten bağlı.** GitHub, GitLab, Jira, Linear, Slack, Vercel, AWS ve veritabanlarınız. Bir kez oturum açın; her ajan bunları kullanabilir.
- **Her masada bir tarayıcı.** Her ajan sayfaları kendi sekmelerinde açar, test eder ve gösterir.
- **Sırları paylaşmadan form doldurun.** Vault; oturum bilgilerini, API anahtarlarını, iki adımlı doğrulama kodlarını, kartları ve belgeleri ana bilgisayarınızda şifreli saklar ve ajan bunları görmeden sayfalara doldurur. Şimdilik yalnızca nightly sürümlerinde.
- **Etrafında gerçek bir düzenleyici.** 450'den fazla temayla kod düzenleyici, terminaller, Git ve arama.

## Ücretsiz mi?

Evet. Sikemux ücretsiz ve MIT lisanslıdır; kendi bilgisayarınızda herhangi bir hesap gerektirmez. Hâlihazırda ödediğiniz Claude Code, Codex ve diğer abonelikleri veya hiç aboneliğiniz yoksa ücretsiz modelleri çalıştırır. Modelleri yeniden satmıyoruz veya komisyon almıyoruz.

**Nasıl ayakta kalıyor?** Bugün satılık hiçbir şey yok. Sikemux, onu tüm gün kullanan kişiler tarafından geliştiriliyor. Daha sonra ücretlendirme yaparsak bu, ajanlarınız için barındırdığımız bir makine, bilgisayarlarınız arasında senkronizasyon ve ekip özellikleri gibi bize çalıştırma maliyeti çıkaran şeyler için olacaktır. İndirdiğiniz uygulama ücretsiz ve MIT lisanslı kalır; lisans, biz dâhil hiç kimsenin bunu geri alamayacağı anlamına gelir.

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
