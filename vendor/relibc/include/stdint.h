/* Adapted from OpenBSD sys/sys/stdint.h 1.11 (ISC, below; openbsd/src bf198cc6eba0) for nife's C library, replacing the header relibc ships (vendor/README.md). */
/*	$OpenBSD: stdint.h,v 1.11 2019/01/25 00:19:26 millert Exp $	*/

/*
 * Copyright (c) 1997, 2005 Todd C. Miller <millert@openbsd.org>
 *
 * Permission to use, copy, modify, and distribute this software for any
 * purpose with or without fee is hereby granted, provided that the above
 * copyright notice and this permission notice appear in all copies.
 *
 * THE SOFTWARE IS PROVIDED "AS IS" AND THE AUTHOR DISCLAIMS ALL WARRANTIES
 * WITH REGARD TO THIS SOFTWARE INCLUDING ALL IMPLIED WARRANTIES OF
 * MERCHANTABILITY AND FITNESS. IN NO EVENT SHALL THE AUTHOR BE LIABLE FOR
 * ANY SPECIAL, DIRECT, INDIRECT, OR CONSEQUENTIAL DAMAGES OR ANY DAMAGES
 * WHATSOEVER RESULTING FROM LOSS OF USE, DATA OR PROFITS, WHETHER IN AN
 * ACTION OF CONTRACT, NEGLIGENCE OR OTHER TORTIOUS ACTION, ARISING OUT OF
 * OR IN CONNECTION WITH THE USE OR PERFORMANCE OF THIS SOFTWARE.
 */

/*
 * nife: OpenBSD takes each type and each machine-dependent limit from its
 * <machine/_types.h>. nife's C library has no such header: its one compiler,
 * clang, predefines the same facts for every target (__INT64_TYPE__,
 * __INT_FAST16_MAX__, __WCHAR_MAX__ and the rest), and the Rust side agrees
 * with clang on them because both follow the target's ABI. So where OpenBSD
 * names a __int64_t or an __INT_FAST16_MAX, this header names the compiler's
 * macro. The fixed limits of the 8-, 16- and 32-bit types are OpenBSD's own.
 * The 64-bit limits and the constant macros come from the compiler too,
 * because on an LP64 target int64_t is long, and OpenBSD's LL suffix would give
 * INT64_MAX and INT64_C() the type long long. The section numbers are those of
 * C99 (7.18), as OpenBSD's are; C11 and C17 number the header 7.20.
 */

#ifndef _STDINT_H
#define _STDINT_H

/* 7.18.1.1 Exact-width integer types (also in sys/types.h) */
typedef	__INT8_TYPE__		int8_t;
typedef	__UINT8_TYPE__		uint8_t;
typedef	__INT16_TYPE__		int16_t;
typedef	__UINT16_TYPE__		uint16_t;
typedef	__INT32_TYPE__		int32_t;
/* nife: relibc's split header, which other headers include alone. */
#include <bits/uint32-t.h>
typedef	__INT64_TYPE__		int64_t;
typedef	__UINT64_TYPE__		uint64_t;

/* nife: the BSD spellings relibc's code and openlibm use. */
typedef	__UINT8_TYPE__		u_int8_t;
typedef	__UINT16_TYPE__		u_int16_t;
typedef	__UINT64_TYPE__		u_int64_t;
typedef	__UINT64_TYPE__		__uint64_t;

/* 7.18.1.2 Minimum-width integer types */
typedef	__INT_LEAST8_TYPE__	int_least8_t;
typedef	__UINT_LEAST8_TYPE__	uint_least8_t;
typedef	__INT_LEAST16_TYPE__	int_least16_t;
typedef	__UINT_LEAST16_TYPE__	uint_least16_t;
typedef	__INT_LEAST32_TYPE__	int_least32_t;
typedef	__UINT_LEAST32_TYPE__	uint_least32_t;
typedef	__INT_LEAST64_TYPE__	int_least64_t;
typedef	__UINT_LEAST64_TYPE__	uint_least64_t;

/* 7.18.1.3 Fastest minimum-width integer types */
typedef	__INT_FAST8_TYPE__	int_fast8_t;
typedef	__UINT_FAST8_TYPE__	uint_fast8_t;
typedef	__INT_FAST16_TYPE__	int_fast16_t;
typedef	__UINT_FAST16_TYPE__	uint_fast16_t;
typedef	__INT_FAST32_TYPE__	int_fast32_t;
typedef	__UINT_FAST32_TYPE__	uint_fast32_t;
typedef	__INT_FAST64_TYPE__	int_fast64_t;
typedef	__UINT_FAST64_TYPE__	uint_fast64_t;

