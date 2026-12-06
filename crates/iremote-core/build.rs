use std::path::PathBuf;

fn main() {
    let manifest_dir = PathBuf::from(std::env::var("CARGO_MANIFEST_DIR").unwrap());
    let repo_root = manifest_dir.parent().unwrap().parent().unwrap();
    let ml_root = repo_root.join("vendor").join("moonlight-common-c");
    let ml_src = ml_root.join("src");
    let enet_dir = ml_root.join("enet");
    let nanors_dir = ml_root.join("nanors");
    let dev_inc = repo_root.join("vendor").join("media-core-dev").join("include");
    let dev_lib = repo_root.join("vendor").join("media-core-dev").join("lib");

    println!("cargo:rerun-if-changed=csrc/crypto_bridge.c");
    println!("cargo:rerun-if-changed=csrc/stream_engine.c");
    println!("cargo:rerun-if-changed=build.rs");
    println!("cargo:rerun-if-changed={}", ml_src.join("Limelight.h").display());
    println!("cargo:rerun-if-changed={}", ml_src.join("Limelight-internal.h").display());
    let icon_watch = repo_root
        .join("apps")
        .join("iremote-desktop")
        .join("src-tauri")
        .join("icons")
        .join("icon.ico");
    println!("cargo:rerun-if-changed={}", icon_watch.display());

    // 1. Compile moonlight-common-c + enet + nanors + crypto_bridge + stream_engine
    let pkg_ver_define = format!("\"{}\"", env!("CARGO_PKG_VERSION"));
    let mut build = cc::Build::new();
    build
        .include(&ml_src)
        .include(enet_dir.join("include"))
        .include(&nanors_dir)
        .include(nanors_dir.join("deps"))
        .include(nanors_dir.join("deps").join("obl"))
        .include(&dev_inc)
        .include(dev_inc.join("opus"))
        .define("HAS_SOCKLEN_T", None)
        .define("NDEBUG", None)
        .define("IREMOTE_CORE_VERSION", Some(pkg_ver_define.as_str()))
        .warnings(false);

    if cfg!(target_os = "windows") {
        build
            .define("WIN32", None)
            .define("_WIN32", None)
            .define("_CRT_SECURE_NO_WARNINGS", None)
            .define("WIN32_LEAN_AND_MEAN", None)
            .define("NOMINMAX", None)
            .flag("/std:c11")
            .flag("/experimental:c11atomics");
    }

    // Core moonlight-common-c sources
    let ml_files = [
        "AudioStream.c",
        "ByteBuffer.c",
        "Connection.c",
        "ConnectionTester.c",
        "ControlStream.c",
        "FakeCallbacks.c",
        "InputStream.c",
        "LinkedBlockingQueue.c",
        "Misc.c",
        "Platform.c",
        "PlatformCrypto.c",
        "PlatformSockets.c",
        "RecorderCallbacks.c",
        "RtpAudioQueue.c",
        "RtpVideoQueue.c",
        "RtspConnection.c",
        "RtspParser.c",
        "SdpGenerator.c",
        "SimpleStun.c",
        "VideoDepacketizer.c",
        "VideoFormats.c",
        "VideoStream.c",
    ];
    for f in ml_files {
        let p = ml_src.join(f);
        println!("cargo:rerun-if-changed={}", p.display());
        build.file(p);
    }

    // ENet sources
    let enet_files = [
        "callbacks.c",
        "compress.c",
        "host.c",
        "list.c",
        "packet.c",
        "peer.c",
        "protocol.c",
        if cfg!(target_os = "windows") { "win32.c" } else { "unix.c" },
    ];
    for f in enet_files {
        let p = enet_dir.join(f);
        println!("cargo:rerun-if-changed={}", p.display());
        build.file(p);
    }

    // NanoRS Reed-Solomon FEC
    for f in ["rs.c", "deps/obl/oblas_common.c", "deps/obl/oblas_lite.c"] {
        let p = nanors_dir.join(f);
        if p.exists() {
            println!("cargo:rerun-if-changed={}", p.display());
            build.file(p);
        }
    }

    // Our native OpenSSL pairing crypto helper & SDL3/FFmpeg/Opus stream renderer
    build.file(manifest_dir.join("csrc").join("crypto_bridge.c"));
    build.file(manifest_dir.join("csrc").join("stream_engine.c"));

    build.compile("iremote_stream_native");

    // 2. Link against generated x64 import libs matching vendor/media-core/*.dll
    println!("cargo:rustc-link-search=native={}", dev_lib.display());
    for lib in [
        "avcodec",
        "avutil",
        "swscale",
        "SDL3",
        "opus",
        "libcrypto",
        "libssl",
    ] {
        println!("cargo:rustc-link-lib=dylib={lib}");
    }

    if cfg!(target_os = "windows") {
        for sys in [
            "ws2_32",
            "winmm",
            "iphlpapi",
            "user32",
            "gdi32",
            "imm32",
            "shell32",
            "ole32",
            "advapi32",
            "d3d11",
            "dxgi",
            "dxguid",
            "d3dcompiler",
        ] {
            println!("cargo:rustc-link-lib={sys}");
        }

        // Embed iRemote borderless HiDPI icon & PE version metadata into iremote-core.exe
        embed_windows_icon_resource(repo_root);
    }
}

