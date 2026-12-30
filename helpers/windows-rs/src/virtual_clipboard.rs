// SPDX-License-Identifier: GPL-3.0-only
// Copyright (c) 2026 Derek Reynolds

//! In-memory files exposed through Windows' virtual-file clipboard formats.

use std::collections::BTreeSet;
use std::ffi::OsStr;
use std::path::Path;
use std::ptr;
use std::sync::{Arc, Mutex};

use crate::clip::FileDelivery;
use crate::core::DH_FILE_LIST_MAX;
use crate::file_naming::unused_file_name;

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum ReleaseState {
    WaitingForReaders,
    Released,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum VirtualSeek {
    Start,
    Current,
    End,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum VirtualStreamError {
    InvalidPosition,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct VirtualFile {
    pub name: String,
    pub size: u64,
    pub offset: u64,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum VirtualFileError {
    Empty,
    InvalidSizes,
    UnsafeName,
    NameTooLong,
}

#[derive(Clone)]
pub struct VirtualFileSet {
    files: Vec<VirtualFile>,
    data: Arc<SharedData>,
}

pub struct VirtualFileStream {
    data: Arc<SharedData>,
    start: usize,
    length: usize,
    position: u64,
}

struct SharedData {
    state: Mutex<DataState>,
}

struct DataState {
    bytes: Vec<u8>,
    released: bool,
    retired: bool,
    readers: usize,
}

impl VirtualFileSet {
    pub fn prepare(delivery: FileDelivery) -> Result<Self, VirtualFileError> {
        if delivery.files.is_empty() {
            return Err(VirtualFileError::Empty);
        }
        if delivery.files.len() > DH_FILE_LIST_MAX {
            return Err(VirtualFileError::InvalidSizes);
        }
        let mut normalized = Vec::with_capacity(delivery.files.len());
        let mut used = BTreeSet::new();
        let mut offset = 0u64;
        let mut total = 0u64;
        for file in delivery.files {
            total = total
                .checked_add(file.size)
                .ok_or(VirtualFileError::InvalidSizes)?;
            let name = unused_file_name(&file.name, &mut used);
            if Path::new(&name).file_name() != Some(OsStr::new(&name)) {
                return Err(VirtualFileError::UnsafeName);
            }
            if name.encode_utf16().count() >= 260 {
                return Err(VirtualFileError::NameTooLong);
            }
            normalized.push(VirtualFile {
                name,
                size: file.size,
                offset,
            });
            offset = total;
        }
        if total != delivery.bytes.len() as u64 {
            return Err(VirtualFileError::InvalidSizes);
        }
        Ok(Self {
            files: normalized,
            data: Arc::new(SharedData {
                state: Mutex::new(DataState {
                    bytes: delivery.bytes,
                    released: false,
                    retired: false,
                    readers: 0,
                }),
            }),
        })
    }

    pub fn files(&self) -> &[VirtualFile] {
        &self.files
    }

    pub fn open(&self, index: usize) -> Option<VirtualFileStream> {
        let file = self.files.get(index)?;
        let start = file.offset as usize;
        let length = file.size as usize;
        let mut state = self.data.lock();
        if state.retired {
            return None;
        }
        state.readers += 1;
        Some(VirtualFileStream {
            data: Arc::clone(&self.data),
            start,
            length,
            position: 0,
        })
    }

    pub fn is_released(&self) -> bool {
        self.data.lock().released
    }

    pub fn is_available(&self) -> bool {
        !self.data.lock().retired
    }

    pub fn retire(&self) -> ReleaseState {
        let mut state = self.data.lock();
        state.retired = true;
        if state.readers == 0 {
            release_bytes(&mut state);
            ReleaseState::Released
        } else {
            ReleaseState::WaitingForReaders
        }
    }
}

impl VirtualFileStream {
    pub fn len(&self) -> u64 {
        self.length as u64
    }

    pub fn position(&self) -> u64 {
        self.position
    }

    pub fn is_empty(&self) -> bool {
        self.length == 0
    }

    pub fn seek(
        &mut self,
        displacement: i64,
        origin: VirtualSeek,
    ) -> Result<u64, VirtualStreamError> {
        let base = match origin {
            VirtualSeek::Start => 0i128,
            VirtualSeek::Current => i128::from(self.position),
            VirtualSeek::End => i128::from(self.length as u64),
        };
        let position = base
            .checked_add(i128::from(displacement))
            .and_then(|position| u64::try_from(position).ok())
            .ok_or(VirtualStreamError::InvalidPosition)?;
        self.position = position;
        Ok(position)
    }

    pub fn clone_stream(&self) -> Option<Self> {
        let mut state = self.data.lock();
        if state.retired {
            return None;
        }
        state.readers += 1;
        Some(Self {
            data: Arc::clone(&self.data),
            start: self.start,
            length: self.length,
            position: self.position,
        })
    }

    pub fn read(&mut self, output: &mut [u8]) -> usize {
        let state = self.data.lock();
        let remaining = (self.length as u64).saturating_sub(self.position);
        let count = remaining.min(output.len() as u64) as usize;
        if count == 0 {
            return 0;
        }
        let start = self.start + self.position as usize;
        output[..count].copy_from_slice(&state.bytes[start..start + count]);
        self.position += count as u64;
        count
    }
}

impl Drop for VirtualFileStream {
    fn drop(&mut self) {
        let mut state = self.data.lock();
        state.readers -= 1;
        if state.retired && state.readers == 0 {
            release_bytes(&mut state);
        }
    }
}

fn release_bytes(state: &mut DataState) {
    let mut bytes = std::mem::take(&mut state.bytes);
    for byte in &mut bytes {
        unsafe {
            ptr::write_volatile(byte, 0);
        }
    }
    std::sync::atomic::compiler_fence(std::sync::atomic::Ordering::SeqCst);
    state.released = true;
}

impl SharedData {
    fn lock(&self) -> std::sync::MutexGuard<'_, DataState> {
        self.state
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
    }
}
