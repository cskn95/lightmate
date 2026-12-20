# Görev: A16 Pro Kontrol'ün Linux portu

Bu depo, GIGABYTE Gaming A16 Pro dizüstünde üretici yazılımının (GiMATE) yerini alan, Windows için
yazılmış bir Rust programıdır. Görevin, aynı programı Linux'ta da çalışır hâle getirmek.

Başlamadan önce `kesif/BULGULAR.md` dosyasının tamamını oku. Donanım hakkındaki her bilgi orada;
orada yazmayan bir şeyi biliyormuş gibi davranma.

## Hedef ortam

(Kullanıcı dolduracak: dağıtım ve sürümü, çekirdek sürümü, masaüstü ortamı, Wayland mı X11 mi,
Secure Boot açık mı.)

Burası boşsa başlamadan önce sor; varsayımla ilerleme.

## Kapsam

Windows sürümündeki her özelliğin Linux karşılığı:

- durum okuma (güç kaynağı, MUX, dGPU, şarj, fan, sıcaklık)
- performans modu, fanı en yükseğe sabitleme, CPU güç sınırı (PL1/PL2/Tau)
- şarj limiti
- GPU modu: dGPU'yu canlı açma/kapama ve MUX değişimi
- dGPU yüküne göre CPU sınırını uydurma
- klavye aydınlatması
- arka plan motoru: özel tuşlar, ekran bildirimi, tepsi simgesi, tek kopya, pencereyi açma
- pencere (`a16-kontrol`) ve komut satırı aracı (`a16ctl`)
- kurulum ve kaldırma (`kur.ps1`'in karşılığı)

Linux'ta gerçekten yapılamayan bir özellik varsa onu sessizce atlama: nedenini kanıtıyla yaz,
arayüzde o denetimi devre dışı göster.

## Değişmeyecek olanlar

- Windows sürümü derlenmeye ve aynı davranmaya devam eder. Platform kodunu ayırmak dışında
  Windows davranışını değiştiren düzenleme yapma.
- `crates/core` içindeki değer tabloları ve `crates/hw/src/laptop.rs` içindeki sıralar, beklemeler
  ve güvenlik kilitleri iki platformda **aynı kod** olarak kalır. Kopyalayıp Linux için ikinci bir
  sürüm yazma.
- Proje MIT lisanslı. GPL lisanslı bir kaynaktan kod kopyalama. Ayrı bir çekirdek modülüne
  dayanmak serbest; hangisine dayandığını ve lisansını yaz.

## Donanım güvenliği (pazarlık yok)

Bu program firmware'e, MSR'lere ve GPU güç hattına yazar. Yanlış bir çağrı makineyi ekransız
bırakabilir ya da kalıcı bir firmware bayrağı yazabilir (bkz. BULGULAR §2'deki uyarı).

- Firmware'e, MSR'ye, `sysfs`'e ya da HID aygıtına **yazan** hiçbir komutu kendin çalıştırma.
  Yazma içeren her denemeyi komutuyla birlikte yaz ve onay bekle.
- Yazdığın hiçbir şeyi root yetkisiyle çalıştırma ve kurma: `sudo`, kurulum betiği, `systemd`
  birimi, `udev` ya da `polkit` kuralı, çekirdek modülü. Bunlar inceleme ve onaydan sonra,
  kullanıcı tarafından çalıştırılır. Yetkisiz çalıştırabileceklerin: derleme, testler ve
  `--demo` ile pencere.
- Salt okunur komutları çalıştırabilirsin; hangilerini çalıştırdığını ve çıktısını rapora koy.
  Root isteyen bir okuma gerekiyorsa komutu yaz, kullanıcı çalıştırsın.
- Bir metot kimliğini, ACPI yolunu, `sysfs` dosyasını ya da kayıt adresini tahmin etme. Her biri
  için kaynağını göster: bu depodaki bir dosya, makinede okuduğun bir çıktı ya da okuduğun bir
  belge. Kaynağı yoksa "bilinmiyor" yaz.
- Donanımda denenmemiş her şeyi, bu projenin alışkanlığıyla, **DOĞRULANMADI** diye işaretle.
  Derlenmiş olması, çalıştığı anlamına gelmez; öyleymiş gibi raporlama.

## Aşamalar

Her aşamanın sonunda dur ve inceleme bekle. Bir sonraki aşamaya onaysız geçme.

### Aşama 0 — Plan (kod yok)

`kesif/LINUX-PLAN.md` dosyasını yaz. İçinde:

1. Windows'a bağlı her mekanizma için bir satır: Windows'ta nasıl yapılıyor (dosya ve fonksiyon),
   Linux'ta neyle yapılacak, bunun çalıştığına dair kaynağın, riski.
2. Yetki modeli: hangi süreç hangi yetkiyle çalışacak, pencere ayrıcalıklı işlemleri nasıl
   yaptıracak. Gerekçesiyle.
3. Yeni bağımlılıklar (crate, sistem paketi, çekirdek modülü) ve her birinin gerekçesi.
4. Yanıtını bilmediğin sorular ve bunları makinede hangi salt okunur komutla öğreneceğin.

### Aşama 1 — Donanımsız derleme

- Platform kodu ayrılır; `a16-hw` Linux hedefinde derlenir.
- Pencere Linux'ta `--demo` ile açılır ve çalışır (donanıma dokunmayan sahte makine).
- Mevcut testler iki platformda da geçer. Linux tarafındaki ayrıştırıcılar (dosya biçimleri,
  komut çıktıları) için donanım gerektirmeyen birim testleri eklenir.

### Aşama 2 — Salt okunur donanım

`a16ctl status` ve diğer okuma komutları gerçek makinede çalışır. Çıktılar `kesif/` altına
kaydedilir ve Windows'taki bilinen değerlerle karşılaştırılır.

### Aşama 3 — Yazmalar

Tek tek ve onayla, bu sırayla: klavye aydınlatması, şarj limiti, performans modu ve fan,
CPU güç sınırı, dGPU gücü, en son MUX.

### Aşama 4 — Masaüstü tümleşmesi

Arka plan motoru, özel tuşlar, ekran bildirimi, tepsi, tek kopya, kurulum.

## Kabul ölçütleri

1. Windows'ta `cargo test --workspace` ve `cargo build --workspace --release` görev öncesindeki
   gibi geçer; test sayısı azalmaz. Başlangıç (2026-12-20): 30 test geçiyor, 1 test bilerek
   atlanıyor (`osd_smoke`, ekranda pencere gösterir).
2. Linux'ta (`x86_64-unknown-linux-gnu`) aynı iki komut geçer.
3. İki platformda da derleyici ve `cargo clippy --workspace` uyarı sayısı görev öncesinden fazla
   değildir. Başlangıç: Windows'ta `cargo clippy --workspace --all-targets` tek uyarı verir
   (`a16-hw`, `.is_multiple_of()` önerisi).
4. Linux kodunda `todo!()`, `unimplemented!()`, her zaman hata döndüren ya da hiçbir şey yapmayan
   yer tutucu yoktur. Bilerek desteklenmeyen özellikler raporda tek tek listelenir.
5. `crates/core` tabloları ve `laptop.rs`'deki kilitler değişmemiştir; fark varsa satır satır
   gerekçelendirilmiştir.
6. `kesif/BULGULAR.md`'ye Linux bölümü eklenmiştir: ne doğrulandı, ne DOĞRULANMADI.
7. Her aşamanın sonunda kısa bir rapor: ne yapıldı, hangi komutlar çalıştırıldı ve çıktıları,
   ne yapılmadı, ne doğrulanamadı.

## Derleme notu

Windows'ta proje yolu uzunsa bağlayıcı LNK1104 verir; `CARGO_TARGET_DIR` kısa bir yola ayarlanır.
