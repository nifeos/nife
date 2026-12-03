// Seeded from relibc (MIT, vendor/relibc/LICENSE) at 893a3b9133ac, 2026-10-10 (UTC), for milestone 835; nife owns it from here, and its edits say `nife:` where they are (vendor/README.md).
use super::reader::Reader;
use crate::{
    c_str::Kind,
    header::stdio::printf::IntKind,
    platform::types::{
        c_char, c_double, c_float, c_int, c_long, c_longlong, c_short, c_uchar, c_void, intmax_t,
        ptrdiff_t, size_t, uintmax_t, wchar_t,
    },
};
use alloc::{string::String, vec::Vec};
use core::{ffi::VaList as va_list, iter::Peekable};

#[derive(PartialEq, Eq)]
enum CharKind {
    Ascii,
    Wide,
}

fn next_char<T: Kind>(lar: &mut Peekable<Reader<'_, T>>) -> Result<char, c_int> {
    if let Some(c) = lar.next().transpose()? {
        char::try_from(c.into()).map_err(|_| -1)
    } else {
        Ok('\0')
    }
}

/// nife: the input, read at most one character ahead, in place of relibc's last character and the
/// flag that said whether to use it again, which could not say that the input had ended.
struct Input<'a, T: Kind> {
    reader: Reader<'a, T>,
    /// Read, not consumed.
    ahead: Option<char>,
    /// The end was read, or a read failed, which is an input failure too. A terminal is not asked
    /// again.
    ended: bool,
    /// Characters consumed, which is what `%n` stores.
    consumed: usize,
}

impl<T: Kind> Input<'_, T> {
    /// The next character, which stays unread, or `None` at the end of the input.
    fn peek(&mut self) -> Option<char> {
        if self.ahead.is_none() && !self.ended {
            self.ahead = match self.reader.next() {
                Some(Ok(c)) => char::try_from(c.into()).ok(),
                Some(Err(_)) | None => None,
            };
            self.ended = self.ahead.is_none();
        }
        self.ahead
    }

    /// Consumes the next character and returns it, if there is one and `wanted` accepts it.
    fn next_if(&mut self, wanted: impl Fn(char) -> bool) -> Option<char> {
        match self.peek() {
            Some(c) if wanted(c) => {
                self.ahead = None;
                self.consumed += 1;
                Some(c)
            }
            _ => None,
        }
    }

    /// `next_if`, for a conversion that may consume `left` more characters.
    fn next_within(&mut self, left: &mut usize, wanted: impl Fn(char) -> bool) -> Option<char> {
        if *left == 0 {
            return None;
        }
        let c = self.next_if(wanted);
        if c.is_some() {
            *left -= 1;
        }
        c
    }

    fn skip_space(&mut self) {
        while self.next_if(is_space::<T>).is_some() {}
    }
}

/// nife: `isspace` in the C locale for a byte, where `char::is_whitespace` would take 0x85 and 0xa0,
/// which are parts of UTF-8 characters.
fn is_space<T: Kind>(c: char) -> bool {
    if T::IS_THIN_NOT_WIDE {
        matches!(c, ' ' | '\t'..='\r')
    } else {
        c.is_whitespace()
    }
}

/// nife: the integer `digits` spells in `radix`, as the bits a conversion stores: `strtoumax`'s when
/// `unsigned` and `strtoimax`'s otherwise, so a value out of range is the nearest limit.
fn integer_bits(digits: &str, radix: u32, negative: bool, unsigned: bool) -> uintmax_t {
    let magnitude = uintmax_t::from_str_radix(digits, radix);
    if unsigned {
        match magnitude {
            Ok(m) if negative => m.wrapping_neg(),
            Ok(m) => m,
            Err(_) => uintmax_t::MAX,
        }
    } else {
        let m = magnitude.unwrap_or(uintmax_t::MAX);
        let limit = intmax_t::MAX as uintmax_t;
        if negative {
            m.min(limit + 1).wrapping_neg()
        } else {
            m.min(limit)
        }
    }
}

pub unsafe fn inner_scanf<T: Kind>(
    r: Reader<T>,
    format: Reader<T>,
    ap: va_list,
) -> Result<c_int, c_int> {
    let mut input = Input {
        reader: r,
        ahead: None,
        ended: false,
        consumed: 0,
    };
    let result = unsafe { scan(&mut input, format, ap) };
    if input.ahead.is_some() {
        input.reader.push_back();
    }
    result
}

