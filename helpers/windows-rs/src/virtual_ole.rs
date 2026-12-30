// SPDX-License-Identifier: GPL-3.0-only
// Copyright (c) 2026 Derek Reynolds

#![cfg(windows)]

//! OLE virtual-file clipboard formats backed by `VirtualFileSet`.

use std::ffi::c_void;
use std::mem::ManuallyDrop;
use std::ptr;
use std::sync::Mutex;

use windows::Win32::Foundation::{
    DATA_S_SAMEFORMATETC, DV_E_DVASPECT, DV_E_FORMATETC, DV_E_LINDEX, DV_E_TYMED, E_INVALIDARG,
    E_NOTIMPL, E_OUTOFMEMORY, HGLOBAL as WinHGLOBAL, S_FALSE, S_OK, STG_E_ACCESSDENIED,
    STG_E_INVALIDFUNCTION, STG_E_INVALIDPARAMETER,
};
use windows::Win32::System::Com::{
    DATADIR_GET, DVASPECT_CONTENT, FORMATETC, IAdviseSink, IDataObject, IDataObject_Impl,
    IEnumFORMATETC, IEnumFORMATETC_Impl, IEnumSTATDATA, ISequentialStream_Impl, IStream,
    IStream_Impl, STATFLAG, STATSTG, STGC, STGM_READ, STGMEDIUM, STGMEDIUM_0, STREAM_SEEK,
    STREAM_SEEK_CUR, STREAM_SEEK_END, STREAM_SEEK_SET, TYMED_HGLOBAL, TYMED_ISTREAM,
};
use windows::Win32::UI::Shell::{FD_FILESIZE, FD_UNICODE, FILEDESCRIPTORW, FILEGROUPDESCRIPTORW};
use windows::core::{Error, HRESULT, Interface, Ref, implement};
use windows_sys::Win32::Foundation::{GlobalFree, HGLOBAL, S_OK as WIN_S_OK};
use windows_sys::Win32::System::DataExchange::RegisterClipboardFormatW;
use windows_sys::Win32::System::Memory::{GMEM_MOVEABLE, GlobalAlloc, GlobalLock, GlobalUnlock};
use windows_sys::Win32::System::Ole::{OleIsCurrentClipboard, OleSetClipboard};
use windows_sys::core::{PCWSTR, w};

use crate::virtual_clipboard::{VirtualFile, VirtualFileSet, VirtualSeek, VirtualStreamError};

const FILEDESCRIPTORW_FORMAT_NAME: PCWSTR = w!("FileGroupDescriptorW");
const FILECONTENTS_FORMAT_NAME: PCWSTR = w!("FileContents");

pub(crate) trait VirtualClipboardApi {
    fn publish(&self, files: &VirtualFileSet) -> Option<Box<dyn PublishedVirtualClipboard>>;
}

pub(crate) trait PublishedVirtualClipboard {
    fn is_current(&self) -> bool;
    fn clear(&self) -> bool;
}

pub(crate) struct SystemVirtualClipboardApi;

impl VirtualClipboardApi for SystemVirtualClipboardApi {
    fn publish(&self, files: &VirtualFileSet) -> Option<Box<dyn PublishedVirtualClipboard>> {
        let object: IDataObject = VirtualDataObject {
            files: files.clone(),
            descriptor_format: virtual_clipboard_format(FILEDESCRIPTORW_FORMAT_NAME),
            contents_format: virtual_clipboard_format(FILECONTENTS_FORMAT_NAME),
        }
        .into();
        if unsafe { OleSetClipboard(object.as_raw()) } != WIN_S_OK {
            return None;
        }
        Some(Box::new(OlePublishedVirtualClipboard { object }))
    }
}

struct OlePublishedVirtualClipboard {
    object: IDataObject,
}

impl PublishedVirtualClipboard for OlePublishedVirtualClipboard {
    fn is_current(&self) -> bool {
        unsafe { OleIsCurrentClipboard(self.object.as_raw()) == WIN_S_OK }
    }

    fn clear(&self) -> bool {
        unsafe { OleSetClipboard(ptr::null_mut()) == WIN_S_OK }
    }
}

fn virtual_clipboard_format(name: PCWSTR) -> u16 {
    unsafe { RegisterClipboardFormatW(name) as u16 }
}

#[implement(IDataObject)]
struct VirtualDataObject {
    files: VirtualFileSet,
    descriptor_format: u16,
    contents_format: u16,
}

#[implement(IEnumFORMATETC)]
struct VirtualFormatEnumerator {
    formats: Vec<VirtualFormat>,
    next: Mutex<usize>,
}

#[derive(Clone, Copy)]
struct VirtualFormat {
    cf_format: u16,
    lindex: i32,
    tymed: u32,
}

impl VirtualFormat {
    fn as_formatetc(self) -> FORMATETC {
        formatetc(self.cf_format, self.tymed, self.lindex)
    }
}

#[implement(IStream)]
struct VirtualOleStream {
    stream: Mutex<crate::virtual_clipboard::VirtualFileStream>,
}

