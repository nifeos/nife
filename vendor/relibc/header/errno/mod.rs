// Seeded from relibc (MIT, vendor/relibc/LICENSE) at 893a3b9133ac, 2026-10-10 (UTC), for milestone 835; nife owns it from here, and its edits say `nife:` where they are (vendor/README.md).
//! `errno.h` implementation.
//!
//! See <https://pubs.opengroup.org/onlinepubs/9799919799/basedefs/errno.h.html>.

use crate::platform::{
    self,
    types::{c_char, c_int},
};

//TODO: Consider removing, provided for compatibility with newlib
#[unsafe(no_mangle)]
pub extern "C" fn __errno() -> *mut c_int {
    __errno_location()
}

/// Provide a pointer to relibc's internal `errno` variable.
///
/// This is the basis of the C-facing macro definition of `errno`, and should
/// not be used directly.
#[unsafe(no_mangle)]
pub extern "C" fn __errno_location() -> *mut c_int {
    platform::ERRNO.as_ptr()
}

/// Get the name used to invoke the program, similar to `argv[0]`.
///
/// This provides the basis for the C-facing macro definition of
/// `program_invocation_name`, and should not be used directly.
///
/// The `program_invocation_name` variable is a GNU extension.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn __program_invocation_name() -> *mut *mut c_char {
    &raw mut platform::program_invocation_name
}

/// Get the directory-less name used to invoke the program.
///
/// This provides the basis for the C-facing macro definition of
/// `program_invocation_short_name`, and should not be used directly.
///
/// The `program_invocation_short_name` variable is a GNU extension.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn __program_invocation_short_name() -> *mut *mut c_char {
    &raw mut platform::program_invocation_short_name
}

// nife: the numbers are per target, as `bits_open-flags` splits its values. nife's are FreeBSD's
// (`nife.rs`); relibc's own are kept for its other targets (`relibc.rs`).
pub use self::sys::*;

#[cfg(target_os = "nife")]
#[path = "nife.rs"]
mod sys;

#[cfg(not(target_os = "nife"))]
#[path = "relibc.rs"]
mod sys;

/// Longest error message length
pub(crate) const STRERROR_MAX: usize = {
    // Number of digits of the max value of this platform's c_int
    let digits = {
        let mut len = 0;
        let mut i = c_int::MAX;

        while i > 0 {
            i /= 10;
            len += 1;
        }

        len
    };

    let mut longest: usize = "Unknown error: ".len() + digits + 1;

    let mut i = 0;
    while i < STR_ERROR.len() {
        let len = STR_ERROR[i].len() + 1;
        if len > longest {
            longest = len;
        }

        i += 1;
    }

    longest
};