/// nife: rewritten over [`Input`] from ISO C (the `fscanf` function). OpenBSD's
/// `lib/libc/stdio/vfscanf.c` is the prior art; ISO C governs where they differ: a suppressed
/// conversion counts as completed for `EOF`, and `0x` with no digit after it, like `%3c` with two
/// characters left, is a matching failure.
#[expect(clippy::cast_lossless)] // not all the integer types a value is stored as are narrower
unsafe fn scan<T: Kind>(
    input: &mut Input<'_, T>,
    format: Reader<T>,
    mut ap: va_list,
) -> Result<c_int, c_int> {
    let mut matched = 0;
    // Whether a conversion has completed, assigned or suppressed: an input failure before one is
    // EOF.
    let mut converted = false;
    let mut format = format.peekable();

    macro_rules! input_failure {
        () => {
            return Ok(if converted { matched } else { -1 })
        };
    }

    macro_rules! matching_failure {
        () => {
            return Ok(matched)
        };
    }

    // Input that is there but wrong is a matching failure, and no input is an input failure.
    macro_rules! expect_literal {
        ($c:expr) => {
            match input.peek() {
                None => input_failure!(),
                Some(have) if have != $c => matching_failure!(),
                Some(_) => {
                    input.next_if(|_| true);
                }
            }
        };
    }

    while format.peek().is_some() {
        let mut c = next_char(&mut format)?;

        if is_space::<T>(c) {
            input.skip_space();
            continue;
        }
        if c != '%' {
            expect_literal!(c);
            continue;
        }

        c = next_char(&mut format)?;

        let mut ignore = false;
        if c == '*' {
            ignore = true;
            c = next_char(&mut format)?;
        }

        let mut width = String::new();
        while c.is_ascii_digit() {
            width.push(c);
            c = next_char(&mut format)?;
        }
        let width = if width.is_empty() {
            None
        } else {
            match width.parse::<usize>() {
                Ok(n) => Some(n),
                Err(_) => return Err(-1),
            }
        };
        // How many more characters the conversion may consume.
        let mut left = width.unwrap_or(usize::MAX);

        let mut kind = IntKind::Int;
        let mut c_kind = CharKind::Ascii;
        loop {
            match c {
                'h' => {
                    if kind == IntKind::Short || kind == IntKind::Byte {
                        kind = IntKind::Byte;
                    } else {
                        kind = IntKind::Short;
                    }
                }
                'j' => kind = IntKind::IntMax,
                'l' => {
                    if kind == IntKind::Long || kind == IntKind::LongLong {
                        kind = IntKind::LongLong;
                    } else {
                        kind = IntKind::Long;
                    }
                }
                'q' | 'L' => kind = IntKind::LongLong,
                't' => kind = IntKind::PtrDiff,
                'z' => kind = IntKind::Size,
                // If kind is Long, means we found a 'l' before finding 'c' or 's'. In this
                // case the format corresponds to a wide char/string
                'c' | 's' if kind == IntKind::Long && !T::IS_THIN_NOT_WIDE => {
                    c_kind = CharKind::Wide;
                    break;
                }
                _ => break,
            }

            c = next_char(&mut format)?;
        }

        // Stores an integer as the type the length modifier names.
        macro_rules! store_integer {
            ($bits:expr) => {{
                let bits = $bits;
                unsafe {
                    match kind {
                        IntKind::Byte => *ap.next_arg::<*mut c_uchar>() = bits as c_uchar,
                        IntKind::Short => *ap.next_arg::<*mut c_short>() = bits as c_short,
                        IntKind::Int => *ap.next_arg::<*mut c_int>() = bits as c_int,
                        IntKind::Long => *ap.next_arg::<*mut c_long>() = bits as c_long,
                        IntKind::LongLong => {
                            *ap.next_arg::<*mut c_longlong>() = bits as c_longlong
                        }
                        IntKind::IntMax => *ap.next_arg::<*mut intmax_t>() = bits as intmax_t,
                        IntKind::PtrDiff => *ap.next_arg::<*mut ptrdiff_t>() = bits as ptrdiff_t,
                        IntKind::Size => *ap.next_arg::<*mut size_t>() = bits as size_t,
                    }
                }
            }};
        }

        if c == 'n' {
            if !ignore {
                store_integer!(input.consumed);
            }
            continue;
        }

        if c != 'c' && c != '[' {
            input.skip_space();
        }
        if input.peek().is_none() {
            input_failure!();
        }

        match c {
            '%' => expect_literal!('%'),

            'd' | 'i' | 'o' | 'u' | 'x' | 'X' | 'p' => {
                // `%i` learns its radix from the number: 0x is 16, another leading 0 is 8.
                let mut radix = match c {
                    'o' => 8,
                    'x' | 'X' | 'p' => 16,
                    'i' => 0,
                    _ => 10,
                };
                let negative = input.next_within(&mut left, |c| c == '+' || c == '-') == Some('-');

                let mut digits = String::new();
                if (radix == 0 || radix == 16)
                    && let Some(zero) = input.next_within(&mut left, |c| c == '0')
                {
                    if input
                        .next_within(&mut left, |c| c == 'x' || c == 'X')
                        .is_some()
                    {
                        radix = 16;
                    } else {
                        digits.push(zero);
                        if radix == 0 {
                            radix = 8;
                        }
                    }
                }
                if radix == 0 {
                    radix = 10;
                }
                while let Some(digit) = input.next_within(&mut left, |c| c.is_digit(radix)) {
                    digits.push(digit);
                }
                // A sign alone, or 0x alone, is a prefix of a number and not a number.
                if digits.is_empty() {
                    matching_failure!();
                }

                let unsigned = c != 'd' && c != 'i';
                let bits = integer_bits(&digits, radix, negative, unsigned);
                if !ignore {
                    if c == 'p' {
                        unsafe { *ap.next_arg::<*mut *mut c_void>() = bits as usize as *mut c_void };
                    } else {
                        store_integer!(bits);
                    }
                    matched += 1;
                }
            }

            'f' | 'e' | 'g' | 'E' | 'a' => {
                let mut n = String::new();
                if let Some(sign) = input.next_within(&mut left, |c| c == '+' || c == '-') {
                    n.push(sign);
                }
                let mut dot = false;
                while let Some(c) =
                    input.next_within(&mut left, |c| c.is_ascii_digit() || (c == '.' && !dot))
                {
                    dot |= c == '.';
                    n.push(c);
                }
                macro_rules! store {
                    ($type:ident) => {{
                        // A sign or a dot alone is a prefix of a number and not a number.
                        let Ok(n) = n.parse::<$type>() else {
                            matching_failure!();
                        };
                        if !ignore {
                            unsafe { *ap.next_arg::<*mut $type>() = n };
                            matched += 1;
                        }
                    }};
                }
                if kind == IntKind::Long || kind == IntKind::LongLong {
                    store!(c_double);
                } else {
                    store!(c_float);
                }
            }

            's' => {
                macro_rules! parse_string_type {
                    ($type:ident) => {
                        let mut ptr: Option<*mut $type> = if ignore {
                            None
                        } else {
                            Some(unsafe { ap.next_arg() })
                        };

                        while let Some(c) = input.next_within(&mut left, |c| !is_space::<T>(c)) {
                            if let Some(ref mut ptr) = ptr {
                                unsafe {
                                    **ptr = c as $type;
                                    *ptr = ptr.add(1);
                                }
                            }
                        }

                        if let Some(ptr) = ptr {
                            unsafe { *ptr = 0 };
                            matched += 1;
                        }
                    };
                }

                if c_kind == CharKind::Ascii {
                    parse_string_type!(c_char);
                } else {
                    parse_string_type!(wchar_t);
                }
            }

            'c' => {
                macro_rules! parse_char_type {
                    ($type:ident) => {
                        let ptr: Option<*mut $type> = if ignore {
                            None
                        } else {
                            Some(unsafe { ap.next_arg() })
                        };

                        for i in 0..width.unwrap_or(1) {
                            let Some(c) = input.next_if(|_| true) else {
                                matching_failure!();
                            };
                            if let Some(ptr) = ptr {
                                unsafe { *ptr.add(i) = c as $type };
                            }
                        }

                        if ptr.is_some() {
                            matched += 1;
                        }
                    };
                }

                if c_kind == CharKind::Ascii {
                    parse_char_type!(c_char);
                } else {
                    parse_char_type!(wchar_t);
                }
            }

            '[' => {
                c = next_char(&mut format)?;

                let mut matches = Vec::new();
                let invert = if c == '^' {
                    c = next_char(&mut format)?;
                    true
                } else {
                    false
                };

                let mut prev: u32;
                loop {
                    // nife: a scanset that is not closed.
                    if c == '\0' {
                        return Err(-1);
                    }
                    matches.push(c);
                    prev = c.into();
                    c = next_char(&mut format)?;
                    if c == '-' {
                        if let Ok(b']') = u8::try_from(prev) {
                            continue;
                        }
                        c = next_char(&mut format)?;
                        if c == ']' {
                            matches.push('-');
                            break;
                        }
                        prev += 1;
                        while prev < c.into() {
                            matches.push(char::try_from(prev).map_err(|_| -1)?);
                            prev += 1;
                        }
                    } else if c == ']' {
                        break;
                    }
                }

                let mut ptr: Option<*mut c_char> = if ignore {
                    None
                } else {
                    Some(unsafe { ap.next_arg() })
                };

                let mut empty = true;
                while let Some(c) =
                    input.next_within(&mut left, |c| invert != matches.contains(&c))
                {
                    empty = false;
                    if let Some(ref mut ptr) = ptr {
                        unsafe {
                            **ptr = c as c_char;
                            *ptr = ptr.add(1);
                        }
                    }
                }
                if empty {
                    matching_failure!();
                }

                if let Some(ptr) = ptr {
                    unsafe { *ptr = 0 };
                    matched += 1;
                }
            }
            _ => return Err(-1),
        }

        converted = true;
    }
    Ok(matched)
}

pub unsafe fn scanf<T: Kind>(r: Reader<T>, format: Reader<T>, ap: va_list) -> c_int {
    match unsafe { inner_scanf(r, format, ap) } {
        Ok(n) => n,
        Err(n) => n,
    }
}