trait DescriptorMemory {
    fn allocate(&self, size: usize) -> HGLOBAL;
    fn lock(&self, block: HGLOBAL) -> *mut c_void;
    fn unlock(&self, block: HGLOBAL);
    fn free(&self, block: HGLOBAL);
}

struct SystemDescriptorMemory;

impl DescriptorMemory for SystemDescriptorMemory {
    fn allocate(&self, size: usize) -> HGLOBAL {
        unsafe { GlobalAlloc(GMEM_MOVEABLE, size) }
    }

    fn lock(&self, block: HGLOBAL) -> *mut c_void {
        unsafe { GlobalLock(block) }
    }

    fn unlock(&self, block: HGLOBAL) {
        unsafe {
            GlobalUnlock(block);
        }
    }

    fn free(&self, block: HGLOBAL) {
        unsafe {
            GlobalFree(block);
        }
    }
}

impl VirtualDataObject {
    fn formats(&self) -> Vec<VirtualFormat> {
        let mut formats = Vec::with_capacity(self.files.files().len() + 1);
        formats.push(VirtualFormat {
            cf_format: self.descriptor_format,
            lindex: -1,
            tymed: TYMED_HGLOBAL.0 as u32,
        });
        formats.extend((0..self.files.files().len()).map(|lindex| VirtualFormat {
            cf_format: self.contents_format,
            lindex: lindex as i32,
            tymed: TYMED_ISTREAM.0 as u32,
        }));
        formats
    }

    fn query_status(&self, value: *const FORMATETC) -> HRESULT {
        let Some(format) = (unsafe { value.as_ref() }) else {
            return E_INVALIDARG;
        };
        if format.dwAspect != DVASPECT_CONTENT.0 {
            return DV_E_DVASPECT;
        }
        if !format.ptd.is_null() {
            return DV_E_FORMATETC;
        }
        if format.cfFormat == self.descriptor_format {
            if format.lindex != -1 {
                DV_E_LINDEX
            } else if format.tymed & TYMED_HGLOBAL.0 as u32 == 0 {
                DV_E_TYMED
            } else {
                S_OK
            }
        } else if format.cfFormat == self.contents_format {
            if format.lindex < 0 || format.lindex as usize >= self.files.files().len() {
                DV_E_LINDEX
            } else if format.tymed & TYMED_ISTREAM.0 as u32 == 0 {
                DV_E_TYMED
            } else {
                S_OK
            }
        } else {
            DV_E_FORMATETC
        }
    }
}

impl IDataObject_Impl for VirtualDataObject_Impl {
    fn GetData(&self, pformatetcin: *const FORMATETC) -> windows::core::Result<STGMEDIUM> {
        if pformatetcin.is_null() {
            return Err(Error::from_hresult(E_INVALIDARG));
        }
        let format = unsafe { &*pformatetcin };
        let status = self.query_status(pformatetcin);
        if status != S_OK {
            return Err(Error::from_hresult(status));
        }
        if format.cfFormat == self.descriptor_format {
            return descriptor_medium(&self.files);
        }
        let index = format.lindex as usize;
        let Some(stream) = self.files.open(index) else {
            return Err(Error::from_hresult(DV_E_LINDEX));
        };
        let stream: IStream = VirtualOleStream {
            stream: Mutex::new(stream),
        }
        .into();
        Ok(STGMEDIUM {
            tymed: TYMED_ISTREAM.0 as u32,
            u: STGMEDIUM_0 {
                pstm: ManuallyDrop::new(Some(stream)),
            },
            pUnkForRelease: ManuallyDrop::new(None),
        })
    }

    fn GetDataHere(
        &self,
        _pformatetc: *const FORMATETC,
        _pmedium: *mut STGMEDIUM,
    ) -> windows::core::Result<()> {
        Err(Error::from_hresult(E_NOTIMPL))
    }

    fn QueryGetData(&self, pformatetc: *const FORMATETC) -> HRESULT {
        self.query_status(pformatetc)
    }

    fn GetCanonicalFormatEtc(
        &self,
        pformatectin: *const FORMATETC,
        pformatectout: *mut FORMATETC,
    ) -> HRESULT {
        if pformatectin.is_null() || pformatectout.is_null() {
            return E_INVALIDARG;
        }
        unsafe {
            ptr::copy_nonoverlapping(pformatectin, pformatectout, 1);
            (*pformatectout).ptd = ptr::null_mut();
        }
        DATA_S_SAMEFORMATETC
    }

    fn SetData(
        &self,
        _pformatetc: *const FORMATETC,
        _pmedium: *const STGMEDIUM,
        _frelease: windows::core::BOOL,
    ) -> windows::core::Result<()> {
        Err(Error::from_hresult(E_NOTIMPL))
    }

    fn EnumFormatEtc(&self, dwdirection: u32) -> windows::core::Result<IEnumFORMATETC> {
        if dwdirection != DATADIR_GET.0 as u32 {
            return Err(Error::from_hresult(E_NOTIMPL));
        }
        Ok(VirtualFormatEnumerator {
            formats: self.formats(),
            next: Mutex::new(0),
        }
        .into())
    }

