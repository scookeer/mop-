// camraw feature 构建脚本 (v67.4.25 合入)。
//
// - 主机 (sfcli/测试): 把 vendored LibRaw (../third_party/libraw) 与
//   native/sfraw_shim.c 编成静态库链入, 零新增 Rust crate 依赖。
//   需系统 C++ 编译器 (CXX 环境变量或 c++) 与 zlib。
// - Android: LibRaw 由 scripts/build_sfraw_android.sh 预先编成独立
//   libsfraw.so (CDDL-1.0, 静态 STL), 本脚本只负责链接它;
//   SFRAW_SO_DIR 指向其所在目录 (build_rust_android.sh 设置)。
// 未启用 camraw feature 时本脚本直接返回, 引擎可独立构建。
use std::path::{Path, PathBuf};
use std::process::Command;

fn collect_cpp(dir: &Path, out: &mut Vec<PathBuf>) {
    let mut entries: Vec<PathBuf> = std::fs::read_dir(dir)
        .unwrap_or_else(|e| panic!("read {}: {e}", dir.display()))
        .filter_map(|e| e.ok().map(|e| e.path()))
        .collect();
    entries.sort();
    for p in entries {
        if p.is_dir() {
            collect_cpp(&p, out);
        } else if p.extension().map(|x| x == "cpp").unwrap_or(false)
            // *_ph.cpp 是 LibRaw 的 unity 聚合文件 (#include 其它 cpp),
            // 与被聚合文件同编会重复符号, 排除之
            && !p.file_name().unwrap().to_string_lossy().ends_with("_ph.cpp")
        {
            out.push(p);
        }
    }
}

fn main() {
    println!("cargo:rerun-if-env-changed=SFRAW_SO_DIR");
    println!("cargo:rerun-if-env-changed=CXX");
    if std::env::var_os("CARGO_FEATURE_CAMRAW").is_none() {
        return;
    }
    let manifest = PathBuf::from(std::env::var("CARGO_MANIFEST_DIR").unwrap());
    let target = std::env::var("TARGET").unwrap_or_default();
    if target.contains("android") {
        let dir = std::env::var("SFRAW_SO_DIR").unwrap_or_else(|_| {
            panic!(
                "camraw Android 构建需 SFRAW_SO_DIR 指向 libsfraw.so 目录; \
                 请用 scripts/build_rust_android.sh 构建 (它会先编 libsfraw.so)"
            )
        });
        println!("cargo:rustc-link-search=native={dir}");
        println!("cargo:rustc-link-lib=dylib=sfraw");
        return;
    }
    // 主机: 编 vendored LibRaw + shim 为静态库
    let libraw = manifest.join("../third_party/libraw");
    let libraw = libraw.canonicalize().unwrap_or_else(|e| {
        panic!("vendored LibRaw 不在 {} ({e})", libraw.display())
    });
    let out = PathBuf::from(std::env::var("OUT_DIR").unwrap());
    let cxx = std::env::var("CXX").unwrap_or_else(|_| "c++".into());
    let cc = std::env::var("CC").unwrap_or_else(|_| "cc".into());
    let mut sources = Vec::new();
    collect_cpp(&libraw.join("src"), &mut sources);
    assert!(!sources.is_empty(), "vendored LibRaw src 为空");
    let obj_dir = out.join("sfraw_obj");
    std::fs::create_dir_all(&obj_dir).unwrap();
    // 并行编译 (LibRaw 84 个 cpp, 串行太慢)
    let jobs = std::thread::available_parallelism()
        .map(|n| n.get())
        .unwrap_or(4)
        .min(8);
    let chunks: Vec<Vec<PathBuf>> = (0..jobs)
        .map(|i| {
            sources
                .iter()
                .skip(i)
                .step_by(jobs)
                .cloned()
                .collect::<Vec<_>>()
        })
        .collect();
    let mut handles = Vec::new();
    for chunk in chunks {
        let (cxx, libraw, obj_dir) = (cxx.clone(), libraw.clone(), obj_dir.clone());
        handles.push(std::thread::spawn(move || {
            let mut objs = Vec::new();
            for src in &chunk {
                let rel = src.strip_prefix(&libraw).unwrap().with_extension("o");
                let obj = obj_dir.join(rel.to_string_lossy().replace('/', "_"));
                let status = Command::new(&cxx)
                    .args(["-O2", "-fPIC", "-DUSE_ZLIB", "-Wno-overflow", "-c"])
                    .arg(src)
                    .arg("-I")
                    .arg(&libraw)
                    .arg("-o")
                    .arg(&obj)
                    .status()
                    .unwrap_or_else(|e| panic!("run {cxx}: {e}"));
                assert!(status.success(), "LibRaw 编译失败: {}", src.display());
                objs.push(obj);
            }
            objs
        }));
    }
    let mut objs: Vec<PathBuf> = handles
        .into_iter()
        .flat_map(|h| h.join().unwrap())
        .collect();
    // C shim
    let shim_obj = obj_dir.join("sfraw_shim.o");
    let status = Command::new(&cc)
        .args(["-O2", "-fPIC", "-c"])
        .arg(manifest.join("native/sfraw_shim.c"))
        .arg("-I")
        .arg(&libraw)
        .arg("-o")
        .arg(&shim_obj)
        .status()
        .unwrap_or_else(|e| panic!("run {cc}: {e}"));
    assert!(status.success(), "sfraw_shim.c 编译失败");
    objs.push(shim_obj);
    let archive = out.join("libsfraw.a");
    let _ = std::fs::remove_file(&archive);
    let status = Command::new("ar")
        .arg("crus")
        .arg(&archive)
        .args(&objs)
        .status()
        .expect("run ar");
    assert!(status.success(), "ar libsfraw.a 失败");
    println!("cargo:rustc-link-search=native={}", out.display());
    println!("cargo:rustc-link-lib=static=sfraw");
    println!("cargo:rustc-link-lib=stdc++");
    println!("cargo:rustc-link-lib=z");
    println!("cargo:rustc-link-lib=m");
    #[cfg(target_os = "linux")]
    println!("cargo:rustc-link-lib=pthread");
    println!("cargo:rerun-if-changed=native/sfraw_shim.c");
    println!("cargo:rerun-if-changed=../third_party/libraw/src");
    println!("cargo:rerun-if-changed=../third_party/libraw/libraw");
    println!("cargo:rerun-if-changed=../third_party/libraw/internal");
}
