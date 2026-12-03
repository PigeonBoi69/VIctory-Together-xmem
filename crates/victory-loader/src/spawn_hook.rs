//! The title's ped spawn calls code of ours first (`VICTORY_MP_SPAWNTEST=1`, off
//! without it), so that the multiplayer mod's test can make a ped **inside the
//! game's own spawn**, where its other threads are not walking the ped lists.
//!
//! Why: calling the game's complete ped spawn (`+0x24a6520`) from a menu click, on
//! whichever thread ran the Cheats tab's closure, crashed the game (2026-12-02: a
//! lookup on another thread, `+0x4954280`, found the half-made ped and returned
//! nothing). The game makes its pedestrians at a moment of its own; its spawn
//! (`+0xdc3fb0`) runs there, for the ambient ones constantly. A call-in at its entry
//! lets the mod's callback make its ped at that moment, as one more of the game's.
//!
//! The patch is [`crate::queue_hook`]'s, for a function of four register
//! arguments: the first six bytes of `+0xdc3fb0` (`push r15 ; push r14 ; push r12`,
//! three whole instructions) become a five-byte jump to code of ours that saves
//! `rcx`/`rdx`/`r8`/`r9`, calls the callback with them, restores them, runs those
//! three instructions and jumps back. Its first 14 bytes are compared first; another
//! build is left alone and said so.

use std::sync::OnceLock;

pub use crate::mp_patch::Patched;

/// The function's offset in the image.
pub const SPAWN_AT: usize = 0xdc_3fb0;
/// `push r15 ; push r14 ; push r12`: the bytes replaced (three instructions).
pub const PROLOGUE: [u8; 6] = [0x41, 0x57, 0x41, 0x56, 0x41, 0x54];
/// Its first bytes as compared: the prologue, `push rsi ; push rdi ; push rbp ;
/// push rbx ; sub rsp, 60h`.
pub const HEAD: [u8; 14] = [
    0x41, 0x57, 0x41, 0x56, 0x41, 0x54, 0x56, 0x57, 0x55, 0x53, 0x48, 0x83, 0xec, 0x60,
];

/// The bytes of the jump the patch writes (the sixth byte of the replaced instructions stays).
/// A comparison of the function's code leaves them out once it is hooked.
pub const JUMP_LEN: usize = 5;

/// `rel32` from the end of an instruction at `end` to `to`.
fn rel(end: usize, to: usize) -> Option<[u8; 4]> {
    Some(i32::try_from(to as i64 - end as i64).ok()?.to_le_bytes())
}

/// The stub at `stub`: `push rcx ; push rdx ; push r8 ; push r9 ; sub rsp, 28h ; lea rax,
/// [rsp+28h] ; mov [rsp+20h], rax ; mov rax, callback ; call rax ; add rsp, 28h ; pop r9 ;
/// pop r8 ; pop rdx ; pop rcx`, the prologue, `jmp` back behind it. (At the entry the stack
/// is 8 off 16; four pushes and 28h leave the call's aligned.)
///
/// The callback's fifth argument is the address of the saved registers, in memory order `r9`,
/// `r8`, `rdx`, `rcx`: what it writes there is what the game's function then runs with. That
/// lets the mod change the model and the request of a spawn the game is about to make, which
/// then goes through the game's whole ordinary path (a ped made from outside it was not drawn).
fn stub(stub: usize, function: usize, callback: usize) -> Option<Vec<u8>> {
    let mut code = vec![
        0x51, 0x52, 0x41, 0x50, 0x41, 0x51, 0x48, 0x83, 0xec, 0x28, 0x48, 0x8d, 0x44, 0x24, 0x28,
        0x48, 0x89, 0x44, 0x24, 0x20, 0x48, 0xb8,
    ];
    code.extend((callback as u64).to_le_bytes());
    code.extend([
        0xff, 0xd0, 0x48, 0x83, 0xc4, 0x28, 0x41, 0x59, 0x41, 0x58, 0x5a, 0x59,
    ]);
    code.extend(PROLOGUE);
    code.push(0xe9);
    let end = stub + code.len() + 4;
    code.extend(rel(end, function + PROLOGUE.len())?);
    Some(code)
}