    fn DAdvise(
        &self,
        _pformatetc: *const FORMATETC,
        _advf: u32,
        _padvsink: Ref<IAdviseSink>,
    ) -> windows::core::Result<u32> {
        Err(Error::from_hresult(E_NOTIMPL))
    }

    fn DUnadvise(&self, _dwconnection: u32) -> windows::core::Result<()> {
        Err(Error::from_hresult(E_NOTIMPL))
    }

    fn EnumDAdvise(&self) -> windows::core::Result<IEnumSTATDATA> {
        Err(Error::from_hresult(E_NOTIMPL))
    }
}

impl IEnumFORMATETC_Impl for VirtualFormatEnumerator_Impl {
    fn Next(&self, celt: u32, rgelt: *mut FORMATETC, pceltfetched: *mut u32) -> HRESULT {
        if celt > 0 && rgelt.is_null() {
            return E_INVALIDARG;
        }
        let mut next = self
            .next
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let count = celt as usize;
        if *next >= self.formats.len() {
            if !pceltfetched.is_null() {
                unsafe { *pceltfetched = 0 };
            }
            return S_FALSE;
        }
        let available = self.formats.len() - *next;
        let copied = count.min(available);
        unsafe {
            for (offset, format) in self.formats[*next..*next + copied].iter().enumerate() {
                rgelt.add(offset).write(format.as_formatetc());
            }
            if !pceltfetched.is_null() {
                *pceltfetched = copied as u32;
            }
        }
        *next += copied;
        if copied == count { S_OK } else { S_FALSE }
    }

    fn Skip(&self, celt: u32) -> windows::core::Result<()> {
        let mut next = self
            .next
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        *next = (*next)
            .saturating_add(celt as usize)
            .min(self.formats.len());
        Ok(())
    }

    fn Reset(&self) -> windows::core::Result<()> {
        let mut next = self
            .next
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        *next = 0;
        Ok(())
    }

    fn Clone(&self) -> windows::core::Result<IEnumFORMATETC> {
        let next = self
            .next
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        Ok(VirtualFormatEnumerator {
            formats: self.formats.clone(),
            next: Mutex::new(*next),
        }
        .into())
    }
}

impl ISequentialStream_Impl for VirtualOleStream_Impl {
    fn Read(&self, pv: *mut c_void, cb: u32, pcbread: *mut u32) -> HRESULT {
        if cb > 0 && pv.is_null() {
            return E_INVALIDARG;
        }
        let mut stream = self
            .stream
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let bytes = if cb == 0 {
            &mut []
        } else {
            unsafe { std::slice::from_raw_parts_mut(pv.cast::<u8>(), cb as usize) }
        };
        let count = stream.read(bytes);
        if !pcbread.is_null() {
            unsafe { *pcbread = count as u32 };
        }
        if count == cb as usize { S_OK } else { S_FALSE }
    }

    fn Write(&self, _pv: *const c_void, _cb: u32, _pcbwritten: *mut u32) -> HRESULT {
        STG_E_ACCESSDENIED
    }
}

impl IStream_Impl for VirtualOleStream_Impl {
    fn Seek(
        &self,
        dlibmove: i64,
        dworigin: STREAM_SEEK,
        plibnewposition: *mut u64,
    ) -> windows::core::Result<()> {
        let origin = if dworigin == STREAM_SEEK_SET {
            VirtualSeek::Start
        } else if dworigin == STREAM_SEEK_CUR {
            VirtualSeek::Current
        } else if dworigin == STREAM_SEEK_END {
            VirtualSeek::End
        } else {
            return Err(Error::from_hresult(STG_E_INVALIDFUNCTION));
        };
        let mut stream = self
            .stream
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let position = stream.seek(dlibmove, origin).map_err(|error| match error {
            VirtualStreamError::InvalidPosition => Error::from_hresult(STG_E_INVALIDFUNCTION),
        })?;
        if !plibnewposition.is_null() {
            unsafe { *plibnewposition = position };
        }
        Ok(())
    }

    fn SetSize(&self, _libnewsize: u64) -> windows::core::Result<()> {
        Err(Error::from_hresult(STG_E_ACCESSDENIED))
    }

    fn CopyTo(
        &self,
        _pstm: Ref<IStream>,
        _cb: u64,
        _pcbread: *mut u64,
        _pcbwritten: *mut u64,
    ) -> windows::core::Result<()> {
        Err(Error::from_hresult(E_NOTIMPL))
    }

    fn Commit(&self, _grfcommitflags: &STGC) -> windows::core::Result<()> {
        Err(Error::from_hresult(E_NOTIMPL))
    }

    fn Revert(&self) -> windows::core::Result<()> {
        Err(Error::from_hresult(E_NOTIMPL))
    }

    fn LockRegion(
        &self,
        _liboffset: u64,
        _cb: u64,
        _dwlocktype: &windows::Win32::System::Com::LOCKTYPE,
    ) -> windows::core::Result<()> {
        Err(Error::from_hresult(STG_E_INVALIDFUNCTION))
    }

