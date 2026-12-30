pub mod api;
mod frb_generated;

use std::alloc::{Layout, alloc, dealloc};
use std::ffi::{CStr, c_char};

/// Allocates a UTF-8 buffer for lightweight direct C-ABI calls from Dart without regenerating FRB.
#[unsafe(no_mangle)]
pub extern "C" fn rlsend_alloc(len: usize) -> *mut u8 {
    if len == 0 {
        return std::ptr::null_mut();
    }
    let layout = match Layout::from_size_align(len, 1) {
        Ok(l) => l,
        Err(_) => return std::ptr::null_mut(),
    };
    unsafe { alloc(layout) }
}

/// Frees a buffer previously allocated by `rlsend_alloc`.
#[unsafe(no_mangle)]
pub extern "C" fn rlsend_free(ptr: *mut u8, len: usize) {
    if ptr.is_null() || len == 0 {
        return;
    }
    if let Ok(layout) = Layout::from_size_align(len, 1) {
        unsafe { dealloc(ptr, layout) };
    }
}

/// Cancels a single file or folder prefix during an active send transfer.
/// Returns 1 if an active transfer control was notified, 0 if none active, -1 on invalid UTF-8.
#[unsafe(no_mangle)]
pub extern "C" fn rlsend_cancel_item(ptr: *const c_char) -> i32 {
    if ptr.is_null() {
        return 0;
    }
    let prefix = match unsafe { CStr::from_ptr(ptr) }.to_str() {
        Ok(s) => s,
        Err(_) => return -1,
    };
    if api::cancel_item_prefix(prefix) { 1 } else { 0 }
}

/// Immediately triggers an active LAN discovery probe across all interfaces.
/// Returns 1 if discovery is active, 0 otherwise.
#[unsafe(no_mangle)]
pub extern "C" fn rlsend_refresh_discovery() -> i32 {
    if api::refresh_discovery() { 1 } else { 0 }
}
