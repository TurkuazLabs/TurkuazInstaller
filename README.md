<!--
Dosya Yolu: REPO_ROOT/README.md
Amac: TurkuazInstaller Community Rust projesi, kurulum ve dogrulama giris sayfasi
Modul - Markdown
Version: 2.3.3
Aciklama: Aktif Rust uygulamasi, v0.2.24 RC kaniti ve production sinirlari
Bagimli Oldugu Katman: Documentation
-->

# TurkuazInstaller Community

**TurkuazInstaller**, Windows uygulamalari icin Rust tabanli kurulum paketi ve
kurulum sihirbazi gelistirme projesidir. **Turkuaz Setup Studio** bir uygulama
klasorunden `.tzpkg` olusturur ve Windows icin tek dosyali
`TurkuazSetup.exe` uretebilir. Ayri, imzali yayin altyapisi
install / update / repair / rollback / uninstall islevlerini icerir.

Bu depoda aktif Community gelistirmesi **yalnizca Rust** kodudur
(`rust/`). Kurulum motoru, Studio ve dagitim CLI'si Rust crate'lerinden
olusturulur. Community kodu private Pro deposuna bagli degildir.

## Baslangic

| Islem | Kaynak |
| --- | --- |
| Kurulum Studio ve tek dosyali EXE | [Setup Studio](rust/SETUP_BUILDER.md) |
| Gercek Windows test adimlari | [Windows smoke test](rust/SMOKE_TEST.md) |
| Komut satiri ve paket olusturma | [Rust CLI](rust/CLI.md) |
| Paket formati ve guven sinirlari | [Paket formati](rust/PACKAGE_FORMAT.md) |
| Imzali yayin ve guven | [Release signing](rust/RELEASE_SIGNING.md) |
| Mimari ve workspace | [Rust README](rust/README.md) |
| Production hazirlik kontrolu | [Rust readiness](rust/RUST_READINESS.md) |
| v0.2.24 test surum adayi kanitlari | [RC hazirlik ve kabul matrisi](rust/RELEASE_CANDIDATE.md) |
| Belge dizini | [docs/README.md](docs/README.md) |

### Studio'da standart kurulum hazirlama

1. Windows x64 icin [v0.2.24-rc.1 test on surumunu](https://github.com/TurkuazLabs/TurkuazInstaller/releases/tag/v0.2.24-rc.1)
   indirin. Setup Studio, `turkuaz-setup-builder-v0.2.24-windows-x64.zip`
   icindedir. Izole Windows VM'de calistirmadan once alti ZIP'i ve
   envanteri [RC dogrulama adimlari](rust/RELEASE_CANDIDATE.md) ile kontrol edin.
2. Studio'da **Tam Kurulum** projesi acin; urun kimligini, surumu,
   uygulama dosyalarini ve varsa ana EXE'yi belirleyin.
3. **03 Kurulum tasarimi** bolumunde kuruluma ait sayfalari ve
   baslik/aciklamalari yonetin. EULA istege baglidir; aciksa gercek
   Turkce ve English lisans metinlerini girin.
4. `1 Uygulama paketini hazirla` ardindan
   `2 Standart Kurulum EXE olustur` komutunu calistirin.
   Taninan onceki standart EXE yedeklenerek korunur.
5. Olusan `standard/TurkuazSetup.exe` dosyasini bos, gecici
   hedef dizinde **test edin**. Kurulum konumu, kapsam
   (tek kullanici / tum kullanicilar), EULA kabul zorunlulugu,
   kisayollar, Windows Yuklu Uygulamalar kaydi ve kaldirmayi inceleyin.

**Onemli:** Imzasiz yerel setup, paket butunlugunu kontrol eder; yayinci
kimligini kriptografik olarak dogrulamaz. Guvenli guncelleme ve rollback
icin imzali manifest, dis yayinci guven politikasi ve release kontrolleri
gerekir. Test artifact'ini production installer olarak dagitmayin.

## Gelistirme (repo kokunden)

Rust toolchain ve Cargo kurulu olmali. Komutlar `rust/Cargo.lock`
dosyasini kullanir:

```powershell
cargo fmt --manifest-path rust/Cargo.toml --all -- --check
cargo clippy --locked --manifest-path rust/Cargo.toml --workspace --all-targets -- -D warnings
cargo test --locked --manifest-path rust/Cargo.toml --workspace --all-targets
```

Windows Studio'yu yerel olarak derlemek icin:

```powershell
cargo build --locked --manifest-path rust/Cargo.toml -p turkuaz-installer-cli --release --features setup-authoring-gui
.\rust\target\release\turkuaz-installer.exe
```

## Dogrulama: CI ile production kabulu ayni degil

**16 Aralik 2026 RC1:** `main`, RC1 tag'i ve [Linux/Windows CI #49631714998](https://github.com/TurkuazLabs/TurkuazInstaller/actions/runs/49631714998)
`02836a513aa2a08ed06707b6dee87465b13d0250` commit'inde eslesiyor. Iki CI job'i SUCCESS;
6 Windows x64 ZIP'i test amacli GitHub pre-release olarak yayimlandi.
Gercek Windows 10/11 manuel UAT, production yayinci imzasi ve pilot
henuz kabul edilmedi. Asagidaki eski CI kayitlari tarihsel kanittir.

**4 Kasim 2026 kod referansi:** `ed2724609e311f6d31aefbfab9a0ec497179ed81`
icin [Linux ve Windows CI #41913467340](https://github.com/TurkuazLabs/TurkuazInstaller/actions/runs/41913467340)
**SUCCESS**. Bu calisma Rust fmt, build, Clippy, unit testleri, Windows
Studio derlemesini ve otomatik paketleme/kurulum testlerini tamamlamistir.
Bu kanit yalniz belirtilen commit icin gecerlidir; yeni commit veya
merge testlerini otomatik olarak kanitlamaz.

**17 Kasim 2026 RC kaniti:** `83a5418f` kaynak temelinde
[Linux ve Windows CI #43952156847](https://github.com/TurkuazLabs/TurkuazInstaller/actions/runs/43952156847)
**SUCCESS**. v0.2.24 Windows test artifact'lari gecicidir ve
23 Kasim 2026'da suresi dolar. Indirilebilen test ciktisi,
kanitlanan kapsam ve release oncesi acik kapilar
[RC hazirlik belgesinde](rust/RELEASE_CANDIDATE.md) kayitlidir.
Bu gelistirme CI'si, production sertifikasi ya da gercek
Windows 10/11 manuel kabul testinin yerine gecmez.

**Henuz production kabulune girmeyenler:** temiz Windows 10/11
masaustunde tam sihirbaz / kaldirma / tum kullanicilar UAC elle kabul,
gercek sertifikayla Authenticode ve publisher trust, ilk gercek urun
pilotu ve Windows imzali dagitim adapter parity'si. Acik kalemler
[Rust readiness](rust/RUST_READINESS.md) belgesinde izlenir.

`main` dalinda Rust kodunu birlestirmek ile GitHub **Release**
olusturmak ayri islemlerdir. Kaynak birlestirme production imzali
surum veya son kullanici kabulunun tamamlandigi anlamina gelmez.