/* 7.18.1.4 Integer types capable of holding object pointers */
/* nife: relibc's split header, which other headers include alone. */
#include <bits/intptr-t.h>
typedef	__UINTPTR_TYPE__	uintptr_t;

/* 7.18.1.5 Greatest-width integer types */
typedef	__INTMAX_TYPE__		intmax_t;
typedef	__UINTMAX_TYPE__	uintmax_t;

/*
 * 7.18.2 Limits of specified-width integer types.
 *
 * The following object-like macros specify the minimum and maximum limits
 * of integer types corresponding to the typedef names defined above.
 */

/* 7.18.2.1 Limits of exact-width integer types */
#define	INT8_MIN		(-0x7f - 1)
#define	INT16_MIN		(-0x7fff - 1)
#define	INT32_MIN		(-0x7fffffff - 1)
#define	INT64_MIN		(-INT64_MAX - 1)

#define	INT8_MAX		0x7f
#define	INT16_MAX		0x7fff
#define	INT32_MAX		0x7fffffff
#define	INT64_MAX		__INT64_MAX__

#define	UINT8_MAX		0xff
#define	UINT16_MAX		0xffff
#define	UINT32_MAX		0xffffffffU
#define	UINT64_MAX		__UINT64_MAX__

/* 7.18.2.2 Limits of minimum-width integer types */
#define	INT_LEAST8_MIN		INT8_MIN
#define	INT_LEAST16_MIN		INT16_MIN
#define	INT_LEAST32_MIN		INT32_MIN
#define	INT_LEAST64_MIN		INT64_MIN

#define	INT_LEAST8_MAX		INT8_MAX
#define	INT_LEAST16_MAX		INT16_MAX
#define	INT_LEAST32_MAX		INT32_MAX
#define	INT_LEAST64_MAX		INT64_MAX

#define	UINT_LEAST8_MAX		UINT8_MAX
#define	UINT_LEAST16_MAX	UINT16_MAX
#define	UINT_LEAST32_MAX	UINT32_MAX
#define	UINT_LEAST64_MAX	UINT64_MAX

/* 7.18.2.3 Limits of fastest minimum-width integer types */
#define	INT_FAST8_MIN		(-__INT_FAST8_MAX__ - 1)
#define	INT_FAST16_MIN		(-__INT_FAST16_MAX__ - 1)
#define	INT_FAST32_MIN		(-__INT_FAST32_MAX__ - 1)
#define	INT_FAST64_MIN		(-__INT_FAST64_MAX__ - 1)

#define	INT_FAST8_MAX		__INT_FAST8_MAX__
#define	INT_FAST16_MAX		__INT_FAST16_MAX__
#define	INT_FAST32_MAX		__INT_FAST32_MAX__
#define	INT_FAST64_MAX		__INT_FAST64_MAX__

#define	UINT_FAST8_MAX		__UINT_FAST8_MAX__
#define	UINT_FAST16_MAX		__UINT_FAST16_MAX__
#define	UINT_FAST32_MAX		__UINT_FAST32_MAX__
#define	UINT_FAST64_MAX		__UINT_FAST64_MAX__

/* 7.18.2.4 Limits of integer types capable of holding object pointers */
#define	INTPTR_MIN		(-__INTPTR_MAX__ - 1)
#define	INTPTR_MAX		__INTPTR_MAX__
#define	UINTPTR_MAX		__UINTPTR_MAX__

/* 7.18.2.5 Limits of greatest-width integer types */
#define	INTMAX_MIN		(-__INTMAX_MAX__ - 1)
#define	INTMAX_MAX		__INTMAX_MAX__
#define	UINTMAX_MAX		__UINTMAX_MAX__

/*
 * 7.18.3 Limits of other integer types.
 *
 * The following object-like macros specify the minimum and maximum limits
 * of integer types corresponding to types specified in other standard
 * header files.
 */

/* Limits of ptrdiff_t */
#define	PTRDIFF_MIN		(-__PTRDIFF_MAX__ - 1)
#define	PTRDIFF_MAX		__PTRDIFF_MAX__

/* Limits of sig_atomic_t (see the note on wchar_t below) */
#define	SIG_ATOMIC_MIN		(-__SIG_ATOMIC_MAX__ - 1)
#define	SIG_ATOMIC_MAX		__SIG_ATOMIC_MAX__

/* Limit of size_t */
#ifndef	SIZE_MAX
#define	SIZE_MAX		__SIZE_MAX__
#endif

