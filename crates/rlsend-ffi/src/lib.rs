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

/// Stores newline-delimited excluded file paths to be consumed by the next `send_paths` call
/// so partially selected folders preserve their nested subfolder paths.
#[unsafe(no_mangle)]
pub extern "C" fn rlsend_set_next_excludes(ptr: *const c_char) -> i32 {
    if ptr.is_null() {
        return if api::set_next_excludes(Vec::new()) {
            1
        } else {
            0
        };
    }
    let raw = match unsafe { CStr::from_ptr(ptr) }.to_str() {
        Ok(s) => s,
        Err(_) => return -1,
    };
    let paths = raw
        .lines()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(std::path::PathBuf::from)
        .collect();
    if api::set_next_excludes(paths) { 1 } else { 0 }
}

/// Enables or disables stripping EXIF/metadata from supported image/video files before sending.
#[unsafe(no_mangle)]
pub extern "C" fn rlsend_set_strip_exif(enabled: i32) -> i32 {
    if api::set_strip_exif(enabled != 0) { 1 } else { 0 }
}

/// Returns 1 if EXIF/metadata stripping is enabled, 0 otherwise.
#[unsafe(no_mangle)]
pub extern "C" fn rlsend_get_strip_exif() -> i32 {
    if api::get_strip_exif() { 1 } else { 0 }
}

/// Monotonic counter incremented every time a receive transfer completes (even identical files).
#[unsafe(no_mangle)]
pub extern "C" fn rlsend_recv_completed_seq() -> u64 {
    api::recv_completed_seq()
}

/// Returns the exact path of the first file saved in the most recent completed receive
/// (including any rename suffix). Caller must free with `rlsend_free`.
#[unsafe(no_mangle)]
pub extern "C" fn rlsend_last_received_path(out_len: *mut usize) -> *mut u8 {
    let Some(path) = api::last_received_path() else {
        if !out_len.is_null() {
            unsafe { *out_len = 0 };
        }
        return std::ptr::null_mut();
    };
    let bytes = path.as_bytes();
    let ptr = rlsend_alloc(bytes.len());
    if ptr.is_null() {
        if !out_len.is_null() {
            unsafe { *out_len = 0 };
        }
        return std::ptr::null_mut();
    }
    unsafe {
        std::ptr::copy_nonoverlapping(bytes.as_ptr(), ptr, bytes.len());
        if !out_len.is_null() {
            *out_len = bytes.len();
        }
    }
    ptr
}

/// Immediately triggers an active LAN discovery probe across all interfaces.
/// Returns 1 if discovery is active, 0 otherwise.
#[unsafe(no_mangle)]
pub extern "C" fn rlsend_refresh_discovery() -> i32 {
    if api::refresh_discovery() { 1 } else { 0 }
}

/// Pauses or resumes a specific transfer direction (`is_send` != 0 for send, 0 for receive).
/// Returns 1 if a matching transfer was updated, 0 otherwise.
#[unsafe(no_mangle)]
pub extern "C" fn rlsend_set_direction_paused(is_send: i32, paused: i32) -> i32 {
    if api::set_direction_paused(is_send != 0, paused != 0) {
        1
    } else {
        0
    }
}

/// Cancels a specific transfer direction (`is_send` != 0 for send, 0 for receive).
/// Returns 1 if a matching transfer was cancelled, 0 otherwise.
#[unsafe(no_mangle)]
pub extern "C" fn rlsend_cancel_direction(is_send: i32) -> i32 {
    if api::cancel_direction(is_send != 0) {
        1
    } else {
        0
    }
}

/// Returns a UTF-8 JSON buffer for the active send (`is_send` != 0) or receive (`is_send` == 0)
/// progress snapshot, allocated with `rlsend_alloc`. Caller must free with `rlsend_free`.
#[unsafe(no_mangle)]
pub extern "C" fn rlsend_progress_json(is_send: i32, out_len: *mut usize) -> *mut u8 {
    let Some(json) = api::get_direction_progress_json(is_send != 0) else {
        if !out_len.is_null() {
            unsafe { *out_len = 0 };
        }
        return std::ptr::null_mut();
    };
    let bytes = json.as_bytes();
    let ptr = rlsend_alloc(bytes.len());
    if ptr.is_null() {
        if !out_len.is_null() {
            unsafe { *out_len = 0 };
        }
        return std::ptr::null_mut();
    }
    unsafe {
        std::ptr::copy_nonoverlapping(bytes.as_ptr(), ptr, bytes.len());
        if !out_len.is_null() {
            *out_len = bytes.len();
        }
    }
    ptr
}
