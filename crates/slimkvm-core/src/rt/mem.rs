use core::arch::{asm, global_asm};

#[unsafe(no_mangle)]
pub static _fltused: i32 = 0;

/// Stub required by precompiled `core`/`alloc` SEH tables under `/NODEFAULTLIB` (`panic = "abort"` never unwinds).
#[unsafe(no_mangle)]
pub extern "C" fn __CxxFrameHandler3() -> i32 {
    0
}

#[cfg(target_arch = "x86_64")]
global_asm!(
    ".global __chkstk",
    "__chkstk:",
    "sub rsp, 16",
    "mov [rsp], r10",
    "mov [rsp + 8], rcx",
    "lea r10, [rsp + 24]",
    "sub r10, rax",
    "jae 2f",
    "xor r10, r10",
    "2:",
    "and r10, -4096",
    "mov rcx, qword ptr gs:[0x10]",
    "cmp r10, rcx",
    "jae 4f",
    "3:",
    "sub rcx, 4096",
    "test byte ptr [rcx], 0",
    "cmp r10, rcx",
    "jb 3b",
    "4:",
    "mov r10, [rsp]",
    "mov rcx, [rsp + 8]",
    "add rsp, 16",
    "ret",
);

#[unsafe(no_mangle)]
pub unsafe extern "C" fn memcpy(dst: *mut u8, src: *const u8, n: usize) -> *mut u8 {
    if n != 0 {
        unsafe {
            asm!(
                "rep movsb",
                inout("rdi") dst => _,
                inout("rsi") src => _,
                inout("rcx") n => _,
                options(nostack, preserves_flags),
            );
        }
    }
    dst
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn memmove(dst: *mut u8, src: *const u8, n: usize) -> *mut u8 {
    if n == 0 || dst == src as *mut u8 {
        return dst;
    }
    let d = dst as usize;
    let s = src as usize;
    if d < s || d >= s.wrapping_add(n) {
        unsafe {
            asm!(
                "rep movsb",
                inout("rdi") dst => _,
                inout("rsi") src => _,
                inout("rcx") n => _,
                options(nostack, preserves_flags),
            );
        }
    } else {
        unsafe {
            asm!(
                "2:",
                "dec rcx",
                "mov al, byte ptr [rsi + rcx]",
                "mov byte ptr [rdi + rcx], al",
                "test rcx, rcx",
                "jnz 2b",
                in("rdi") dst,
                in("rsi") src,
                inout("rcx") n => _,
                out("al") _,
                options(nostack),
            );
        }
    }
    dst
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn memset(dst: *mut u8, val: i32, n: usize) -> *mut u8 {
    if n != 0 {
        unsafe {
            asm!(
                "rep stosb",
                inout("rdi") dst => _,
                in("al") val as u8,
                inout("rcx") n => _,
                options(nostack, preserves_flags),
            );
        }
    }
    dst
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn memcmp(a: *const u8, b: *const u8, n: usize) -> i32 {
    let mut res: i32 = 0;
    if n != 0 {
        unsafe {
            asm!(
                "xor r8d, r8d",
                "2:",
                "movzx eax, byte ptr [rdi + r8]",
                "movzx edx, byte ptr [rsi + r8]",
                "sub eax, edx",
                "jnz 3f",
                "inc r8",
                "cmp r8, rcx",
                "jb 2b",
                "xor eax, eax",
                "3:",
                in("rdi") a,
                in("rsi") b,
                in("rcx") n,
                out("eax") res,
                out("edx") _,
                out("r8") _,
                options(nostack, readonly),
            );
        }
    }
    res
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn bcmp(a: *const u8, b: *const u8, n: usize) -> i32 {
    unsafe { memcmp(a, b, n) }
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn strlen(s: *const u8) -> usize {
    let mut len = 0usize;
    unsafe {
        while core::ptr::read_volatile(s.add(len)) != 0 {
            len += 1;
        }
    }
    len
}
