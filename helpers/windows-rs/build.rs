// SPDX-License-Identifier: GPL-3.0-only
// Copyright (c) 2026 Derek Reynolds

use std::ffi::OsString;
use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;

fn main() {
    println!("cargo:rerun-if-changed=build.rs");
    println!("cargo:rerun-if-changed=src/core_abi.c");

    let manifest = PathBuf::from(std::env::var_os("CARGO_MANIFEST_DIR").unwrap());
    let core = manifest.join("../../src/core");
    let target_os = std::env::var("CARGO_CFG_TARGET_OS").unwrap_or_default();
    let target_env = std::env::var("CARGO_CFG_TARGET_ENV").unwrap_or_default();

    let sources = [
        "dh_helper.c",
        "dh_session.c",
        "dh_pair.c",
        "dh_frame.c",
        "dh_place.c",
        "dh_config_frame.c",
        "dh_auth.c",
        "dh_sha256.c",
        "dh_p256.c",
        "dh_seal.c",
        "dh_clip.c",
        "dh_xfer.c",
        "dh_crc32.c",
        "dh_file_list.c",
        "dh_bundle.c",
    ];

    // Keep every listed source explicit. Adding a shared-core module must be a
    // deliberate Rust-helper decision rather than an accidental glob change.
    let mut build = cc::Build::new();
    build
        .include(&core)
        .file(manifest.join("src/core_abi.c"))
        .warnings(true);
    if target_env.eq_ignore_ascii_case("msvc") {
        build.flag("/std:c11").static_crt(true);
    } else {
        build.flag("-std=c11");
    }

    for source in sources {
        let path = core.join(source);
        println!("cargo:rerun-if-changed={}", path.display());
        build.file(path);
    }

    build.compile("deskhop_core");

    if target_os == "windows" {
        compile_resources(&manifest, &target_env);
    }
}

fn compile_resources(manifest: &Path, target_env: &str) {
    let source = manifest.join("src/deskhop-helper.rc");
    let includes = [
        manifest.join("../../src/core"),
        manifest.join("../windows/src"),
        manifest.join("../icon"),
    ];
    for path in std::iter::once(&source).chain(includes.iter()) {
        println!("cargo:rerun-if-changed={}", path.display());
    }

    let out_dir = PathBuf::from(std::env::var_os("OUT_DIR").expect("OUT_DIR"));
    let (output, compiler) = if target_env.eq_ignore_ascii_case("msvc") {
        (
            out_dir.join("deskhop-helper-resource.res"),
            OsString::from("rc.exe"),
        )
    } else {
        (
            out_dir.join("deskhop-helper-resource.o"),
            OsString::from("x86_64-w64-mingw32-windres"),
        )
    };
    let compiler = std::env::var_os("RC")
        .or_else(|| std::env::var_os("WINDRES"))
        .unwrap_or_else(|| {
            if target_env.eq_ignore_ascii_case("msvc") {
                find_windows_sdk_resource_compiler()
                    .map(PathBuf::into_os_string)
                    .unwrap_or(compiler)
            } else {
                compiler
            }
        });

    let mut command = Command::new(compiler);
    if target_env.eq_ignore_ascii_case("msvc") {
        command.arg("/nologo").arg("/fo").arg(&output);
        for include in includes {
            command.arg("/I").arg(include);
        }
        command.arg(&source);
    } else {
        command
            .arg("--input")
            .arg(&source)
            .arg("--output")
            .arg(&output);
        for include in includes {
            command.arg("--include-dir").arg(include);
        }
    }

    let status = command
        .status()
        .unwrap_or_else(|error| panic!("could not start the resource compiler: {error}"));
    assert!(
        status.success(),
        "the Windows resources could not be compiled ({status})"
    );
    println!("cargo:rustc-link-arg-bins={}", output.display());
}

fn find_windows_sdk_resource_compiler() -> Option<PathBuf> {
    if let Some(sdk) = std::env::var_os("WindowsSdkDir") {
        let bin = PathBuf::from(sdk).join("bin");
        if let Some(version) = std::env::var_os("WindowsSDKVersion") {
            let version = version.to_string_lossy();
            let version = version.trim_end_matches(['\\', '/']);
            let candidate = bin.join(version).join("x64").join("rc.exe");
            if candidate.is_file() {
                return Some(candidate);
            }
        }
        if let Some(candidate) = newest_sdk_rc(&bin) {
            return Some(candidate);
        }
    }

    for variable in ["ProgramFiles(x86)", "ProgramFiles"] {
        let Some(program_files) = std::env::var_os(variable) else {
            continue;
        };
        let bin = PathBuf::from(program_files)
            .join("Windows Kits")
            .join("10")
            .join("bin");
        if let Some(candidate) = newest_sdk_rc(&bin) {
            return Some(candidate);
        }
    }
    None
}

fn newest_sdk_rc(bin: &Path) -> Option<PathBuf> {
    let mut versions: Vec<_> = fs::read_dir(bin)
        .ok()?
        .flatten()
        .filter(|entry| entry.path().is_dir())
        .collect();
    versions.sort_by_key(|entry| entry.file_name());
    for version in versions.into_iter().rev() {
        let candidate = version.path().join("x64").join("rc.exe");
        if candidate.is_file() {
            return Some(candidate);
        }
    }
    None
}