    fn UnlockRegion(
        &self,
        _liboffset: u64,
        _cb: u64,
        _dwlocktype: u32,
    ) -> windows::core::Result<()> {
        Err(Error::from_hresult(STG_E_INVALIDFUNCTION))
    }

    fn Stat(&self, pstatstg: *mut STATSTG, _grfstatflag: &STATFLAG) -> windows::core::Result<()> {
        if pstatstg.is_null() {
            return Err(Error::from_hresult(STG_E_INVALIDPARAMETER));
        }
        let stream = self
            .stream
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        unsafe {
            *pstatstg = STATSTG {
                cbSize: stream.len(),
                r#type: windows::Win32::System::Com::STGTY_STREAM.0 as u32,
                grfMode: STGM_READ,
                ..STATSTG::default()
            };
        }
        Ok(())
    }

    fn Clone(&self) -> windows::core::Result<IStream> {
        let stream = self
            .stream
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let Some(stream) = stream.clone_stream() else {
            return Err(Error::from_hresult(STG_E_ACCESSDENIED));
        };
        Ok(VirtualOleStream {
            stream: Mutex::new(stream),
        }
        .into())
    }
}

fn formatetc(format: u16, tymed: u32, lindex: i32) -> FORMATETC {
    FORMATETC {
        cfFormat: format,
        ptd: ptr::null_mut(),
        dwAspect: DVASPECT_CONTENT.0,
        lindex,
        tymed,
    }
}

fn descriptor_medium(files: &VirtualFileSet) -> windows::core::Result<STGMEDIUM> {
    descriptor_medium_with(files.files(), &SystemDescriptorMemory)
}

fn descriptor_medium_with(
    files: &[VirtualFile],
    memory: &dyn DescriptorMemory,
) -> windows::core::Result<STGMEDIUM> {
    let size = descriptor_size(files.len()).ok_or_else(|| Error::from_hresult(E_OUTOFMEMORY))?;
    let block = memory.allocate(size);
    if block.is_null() {
        return Err(Error::from_hresult(E_OUTOFMEMORY));
    }
    let bytes = memory.lock(block).cast::<u8>();
    if bytes.is_null() {
        memory.free(block);
        return Err(Error::from_hresult(E_OUTOFMEMORY));
    }
    unsafe {
        ptr::write_bytes(bytes, 0, size);
        ptr::write_unaligned(bytes.cast::<u32>(), files.len() as u32);
        for (index, file) in files.iter().enumerate() {
            let at = bytes
                .add(std::mem::size_of::<u32>() + index * std::mem::size_of::<FILEDESCRIPTORW>());
            write_descriptor(at, file.name.encode_utf16(), file.size);
        }
        memory.unlock(block);
    }
    Ok(STGMEDIUM {
        tymed: TYMED_HGLOBAL.0 as u32,
        u: STGMEDIUM_0 {
            hGlobal: WinHGLOBAL(block),
        },
        pUnkForRelease: ManuallyDrop::new(None),
    })
}

fn descriptor_size(count: usize) -> Option<usize> {
    if count == 0 {
        return None;
    }
    let group_header_size =
        std::mem::size_of::<FILEGROUPDESCRIPTORW>() - std::mem::size_of::<FILEDESCRIPTORW>();
    count
        .checked_mul(std::mem::size_of::<FILEDESCRIPTORW>())?
        .checked_add(group_header_size)
}

unsafe fn write_descriptor(destination: *mut u8, name: impl Iterator<Item = u16>, size: u64) {
    let descriptor = FILEDESCRIPTORW {
        dwFlags: (FD_FILESIZE.0 | FD_UNICODE.0) as u32,
        nFileSizeHigh: (size >> 32) as u32,
        nFileSizeLow: size as u32,
        ..FILEDESCRIPTORW::default()
    };
    unsafe {
        ptr::write_unaligned(destination.cast::<FILEDESCRIPTORW>(), descriptor);
        let destination = destination
            .add(std::mem::offset_of!(FILEDESCRIPTORW, cFileName))
            .cast::<u16>();
        for (index, unit) in name.take(259).enumerate() {
            ptr::write_unaligned(destination.add(index), unit);
        }
    }
}

#[cfg(test)]
mod tests {
    use std::cell::Cell;
    use std::rc::Rc;
    use std::sync::Mutex;

    use windows::Win32::System::Com::{
        DATADIR_SET, DVTARGETDEVICE, LOCKTYPE, STGC_DEFAULT, TYMED_HGLOBAL, TYMED_ISTREAM,
    };
    use windows::Win32::System::Ole::ReleaseStgMedium;
    use windows_sys::Win32::System::Ole::{OleInitialize, OleUninitialize};

    use super::*;

    const DESCRIPTOR: u16 = 0xC101;
    const CONTENTS: u16 = 0xC102;
    static OLE_TEST_LOCK: Mutex<()> = Mutex::new(());

    struct ScriptedDescriptorMemory {
        allocation: HGLOBAL,
        locked: *mut c_void,
        unlocked: Rc<Cell<bool>>,
        freed: Rc<Cell<bool>>,
    }

    impl DescriptorMemory for ScriptedDescriptorMemory {
        fn allocate(&self, _size: usize) -> HGLOBAL {
            self.allocation
        }