/*
 * nife: clang gives the maximum of these three types and not the minimum,
 * so the minimum is 0 for an unsigned type and -MAX - 1 for a signed one.
 * wchar_t is unsigned on aarch64 and wint_t on riscv64.
 */

/* Limits of wchar_t */
#ifndef	WCHAR_MIN
#ifdef	__WCHAR_UNSIGNED__
#define	WCHAR_MIN		0U
#else
#define	WCHAR_MIN		(-__WCHAR_MAX__ - 1)
#endif
#endif
#ifndef	WCHAR_MAX
#define	WCHAR_MAX		__WCHAR_MAX__
#endif

/* Limits of wint_t */
#ifdef	__WINT_UNSIGNED__
#define	WINT_MIN		0U
#else
#define	WINT_MIN		(-__WINT_MAX__ - 1)
#endif
#define	WINT_MAX		__WINT_MAX__

/*
 * 7.18.4 Macros for integer constants.
 *
 * The following function-like macros expand to integer constants
 * suitable for initializing objects that have integer types corresponding
 * to types defined in <stdint.h>.  The argument in any instance of
 * these macros shall be a decimal, octal, or hexadecimal constant with
 * a value that does not exceed the limits for the corresponding type.
 */

/* 7.18.4.1 Macros for minimum-width integer constants. */
#define	INT8_C(_c)		(_c)
#define	INT16_C(_c)		(_c)
#define	INT32_C(_c)		(_c)
#define	INT64_C(_c)		__INT64_C(_c)

#define	UINT8_C(_c)		(_c)
#define	UINT16_C(_c)		(_c)
#define	UINT32_C(_c)		__UINT32_C(_c)
#define	UINT64_C(_c)		__UINT64_C(_c)

/* 7.18.4.2 Macros for greatest-width integer constants. */
#define	INTMAX_C(_c)		__INTMAX_C(_c)
#define	UINTMAX_C(_c)		__UINTMAX_C(_c)

/*
 * nife: the width macros of ISO/IEC TS 18661-1, which C23 (7.22.2) makes
 * unconditional. OpenBSD has none; a program asks for them as the TS says.
 */
#ifdef __STDC_WANT_IEC_60559_BFP_EXT__
#define	INT8_WIDTH		8
#define	UINT8_WIDTH		8
#define	INT16_WIDTH		16
#define	UINT16_WIDTH		16
#define	INT32_WIDTH		32
#define	UINT32_WIDTH		32
#define	INT64_WIDTH		64
#define	UINT64_WIDTH		64

#define	INT_LEAST8_WIDTH	__INT_LEAST8_WIDTH__
#define	UINT_LEAST8_WIDTH	__INT_LEAST8_WIDTH__
#define	INT_LEAST16_WIDTH	__INT_LEAST16_WIDTH__
#define	UINT_LEAST16_WIDTH	__INT_LEAST16_WIDTH__
#define	INT_LEAST32_WIDTH	__INT_LEAST32_WIDTH__
#define	UINT_LEAST32_WIDTH	__INT_LEAST32_WIDTH__
#define	INT_LEAST64_WIDTH	__INT_LEAST64_WIDTH__
#define	UINT_LEAST64_WIDTH	__INT_LEAST64_WIDTH__

#define	INT_FAST8_WIDTH		__INT_FAST8_WIDTH__
#define	UINT_FAST8_WIDTH	__INT_FAST8_WIDTH__
#define	INT_FAST16_WIDTH	__INT_FAST16_WIDTH__
#define	UINT_FAST16_WIDTH	__INT_FAST16_WIDTH__
#define	INT_FAST32_WIDTH	__INT_FAST32_WIDTH__
#define	UINT_FAST32_WIDTH	__INT_FAST32_WIDTH__
#define	INT_FAST64_WIDTH	__INT_FAST64_WIDTH__
#define	UINT_FAST64_WIDTH	__INT_FAST64_WIDTH__

#define	INTPTR_WIDTH		__INTPTR_WIDTH__
#define	UINTPTR_WIDTH		__INTPTR_WIDTH__
#define	INTMAX_WIDTH		__INTMAX_WIDTH__
#define	UINTMAX_WIDTH		__INTMAX_WIDTH__
#define	PTRDIFF_WIDTH		__PTRDIFF_WIDTH__
#define	SIG_ATOMIC_WIDTH	__SIG_ATOMIC_WIDTH__
#define	SIZE_WIDTH		__SIZE_WIDTH__
#define	WCHAR_WIDTH		__WCHAR_WIDTH__
#define	WINT_WIDTH		__WINT_WIDTH__
#endif

#endif /* _STDINT_H */