fn embed_windows_icon_resource(repo_root: &std::path::Path) {
    let icon_path = repo_root
        .join("apps")
        .join("iremote-desktop")
        .join("src-tauri")
        .join("icons")
        .join("icon.ico");
    if !icon_path.exists() {
        return;
    }
    let out_dir = PathBuf::from(std::env::var("OUT_DIR").unwrap());
    let rc_path = out_dir.join("iremote_core.rc");
    let res_path = out_dir.join("iremote_core.res");
    let ver = env!("CARGO_PKG_VERSION");
    let ver_major = env!("CARGO_PKG_VERSION_MAJOR");
    let ver_minor = env!("CARGO_PKG_VERSION_MINOR");
    let ver_patch = env!("CARGO_PKG_VERSION_PATCH");
    let icon_escaped = icon_path.to_string_lossy().replace('\\', "\\\\");
    let rc_content = format!(
        r#"1 ICON "{icon_escaped}"

1 VERSIONINFO
FILEVERSION {ver_major},{ver_minor},{ver_patch},0
PRODUCTVERSION {ver_major},{ver_minor},{ver_patch},0
FILEOS 0x40004
FILETYPE 0x1
BEGIN
  BLOCK "StringFileInfo"
  BEGIN
    BLOCK "040904B0"
    BEGIN
      VALUE "CompanyName", "iRemote Project"
      VALUE "FileDescription", "iRemote Native Streaming Core"
      VALUE "FileVersion", "{ver}"
      VALUE "InternalName", "iremote-core"
      VALUE "OriginalFilename", "iremote-core.exe"
      VALUE "ProductName", "iRemote"
      VALUE "ProductVersion", "{ver}"
    END
  END
  BLOCK "VarFileInfo"
  BEGIN
    VALUE "Translation", 0x0409, 1200
  END
END
"#
    );
    std::fs::write(&rc_path, rc_content).ok();

    let rc_exe = find_rc_exe();
    if let Some(rc) = rc_exe {
        let status = std::process::Command::new(rc)
            .args([
                "/nologo",
                "/fo",
                &res_path.to_string_lossy(),
                &rc_path.to_string_lossy(),
            ])
            .status();
        if matches!(status, Ok(s) if s.success()) && res_path.exists() {
            println!("cargo:rustc-link-arg={}", res_path.display());
        }
    }
}

fn find_rc_exe() -> Option<PathBuf> {
    let kits = PathBuf::from(r"C:\Program Files (x86)\Windows Kits\10\bin");
    if let Ok(entries) = std::fs::read_dir(&kits) {
        let mut versions: Vec<PathBuf> = entries
            .filter_map(|e| e.ok().map(|x| x.path()))
            .filter(|p| p.join("x64").join("rc.exe").exists())
            .collect();
        versions.sort();
        if let Some(latest) = versions.pop() {
            return Some(latest.join("x64").join("rc.exe"));
        }
    }
    None
}
