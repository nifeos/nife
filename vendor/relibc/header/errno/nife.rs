// nife: this file is nife's, not relibc's. nife numbers its errors as FreeBSD does, ruled
// 2026-12-02 (UTC): the names, numbers and messages below are FreeBSD's `sys/sys/errno.h`
// (freebsd-src main, revision fe814492cbf0), whose notice follows. The kernel-only negative values
// there are left out.
//
// SPDX-License-Identifier: BSD-3-Clause
//
// Copyright (c) 1982, 1986, 1989, 1993
//     The Regents of the University of California.  All rights reserved.
// (c) UNIX System Laboratories, Inc.
// All or some portions of this file are derived from material licensed
// to the University of California by American Telephone and Telegraph
// Co. or Unix System Laboratories, Inc. and are reproduced herein with
// the permission of UNIX System Laboratories, Inc.
//
// Redistribution and use in source and binary forms, with or without
// modification, are permitted provided that the following conditions
// are met:
// 1. Redistributions of source code must retain the above copyright
// notice, this list of conditions and the following disclaimer.
// 2. Redistributions in binary form must reproduce the above copyright
// notice, this list of conditions and the following disclaimer in the
// documentation and/or other materials provided with the distribution.
// 3. Neither the name of the University nor the names of its contributors
// may be used to endorse or promote products derived from this software
// without specific prior written permission.
//
// THIS SOFTWARE IS PROVIDED BY THE REGENTS AND CONTRIBUTORS ``AS IS'' AND
// ANY EXPRESS OR IMPLIED WARRANTIES, INCLUDING, BUT NOT LIMITED TO, THE
// IMPLIED WARRANTIES OF MERCHANTABILITY AND FITNESS FOR A PARTICULAR PURPOSE
// ARE DISCLAIMED.  IN NO EVENT SHALL THE REGENTS OR CONTRIBUTORS BE LIABLE
// FOR ANY DIRECT, INDIRECT, INCIDENTAL, SPECIAL, EXEMPLARY, OR CONSEQUENTIAL
// DAMAGES (INCLUDING, BUT NOT LIMITED TO, PROCUREMENT OF SUBSTITUTE GOODS
// OR SERVICES; LOSS OF USE, DATA, OR PROFITS; OR BUSINESS INTERRUPTION)
// HOWEVER CAUSED AND ON ANY THEORY OF LIABILITY, WHETHER IN CONTRACT, STRICT
// LIABILITY, OR TORT (INCLUDING NEGLIGENCE OR OTHERWISE) ARISING IN ANY WAY
// OUT OF THE USE OF THIS SOFTWARE, EVEN IF ADVISED OF THE POSSIBILITY OF
// SUCH DAMAGE.
//

use crate::platform::types::c_int;