        fn lock(&self, _block: HGLOBAL) -> *mut c_void {
            self.locked
        }

        fn unlock(&self, _block: HGLOBAL) {
            self.unlocked.set(true);
        }

        fn free(&self, _block: HGLOBAL) {
            self.freed.set(true);
        }
    }

    fn files() -> VirtualFileSet {
        VirtualFileSet::prepare(crate::clip::FileDelivery {
            files: vec![
                crate::clip::FileEntry {
                    name: "first.txt".to_owned(),
                    size: 5,
                },
                crate::clip::FileEntry {
                    name: "second.bin".to_owned(),
                    size: 6,
                },
            ],
            bytes: b"xxxxxyyyyyy".to_vec(),
        })
        .unwrap()
    }

    fn object() -> IDataObject {
        VirtualDataObject {
            files: files(),
            descriptor_format: DESCRIPTOR,
            contents_format: CONTENTS,
        }
        .into()
    }

    fn at<T>(pointer: *const u8) -> T {
        unsafe { pointer.cast::<T>().read_unaligned() }
    }

    fn error_code<T>(result: windows::core::Result<T>) -> HRESULT {
        result
            .err()
            .expect("the COM call unexpectedly succeeded")
            .code()
    }

    #[test]
    fn descriptor_and_content_formats_expose_repeatable_virtual_paste_reads() {
        let object = object();
        let descriptor = formatetc(DESCRIPTOR, TYMED_HGLOBAL.0 as u32, -1);
        assert_eq!(unsafe { object.QueryGetData(&descriptor) }, S_OK);
        let mut medium = unsafe { object.GetData(&descriptor) }.unwrap();
        assert_eq!(medium.tymed, TYMED_HGLOBAL.0 as u32);
        let block = unsafe { medium.u.hGlobal.0 };
        let bytes = unsafe { GlobalLock(block) }.cast::<u8>();
        assert!(!bytes.is_null());
        assert_eq!(unsafe { ptr::read_unaligned(bytes.cast::<u32>()) }, 2);
        let first = at::<FILEDESCRIPTORW>(unsafe { bytes.add(std::mem::size_of::<u32>()) });
        let first_flags = first.dwFlags;
        let first_high = first.nFileSizeHigh;
        let first_low = first.nFileSizeLow;
        assert_eq!(first_flags, (FD_FILESIZE.0 | FD_UNICODE.0) as u32);
        assert_eq!(first_high, 0);
        assert_eq!(first_low, 5);
        let first_name = unsafe {
            let name = bytes
                .add(std::mem::size_of::<u32>())
                .add(std::mem::offset_of!(FILEDESCRIPTORW, cFileName))
                .cast::<u16>();
            std::slice::from_raw_parts(name, 9)
        };
        assert_eq!(String::from_utf16_lossy(first_name), "first.txt");
        let second = at::<FILEDESCRIPTORW>(unsafe {
            bytes.add(std::mem::size_of::<u32>() + std::mem::size_of::<FILEDESCRIPTORW>())
        });
        let second_high = second.nFileSizeHigh;
        let second_low = second.nFileSizeLow;
        assert_eq!(second_high, 0);
        assert_eq!(second_low, 6);
        unsafe { GlobalUnlock(block) };
        unsafe { ReleaseStgMedium(&mut medium) };

        let mut large_descriptor = [0u8; std::mem::size_of::<FILEDESCRIPTORW>()];
        unsafe {
            write_descriptor(
                large_descriptor.as_mut_ptr(),
                "large.bin".encode_utf16(),
                0x1_0000_0002,
            );
        }
        let large = at::<FILEDESCRIPTORW>(large_descriptor.as_ptr());
        let large_high = large.nFileSizeHigh;
        let large_low = large.nFileSizeLow;
        assert_eq!(large_high, 1);
        assert_eq!(large_low, 2);

        let contents = formatetc(CONTENTS, TYMED_ISTREAM.0 as u32, 0);
        for _ in 0..2 {
            let mut medium = unsafe { object.GetData(&contents) }.unwrap();
            assert_eq!(medium.tymed, TYMED_ISTREAM.0 as u32);
            let stream = unsafe { medium.u.pstm.as_ref().unwrap().clone() };
            let mut output = [0; 5];
            let mut read = 0;
            assert_eq!(
                unsafe {
                    stream.Read(
                        output.as_mut_ptr().cast(),
                        output.len() as u32,
                        Some(&mut read),
                    )
                },
                S_OK
            );
            assert_eq!(read, 5);
            assert_eq!(&output, b"xxxxx");
            unsafe { ReleaseStgMedium(&mut medium) };
        }
    }

