<!--
Dosya Yolu: REPO_ROOT/SECURITY.md
Amac: Rust Community guvenlik bildirim ve destek sinirlarini tanimlamak
Modul - Markdown
Version: 1.1.1
Aciklama: Gizli guvenlik raporu, aktif Rust migration ve production olmayan artifact politikasi
Bagimli Oldugu Katman: Documentation | Security
-->

# Security Policy

TurkuazInstaller guvenlik problemlerini public issue uzerinden paylasmayin.
GitHub deposunun **Security** bolumunden private vulnerability report /
Security Advisory kullanin. Varsa etkilenen commit/tag, tekrar uretme
adimlari, etki, maskelenmis log ve test kanitini ekleyin.
Secret, token, private key veya gercek musteri verisi eklemeyin.

## Destek ve surum durumu

Aktif Rust Community kodu `main` dalindadir. 16 Aralik 2026
[v0.2.24-rc.1](https://github.com/TurkuazLabs/TurkuazInstaller/releases/tag/v0.2.24-rc.1) Windows x64 test on surumu,
`02836a513aa2a08ed06707b6dee87465b13d0250` kaynak commit'ine baglidir.
RC1 production imzali veya resmi desteklenen stable surum degildir.
Eski migration dallari ve PR #63 tarihsel kayittir.
SHA-256 envanteri butunluk kanitidir; yayinci kimligi veya bagimsiz
security audit yerine gecmez. Guncel Rust
kabul durumu icin [Rust readiness](rust/RUST_READINESS.md) belgesine bakin.

Guvenlik aciklari kritikse yayin, signing veya installer
production kabulune kadar onay verilmemelidir.
