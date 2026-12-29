// SPDX-License-Identifier: GPL-3.0-only
// Copyright (c) 2026 Derek Reynolds

#![cfg(windows)]

use std::ffi::c_void;
use std::ptr;

use deskhop_helper::core::{helper_version_major, helper_version_minor};
use windows_sys::Win32::Foundation::{FreeLibrary, HMODULE};
use windows_sys::Win32::Storage::FileSystem::{
    GetFileVersionInfoSizeW, GetFileVersionInfoW, VS_FIXEDFILEINFO, VerQueryValueW,
};
use windows_sys::Win32::System::LibraryLoader::{
    FindResourceW, LOAD_LIBRARY_AS_DATAFILE, LoadLibraryExW, LoadResource, LockResource,
    SizeofResource,
};
use windows_sys::Win32::UI::WindowsAndMessaging::RT_GROUP_ICON;
use windows_sys::core::{PCWSTR, w};

struct DataModule(HMODULE);

impl Drop for DataModule {
    fn drop(&mut self) {
        unsafe {
            FreeLibrary(self.0);
        }
    }
}

fn wide(text: &str) -> Vec<u16> {
    text.encode_utf16().chain(std::iter::once(0)).collect()
}

unsafe fn version_string(block: *const c_void, name: &str) -> String {
    let query = wide(&format!(r"\StringFileInfo\040904B0\{name}"));
    let mut value: *mut c_void = ptr::null_mut();
    let mut length = 0u32;
    assert_ne!(
        unsafe { VerQueryValueW(block, query.as_ptr(), &mut value, &mut length) },
        0,
        "{name} is missing"
    );
    assert!(!value.is_null());
    let wide = unsafe { std::slice::from_raw_parts(value.cast::<u16>(), length as usize) };
    let end = wide
        .iter()
        .position(|character| *character == 0)
        .unwrap_or(wide.len());
    String::from_utf16_lossy(&wide[..end])
}

#[test]
fn the_release_binary_embeds_its_icons_manifest_and_version() {
    let executable = wide(env!("CARGO_BIN_EXE_deskhop-helper"));
    let module = unsafe {
        LoadLibraryExW(
            executable.as_ptr(),
            ptr::null_mut(),
            LOAD_LIBRARY_AS_DATAFILE,
        )
    };
    assert!(
        !module.is_null(),
        "the binary could not be opened as resources"
    );
    let module = DataModule(module);

    for icon in 1..=4 {
        assert!(
            !unsafe { FindResourceW(module.0, icon as PCWSTR, RT_GROUP_ICON) }.is_null(),
            "icon group {icon} is missing"
        );
    }
    let manifest = unsafe { FindResourceW(module.0, 1 as PCWSTR, 24 as PCWSTR) };
    assert!(!manifest.is_null(), "the application manifest is missing");
    let manifest_data = unsafe { LoadResource(module.0, manifest) };
    assert!(!manifest_data.is_null());
    let manifest_bytes = unsafe { LockResource(manifest_data) };
    assert!(!manifest_bytes.is_null());
    let manifest_size = unsafe { SizeofResource(module.0, manifest) } as usize;
    let manifest =
        unsafe { std::slice::from_raw_parts(manifest_bytes.cast::<u8>(), manifest_size) };
    let manifest = std::str::from_utf8(manifest).expect("the manifest is UTF-8 XML");
    assert!(manifest.contains(r#"level="asInvoker""#));
    assert!(manifest.contains(">PerMonitorV2</dpiAwareness>"));
    assert!(manifest.contains(">true</longPathAware>"));

    let mut ignored = 0u32;
    let size = unsafe { GetFileVersionInfoSizeW(executable.as_ptr(), &mut ignored) };
    assert_ne!(size, 0, "VERSIONINFO is missing");
    let mut block = vec![0u8; size as usize];
    assert_ne!(
        unsafe {
            GetFileVersionInfoW(
                executable.as_ptr(),
                0,
                size,
                block.as_mut_ptr().cast::<c_void>(),
            )
        },
        0
    );

    assert_eq!(
        unsafe { version_string(block.as_ptr().cast(), "FileDescription") },
        "DeskHopPlus Helper"
    );
    assert_eq!(
        unsafe { version_string(block.as_ptr().cast(), "ProductName") },
        "DeskHopPlus"
    );
    let expected = format!("{}.{}", helper_version_major(), helper_version_minor());
    assert_eq!(
        unsafe { version_string(block.as_ptr().cast(), "FileVersion") },
        expected
    );
    assert_eq!(
        unsafe { version_string(block.as_ptr().cast(), "ProductVersion") },
        expected
    );

    let mut fixed: *mut c_void = ptr::null_mut();
    let mut length = 0u32;
    assert_ne!(
        unsafe { VerQueryValueW(block.as_ptr().cast(), w!("\\"), &mut fixed, &mut length) },
        0
    );
    assert!(length as usize >= std::mem::size_of::<VS_FIXEDFILEINFO>());
    let fixed = unsafe { &*fixed.cast::<VS_FIXEDFILEINFO>() };
    let expected_ms = (u32::from(helper_version_major()) << 16) | u32::from(helper_version_minor());
    assert_eq!(fixed.dwFileVersionMS, expected_ms);
    assert_eq!(fixed.dwFileVersionLS, 0);
    assert_eq!(fixed.dwProductVersionMS, expected_ms);
    assert_eq!(fixed.dwProductVersionLS, 0);
}