    #[test]
    fn descriptor_allocation_and_global_lock_failures_are_reported_without_leaks() {
        let files = files();
        let size = descriptor_size(files.files().len()).unwrap();
        let system = SystemDescriptorMemory;
        let block = system.allocate(1);
        assert!(!block.is_null());
        system.free(block);

        let mut storage = vec![0u8; size];
        let unlocked = Rc::new(Cell::new(false));
        let freed = Rc::new(Cell::new(false));
        let memory = ScriptedDescriptorMemory {
            allocation: storage.as_mut_ptr().cast(),
            locked: storage.as_mut_ptr().cast(),
            unlocked: Rc::clone(&unlocked),
            freed: Rc::clone(&freed),
        };

        let medium = descriptor_medium_with(files.files(), &memory).unwrap();
        assert_eq!(medium.tymed, TYMED_HGLOBAL.0 as u32);
        assert!(unlocked.get());
        assert!(!freed.get());

        let freed = Rc::new(Cell::new(false));
        let memory = ScriptedDescriptorMemory {
            allocation: 1usize as HGLOBAL,
            locked: ptr::null_mut(),
            unlocked: Rc::new(Cell::new(false)),
            freed: Rc::clone(&freed),
        };
        assert_eq!(
            error_code(descriptor_medium_with(files.files(), &memory)),
            E_OUTOFMEMORY
        );
        assert!(freed.get());

        let memory = ScriptedDescriptorMemory {
            allocation: ptr::null_mut(),
            locked: ptr::null_mut(),
            unlocked: Rc::new(Cell::new(false)),
            freed: Rc::new(Cell::new(false)),
        };
        assert_eq!(
            error_code(descriptor_medium_with(files.files(), &memory)),
            E_OUTOFMEMORY
        );
        assert_eq!(
            error_code(descriptor_medium_with(&[], &memory)),
            E_OUTOFMEMORY
        );

        assert_eq!(descriptor_size(0), None);
        assert_eq!(descriptor_size(usize::MAX), None);
        assert_eq!(
            descriptor_size(usize::MAX / std::mem::size_of::<FILEDESCRIPTORW>() + 1),
            None
        );
    }

    #[test]
    fn format_enumerator_supports_get_skip_reset_clone_and_exhaustion() {
        let object = object();
        assert!(unsafe { object.EnumFormatEtc(DATADIR_SET.0 as u32) }.is_err());
        let enumerator = unsafe { object.EnumFormatEtc(DATADIR_GET.0 as u32) }.unwrap();
        let cloned = unsafe { enumerator.Clone() }.unwrap();
        assert_eq!(
            unsafe {
                (Interface::vtable(&enumerator).Next)(
                    Interface::as_raw(&enumerator),
                    1,
                    ptr::null_mut(),
                    ptr::null_mut(),
                )
            },
            E_INVALIDARG
        );
        let mut formats = [FORMATETC::default(); 3];
        let mut fetched = 0;
        assert_eq!(
            unsafe { enumerator.Next(&mut formats, Some(&mut fetched)) },
            S_OK
        );
        assert_eq!(fetched, 3);
        assert_eq!(formats[0].cfFormat, DESCRIPTOR);
        assert_eq!(formats[1].cfFormat, CONTENTS);
        assert_eq!(formats[1].lindex, 0);
        assert_eq!(formats[2].cfFormat, CONTENTS);
        assert_eq!(formats[2].lindex, 1);
        for format in &formats {
            assert_eq!(unsafe { object.QueryGetData(format) }, S_OK);
        }
        assert_eq!(
            unsafe { enumerator.Next(&mut formats[..1], Some(&mut fetched)) },
            S_FALSE
        );
        assert_eq!(fetched, 0);

        unsafe { cloned.Skip(1).unwrap() };
        let mut second = [FORMATETC::default(); 1];
        assert_eq!(
            unsafe { cloned.Next(&mut second, Some(&mut fetched)) },
            S_OK
        );
        assert_eq!(second[0].cfFormat, CONTENTS);
        unsafe { cloned.Reset().unwrap() };
        assert_eq!(unsafe { cloned.Next(&mut second, None) }, S_OK);
        assert_eq!(second[0].cfFormat, DESCRIPTOR);
        unsafe { cloned.Reset().unwrap() };
        let mut pair = [FORMATETC::default(); 2];
        assert_eq!(unsafe { cloned.Next(&mut pair, Some(&mut fetched)) }, S_OK);
        assert_eq!(fetched, 2);
        assert_eq!(
            unsafe { cloned.Next(&mut second, Some(&mut fetched)) },
            S_FALSE
        );
        assert_eq!(fetched, 1);
    }

