fn main() {
    #[cfg(feature = "vp9")]
    {
        use std::path::{Path, PathBuf};

        println!("cargo:rerun-if-env-changed=MANEKI_LIBVPX_DIR");
        println!("cargo:rerun-if-changed=src/atlas/decoder.c");
        println!("cargo:rerun-if-changed=notices/libvpx-LICENSE.txt");
        println!("cargo:rerun-if-changed=notices/libvpx-PATENTS.txt");
        println!("cargo:rerun-if-changed=notices/x86inc-LICENSE.txt");

        let target = std::env::var("TARGET").unwrap_or_default();
        assert_eq!(
            target, "x86_64-pc-windows-msvc",
            "vp9 特性当前仅支持 x86_64-pc-windows-msvc，实际目标：{target}"
        );

        let manifest_dir = PathBuf::from(env!("CARGO_MANIFEST_DIR"));
        for notice in [
            "notices/libvpx-LICENSE.txt",
            "notices/libvpx-PATENTS.txt",
            "notices/x86inc-LICENSE.txt",
        ] {
            assert!(
                manifest_dir.join(notice).is_file(),
                "缺少 libvpx 1.17.0 发行许可声明：{notice}"
            );
        }

        let workspace_vcpkg = manifest_dir
            .join("..")
            .join("..")
            .join("apps")
            .join("desktop")
            .join("native")
            .join("target")
            .join("vcpkg")
            .join("installed")
            .join("x64-windows-static-md");

        let prefix = std::env::var_os("MANEKI_LIBVPX_DIR")
            .map(PathBuf::from)
            .filter(|p| p.join("lib").join("vpx.lib").is_file())
            .or_else(|| {
                workspace_vcpkg
                    .join("lib")
                    .join("vpx.lib")
                    .is_file()
                    .then_some(workspace_vcpkg)
            })
            .unwrap_or_else(|| {
                panic!(
                    "未找到静态 libvpx 1.17.0 (vpx.lib)。请设置 MANEKI_LIBVPX_DIR 指向 vcpkg x64-windows-static-md 目录，或先运行 scripts/prepare-libvpx.ps1。"
                )
            });

        let lib = prefix.join("lib");
        let headers = prefix.join("include");
        assert!(
            Path::new(&headers).join("vpx").join("vpx_decoder.h").is_file(),
            "libvpx 头文件不完整：{}",
            headers.display()
        );

        println!("cargo:rerun-if-changed={}", headers.display());
        println!("cargo:rerun-if-changed={}", lib.join("vpx.lib").display());

        cc::Build::new()
            .file("src/atlas/decoder.c")
            .include(&headers)
            .flag("/utf-8")
            .opt_level(2)
            .compile("maneki_vp9");

        println!("cargo:rustc-link-search=native={}", lib.display());
        println!("cargo:rustc-link-lib=static=vpx");
    }
}
