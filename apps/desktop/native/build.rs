fn main() {
    #[cfg(feature = "vp9")]
    {
        assert_eq!(std::env::var("TARGET").unwrap(), "x86_64-pc-windows-msvc");
        let prefix = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("target/vcpkg/installed/x64-windows-static-md");
        let lib = prefix.join("lib");
        let headers = prefix.join("include");
        assert!(
            lib.join("vpx.lib").is_file(),
            "请先运行 scripts/prepare-libvpx.ps1"
        );
        println!("cargo:rerun-if-changed=src/atlas/decoder.c");
        println!("cargo:rerun-if-changed={}", headers.display());
        println!("cargo:rerun-if-changed={}", lib.join("vpx.lib").display());
        cc::Build::new()
            .file("src/atlas/decoder.c")
            .include(headers)
            .flag("/utf-8")
            .opt_level(2)
            .compile("maneki_vp9");
        println!("cargo:rustc-link-search=native={}", lib.display());
        println!("cargo:rustc-link-lib=static=vpx");
    }
}
