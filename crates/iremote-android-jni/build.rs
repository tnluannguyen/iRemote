use std::path::PathBuf;

fn main() {
    let manifest_dir = PathBuf::from(std::env::var("CARGO_MANIFEST_DIR").unwrap());
    let repo_root = manifest_dir.parent().unwrap().parent().unwrap();
    let ml_root = repo_root.join("vendor").join("moonlight-common-c");
    let ml_src = ml_root.join("src");
    let enet_dir = ml_root.join("enet");
    let nanors_dir = ml_root.join("nanors");
    let target_os = std::env::var("CARGO_CFG_TARGET_OS").unwrap_or_default();
    let target_arch = std::env::var("CARGO_CFG_TARGET_ARCH").unwrap_or_default();

    println!("cargo:rerun-if-changed=build.rs");
    println!("cargo:rerun-if-changed=exports.map");
    println!("cargo:rerun-if-changed={}", ml_src.join("Connection.c").display());
    println!("cargo:rerun-if-changed={}", ml_src.join("RtspConnection.c").display());
    println!("cargo:rerun-if-changed={}", ml_src.join("Limelight.h").display());
    println!("cargo:rerun-if-changed={}", ml_src.join("Limelight-internal.h").display());

    // Compile moonlight-common-c + enet + nanors WITHOUT PlatformCrypto.c
    // (PlatformCrypto API is provided in pure Rust inside src/platform_crypto.rs -> zero OpenSSL dependency).
    let mut build = cc::Build::new();
    build
        .pic(true)
        .include(&ml_src)
        .include(enet_dir.join("include"))
        .include(&nanors_dir)
        .include(nanors_dir.join("deps"))
        .include(nanors_dir.join("deps").join("obl"))
        .define("HAS_SOCKLEN_T", None)
        .define("NDEBUG", None)
        .warnings(false);

    if target_os == "windows" {
        build
            .define("WIN32", None)
            .define("_WIN32", None)
            .define("_CRT_SECURE_NO_WARNINGS", None)
            .define("WIN32_LEAN_AND_MEAN", None)
            .define("NOMINMAX", None)
            .flag("/std:c11")
            .flag("/experimental:c11atomics");
    } else {
        build
            .flag("-std=c11")
            .flag("-ffunction-sections")
            .flag("-fdata-sections")
            .flag("-O2");
        if target_arch != "x86_64" {
            build.flag("-fvisibility=hidden");
        }
        if target_os == "android" {
            build.define("__ANDROID__", None);
            build.define("_FORTIFY_SOURCE", "2");
            build.flag("-fstack-protector-strong");
            // ENet POSIX feature detection for Android Bionic NDK
            build.define("HAS_FCNTL", "1");
            build.define("HAS_POLL", "1");
            build.define("HAS_GETADDRINFO", "1");
            build.define("HAS_GETNAMEINFO", "1");
            build.define("HAS_GETHOSTBYNAME_R", "1");
            build.define("HAS_GETHOSTBYADDR_R", "1");
            build.define("HAS_INET_PTON", "1");
            build.define("HAS_INET_NTOP", "1");
            build.define("HAS_MSGHDR_FLAGS", "1");
        }
    }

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
        // PlatformCrypto.c intentionally omitted -> implemented in pure Rust (platform_crypto.rs)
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
        build.file(ml_src.join(f));
    }

    let enet_files = [
        "callbacks.c",
        "compress.c",
        "host.c",
        "list.c",
        "packet.c",
        "peer.c",
        "protocol.c",
        if target_os == "windows" {
            "win32.c"
        } else {
            "unix.c"
        },
    ];
    for f in enet_files {
        build.file(enet_dir.join(f));
    }

    for f in ["rs.c", "deps/obl/oblas_common.c", "deps/obl/oblas_lite.c"] {
        let p = nanors_dir.join(f);
        if p.exists() {
            build.file(p);
        }
    }

    build.compile("moonlight_android_core");

    if target_os == "android" {
        // Export ONLY JNI_OnLoad and JNI_OnUnload; hide every internal symbol from .dynsym!
        let map_path = manifest_dir.join("exports.map");
        println!(
            "cargo:rustc-cdylib-link-arg=-Wl,--version-script={}",
            map_path.display()
        );
        // Hide symbols from static C/Rust libs, enable Full RELRO + NX stack + 16 KB page alignment
        println!("cargo:rustc-cdylib-link-arg=-Wl,--exclude-libs,ALL");
        println!("cargo:rustc-cdylib-link-arg=-Wl,-z,relro,-z,now");
        println!("cargo:rustc-cdylib-link-arg=-Wl,-z,noexecstack");
        // 16 KB ELF page alignment required for Android 15/16+ (SDK 35/36, e.g. Galaxy Tab S10+)
        println!("cargo:rustc-cdylib-link-arg=-Wl,-z,max-page-size=16384");
        println!("cargo:rustc-cdylib-link-arg=-Wl,--gc-sections");
        println!("cargo:rustc-cdylib-link-arg=-Wl,--build-id=none");
    } else if target_os == "windows" {
        println!("cargo:rustc-link-lib=ws2_32");
        println!("cargo:rustc-link-lib=winmm");
        println!("cargo:rustc-link-lib=iphlpapi");
    }
}
