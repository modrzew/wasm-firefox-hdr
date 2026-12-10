//! What the C library in `c/libc` gets from Rust: memory allocation, from Rust's allocator so that
//! the C code and the Rust code share one heap, and the transcendental functions, from the
//! `libm` crate so that they give the same results on every target. The C side calls them
//! through a table of function pointers handed over by [`install`], rather than by symbol name:
//! `#[no_mangle]` functions would become exports of the `.wasm` module.

use std::alloc::{Layout, alloc, alloc_zeroed, dealloc, realloc};
use std::ffi::c_void;
use std::ptr::null_mut;

/// Must match `struct aomlibc_hooks` in `c/libc/libc.c`.
#[repr(C)]
struct Hooks {
    malloc: unsafe extern "C" fn(usize) -> *mut c_void,
    calloc: unsafe extern "C" fn(usize, usize) -> *mut c_void,
    realloc: unsafe extern "C" fn(*mut c_void, usize) -> *mut c_void,
    free: unsafe extern "C" fn(*mut c_void),
    fatal: extern "C" fn() -> !,
    exp: extern "C" fn(f64) -> f64,
    expf: extern "C" fn(f32) -> f32,
    log: extern "C" fn(f64) -> f64,
    log2: extern "C" fn(f64) -> f64,
    log10: extern "C" fn(f64) -> f64,
    log1p: extern "C" fn(f64) -> f64,
    log1pf: extern "C" fn(f32) -> f32,
    pow: extern "C" fn(f64, f64) -> f64,
    cos: extern "C" fn(f64) -> f64,
    tanh: extern "C" fn(f64) -> f64,
}

unsafe extern "C" {
    fn aomlibc_init(hooks: *const Hooks);
}

static HOOKS: Hooks = Hooks {
    malloc: c_malloc,
    calloc: c_calloc,
    realloc: c_realloc,
    free: c_free,
    fatal,
    exp: math::exp,
    expf: math::expf,
    log: math::log,
    log2: math::log2,
    log10: math::log10,
    log1p: math::log1p,
    log1pf: math::log1pf,
    pow: math::pow,
    cos: math::cos,
    tanh: math::tanh,
};

/// Hands the table to the C library. Must be called before any other call into C; calling it
/// again is harmless.
pub(crate) fn install() {
    // SAFETY: HOOKS is a static of the layout `aomlibc_init` expects, and lives for ever.
    unsafe { aomlibc_init(&HOOKS) }
}

/// Every block starts with a header holding its total size, so that `free` can rebuild the
/// layout. 16 bytes keeps the block aligned for anything C stores in it.
const HEADER: usize = 16;

fn allocate(size: usize, zeroed: bool) -> *mut c_void {
    let Some(layout) = size
        .checked_add(HEADER)
        .and_then(|total| Layout::from_size_align(total, HEADER).ok())
    else {
        return null_mut();
    };
    // SAFETY: the layout is non-zero in size.
    let base = unsafe {
        if zeroed {
            alloc_zeroed(layout)
        } else {
            alloc(layout)
        }
    };
    if base.is_null() {
        return null_mut();
    }
    // SAFETY: the block is at least HEADER bytes and aligned for usize.
    unsafe {
        base.cast::<usize>().write(layout.size());
        base.add(HEADER).cast()
    }
}

/// The start and layout of a block, from the pointer C was given.
///
/// # Safety
/// `ptr` must have come from [`allocate`] and not have been freed.
unsafe fn block(ptr: *mut c_void) -> (*mut u8, Layout) {
    // SAFETY: as documented, the header sits HEADER bytes before `ptr`.
    unsafe {
        let base = ptr.cast::<u8>().sub(HEADER);
        let total = base.cast::<usize>().read();
        (base, Layout::from_size_align_unchecked(total, HEADER))
    }
}

unsafe extern "C" fn c_malloc(size: usize) -> *mut c_void {
    allocate(size, false)
}

unsafe extern "C" fn c_calloc(count: usize, size: usize) -> *mut c_void {
    count
        .checked_mul(size)
        .map_or(null_mut(), |total| allocate(total, true))
}

unsafe extern "C" fn c_realloc(ptr: *mut c_void, size: usize) -> *mut c_void {
    if ptr.is_null() {
        return allocate(size, false);
    }
    let Some(total) = size
        .checked_add(HEADER)
        .filter(|&t| Layout::from_size_align(t, HEADER).is_ok())
    else {
        return null_mut();
    };
    // SAFETY: C only passes pointers it got from this allocator; the new size was checked.
    unsafe {
        let (base, layout) = block(ptr);
        let grown = realloc(base, layout, total);
        if grown.is_null() {
            return null_mut();
        }
        grown.cast::<usize>().write(total);
        grown.add(HEADER).cast()
    }
}

/// Also how Rust frees memory that C allocated (the encoder's output).
pub(crate) unsafe extern "C" fn c_free(ptr: *mut c_void) {
    if ptr.is_null() {
        return;
    }
    // SAFETY: C only passes pointers it got from this allocator.
    unsafe {
        let (base, layout) = block(ptr);
        dealloc(base, layout);
    }
}

/// libaom's internal errors end here (see `c/libc/include/setjmp.h`). In wasm this is a trap,
/// which the JavaScript side reports as an `internal` error.
extern "C" fn fatal() -> ! {
    eprintln!("libaom stopped on an internal error");
    std::process::abort()
}

mod math {
    pub extern "C" fn exp(x: f64) -> f64 {
        libm::exp(x)
    }
    pub extern "C" fn expf(x: f32) -> f32 {
        libm::expf(x)
    }
    pub extern "C" fn log(x: f64) -> f64 {
        libm::log(x)
    }
    pub extern "C" fn log2(x: f64) -> f64 {
        libm::log2(x)
    }
    pub extern "C" fn log10(x: f64) -> f64 {
        libm::log10(x)
    }
    pub extern "C" fn log1p(x: f64) -> f64 {
        libm::log1p(x)
    }
    pub extern "C" fn log1pf(x: f32) -> f32 {
        libm::log1pf(x)
    }
    pub extern "C" fn pow(x: f64, y: f64) -> f64 {
        libm::pow(x, y)
    }
    pub extern "C" fn cos(x: f64) -> f64 {
        libm::cos(x)
    }
    pub extern "C" fn tanh(x: f64) -> f64 {
        libm::tanh(x)
    }
}
