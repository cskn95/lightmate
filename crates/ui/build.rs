fn main() {
    slint_build::compile("ui/app.slint").expect("arayüz derlenemedi");

    if std::env::var("CARGO_CFG_TARGET_OS").as_deref() == Ok("windows") {
        // Simge 1 numaralı kaynak olarak gömülür: Gezgin ve görev çubuğu bunu kullanır,
        // Slint de pencere simgesi verilmediğinde aynı kaynağı yükler.
        // Simgeyi yeniden üretmek için: `node assets/make-icon.mjs`.
        println!("cargo:rerun-if-changed=assets/icon.ico");
        winresource::WindowsResource::new()
            .set_icon("assets/icon.ico")
            .compile()
            .expect("simge kaynağı derlenemedi");
    }

    // Hibrit grafikte sürücülere "tümleşik GPU'yu kullan" diyen dışa aktarımlar
    // (bkz. main.rs); pencere dGPU'yu uyandırmasın diye.
    if std::env::var("CARGO_CFG_TARGET_ENV").as_deref() == Ok("msvc") {
        println!("cargo:rustc-link-arg-bins=/EXPORT:NvOptimusEnablement,DATA");
        println!("cargo:rustc-link-arg-bins=/EXPORT:AmdPowerXpressRequestHighPerformance,DATA");
    }
}
