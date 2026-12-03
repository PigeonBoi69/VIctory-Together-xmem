//! What the multiplayer addons' code hooks share (from ReVIctory's
//! `title_quality` and `constant_ring`): the outcome of a patch, a byte check
//! of the title's code, and writing code. Nothing here runs unless
//! [`mp_on`].

/// What became of a patch.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Patched {
    Done,
    /// The bytes are not the ones expected: left alone.
    Differs,
    Failed(&'static str),
}

/// Whether the multiplayer addons (or their cheats core) are switched on:
/// `VICTORY_MP=1` or `VICTORY_CHEATS=1`. Off, this build behaves as without them.
pub fn mp_on() -> bool {
    let on = |k: &str| std::env::var(k).is_ok_and(|v| v.trim() == "1");
    on("VICTORY_MP") || on("VICTORY_CHEATS")
}

/// Writes `code` at `at` (made writable for it, then as it was).
///
/// # Safety
/// `at..at + code.len()` is code of ours or the title's that no thread runs.
#[cfg(windows)]
pub(crate) unsafe fn write_code(at: usize, code: &[u8]) -> Result<(), &'static str> {
    use windows_sys::Win32::System::Diagnostics::Debug::FlushInstructionCache;
    use windows_sys::Win32::System::Memory::{PAGE_EXECUTE_READWRITE, VirtualProtect};
    use windows_sys::Win32::System::Threading::GetCurrentProcess;
    let mut old = 0;
    // SAFETY: as the caller says.
    unsafe {
        if VirtualProtect(at as *const _, code.len(), PAGE_EXECUTE_READWRITE, &mut old) == 0 {
            return Err("Windows would not make it writable");
        }
        std::ptr::copy_nonoverlapping(code.as_ptr(), at as *mut u8, code.len());
        VirtualProtect(at as *const _, code.len(), old, &mut old);
        FlushInstructionCache(GetCurrentProcess(), at as *const _, code.len());
    }
    Ok(())
}

/// The title's bytes at `offset` of the image, if they are `bytes`.
///
/// # Safety
/// The image of `size` bytes at `base` is mapped.
pub(crate) unsafe fn matches(
    base: usize,
    size: usize,
    offset: usize,
    bytes: &[u8],
) -> Result<bool, &'static str> {
    if offset.checked_add(bytes.len()).is_none_or(|end| end > size) {
        return Err("outside the image");
    }
    // SAFETY: inside the mapped image (checked above).
    Ok(unsafe { std::slice::from_raw_parts((base + offset) as *const u8, bytes.len()) } == bytes)
}
