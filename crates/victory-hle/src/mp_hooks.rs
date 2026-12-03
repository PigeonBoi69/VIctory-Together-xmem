//! The game's own threads calling into the multiplayer addons (from
//! ReVIctory's `title_settings`): the title's settings update calls
//! [`update_hook`] first (`victory_loader::settings_hook`, only with
//! `VICTORY_MP=1` or `VICTORY_CHEATS=1`), which runs the cheats core's
//! waiting work (the remote players' characters) on the game's update thread.

use std::sync::atomic::{AtomicU32, AtomicU64, Ordering::Relaxed};

/// `n` bytes at `address` of our own process, if they can be read.
pub(crate) fn peek(address: usize, n: usize) -> Option<u64> {
    use windows_sys::Win32::System::Diagnostics::Debug::ReadProcessMemory;
    use windows_sys::Win32::System::Threading::GetCurrentProcess;
    if n > 8 || address == 0 {
        return None;
    }
    let mut value = [0u8; 8];
    // SAFETY: the kernel copies at most eight bytes into `value`, and fails
    // where there is nothing to read.
    let ok = unsafe {
        ReadProcessMemory(
            GetCurrentProcess(),
            address as *const _,
            value.as_mut_ptr().cast(),
            n,
            std::ptr::null_mut(),
        )
    };
    (ok != 0).then(|| u64::from_le_bytes(value))
}

#[allow(dead_code)]
pub(crate) fn same_bytes(at: usize, bytes: &[u8]) -> bool {
    bytes
        .iter()
        .enumerate()
        .all(|(i, &b)| peek(at + i, 1) == Some(u64::from(b)))
}

pub(crate) fn thread_id() -> u32 {
    // SAFETY: a plain query.
    unsafe { windows_sys::Win32::System::Threading::GetCurrentThreadId() }
}

static UPDATE_CALLS: AtomicU64 = AtomicU64::new(0);
static UPDATE_THREAD: AtomicU32 = AtomicU32::new(0);

/// The title's settings update calls this first, on the game's update thread.
pub extern "system" fn update_hook(_manager: *mut u8) {
    let calls = UPDATE_CALLS.fetch_add(1, Relaxed) + 1;
    if calls == 1 || UPDATE_THREAD.load(Relaxed) == 0 {
        let thread = thread_id();
        UPDATE_THREAD.store(thread, Relaxed);
        tracing::info!(
            thread,
            "multiplayer: the game's update calls in (its first call seen)"
        );
    }
    // (A panic must not unwind into the game's code.)
    let _ = std::panic::catch_unwind(crate::title_cheats::update_point);
}