pub const EPERM: c_int = 1; /* Operation not permitted */
pub const ENOENT: c_int = 2; /* No such file or directory */
pub const ESRCH: c_int = 3; /* No such process */
pub const EINTR: c_int = 4; /* Interrupted system call */
pub const EIO: c_int = 5; /* Input/output error */
pub const ENXIO: c_int = 6; /* Device not configured */
pub const E2BIG: c_int = 7; /* Argument list too long */
pub const ENOEXEC: c_int = 8; /* Exec format error */
pub const EBADF: c_int = 9; /* Bad file descriptor */
pub const ECHILD: c_int = 10; /* No child processes */
pub const EDEADLK: c_int = 11; /* Resource deadlock avoided */
pub const ENOMEM: c_int = 12; /* Cannot allocate memory */
pub const EACCES: c_int = 13; /* Permission denied */
pub const EFAULT: c_int = 14; /* Bad address */
pub const ENOTBLK: c_int = 15; /* Block device required */
pub const EBUSY: c_int = 16; /* Device busy */
pub const EEXIST: c_int = 17; /* File exists */
pub const EXDEV: c_int = 18; /* Cross-device link */
pub const ENODEV: c_int = 19; /* Operation not supported by device */
pub const ENOTDIR: c_int = 20; /* Not a directory */
pub const EISDIR: c_int = 21; /* Is a directory */
pub const EINVAL: c_int = 22; /* Invalid argument */
pub const ENFILE: c_int = 23; /* Too many open files in system */
pub const EMFILE: c_int = 24; /* Too many open files */
pub const ENOTTY: c_int = 25; /* Inappropriate ioctl for device */
pub const ETXTBSY: c_int = 26; /* Text file busy */
pub const EFBIG: c_int = 27; /* File too large */
pub const ENOSPC: c_int = 28; /* No space left on device */
pub const ESPIPE: c_int = 29; /* Illegal seek */
pub const EROFS: c_int = 30; /* Read-only filesystem */
pub const EMLINK: c_int = 31; /* Too many links */
pub const EPIPE: c_int = 32; /* Broken pipe */
pub const EDOM: c_int = 33; /* Numerical argument out of domain */
pub const ERANGE: c_int = 34; /* Result too large */
pub const EAGAIN: c_int = 35; /* Resource temporarily unavailable */
pub const EWOULDBLOCK: c_int = EAGAIN; /* Operation would block */
pub const EINPROGRESS: c_int = 36; /* Operation now in progress */
pub const EALREADY: c_int = 37; /* Operation already in progress */
pub const ENOTSOCK: c_int = 38; /* Socket operation on non-socket */
pub const EDESTADDRREQ: c_int = 39; /* Destination address required */
pub const EMSGSIZE: c_int = 40; /* Message too long */
pub const EPROTOTYPE: c_int = 41; /* Protocol wrong type for socket */
pub const ENOPROTOOPT: c_int = 42; /* Protocol not available */
pub const EPROTONOSUPPORT: c_int = 43; /* Protocol not supported */
pub const ESOCKTNOSUPPORT: c_int = 44; /* Socket type not supported */
pub const EOPNOTSUPP: c_int = 45; /* Operation not supported */
pub const ENOTSUP: c_int = EOPNOTSUPP; /* Operation not supported */
pub const EPFNOSUPPORT: c_int = 46; /* Protocol family not supported */
pub const EAFNOSUPPORT: c_int = 47; /* Address family not supported by protocol family */
pub const EADDRINUSE: c_int = 48; /* Address already in use */
pub const EADDRNOTAVAIL: c_int = 49; /* Can't assign requested address */
pub const ENETDOWN: c_int = 50; /* Network is down */
pub const ENETUNREACH: c_int = 51; /* Network is unreachable */
pub const ENETRESET: c_int = 52; /* Network dropped connection on reset */
pub const ECONNABORTED: c_int = 53; /* Software caused connection abort */
pub const ECONNRESET: c_int = 54; /* Connection reset by peer */
pub const ENOBUFS: c_int = 55; /* No buffer space available */
pub const EISCONN: c_int = 56; /* Socket is already connected */
pub const ENOTCONN: c_int = 57; /* Socket is not connected */
pub const ESHUTDOWN: c_int = 58; /* Can't send after socket shutdown */
pub const ETOOMANYREFS: c_int = 59; /* Too many references: can't splice */
pub const ETIMEDOUT: c_int = 60; /* Operation timed out */
pub const ECONNREFUSED: c_int = 61; /* Connection refused */
pub const ELOOP: c_int = 62; /* Too many levels of symbolic links */
pub const ENAMETOOLONG: c_int = 63; /* File name too long */
pub const EHOSTDOWN: c_int = 64; /* Host is down */
pub const EHOSTUNREACH: c_int = 65; /* No route to host */
pub const ENOTEMPTY: c_int = 66; /* Directory not empty */
pub const EPROCLIM: c_int = 67; /* Too many processes */
pub const EUSERS: c_int = 68; /* Too many users */
pub const EDQUOT: c_int = 69; /* Disc quota exceeded */
pub const ESTALE: c_int = 70; /* Stale NFS file handle */
pub const EREMOTE: c_int = 71; /* Too many levels of remote in path */
pub const EBADRPC: c_int = 72; /* RPC struct is bad */
pub const ERPCMISMATCH: c_int = 73; /* RPC version wrong */
pub const EPROGUNAVAIL: c_int = 74; /* RPC prog. not avail */
pub const EPROGMISMATCH: c_int = 75; /* Program version wrong */
pub const EPROCUNAVAIL: c_int = 76; /* Bad procedure for program */
pub const ENOLCK: c_int = 77; /* No locks available */
pub const ENOSYS: c_int = 78; /* Function not implemented */
pub const EFTYPE: c_int = 79; /* Inappropriate file type or format */
pub const EAUTH: c_int = 80; /* Authentication error */
pub const ENEEDAUTH: c_int = 81; /* Need authenticator */
pub const EIDRM: c_int = 82; /* Identifier removed */
pub const ENOMSG: c_int = 83; /* No message of desired type */
pub const EOVERFLOW: c_int = 84; /* Value too large to be stored in data type */
pub const ECANCELED: c_int = 85; /* Operation canceled */
pub const EILSEQ: c_int = 86; /* Illegal byte sequence */
pub const ENOATTR: c_int = 87; /* Attribute not found */
pub const EDOOFUS: c_int = 88; /* Programming error */
pub const EBADMSG: c_int = 89; /* Bad message */
pub const EMULTIHOP: c_int = 90; /* Multihop attempted */
pub const ENOLINK: c_int = 91; /* Link has been severed */
pub const EPROTO: c_int = 92; /* Protocol error */
pub const ENOTCAPABLE: c_int = 93; /* Capabilities insufficient */
pub const ECAPMODE: c_int = 94; /* Not permitted in capability mode */
pub const ENOTRECOVERABLE: c_int = 95; /* State not recoverable */
pub const EOWNERDEAD: c_int = 96; /* Previous owner died */
pub const EINTEGRITY: c_int = 97; /* Integrity check failed */
pub const ELAST: c_int = 97; /* Must be equal largest errno */