    #[test]
    fn unsupported_data_object_requests_return_specific_com_failures() {
        let object = object();
        assert!(unsafe { object.GetData(ptr::null()) }.is_err());
        assert_eq!(unsafe { object.QueryGetData(ptr::null()) }, E_INVALIDARG);

        let unknown = formatetc(0xFFFF, TYMED_HGLOBAL.0 as u32, -1);
        assert_eq!(unsafe { object.QueryGetData(&unknown) }, DV_E_FORMATETC);
        assert!(unsafe { object.GetData(&unknown) }.is_err());

        let bad_aspect = FORMATETC {
            dwAspect: DVASPECT_CONTENT.0 + 1,
            ..formatetc(DESCRIPTOR, TYMED_HGLOBAL.0 as u32, -1)
        };
        assert_eq!(unsafe { object.QueryGetData(&bad_aspect) }, DV_E_DVASPECT);
        assert_eq!(
            error_code(unsafe { object.GetData(&bad_aspect) }),
            DV_E_DVASPECT
        );

        let with_device = FORMATETC {
            ptd: ptr::null_mut::<DVTARGETDEVICE>().wrapping_add(1),
            ..formatetc(DESCRIPTOR, TYMED_HGLOBAL.0 as u32, -1)
        };
        assert_eq!(unsafe { object.QueryGetData(&with_device) }, DV_E_FORMATETC);

        let bad_descriptor_index = formatetc(DESCRIPTOR, TYMED_HGLOBAL.0 as u32, 0);
        assert_eq!(
            unsafe { object.QueryGetData(&bad_descriptor_index) },
            DV_E_LINDEX
        );
        assert_eq!(
            error_code(unsafe { object.GetData(&bad_descriptor_index) }),
            DV_E_LINDEX
        );

        let bad_descriptor_tymed = formatetc(DESCRIPTOR, TYMED_ISTREAM.0 as u32, -1);
        assert_eq!(
            unsafe { object.QueryGetData(&bad_descriptor_tymed) },
            DV_E_TYMED
        );
        assert_eq!(
            error_code(unsafe { object.GetData(&bad_descriptor_tymed) }),
            DV_E_TYMED
        );

        let bad_contents_index = formatetc(CONTENTS, TYMED_ISTREAM.0 as u32, 2);
        assert_eq!(
            unsafe { object.QueryGetData(&bad_contents_index) },
            DV_E_LINDEX
        );
        assert_eq!(
            error_code(unsafe { object.GetData(&bad_contents_index) }),
            DV_E_LINDEX
        );

        let negative_contents_index = formatetc(CONTENTS, TYMED_ISTREAM.0 as u32, -1);
        assert_eq!(
            unsafe { object.QueryGetData(&negative_contents_index) },
            DV_E_LINDEX
        );
        assert_eq!(
            error_code(unsafe { object.GetData(&negative_contents_index) }),
            DV_E_LINDEX
        );

        let bad_contents_tymed = formatetc(CONTENTS, TYMED_HGLOBAL.0 as u32, 0);
        assert_eq!(
            unsafe { object.QueryGetData(&bad_contents_tymed) },
            DV_E_TYMED
        );
        assert_eq!(
            error_code(unsafe { object.GetData(&bad_contents_tymed) }),
            DV_E_TYMED
        );

        let valid = formatetc(DESCRIPTOR, TYMED_HGLOBAL.0 as u32, -1);
        let mut medium = STGMEDIUM::default();
        assert_eq!(
            unsafe { object.GetDataHere(&valid, &mut medium) }
                .unwrap_err()
                .code(),
            E_NOTIMPL
        );
        assert_eq!(
            unsafe { object.SetData(&valid, &medium, false) }
                .unwrap_err()
                .code(),
            E_NOTIMPL
        );
        assert_eq!(
            unsafe { object.DAdvise(&valid, 0, None::<&IAdviseSink>) }
                .unwrap_err()
                .code(),
            E_NOTIMPL
        );
        assert_eq!(
            unsafe { object.DUnadvise(1) }.unwrap_err().code(),
            E_NOTIMPL
        );
        assert_eq!(
            unsafe { object.EnumDAdvise() }.unwrap_err().code(),
            E_NOTIMPL
        );

        let mut canonical = FORMATETC::default();
        assert_eq!(
            unsafe { object.GetCanonicalFormatEtc(ptr::null(), &mut canonical) },
            E_INVALIDARG
        );
        assert_eq!(
            unsafe { object.GetCanonicalFormatEtc(&valid, ptr::null_mut()) },
            E_INVALIDARG
        );
        assert_eq!(
            unsafe { object.GetCanonicalFormatEtc(&valid, &mut canonical) },
            DATA_S_SAMEFORMATETC
        );
        assert!(canonical.ptd.is_null());
    }

