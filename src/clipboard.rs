//! Windows clipboard helper (UTF-16 / CF_UNICODETEXT) with zero dependencies.
//! Enforces strict size caps, `GlobalSize` read bounds, and leak-free `GlobalFree`/`CloseClipboard` guards.

use std::ffi::c_void;
use windows_sys::Win32::Foundation::{GlobalFree, HWND};
use windows_sys::Win32::System::DataExchange::{
    CloseClipboard, EmptyClipboard, GetClipboardData, OpenClipboard, SetClipboardData,
};
use windows_sys::Win32::System::Memory::{GMEM_MOVEABLE, GlobalAlloc, GlobalLock, GlobalSize, GlobalUnlock};

const CF_UNICODETEXT: u32 = 13;
const MAX_COPY_BYTES: usize = 1_048_576;
const MAX_COPY_UTF16_UNITS: usize = 262_144;
const MAX_PASTE_UTF16_UNITS: usize = 65_536;

struct ClipboardGuard;

impl Drop for ClipboardGuard {
    fn drop(&mut self) {
        unsafe {
            CloseClipboard();
        }
    }
}

pub fn copy_text(hwnd: HWND, text: &str) -> bool {
    if text.is_empty() || text.len() > MAX_COPY_BYTES {
        return false;
    }
    let mut wide: Vec<u16> = Vec::with_capacity(text.len().min(MAX_COPY_UTF16_UNITS) + 1);
    for u in text.encode_utf16() {
        if wide.len() >= MAX_COPY_UTF16_UNITS {
            return false;
        }
        wide.push(u);
    }
    wide.push(0);
    let Some(bytes) = wide.len().checked_mul(2) else {
        return false;
    };

    unsafe {
        // Allocate and populate the movable global buffer BEFORE opening/emptying clipboard
        // so allocation failures never wipe the user's existing clipboard contents.
        let hmem = GlobalAlloc(GMEM_MOVEABLE, bytes);
        if hmem.is_null() {
            return false;
        }
        let ptr = GlobalLock(hmem) as *mut u16;
        if ptr.is_null() {
            GlobalFree(hmem);
            return false;
        }
        std::ptr::copy_nonoverlapping(wide.as_ptr(), ptr, wide.len());
        GlobalUnlock(hmem);

        if OpenClipboard(hwnd) == 0 {
            GlobalFree(hmem);
            return false;
        }
        let _guard = ClipboardGuard;
        if EmptyClipboard() == 0 {
            GlobalFree(hmem);
            return false;
        }
        if SetClipboardData(CF_UNICODETEXT, hmem as *mut c_void).is_null() {
            // OS did not take ownership of `hmem` when SetClipboardData fails.
            GlobalFree(hmem);
            return false;
        }
        true
    }
}

pub fn paste_text(hwnd: HWND) -> Option<String> {
    unsafe {
        if OpenClipboard(hwnd) == 0 {
            return None;
        }
        let _guard = ClipboardGuard;
        let h = GetClipboardData(CF_UNICODETEXT);
        if h.is_null() {
            return None;
        }
        let byte_size = GlobalSize(h);
        if byte_size < 2 {
            return None;
        }
        let max_units = (byte_size / 2).min(MAX_PASTE_UTF16_UNITS);
        let ptr = GlobalLock(h) as *const u16;
        if ptr.is_null() {
            return None;
        }
        let mut len = 0usize;
        while len < max_units && *ptr.add(len) != 0 {
            len += 1;
        }
        let slice = std::slice::from_raw_parts(ptr, len);
        let s = String::from_utf16_lossy(slice);
        GlobalUnlock(h);
        Some(s)
    }
}
