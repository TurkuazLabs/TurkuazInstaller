<!--
Dosya Yolu: REPO_ROOT/rust/RUST_READINESS.md
Amac: Community Rust test kaniti ve production kabul eksiklerini ayri izlemek
Modul - Markdown
Version: 1.2.59
Aciklama: v0.2.24 RC kaniti, yerel installer ve production kabul kapilari
Bagimli Oldugu Katman: Documentation | QA | Release
-->

# Rust Installer - Kanitlanmis durum ve production sinirlari

## Aktif durum - 16 Aralik 2026

`02836a513aa2a08ed06707b6dee87465b13d0250` main ve [RC1 tag](https://github.com/TurkuazLabs/TurkuazInstaller/releases/tag/v0.2.24-rc.1) ile eslesir.
[CI #49631714998](https://github.com/TurkuazLabs/TurkuazInstaller/actions/runs/49631714998) Linux/Windows SUCCESS. Alti Windows x64 ZIP'i test pre-release olarak yayimlandi.
Guncel paket kimligi ve Windows kabul komutlari [RELEASE_CANDIDATE.md](RELEASE_CANDIDATE.md)
belgesindedir. Manuel Windows 10/11 UAT, gercek yayinci imzasi, security
review, pilot ve production adapter kabul kapilari acik kalir.
Asagidaki eski CI kayitlari kendi commit'lerine ait tarihsel kanittir.

Bu belgenin tarihsel referansi **4 Kasim 2026** tarihinde `ed2724609e311f6d31aefbfab9a0ec497179ed81`
revizyonunda [CI #41913467340](https://github.com/TurkuazLabs/TurkuazInstaller/actions/runs/41913467340)
ile dogrulanan Rust Community kodunu anlatir. Belge commit'leri,
`main` merge islemi ve test artifact'lari yeni bir production kabul
kaniti olusturmaz.

## 17 Kasim 2026 - RC test adayi kaniti

[PR #76](https://github.com/TurkuazLabs/TurkuazInstaller/pull/76)
kod temeli `83a5418fa6f9ffe1231b85f8db20ac87b182d4cc`,
[Linux ve Windows CI #43952156847](https://github.com/TurkuazLabs/TurkuazInstaller/actions/runs/43952156847)
**SUCCESS**. Cargo CLI paketi `0.2.24` ve bes adet Windows
TEST-ONLY artifact'i uretildi; 23 Kasim 2026'da suresi dolar.
Yeni kilitli dosya ve acik uygulama kaldirma regresyonlari da
Windows'ta basarili. Bu, ek bir production imza/Windows 10/11
GUI kabulu kaniti degildir. Artifact'lar production release degildir.

Kanit, indirilecek test ciktisi ve manuel/yayinci kabul kapilari
[RELEASE_CANDIDATE.md](RELEASE_CANDIDATE.md) belgesinde
tek tek kayitlidir. Bu belgeyi degistiren yeni commit'in CI durumu
ayri kontrol edilir. Acik production kapilari asagida kalir.

## Aktif islevler

- `installer-cli`: signed online/offline install, update, repair,
  policy-allowed rollback, uninstall, launch, verify, journal recovery,
  Windows kurulum sihirbazlari ve Setup Studio.
- `package-engine`: `.tzpkg`, `.tzsetup`, imzasiz native setup
  paketi, yerel dosya envanteri ve guvenli silme kontrolleri.
- `manifest-pipeline`, `manifest-verification`,
  `manifest-trust-store`: detached CMS ve dis publisher policy.
- `artifact-transfer`, `artifact-validation`,
  `authenticode-verification`: HTTPS/file staging, boyut/SHA-256
  kontrolleri ve gerekli Windows Authenticode.
- `install-workflow`, `deployment-activation`,
  `operation-journal`: versioned deployment ve kurtarilabilir
  signed yasam dongusu.

## Yerel imzasiz Setup Studio (gelistirme)

- Tam Kurulum projesi standart `TurkuazSetup.exe` uretir;
  uygulama paketi EXE icine gomulur.
- `03 Kurulum tasarimi`: kurulum sayfalarini ac/kapat, sirala,
  Turkce/English baslik ve aciklama metinleri, EULA goruntuleme.
- EULA kapali varsayilir. Aciksa iki dilde yayinciya ait gercek
  metin gerekir; kullanıcı onay kutusu olmadan ilerleyemez.
  Eski `.tzproj` dosyalari varsayilan ayarla acilir.
- Tek kullanici / tum kullanicilar hedefi Windows known-folder
  API ile cozulur; all-users akisi UAC ister. Ortak veya kullaniciya
  ozel kisayol hedefleri ayridir.
- Windows Yuklu Uygulamalar kaydi ve ayri kaldirma sihirbazi
  yerel payload envanterini kullanir. Kullanici dosyalari, degisen
  uygulama dosyalari ve yabanci kisayollar korunur.
- Bu yerel akis **imzasiz** oldugundan SHA-256 kaydi publisher
  guven zinciri yerine gecmez; signed update/rollback yerine kullanilmaz.

## Otomatik test kaniti

[Linux ve Windows CI #41913467340](https://github.com/TurkuazLabs/TurkuazInstaller/actions/runs/41913467340)
(4 Kasim 2026, `ed272460`): **SUCCESS**.

- Linux: Cargo fmt, locked workspace derleme, Clippy, Rust testleri.
- Windows: locked workspace, GUI/Studio EXE derleme,
  wizard/navigation, kisayol ve kapsam, HKCU kaydi, native setup
  smoke ile signed offline yasam dongusu testleri.
- Native EULA ayarlarinin EXE icine gomulup geri okunmasi, eski
  ayar uyumlulugu, bozulmus EULA'nin reddi ve sayfa kontrati
  Rust unit testlerinde dogrulandi.
- Test ZIP'leri gecici GitHub Actions artifact'idir; imzali
  production release degildir.

## 12 Aralik 2026 - Community maintenance adayi

[PR #78](https://github.com/TurkuazLabs/TurkuazInstaller/pull/78)
HEAD `1b317f305c8a28e9733f3c2df2618a8bcf56307a` icin
[CI #48890635668](https://github.com/TurkuazLabs/TurkuazInstaller/actions/runs/48890635668)
Linux ve Windows SUCCESS; alti test artifact'i roundtrip denetiminden gecti.
Bu kanit sonraki degisiklikler icin PASS anlamina gelmez.

- Kisayol maintenance servisinin kesintisiz update yolu aktif deployment,
  receipt ve installed state degisimini tamamlar. Bu servis testi sentetik
  manifest/trust kimligi kullanir; imzali CLI giris noktasi kabul testi degildir.
- Onceki publication bulunan kurulumun kisayol uninstall akisi henuz
  fail-closed durumdadir. Sadece aktif inventory dogrulanarak tum paket
  kokunun silinmesine izin verilmemelidir.
- Sonraki kabul: tum kaldirilacak publication'larin bagimsiz signed paket
  kaniti ve kapsam baglama; bilinmeyen dosya/identity degisiminde mutation
  olmamasi; normal ve interruption recovery dahil uninstall E2E.
- Degisik executable icerigi ve update sonrasi reddedilen uninstall icin
  genisletilen Windows fixture'in yeni exact-head CI sonucu gereklidir.

### Tek publication uninstall kapsam kapisi

- Signed kisayol adayinda aktif payload inventory disindaki paket root,
  versions ve integrity girdileri de denetlenir. Yabanci root dosyasi,
  inactive publication ve orphan inventory icin mutation oncesi ret
  regresyonlari eklendi.
- Kapsam, quarantine sonrasinda ve payload silme oncesinde yeniden
  kontrol edilir. Bu kontrol tam Windows object pin veya power-loss
  kaniti degildir; private deployment root varsayimi korunur.
- Birden cok publication icin bagimsiz signed paket kaniti ve kurtarma
  hala acik; yeni aday CI sonucu gereklidir.

### Iki publication icin bagimsiz kapsam denetimi

- 82. asama Windows CI #48944916519 SUCCESS; Linux rustfmt nedeniyle
  sonraki kontroller calismadi. 81. asama CI #48944337894 SUCCESS.
- Aktif ve rollback publication icin ayri dogrulanmis stage, package,
  version, entry point, dosya icerigi ve tam root/versions/integrity
  kapsam eslesmesi salt okunur denetlenir.
- Windows maintenance fixture iki farkli payload, ters stage sirasi,
  eski publication icinde yabanci dosya ve tanimsiz ek publication
  senaryolarini kapsar. Yeni CI sonucu gereklidir.
- Live Windows handle, durable plan ve quarantine recovery baglari
  tamamlanmadan iki publication silme yetkisi verilmez.

### Iki publication icin live Windows kaniti

- 83. asama CI #48948350923 Windows SUCCESS; Linux tek rustfmt
  diagnostic nedeniyle durdu. Gozlenen format duzeltmesi uygulandi.
- Iki publication icin mevcut retention handle adapter'i kullanilir;
  dosya ve root kimlikleri birlikte denetlenir, alias reddedilir ve
  payload envanterleri guard'lar tutulurken yeniden karsilastirilir.
- Windows acceptance fixture iki ayri root ve dosya kimligi, write
  ve rename reddi, guard birakildiginda write handle erisimi kontrolu
  icerir. Yeni exact-head CI gereklidir.
- Directory membership ve metadata records sabitlenmis degildir;
  durable plan, quarantine recovery ve gercek silme yetkisi aciktir.

### Iki publication icin kalici kanit kontrati

- 84. asama Linux rustfmt diagnostic uygulandi; Windows exact-head
  sonucu bu degisiklik hazirlanirken henuz tamamlanmamisti.
- ShortcutRemovalPlan istege bagli current/previous release, root ve
  dosya kimligi kanitini plan SHA-256 degerine baglar. Eski JSON ve
  digest formati scope yokken korunur.
- Repository testinde scoped plan save/load, downgrade ve version
  uyusmazligi reddi kapsanir. Yeni exact-head CI gereklidir.
- Scope iceren plan icin begin/confirm ilerlemesi kapali; maintenance
  icinde kullanilamaz. Runtime henuz bu scope'u olusturmaz veya saklamaz.
  Recovery ve silme yetkisi sonraki asamalara birakildi.

### Guncellenmis kisayol kaldirma preflight entegrasyonu

- Yeni Windows service, package lock altinda iki verified artifact'i
  ayri staging alanlarina acar; live publication guard, bound receipt,
  current user ve kayitli shortcut nesnelerinden scoped plan olusturur.
- Aday plan salt okunur ve tekrar uretilebilir; mevcut journal veya
  removal anchor varsa reddeder. Runtime journal reservation, mutation
  ve recovery bu asamada etkin degildir.
- Windows fixture tekrar uretim, execution reddi, foreign payload
  dosyasi ve journal absence kontrollerini kapsar. Exact-head CI gerekli.

### Scoped kaldirma rezervasyonu ve baslamamis islemin iptali

- 85. asama exact-head CI #48953143388 Linux/Windows SUCCESS.
  86. asama Windows SUCCESS, Linux rustfmt FAIL; diagnostic uygulandi.
- Mevcut preflight, package lock ve live guard altinda scope'u
  kalici journal olarak reserve edebilir. Staging temizligi once yapilir.
- Iptal yalnizca ayni operation ID, yeniden uretilen kanit ve exact
  durable snapshot eslesmesinde, progress yokken mumkundur.
- Regression: duplicate reserve, stale cancel, degismis payload ile
  cancel reddi, exact cancel ve journal absence. Yeni CI gereklidir.
- Scoped plan hala mutation yapamaz. CLI exposure, quarantine recovery,
  metadata pin ve gercek payload disposition aciktir.

### Scoped shortcut disposition ve link recovery siniri

- 87. asama exact-head CI #48965318509 Linux/Windows SUCCESS.
- Scoped reservation icin dedicated link begin/confirm gecisleri
  etkinlestirildi. Her cagri iki verified artifact ve tum live kaniti
  yeniden dogrular; en fazla bir kayitli shortcut nesnesini kaldirir.
- Pending link yoksa postcondition dogrulanir; intent olmadan eksik
  link ve reappeared confirmed link reddedilir. Legacy recovery scoped
  kayitlari kabul etmez.
- Windows fixture gercek ilk link disposition ve ikinci link pending
  intent/disposition arasindaki kesinti sonrasi replay'i kapsar.
  Yeni exact-head CI gerekli.
- Quarantine, state, receipt ve payload disposition kapali kalir.
  Scoped plan link prefix sonrasinda durur; CLI exposure yoktur.

### Scoped quarantine ve intact pair dogrulamasi

- 88. asama Linux rustfmt diagnostic uygulandi; Windows sonucu
  bu degisiklik hazirlanirken devam ediyordu.
- Iki publication icin ayni bagimsiz stage/Windows object denetimi
  live root ve intact quarantine uzerinde uygulanir.
- Tum shortcut adimlari tamamlanmadan move baslamaz; durable
  quarantine intent move oncesinde, exact scope onayi sonrasinda
  kaydedilir. Pending move ve confirmed replay yeniden denetlenir.
- Windows fixture move, iki payload byte kontrolu, state retention ve
  idempotent replay kapsar. Exact-head CI gereklidir.
- Private managed root varsayimi korunur; metadata object pin ve
  kismi payload disposition recovery tamamlanmadi. Installed state,
  receipt ve payload silme halen kapali.

### Scoped installed state removal ve anchor

- 88/89 Windows CI SUCCESS; Linux rustfmt FAIL. 89. asama
  #49001005654 diagnostic duzeltmeleri uygulandi.
- Intact quarantine, iki signed stage, receipt ve link absence
  yeniden dogrulanir. State intent journal'a yazildiktan sonra
  exact state/operation ID/plan digest anchor olarak tutulur.
- State silme ve anchor postcondition dogrulanir; pending intent ve
  confirmed replay ayri denetlenir. Eksik state anchorsiz kabul edilmez.
- Windows fixture yabanci dosya reddi, pending intent/anchor sonrasi
  state removal, confirmed replay ve payload/receipt preservation
  kapsar. Exact-head CI gereklidir.
- Payload disposition ve receipt cleanup kapali; tam guc kesintisi
  dayanikliligi veya production kabul iddiasi yoktur.

### Scoped payload file prefix ve Windows handle disposition

- 90. asama #49006448956 Windows SUCCESS, Linux rustfmt FAIL;
  gozlenen format diagnostic duzeltmeleri uygulandi.
- Scoped journal immutable current/previous dosya listesi uzerinde
  ayri monoton intent/confirm prefix tutar; eski plan digest ve JSON
  korunur. Skipped intent, stale checkpoint ve root finish reddedilir.
- Windows adapter tek dosyayi root ID, file ID, boyut, SHA-256 ve
  hard-link kontrolu ile pinler; disposition sadece o handle'a uygulanir.
  Missing file gozlemi tek basina replay yetkisi degildir.
- Regression: exact handle removal, byte-identical replacement refusal,
  foreign file preservation, journal reload ve monoton prefix.
  Yeni exact-head CI gerekli.
- Runtime scoped payload disposition henuz baglanmadi: once kismi
  quarantine remaining-set ve metadata dogrulamasi tamamlanmali.
  Recursive root deletion veya receipt cleanup etkinlestirilmedi.

### Kismi quarantine remaining-set denetimi

- 91. asama Linux #49074005303 rustfmt diagnostic uygulandi;
  Windows sonucu bu degisiklik hazirlanirken devam ediyordu.
- Yeni Windows denetimi iki bagimsiz signed stage, tam local inventory,
  original root/file ID ve monoton prefix'i karsilastirir.
- Confirmed dosya yok, pending dosya var/yok, sonraki dosyalar
  mevcut olmalidir. Reappeared/unknown dosya ve yabanci bos dizin
  reddedilir. Kalan iki publication guard'i canli tutulur.
- Windows fixture exact intent sonrasi tek test-only disposition,
  pending replay, reappearance ve foreign empty directory denetimi
  icerir. Exact-head CI gereklidir.
- Metadata object pin, runtime disposition, empty-directory/metadata
  cleanup ve final receipt recovery henuz etkin degildir.

### Scoped payload disposition runtime entegrasyonu

- Yeni Windows workflow exact anchor, operation ID, iki release
  provenance, receipt, shortcut absence ve bagimsiz stage ile
  remaining-set denetimini her cagri icin yeniden kurar.
- Dosya intent kalici kaydedilir; pending audit'in dogrulanmis
  DELETE handle'i disposition icin kullanilir. Sonraki prefix
  yeniden denetlenmeden confirm yazilmaz.
- Windows fixture pending disposition replay, foreign file refusal,
  son dosyanin gercek disposition ve all-files replay kapsar.
  Onceki CI tamamlanmadi; yeni exact-head CI gereklidir.
- Directory/metadata/receipt/anchor cleanup kapali. Metadata handle
  pin ve hostile concurrent root mutation icin tam garanti yoktur.
  CLI exposure ve production release yapilmadi.

### Metadata pin ve disposition handle gap kapatma

- 91. asama Windows devam ediyor; 92. CI cancelled, 93. pending.
  Onceki adaylar icin tam kabul iddiasi yoktur.
- Yeni payload intent ve disposition ayni audited handle altinda
  yapilir. Intent yokken eksik dosya reddedilir. Sonraki audit
  iki publication remaining/pending gozlemini yeniden karsilastirir.
- active.json ve iki inventory bounded hash, Windows ID, hard-link
  kontrolu ve live guard altina alinir. Semantic record tekrar
  dogrulanir; metadata ile original file/root alias reddedilir.
- Payload tamamen yokken cleanup icin metadata/root kaniti
  salt okunur sunulur. Windows fixture live metadata writer refusal
  ve evidence replay kapsar. Exact-head CI gereklidir.
- Metadata/empty-directory disposition, durable cleanup scope,
  receipt/anchor retirement ve CLI henuz etkin degildir.

### Scoped cleanup reservation

- 93. asama Linux rustfmt diagnostic uygulandi; 94. CI pending.
- Tamamlanmis dosya prefix'i icin exact quarantine root, 3 metadata
  nesnesi ve mevcut izinli directory ID'leri live pin altinda toplanir.
- Cleanup evidence original plan digest'e bagli ayri SHA-256 ile
  journal'a bir kez yazilir. Anchor digest degismez; eksik/yabanci
  path, alias, degistirilmis evidence ve rollback reddedilir.
- Workflow tum payload bitince cleanup reservation kaydeder; replay
  ayni evidence'i ister. Windows fixture ve journal unit test eklendi.
  Exact-head CI gereklidir.
- Directory/metadata disposition henuz kapali; sonraki adimda
  exact cleanup prefix ve nonrecursive directory disposition gerekir.

### Scoped cleanup sirali checkpoint ve empty directory adapter

- 95. asama #49074941388 Windows SUCCESS, Linux rustfmt FAIL;
  gozlenen diagnostic uygulandi.
- Cleanup reservation mutable intent/confirm prefix'i tasir.
  Metadata, reverse lexical directory order, root last. Immutable
  cleanup digest ve original anchor digest degismez. Skipped/stale
  progress reddedilir; son root checkpoint bile removal'i bitirmez.
- Windows adapter exact directory ID, parent pins, reparse ve
  emptiness kontrolu ile handle disposition yapar. Recursive
  silme yoktur. Replacement/nonempty directory regression eklendi.
- Workflow cleanup execution halen kapali. Partial cleanup tree
  audit, metadata disposition, receipt ve journal retirement
  sonraki kabul kapilaridir. Exact-head CI gereklidir.

### Scoped metadata cleanup ve partial tree replay

- 96. asama #49077652165 Windows SUCCESS, Linux rustfmt FAIL;
  iki diagnostic uygulandi.
- Partial cleanup tree original verified stage envanterlerini ve
  frozen cleanup evidence'i kullanir. Active record yokken de exact
  kalan path/type, root, file digest ve directory identity denetlenir.
- Metadata intent ve handle disposition workflow'a baglandi.
  Pending absence replay ve sonraki prefix dogrulamasi zorunludur.
- Windows fixture ilk metadata removal, foreign directory refusal,
  interrupted second metadata replay, son metadata ve directory gate.
- Directory/root disposition, receipt ve journal retirement kapali.
  Exact-head CI gereklidir; private managed root varsayimi korunur.

### Scoped directory ve quarantine root disposition

- 97. asama #49079036923 Windows SUCCESS, Linux rustfmt FAIL;
  gozlenen diagnostic uygulandi.
- Pending directory icin exact DELETE handle, diger directory
  ve metadata nesneleri icin live guard tutulur. Root son adimda
  sadece bos oldugu dogrulaninca disposition icin pinlenir.
- Workflow metadata, child-before-parent directory ve root prefix
  adimlarini journal intent/confirm ile yurutur. Recursive silme yok.
- Windows fixture foreign child refusal, real directory disposition,
  interrupted directory replay, root removal ve completed prefix
  replay kapsar. Exact-head CI gereklidir.
- Receipt/anchor retirement ve terminal operation completion kapali.
  Private managed root varsayimi ve power-loss sinirlari korunur.

### Scoped receipt ve terminal recovery

- 98. asama #49108966655 Windows SUCCESS, Linux rustfmt FAIL;
  gozlenen diagnostic uygulandi.
- Complete cleanup prefix sonrasi dedicated payload boundary,
  receipt intent/confirm ve terminal journal transition eklendi.
- Iki verified release source, anchor, receipt digest, link absence
  ve root/state absence yeniden denetlenir. Pending receipt absence
  replay desteklenir.
- Terminal journal anchor silinene kadar tutulur; anchor yoksa
  sadece complete journal retirement kabul edilir. Windows fixture
  interrupted receipt disposition ve final retirement kapsar.
- Private managed root varsayimi korunur. Anchor retirement
  power-loss durability ve anchor-missing terminal replay icin
  ek regression gerekli. Exact-head CI ve CLI exposure acik.

### Scoped terminal retirement regression

- 99. asama #49129876855 Windows SUCCESS, Linux rustfmt FAIL.
  Dort format diagnostic uygulandi.
- Anchor retirement sonrasi state, anchor, roots, SID, receipt
  ve Known Folder link absence yeniden denetlenir; degisiklikte
  complete journal korunur.
- Ayri Windows Known Folders fixture complete receipt checkpoint
  ve anchor removal sonrasinda process interruption simule eder.
  Reappeared receipt ve wrong UUID reddedilir; dogru terminal
  journal retirement tekrar denenir. Eski pending receipt fixture korunur.
- Exact-head CI beklenir. Windows directory-entry power-loss
  durability garanti edilmez. CLI exposure acik; release yok.

### Scoped removal ortak resume dispatcher

- 100. asama #49136206109 CI bu degisiklik hazirlanirken devam ediyor.
- Mevcut reserved operation icin next-step dispatcher eklendi;
  journal okuma yalniz routing hint, her service package lock
  altinda operation/evidence yeniden dogrular. Yeni reservation
  veya legacy fallback olusturmaz.
- Gercek Windows fixture ileri adimlarda ortak dispatcher kullanir.
- Mevcut CLI recover scoped journal veya orphan anchor gorurse
  fail closed kalir ve scoped ilerleme bilgisini raporlar.
- Iki bagimsiz imzali release kaynaginin CLI tarafinda edinilmesi
  ve kanonik uninstall/recover entegrasyonu acik kabul kapisidir.
  Exact-head CI gerekli; release yok.

### Scoped dispatcher CI regression correction

- 101. asama #49136374710 Linux rustfmt FAIL (uc diagnostic);
  Windows Known Folders fixture 6 PASS / 2 FAIL.
- Tamamlanan cleanup prefix replay'i salt cleanup service kontratidir.
  Dispatcher bu sinirda receipt retirement'a ilerler. Fixture dedicated
  cleanup replay'i korur; terminal dispatcher testi ve tum absence,
  foreign-file, anchor, receipt ve journal assertion'lari korunur.
- Gozlenen uc format diagnostic uygulandi. Runtime behavior degismedi.
  Yeni aday icin CI gerekli; production release yok.

### Scoped release kaynagi icin trust snapshot ve package binding

- 102. asama #49141398327 Linux SUCCESS; Windows bu is paketi
  hazirlanirken devam ediyor. Sonraki SHA icin ayri CI gerekli.
- Bounded trust snapshot ayni byte dizisini sahiplenir; offline bundle
  ve signed retention audit bu kaynagi kullanir. Audit trust digest'i
  dogrulamada kullanilan byte'lardan hesaplanir, disk snapshot tekrar
  okunmaz. Eski path tabanli trust repository kontrati korunur.
- Manifest pipeline gecerli CMS imzasi sonrasinda requested package ID
  ile parsed release ID'yi karsilastirir. Ortak publisher pini farkli
  paket kimligine izin vermez. Unit testler ve Windows signed bundle
  negatif fixture eklendi; gercek test sonucu henuz yok.
- Iki imzali surumun ortak edinimi ve kanonik uninstall/recover
  dispatch entegrasyonu acik. Yeni silme yetkisi veya release yok.

### Ortak imzali offline kaynak adapteri

- 102. asama #49141398327 Linux/Windows SUCCESS.
- 103. asama #49141723159 Windows SUCCESS; Linux rustfmt tek
  diagnostic FAIL. Exact diagnostic uygulandi.
- Offline install ve signed retention audit tek bounded bundle
  source adapterini kullanir; CMS, package ID, optional exact version,
  artifact digest ve policy snapshot ayni akista dogrulanir.
- Extraction guard kaynak kullanimi bitene kadar yasamaya devam eder.
  Yanlis imzali surum icin state korunumu ve extraction cleanup
  negatif smoke senaryosu eklendi. Yeni aday CI gerekli.
- Iki kaynakli uninstall/recover baglantisi ve gercek Windows 10/11
  kabul kapilari acik. Yeni silme yetkisi, merge veya release yok.

### Kanonik uninstall iki kaynakli read-only preflight

- 104. asama #49146026793 Windows SUCCESS; Linux rustfmt import
  diagnostic FAIL. Exact diagnostic uygulandi.
- Uninstall mevcut komutuna --preview-scoped YES ve iki bundle,
  iki trust store, receipt folder secenekleri eklendi. Eksik grup
  legacy uninstall'a dusmez. Windows disinda preview reddedilir.
- Her kaynak CMS, package ID ve artifact ile bagimsiz dogrulanir;
  current/previous sirasi ve channel kontrol edilir. Kaynak digest'leri
  journal/receipt'ten degil dogrulanan byte'lardan elde edilir.
- Existing scoped preflight service canli publication ve bound receipt'i
  dogrular. Bu giris noktasi reservation veya silme yetkisi vermez.
  Unit option test ve gercek imzali ters surum smoke senaryosu eklendi.
- Yeni CI, pozitif imzali shortcut CLI fixture, scoped execution ve
  recover entegrasyonu acik. Production release yok.

### Kanonik scoped reservation ve checkpoint recovery

- 105. asama #49147146108 Linux rustfmt FAIL; Windows devam ediyor.
  Format hatasinin kaynagi kaldirildi, yeni aday CI gerekli.
- Uninstall --reserve-scoped YES, --confirm-uninstall YES ve tam
  kaynak grubuyla mevcut scoped reservation service'ine baglandi.
  Bu adim dosya silmez.
- Recover --resume-scoped YES, --operation-id ve ayni kaynak grubuyla
  sadece mevcut scoped journal icin tek dispatch checkpoint calistirir.
  Operation ID ve hedef routing kontrolunden sonra service lock altinda
  kanitlari tekrar dogrular; legacy recovery fallback yok.
- Eksik onay, eksik kaynak, eksik journal testleri eklendi. Pozitif
  signed shortcut CLI lifecycle, otomatik checkpoint loop ve kesinti
  testi acik. Gercek Windows kabul veya production release yok.

### Scoped recovery otomatik checkpoint ilerlemesi

- 105/106 Windows CI SUCCESS (#49147146108, #49147355203).
  106 Linux rustfmt FAIL; bildirilen format duzeltmeleri uygulandi.
- Recover --complete-scoped YES secenegi ayni operation ID ile
  checkpoint dispatch'i tamamlanana kadar tekrarlar. Varsayilan
  tek checkpoint kontrati korunur. Iki verified bundle extraction
  invocation boyunca tutulur; her adim artifact yeniden dogrulanir.
- Confirmed step, payload prefix, cleanup reservation ve cleanup
  prefix monoton ilerlemiyorsa loop hata ile durur. Terminal replay
  sadece mevcut service'in journal retirement basarisi ile biter.
- Eksik reservation ve yanlis mode negatif regresyonlari eklendi.
  Yeni SHA CI, pozitif imzali CLI lifecycle ve gercek Windows GUI
  kabul testi acik. Merge veya production release yok.

### Signed CLI lifecycle acceptance fixture

- 107. asama #49153177861 Linux rustfmt FAIL (tek diagnostic);
  exact format duzeltmesi uygulandi. Windows sonucu henuz yok.
- Existing Known Folders fixture iki publication'i service seviyesinde
  hazirlar; ayri subprocess gecici CMS sertifikasi ile gercek iki
  offline bundle olusturup kanonik uninstall/recover komutlarini
  calistirir. Kurulum/update intake bu fixture'da sentetiktir.
- Preview, explicit reserve, tek checkpoint, yanlis UUID reddi,
  yeni process ile otomatik tamamlama ve tamamlanmis journal replay
  reddi test edilir. Rust fixture receipt, link, state, anchor,
  package root yoklugu ve yabanci dosya korunumunu kontrol eder.
- CI hosted Windows runner'da test CLI artifact'i kullanilir.
  Gecici test signer trusted root'a eklenmez. Yeni CI sonucu ve
  production Windows 10/11 kabul kapilari acik.

### Kurulum, update ve removal icin ayni bagimsiz signed fixture kaynagi

- 108 CI #49153459488 henuz sonuc vermedi. Fixture kaynak semasi
  manifest parser ve trust store kontratina gore kontrol edildi.
- Known Folders signed varyanti her release icin kurulumdan once
  ayri test sertifikasi, manifest, trust snapshot ve bundle olusturur.
  Install/update service ayni verified release ve source digest'leri
  kullanir; CLI uninstall/recover ayni bundle'lari tekrar dogrular.
- Yanlis release trust policy negatif senaryosu eklendi. Test signer
  private key'i her preparation process sonunda temizlenir.
- Install/update halen service girisinden calisir, production signed
  install/update CLI adapter entegrasyonu ve yeni CI sonucu acik.
  Production release yok.

### Kanonik install-bundle signed maintenance preflight

- 109 CI #49153730009 henuz sonuc vermedi; 108 CI de bekliyor.
- Install-bundle update/repair icin --preview-shortcuts YES,
  current bundle/trust ve receipt folder secenekleriyle mevcut
  maintenance preflight service'ine baglandi.
- Eksik source grubu legacy install yoluna dusmez. Iki bundle
  bagimsiz verified intake'ten gecer; service lock altinda receipt,
  current state, active publication ve link evidence'i kontrol eder.
- Signed lifecycle fixture update oncesinde gercek CLI preview'ini
  calistirir ve journal/state/active publication korunur.
- Initial shortcut install ve maintenance transfer mutation
  girisleri henuz public CLI'ya acilmadi: interrupted transfer ve
  single-publication removal recovery kapilari acik. Yeni CI gerekli.

### Signed update aktif publication tam dosya kaniti

- 110 CI #49154006049 Windows SUCCESS; gercek signed CLI Known
  Folders fixture ve signed offline lifecycle smoke PASS.
  Linux rustfmt iki diagnostic FAIL; bildirilen format uygulandi.
- Update preflight, preparation ve transfer artik mevcut
  publication'in butun dosyalarini bagimsiz staged signed payload
  ile karsilastirir. Sadece local inventory veya EXE digest yeterli
  degil. Guard service boyunca tutulur.
- Repair hasarli payload kabul kontrati korunur. Yanlis signed
  release reddi fixture'a eklendi. Yeni CI sonucu acik.
- Public install/update mutation adapter ve interrupted transfer
  recovery henuz acilmadi. Production release yok.

### Terminal initial shortcut install recovery service

- 112 CI #49159970243 Linux rustfmt tek diagnostic FAIL; exact
  format uygulandi. Windows build ilerliyor; sonuc henuz yok.
- Recover confirmed shortcut install service explicit operation UUID
  ve package lock altinda tamamlanmis receipt checkpoint'i ister.
  Bagimsiz verified artifact stage, signed active full inventory,
  pinned executable, SID ve manifest/trust digests yeniden kurulur.
  Mevcut terminal state commit fonksiyonu tekrar kullanilir.
- Eksik journal negatif regression Known Folders fixture'a eklendi.
  Positive interruption ve CLI recovery dispatch henuz acik.
  Partial plan replay, yeni link publication veya otomatik cleanup yok.

### Windows sharing violation regression

- 112/113 Known Folders acceptance: 5 PASS, 4 FAIL. Win32
  ERROR_SHARING_VIOLATION (32) occurs when the DELETE-capable
  retention guard and read-only executable target guard overlap.
- Active signed publication now uses a distinct read-only handle
  mode. Existing removal/retention DELETE-capable behavior stays
  unchanged. Read-only disposition is explicitly rejected.
- Focused Windows regression covers simultaneous read pins,
  denied writes/deletion/rename and unchanged bytes after release.
- 113 Linux rustfmt diagnostic applied. New CI is required;
  terminal initial install CLI recovery remains pending.

### Terminal install recovery canonical CLI

- 114 CI #49165866896 Linux rustfmt iki diagnostic FAIL;
  exact format applied. Windows result pending.
- Existing recover command accepts explicit --resume-install YES,
  --install-bundle, --install-trust-store, --receipt-folder and
  --operation-id. Mixed removal/install recovery is rejected before
  any mutation. Service revalidates the same UUID under package lock.
- Unit option regression and signed smoke missing/mixed journal
  negative cases added. No incomplete link recreation or ordinary
  installation is authorized by this route.
- Positive interrupted terminal CLI acceptance and 114 sharing fix
  Windows CI remain unverified; no production release.

### Signed initial install terminal interruption acceptance

- 115 CI #49166028477 queued; 114 Windows CI still building.
- The signed Known Folders fixture creates the actual install
  journal, activates verified payload, publishes real links and
  confirms the receipt, then drops its operation guards before
  installed state commit. This models an exact terminal interruption.
- A separate CLI process rejects the wrong UUID, completes the
  recorded operation and rejects replay. The test compares original
  receipt bytes, active deployment and exact link object identities.
- The fixture continues to signed update/removal acceptance.
  This is a simulated durable boundary, not a physical power-loss
  test. New CI, partial-link recovery and GUI acceptance remain open.

### Confirmed shortcut creation prefix recovery contract

- 116 CI #49166200577 ve 115 CI #49166028477 bekliyor.
  114 Windows build ilerliyor; regression sonucu henuz yok.
- Creation plan artik bagimsiz signed identity ve tam yeniden
  olusturulmus intent listesiyle confirmed prefix resume kontrolu
  sunar. Pending intent, degismis target/folder/manifest ve terminal
  receipt bu recovery kontratindan reddedilir.
- Operation context mevcut canonical UUID kaydini salt okunur
  yeniden acar; yeni journal veya eski snapshot rewrite yok.
- Unit regression pending, wrong UUID, degismis intent ve terminal
  receipt reddini ve mevcut journal byte'larinin korunmasini kapsar.
- Live link prefix inspection, receipt reconstruction ve mutation
  adapter henuz baglanmadi. Yeni testler CI ile dogrulanmali.

### Confirmed prefix shortcut publication service

- 117 CI #49166365125 pending; 114 Windows CI still building.
- Shared publication engine accepts explicit resume only after
  independently rebuilding all immutable intents. All destinations
  are checked before another intent; confirmed links must match
  exact file identity, digest, size and folder and stay pinned.
- Missing suffix uses existing durable intent/no-clobber/outcome
  sequence, then reconstructs and confirms the receipt. Existing
  receipt and pending ambiguous action are not automatically adopted.
- Windows isolated link fixture tests replacement with identical bytes,
  preserved journal, exact confirmed object and completion of suffix.
- This is the publication service, not yet the canonical CLI recovery
  orchestration. Tests remain unverified; no production release.

### Canonical signed shortcut prefix recovery

- 114 CI #49165866896 Known Folders acceptance ve signed offline
  smoke SUCCESS; full Windows job artifact verification ilerliyor.
  115-118 exact aday sonuclari henuz yok.
- Existing recover --resume-install route selects terminal or
  confirmed prefix based on the journal; service revalidates under
  lock. Full signed payload, live user/target/folder identity and
  original receipt scope remain required.
- Confirmed prefix only uses the existing no-clobber Windows shell
  adapter when built with setup-authoring-gui. Plain Windows CLI
  rejects prefix recovery explicitly; terminal recovery unchanged.
- Pending actions, installed-state conflicts and removal anchors
  cannot authorize new shortcut publication. Positive CLI prefix
  interruption acceptance and all new candidate CI remain open.

### Signed confirmed prefix CLI acceptance and CI corrections

- 117 Windows compile FAIL: test PathBuf move E0382, fixed by
  borrowing destination. 119 Linux rustfmt six diagnostics applied.
  114 full Windows CI SUCCESS; 119 Windows build still in progress.
- Signed Known Folders fixture gains an independent confirmed-prefix
  variant: persist first actual link outcome, leave second absent,
  no receipt/state; restart canonical recover CLI. Wrong UUID and
  replay rejection retained. Verify original file object and digest,
  second link, reconstructed receipt and normal maintenance/removal.
- Positive prefix and terminal recovery tests remain NOT RUN on
  this commit. No production release or GUI acceptance claim.

### Confirmed maintenance link-transfer recovery

- 120 exact SHA CI #49167201867 Linux workspace SUCCESS;
  Windows compilation pending. 119 failure was the already-fixed
  PathBuf move in the test.
- Existing maintenance transfer service now exposes explicit UUID
  recovery for confirmed link checkpoints before receipt replacement.
  Original / removed / replacement states are distinguished from
  durable progress, not filenames. Confirmed replacements must retain
  exact object ID, bytes and folder; only remaining steps execute.
- Existing signed source, old receipt, installed state, candidate and
  lock checks remain mandatory. Pending actions, receipt replacement,
  activation and state-commit recovery remain closed.
- Journal classification tests added. Windows end-to-end interruption
  acceptance and CLI routing are not yet complete. New CI pending.

### Maintenance confirmed transfer Windows fixtures

- 120 Linux workspace SUCCESS; Windows CI still in progress.
  122 CI #49167574015 queued.
- Existing independently CMS-signed Known Folders fixtures now
  persist actual old-link removal, and in the second variant
  confirm its replacement before releasing operation guards.
- Recovery checks wrong UUID rejection, unchanged journal/active
  state, exact publication count and preserved confirmed object.
  Existing final receipt, activation, installed state and scoped
  removal assertions still run after recovery.
- This models durable checkpoint interruption, not power loss.
  New fixtures are NOT RUN; CLI maintenance recovery and later
  receipt/activation boundaries remain open.

### Compact customer-facing setup wizard

- User-requested presentation-only change: local and signed setup
  default window 740x560 logical points (previously 900x700 /
  900x680). Shared spacing, 32-point actions, readable typography,
  wrapped language/appearance rows and existing scroll/navigation.
- Existing signed/unsigned security decisions, EULA, UAC, paths,
  consent, language and theme behavior retained. Studio authoring
  and independent uninstall UI not changed.
- Local layout regression uses 740x560, 640x480, 560x420;
  physical monitor placement tested at 125 percent. Render and
  real Windows DPI acceptance remain pending for this candidate.
- Prior 120 CI #49167201867 Linux SUCCESS; Windows Known Folders
  8 PASS / 2 FAIL (fixture certificate provisioning and CLI missing
  shell adapter). 123 Linux formatting FAIL. These unrelated
  recovery acceptance blockers remain open; no release.

### Modern compact wizard presentation

- Keep 740x560 compact default, existing localization and palettes.
  Shared 8-point controls and 12-point dialog corners, contrasted
  primary action, real wizard-step segments (not file progress).
- Local header uses package identity, localized title and language;
  welcome package summary is grouped. Signed operation selection
  highlights the selected card and shares the same navigation treatment.
- Existing install decisions, consent, error text, scrolling and
  native keyboard widgets retained. No new theme selector or installer
  engine change. 124 compact candidate CI pending; new appearance
  not yet visually accepted on Windows. Earlier recovery failures
  remain tracked separately.

### DevStandards v3.6.0 wizard color adoption

- Source verified at 95f9ea8361a83fe71d93b470db725437115c9476;
  BURAK-THEME-001 and BURAK-DESIGN-001, three central 14-role
  palettes copied into one typed presentation adapter.
- Customer-facing local/signed wizard exposes light, dark, Turkuaz
  and automatic time/system modes. Default time 07:00-19:00 uses
  Win32 local clock with periodic re-evaluation; manual mode is fixed.
  System unavailable fallback is indicated. Existing signed authored
  colors retained in light/dark; explicit Turkuaz selects standard.
- Common surfaces, foreground, primary, focus, warning/error/success
  and selection replace previous page-specific hardcoded colors.
  Unit tests cover standard opaque contrast pairs and time boundaries.
- This is staged adoption, not full BURAK-THEME-001 acceptance:
  persistence, configurable transition times/reset, native high
  contrast integration, Studio/uninstaller migration and actual
  Windows render/keyboard/DPI verification remain open. CI pending.
  Earlier unrelated recovery/formatting failures remain open.

### Persistent setup appearance preferences

- Shared signed/local wizard preference stored as one bounded versioned
  HKCU registry value, separate from installation registration/state.
  Stable selection auto/light/dark/turkuaz and method time/system.
- Theme settings expose minute-resolution times, midnight wrapping
  and appearance-only reset. Equal times are rejected, invalid stored
  values fall back to auto/time 07:00-19:00. Failed save retains old
  preference. No change to package or install consent.
- Added schedule, manual override, serialization and invalid input
  tests. Native registry and GUI acceptance remain NOT RUN.
- Earlier exact rustfmt diagnostics corrected in three recovery
  files and shared layout. 126 CI #49169792385 pending; previous
  Windows recovery failures not claimed resolved.
- Native high contrast and complete Studio/uninstall adoption remain
  open. No production release.

### Compact uninstall appearance and CI diagnostics

- Local uninstall uses the shared three-theme preferences, semantic
  status colors, compact controls and 640x460 logical default.
  Existing confirmation, UAC, protected files and retry behavior
  unchanged. No new uninstall engine or alternate entry point.
- 127 exact SHA CI #49170501789 Windows compiled; Known Folders
  9 PASS / 1 FAIL: test certificate enrollment Access Denied
  (0x80070005). Serialize existing shared user-profile fixture
  set without skipping any case; concurrency is a hypothesis,
  not a proven root cause. Exact new run required.
- All 17 rustfmt diagnostic hunks from 127 applied against
  verified source. New candidate formatting and render acceptance
  NOT RUN. Native high contrast and Studio theme adoption remain
  open. No release.

### Native contrast and Studio shared appearance

- 128 exact SHA run #49223241572: Linux workspace SUCCESS;
  Windows compilation SUCCESS, Known Folders 9 PASS / 1 FAIL.
  Sequential certificate enrollment succeeded. Prefix recovery
  invoked the stamped headless CLI, which intentionally lacks the
  shell adapter. Acceptance now invokes the authoring-enabled
  executable built in the same job. No test skipped.
- Shared setup appearance reads Win32 SPI_GETHIGHCONTRAST and
  system colors; native contrast takes precedence without saving
  or changing the manual theme. Polling also runs in manual mode.
- Studio chrome now shares appearance preferences and semantic
  visual colors; project format and authored preview palette
  remain independent. Native high contrast rendering and Studio
  toolbar/layout acceptance are NOT RUN. No release.

### Approved compact design reference

- User approved the three-theme conceptual preview. It is a design
  target, not an actual Windows screenshot.
- 129 CI #49245021052 failed: Studio design surface still used
  old palette signature and hover member. Correct both call sites,
  restore hover from active visuals, update inspector regression,
  and apply all four exact rustfmt diagnostic hunks.
- Numbered wizard track with completed markers and grouped local
  review summary/information cards brings existing UI closer to
  the approved reference without altering actual wizard page order,
  target validation, shortcut choice or explicit recycle consent.
- New compile, layout and actual Windows visual evidence pending.
  128 Linux PASS remains the last verified green workspace result;
  previous Windows 9/10 remains open until the new run passes.

### Shared package glyph and primary action colors

- 130 exact SHA run #49268837622 Windows job SUCCESS, including
  actual Known Folders 10/10, signed prefix and maintenance fixtures,
  local destination layout and Studio inspector regressions.
  Linux formatting failed on two wrapped review labels; exact
  rustfmt diagnostics applied.
- Shared vector package mark in local/signed headers and local
  review card, with semantic primary/on-primary colors and native
  DPI. Local header retains current page title and package identity.
- Primary buttons in both setup paths and Studio use the active
  semantic foreground/background pair rather than assuming white
  or black. Existing native focus, click and enable logic retained.
- Existing installer engine, project data, EULA, UAC and destructive
  operation consent unchanged. New candidate CI and actual native
  screenshots remain pending; conceptual reference is not evidence.

### Three-theme wizard render acceptance matrix

- 131 exact SHA run #49271673514: full Windows job SUCCESS,
  actual Known Folders 10/10, local destination and Studio inspector
  render tests PASS. Linux formatting failed on two diagnostic
  hunks, both applied to exact source.
- Expand local destination render matrix from 12 to 18 cases:
  three fixed themes, two languages, three logical viewport sizes,
  three settled frames plus scrolling. Add six default-size review
  cases checking actual card, folder, shortcut opt-out and action
  labels, preserving target, theme, consent and no active worker.
- Tests use the production egui view with synthetic input, not
  native desktop screenshots or actual installation. New tests
  NOT RUN. OS high contrast, native DPI, keyboard and screen
  reader manual acceptance still open.
- Test-only example setup artifact #16743716940 was produced by
  the verified 131 Windows job; it is not a production release.

### Studio compact chrome adoption

- DevStandards v3.6.0 at 95f9ea8361a83fe71d93b470db725437115c9476:
  BURAK-DESIGN-001, BURAK-THEME-001, architecture and Rust profile.
- 132 exact SHA run #49285080877 Linux and Windows SUCCESS.
- Studio reuses shared spacing, radii and semantic theme adapter.
  Default 1440x820, minimum 1100x700; version remains build metadata.
  Wrapped toolbar, scrollable navigation, compact cards and input
  controls preserve existing project commands and editor hierarchy.
  Running work takes precedence over stale status messages.
- Production shell is exercised by a six-case headless render
  regression (three themes, two sizes), verifying project and
  active section preservation without triggering build or saving.
  New CI pending. Real native DPI, keyboard/screen reader and
  visual acceptance remain NOT RUN. No project schema or engine
  change, new dependency or alternative build path.

### Studio live preview and inspector colors

- 133 exact SHA run #49290794118 Windows SUCCESS; Linux failed
  on two formatting hunks, applied here.
- Preview now resolves light/dark/Turkuaz via the same palette
  resolver as the installed wizard. Authored light/dark brand
  palettes and native contrast remain supported. Preview-only
  selection is shared between overview and designer, never saved
  as a project or global appearance preference.
- Scoped visual state prevents preview colors leaking into Studio
  chrome. Inspector warnings, card spacing, vector marks, actual
  page-order track and primary buttons use shared tokens.
  Removed the simulated 48 percent progress value; preview is
  explicitly non-installing. Existing EULA and navigation retained.
- New candidate build and preview regressions NOT RUN. Native
  Windows screenshot and keyboard/contrast/DPI acceptance open.

### Studio package and test evidence dashboard

- 134 exact SHA run #49295622699 Windows SUCCESS, Known Folders
  10/10 and Studio preview/shell tests PASS. Linux formatting
  failed on five exact diagnostic hunks; all applied here.
- Existing output card now distinguishes missing/stale/matching
  project metadata, actual EXE file presence and unverified
  publisher/install acceptance. No automatic test launch, no
  signature or integrity success inferred from file presence.
- Project cards wrap their titles and paths, retain existing edit
  callbacks and prevent editing from the card during a build.
  Rebuild and output-folder actions retain previous guards.
- New focused output-state regression wired into Windows CI.
  New candidate NOT RUN; native screenshots and clean-machine
  publisher/installation acceptance still open. No release.

### Studio keyboard commands and responsive path forms

- 135 exact SHA run #49326918915 Windows SUCCESS, Known Folders
  10/10, output-state and compact shell tests PASS. Linux failed
  on four formatting diagnostics, applied to exact source here.
- Ctrl+O, Ctrl+S and Ctrl+Shift+S share the existing toolbar
  project command dispatch; building, modal and workspace guards
  apply before execution. No build shortcut or alternate save path.
- Folder/file picker rows share responsive geometry and wrap at
  narrow widths. Existing picker filters and user-confirmed paths
  are retained.
- Focused command policy and width tests added to Windows CI.
  New candidate NOT RUN; actual keyboard, native DPI, focus and
  screenshots remain manual acceptance gates. No production release.

### Studio input and preview acceptance evidence

- 136 exact SHA run #49337830054 Linux formatting FAIL, Windows
  still running at inspection. Replace the inline formatting-failing
  shortcut resolver with a shared, guarded input-only helper.
- Add 12 synthetic key-event cases for Open/Save/SaveAs, blocked
  and workspace states, plus consumption-once assertions; no
  dialog or filesystem side effects in the helper.
- Expand designer preview from 16 to 48 cases, covering all
  three preview themes, TR/EN, four pages and inspector visibility.
  Assert surrounding Studio surface/primary colors, project
  serialization and simulated consent remain unchanged.
- Correct outdated wizard dimensions in SMOKE_TEST.md and document
  actual Windows Studio keyboard, DPI, Narrator, theme and
  evidence acceptance. New candidate CI and manual smoke NOT RUN.
  No alternate install/build path and no release.

### Contrast-safe labels and scrollable Studio preview

- 137 exact SHA run #49339483467 pending at inspection; 136
  Windows run still active. Do not report uncompleted jobs as PASS.
- Separate readable primary text from primary button/selection
  fill. Test the actual background, surface and muted surface;
  retain the configured foreground when the accent falls below
  4.5:1. Preserve OS high contrast colors and authored fills.
- Apply to Studio labels, overview preview and signed wizard
  labels while retaining primary action fills and page track.
  Overview preview scrolls vertically and wraps theme controls.
- Add opaque standard palette and synthetic native fallback
  regression. Custom palette, disabled-state, keyboard, native
  DPI and screenshot acceptance still open. No engine change,
  new dependency, alternate build path or release.

### Studio responsive form finishing and test artifacts

- 137 exact SHA #49339483467 Linux and Windows SUCCESS.
  138 exact SHA #49340659834 Windows SUCCESS, Known Folders
  10/10, preview matrix, compact shell and key events PASS.
  Linux failed one rustfmt diagnostic, applied here.
- EXE picker uses the existing responsive path component,
  preserving its build guard and source-relative validation.
  Color picker wraps, editor navigation wraps and preview
  actions use shared 32 logical-point heights.
- Add narrow path render regression at 180/250/400 logical
  points, without file picker interaction or data changes.
- Verified artifact records from 138 Windows job:
  Studio #16787747002 and example setup #16788141578.
  These are test artifacts, not publisher-signed releases.
- New candidate CI and actual Windows native UI acceptance
  NOT RUN; no production release or engine change.

## Henuz acik kabul kapilari

1. **Windows 10/11 temiz makine:** EULA sayfasi, dil degisimi,
   geri/ileri/iptal, UAC ve HKLM butunlesmesi, kaldirma, upgrade,
   kisayol ve korunan dosyalarin manuel GUI kabul matrisi.
   Kullanici tarafinda daha once kurulumun temel dosya kopyalama ve
   sihirbaz ekranlari denendi; son EULA ve kaldirma degisikliklerinin
   tum matrisi henuz dogrulanmis degil.
2. **Publisher/provenance:** production sertifikasi, Authenticode,
   timestamp, chain/revocation, AV/SmartScreen ve gercek yayin
   manifesti ile dis trust policy kabulu.
3. **Signed installer Windows adapter parity:** prerequisites,
   protocol kaydi, preserve_paths ve Windows yasam dongusu
   entegrasyonlarinin tam fonksiyonel kabul testleri.
4. **Tek Rust kurulum kabulü:** aktif NSIS kaynagi ve ikinci setup
   motoru kaldirildi. Ancak gercek Windows 10/11 kabul, Authenticode
   yayinci imzasi, Windows entegrasyon adapterleri ve kurtarma eksikleri
   tamamlanmadan production hazirlik iddiasi yapilmaz.
5. **Gercek urun pilotu:** test verisinin disinda gercek yayinci
   imzali dagitim, kurtarma, veri korunumu ve Windows VM testi.
6. **Private Pro entegrasyonu:** lisans backend'i, staged rollout
   ve private feed ayri depodadir; Community public crate'lerine
   gizli kod veya anahtar eklenmez.

## Kaynaklar ve takip

- [Setup Studio / EULA](SETUP_BUILDER.md)
- [Windows kabul rehberi](SMOKE_TEST.md)
- [Release signing](RELEASE_SIGNING.md)
- [Windows manuel kabul #41](https://github.com/TurkuazLabs/TurkuazInstaller/issues/41)
- [Gercek uygulama pilotu #42](https://github.com/TurkuazLabs/TurkuazInstaller/issues/42)
- [Guvenlik #51](https://github.com/TurkuazLabs/TurkuazInstaller/issues/51)
- [AV / SmartScreen #58](https://github.com/TurkuazLabs/TurkuazInstaller/issues/58)

Kaynak birlestirme, test ZIP'i ve production release birbirinden
ayridir. Bu belgede olmayan adimlar PASS sayilmaz.