/// Applies the patch to the image of `size` bytes at `base`, the function at `at`:
/// it calls `callback(rcx, rdx, r8, r9, saved)` first (`saved`: see [`stub`]).
///
/// # Safety
/// The image stays mapped and no thread runs its code yet; `callback` is an
/// `extern "system" fn(usize, usize, usize, usize, *mut usize)` that lives as long as the image
/// and does not unwind.
#[cfg(windows)]
pub unsafe fn apply(base: usize, size: usize, at: usize, callback: usize) -> Patched {
    use crate::mp_patch::{matches, write_code};
    // SAFETY: as the caller says.
    match unsafe { matches(base, size, at, &HEAD) } {
        Err(why) => return Patched::Failed(why),
        Ok(false) => return Patched::Differs,
        Ok(true) => {}
    }
    let function = base + at;
    let Some(stub_at) = crate::console_insn::near(function) else {
        return Patched::Failed("no room for code near the title's");
    };
    let (Some(code), Some(to_stub)) = (
        stub(stub_at, function, callback),
        rel(function + 5, stub_at),
    ) else {
        return Patched::Failed("out of reach");
    };
    let mut jump = vec![0xe9];
    jump.extend(to_stub);
    // SAFETY: our own fresh code memory, which nothing runs yet; then the
    // function's first three whole instructions (compared above), the sixth byte
    // left behind the jump where nothing runs it.
    unsafe {
        std::ptr::copy_nonoverlapping(code.as_ptr(), stub_at as *mut u8, code.len());
        if let Err(why) = write_code(function, &jump) {
            return Patched::Failed(why);
        }
    }
    Patched::Done
}

/// Whether it is asked for (`VICTORY_MP_SPAWNTEST=1`).
pub fn asked() -> bool {
    std::env::var("VICTORY_MP_SPAWNTEST").is_ok_and(|v| v.trim() == "1")
}

static STATE: OnceLock<Result<(), &'static str>> = OnceLock::new();

/// `None`: not asked for; else whether the function calls our code (or why not).
pub fn hooked() -> Option<Result<(), &'static str>> {
    STATE.get().copied()
}