    #[test]
    fn virtual_stream_implements_read_seek_stat_clone_and_read_only_failures() {
        let object = object();
        let mut medium =
            unsafe { object.GetData(&formatetc(CONTENTS, TYMED_ISTREAM.0 as u32, 0)) }.unwrap();
        let stream = unsafe { medium.u.pstm.as_ref().unwrap().clone() };

        let mut byte = 0;
        let mut read = 0;
        assert_eq!(
            unsafe { stream.Read((&mut byte as *mut u8).cast(), 1, Some(&mut read),) },
            S_OK
        );
        assert_eq!(read, 1);
        assert_eq!(byte, b'x');

        let mut position = 0;
        unsafe { stream.Seek(-1, STREAM_SEEK_CUR, Some(&mut position)) }.unwrap();
        assert_eq!(position, 0);
        unsafe { stream.Seek(4, STREAM_SEEK_END, None) }.unwrap();
        unsafe { stream.Seek(-4, STREAM_SEEK_END, Some(&mut position)) }.unwrap();
        assert_eq!(position, 1);
        let mut remaining = [0; 5];
        assert_eq!(
            unsafe { stream.Read(remaining.as_mut_ptr().cast(), 5, Some(&mut read)) },
            S_FALSE
        );
        assert_eq!(read, 4);
        assert_eq!(&remaining, b"xxxx\0");
        assert_eq!(
            unsafe { stream.Read((&mut byte as *mut u8).cast(), 1, Some(&mut read)) },
            S_FALSE
        );
        assert_eq!(read, 0);
        assert_eq!(
            unsafe { stream.Seek(1, STREAM_SEEK(99), None) }
                .unwrap_err()
                .code(),
            STG_E_INVALIDFUNCTION
        );
        assert_eq!(
            unsafe { stream.Seek(-1, STREAM_SEEK_SET, None) }
                .unwrap_err()
                .code(),
            STG_E_INVALIDFUNCTION
        );

        let mut stat = STATSTG::default();
        unsafe { stream.Stat(&mut stat, STATFLAG(0)) }.unwrap();
        assert_eq!(stat.cbSize, 5);
        assert_eq!(
            stat.r#type,
            windows::Win32::System::Com::STGTY_STREAM.0 as u32
        );
        assert_eq!(
            unsafe { stream.Stat(ptr::null_mut(), STATFLAG(0)) }
                .unwrap_err()
                .code(),
            STG_E_INVALIDPARAMETER
        );

        let cloned = unsafe { stream.Clone() }.unwrap();
        assert_eq!(
            unsafe { stream.Write(ptr::null(), 0, None) },
            STG_E_ACCESSDENIED
        );
        assert_eq!(
            unsafe { stream.Read(ptr::null_mut(), 1, None) },
            E_INVALIDARG
        );
        assert_eq!(unsafe { stream.Read(ptr::null_mut(), 0, None) }, S_OK);
        assert_eq!(
            unsafe { stream.SetSize(1) }.unwrap_err().code(),
            STG_E_ACCESSDENIED
        );
        assert_eq!(
            unsafe { stream.CopyTo(None::<&IStream>, 1, None, None) }
                .unwrap_err()
                .code(),
            E_NOTIMPL
        );
        assert_eq!(
            unsafe { stream.Commit(STGC_DEFAULT) }.unwrap_err().code(),
            E_NOTIMPL
        );
        assert_eq!(unsafe { stream.Revert() }.unwrap_err().code(), E_NOTIMPL);
        assert_eq!(
            unsafe { stream.LockRegion(0, 1, LOCKTYPE(1)) }
                .unwrap_err()
                .code(),
            STG_E_INVALIDFUNCTION
        );
        assert_eq!(
            unsafe { stream.UnlockRegion(0, 1, 1) }.unwrap_err().code(),
            STG_E_INVALIDFUNCTION
        );
        drop(cloned);
        unsafe { ReleaseStgMedium(&mut medium) };

        let files = files();
        files.retire();
        let retired = files.open(0);
        assert!(retired.is_none());
    }

    #[test]
    fn a_retired_virtual_generation_refuses_new_stream_and_clone_requests() {
        let set = files();
        let object: IDataObject = VirtualDataObject {
            files: set.clone(),
            descriptor_format: DESCRIPTOR,
            contents_format: CONTENTS,
        }
        .into();
        let mut medium =
            unsafe { object.GetData(&formatetc(CONTENTS, TYMED_ISTREAM.0 as u32, 0)) }.unwrap();
        let stream = unsafe { medium.u.pstm.as_ref().unwrap().clone() };
        set.retire();

        assert_eq!(
            unsafe { stream.Clone() }.unwrap_err().code(),
            STG_E_ACCESSDENIED
        );
        assert_eq!(
            error_code(unsafe { object.GetData(&formatetc(CONTENTS, TYMED_ISTREAM.0 as u32, 0,)) }),
            DV_E_LINDEX
        );
        unsafe { ReleaseStgMedium(&mut medium) };
    }

    #[test]
    fn system_ole_backend_reports_success_and_failures_without_leaking_foreign_clipboard_data() {
        let _guard = OLE_TEST_LOCK.lock().unwrap();
        assert_eq!(unsafe { OleInitialize(ptr::null()) }, 0);

        let api = SystemVirtualClipboardApi;
        let first = files();
        let publication = api.publish(&first).expect("OLE accepts the virtual data");
        assert!(publication.is_current());
        let second = files();
        let replacement = api
            .publish(&second)
            .expect("OLE accepts another generation");
        assert!(replacement.is_current());
        assert!(
            !publication.is_current(),
            "S_FALSE from OleIsCurrentClipboard means the replaced generation is no longer current"
        );
        drop(replacement);

        assert!(publication.clear());
        assert!(!publication.is_current());
        let third = files();
        let publication = api.publish(&third).expect("OLE accepts another generation");
        assert!(publication.is_current());

        unsafe { OleUninitialize() };
        assert!(!publication.is_current());
        assert!(!publication.clear());
        drop(publication);

        std::thread::spawn(|| {
            assert!(
                SystemVirtualClipboardApi.publish(&files()).is_none(),
                "publication without OLE initialization falls back instead of failing silently"
            );
        })
        .join()
        .unwrap();
    }
}