/// String representations for the respective `errno` values, FreeBSD's descriptions of them.
pub(crate) const STR_ERROR: [&str; 98] = [
    "No error: 0",
    "Operation not permitted",
    "No such file or directory",
    "No such process",
    "Interrupted system call",
    "Input/output error",
    "Device not configured",
    "Argument list too long",
    "Exec format error",
    "Bad file descriptor",
    "No child processes",
    "Resource deadlock avoided",
    "Cannot allocate memory",
    "Permission denied",
    "Bad address",
    "Block device required",
    "Device busy",
    "File exists",
    "Cross-device link",
    "Operation not supported by device",
    "Not a directory",
    "Is a directory",
    "Invalid argument",
    "Too many open files in system",
    "Too many open files",
    "Inappropriate ioctl for device",
    "Text file busy",
    "File too large",
    "No space left on device",
    "Illegal seek",
    "Read-only filesystem",
    "Too many links",
    "Broken pipe",
    "Numerical argument out of domain",
    "Result too large",
    "Resource temporarily unavailable",
    "Operation now in progress",
    "Operation already in progress",
    "Socket operation on non-socket",
    "Destination address required",
    "Message too long",
    "Protocol wrong type for socket",
    "Protocol not available",
    "Protocol not supported",
    "Socket type not supported",
    "Operation not supported",
    "Protocol family not supported",
    "Address family not supported by protocol family",
    "Address already in use",
    "Can't assign requested address",
    "Network is down",
    "Network is unreachable",
    "Network dropped connection on reset",
    "Software caused connection abort",
    "Connection reset by peer",
    "No buffer space available",
    "Socket is already connected",
    "Socket is not connected",
    "Can't send after socket shutdown",
    "Too many references: can't splice",
    "Operation timed out",
    "Connection refused",
    "Too many levels of symbolic links",
    "File name too long",
    "Host is down",
    "No route to host",
    "Directory not empty",
    "Too many processes",
    "Too many users",
    "Disc quota exceeded",
    "Stale NFS file handle",
    "Too many levels of remote in path",
    "RPC struct is bad",
    "RPC version wrong",
    "RPC prog. not avail",
    "Program version wrong",
    "Bad procedure for program",
    "No locks available",
    "Function not implemented",
    "Inappropriate file type or format",
    "Authentication error",
    "Need authenticator",
    "Identifier removed",
    "No message of desired type",
    "Value too large to be stored in data type",
    "Operation canceled",
    "Illegal byte sequence",
    "Attribute not found",
    "Programming error",
    "Bad message",
    "Multihop attempted",
    "Link has been severed",
    "Protocol error",
    "Capabilities insufficient",
    "Not permitted in capability mode",
    "State not recoverable",
    "Previous owner died",
    "Integrity check failed",
];