/// Reads the switch and applies the patch if asked, saying what was done.
///
/// # Safety
/// As [`apply`].
#[cfg(windows)]
pub unsafe fn apply_asked(base: usize, size: usize, callback: usize) {
    if !asked() {
        return;
    }
    // SAFETY: as the caller says.
    let done = unsafe { apply(base, size, SPAWN_AT, callback) };
    let site = format_args!("{SPAWN_AT:#x}");
    let state = match done {
        Patched::Done => {
            tracing::info!(%site, "title spawn: the game's ped spawn at title+site calls ours first (VICTORY_MP_SPAWNTEST); the multiplayer test makes its ped there");
            Ok(())
        }
        Patched::Differs => {
            tracing::warn!(%site, "title spawn: not patched, the title's bytes there are not the ones expected (another build?)");
            Err("the game's ped spawn is not the one expected (another build?)")
        }
        Patched::Failed(why) => {
            tracing::warn!(%site, why, "title spawn: not patched");
            Err(why)
        }
    };
    let _ = STATE.set(state);
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_stub_saves_the_arguments_calls_then_goes_on() {
        let code = stub(0x1000, 0x5000, 0x1122_3344_5566_7788).unwrap();
        assert_eq!(
            &code[..10],
            &[0x51, 0x52, 0x41, 0x50, 0x41, 0x51, 0x48, 0x83, 0xec, 0x28]
        );
        // lea rax, [rsp+28h] ; mov [rsp+20h], rax: the fifth argument.
        assert_eq!(
            &code[10..20],
            &[0x48, 0x8d, 0x44, 0x24, 0x28, 0x48, 0x89, 0x44, 0x24, 0x20]
        );
        assert_eq!(&code[20..22], &[0x48, 0xb8]);
        assert_eq!(
            u64::from_le_bytes(code[22..30].try_into().unwrap()),
            0x1122_3344_5566_7788
        );
        // call rax, add rsp, pop r9, pop r8, pop rdx, pop rcx, then the three instructions.
        assert_eq!(
            &code[30..42],
            &[
                0xff, 0xd0, 0x48, 0x83, 0xc4, 0x28, 0x41, 0x59, 0x41, 0x58, 0x5a, 0x59
            ]
        );
        assert_eq!(&code[42..48], &PROLOGUE);
        assert_eq!(code[48], 0xe9);
        let end = 0x1000 + code.len();
        assert_eq!(
            end as i64 + i64::from(i32::from_le_bytes(code[49..53].try_into().unwrap())),
            0x5006
        );
        assert!(HEAD.starts_with(&PROLOGUE));
    }

    #[cfg(windows)]
    #[test]
    fn the_patched_function_calls_ours_with_its_four_arguments() {
        use std::sync::atomic::{AtomicUsize, Ordering::SeqCst};
        use windows_sys::Win32::System::Memory::{
            MEM_COMMIT, MEM_RELEASE, MEM_RESERVE, PAGE_EXECUTE_READWRITE, VirtualAlloc, VirtualFree,
        };
        static SEEN: [AtomicUsize; 4] = [
            AtomicUsize::new(0),
            AtomicUsize::new(0),
            AtomicUsize::new(0),
            AtomicUsize::new(0),
        ];
        extern "system" fn ours(a: usize, b: usize, c: usize, d: usize, saved: *mut usize) {
            for (slot, v) in SEEN.iter().zip([a, b, c, d]) {
                slot.store(v, SeqCst);
            }
            // SAFETY: the stub's saved registers, r9 r8 rdx rcx in memory order: the stored
            // rcx is what the function runs with.
            unsafe {
                assert_eq!(
                    [*saved, *saved.add(1), *saved.add(2), *saved.add(3)],
                    [d, c, b, a]
                );
                *saved.add(3) += 1;
            }
        }
        // A fake of the same head that returns rcx + rdx + r8 + r9 (`lea eax, [rcx+rdx] ;
        // add eax, r8d ; add eax, r9d`), then undoes its frame as the head built it.
        let mut function = HEAD.to_vec();
        function.extend([0x8d, 0x04, 0x11, 0x44, 0x01, 0xc0, 0x44, 0x01, 0xc8]);
        function.extend([
            0x48, 0x83, 0xc4, 0x60, 0x5b, 0x5d, 0x5f, 0x5e, 0x41, 0x5c, 0x41, 0x5e, 0x41, 0x5f,
            0xc3,
        ]);
        // SAFETY: fresh memory of our own, written and run inside it.
        unsafe {
            let image = VirtualAlloc(
                std::ptr::null(),
                0x10000,
                MEM_COMMIT | MEM_RESERVE,
                PAGE_EXECUTE_READWRITE,
            ) as *mut u8;
            assert!(!image.is_null());
            let at = 0x100;
            std::ptr::copy_nonoverlapping(function.as_ptr(), image.add(at), function.len());
            let run: extern "system" fn(usize, usize, usize, usize) -> u32 =
                std::mem::transmute(image.add(at));
            assert_eq!(run(1, 2, 3, 4), 10);
            assert_eq!(
                apply(image as usize, 0x10000, at, ours as usize),
                Patched::Done
            );
            // The fake's bytes behind the jump again (the jump covers five of the six).
            std::ptr::copy_nonoverlapping(
                function[5..].as_ptr(),
                image.add(at + 5),
                function.len() - 5,
            );
            assert_eq!(
                run(10, 20, 30, 40),
                101,
                "ours first, then the function with the arguments as it left them"
            );
            let seen: Vec<usize> = SEEN.iter().map(|s| s.load(SeqCst)).collect();
            assert_eq!(seen, [10, 20, 30, 40]);
            assert_eq!(
                apply(image as usize, 0x10000, at, ours as usize),
                Patched::Differs
            );
            VirtualFree(image.cast(), 0, MEM_RELEASE);
        }
    }
}
