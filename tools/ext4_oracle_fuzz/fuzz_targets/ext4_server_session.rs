//! Fuzz `ext4_server::Server::handle` with whole client sessions over a corrupted corpus image,
//! and check the server's rules after every request.
//!
//! An input picks a generated image and a few corruptions of it (`ext4_oracle_fuzz::image`), then
//! a session of up to [`MAXIMUM_REQUESTS`] requests as the kernel would deliver them. A request's
//! name is drawn from the corpus tree's own names (`tools/ext4_oracle/corpus/populate.py`), the
//! names a walk must refuse, or raw bytes, so a session reaches real files and directories and
//! not only refusals.
//!
//! # The rules it checks, beyond "no panic"
//!
//! 1. *Read only.* Every verb the contract marks as mutating answers `EROFS`, and an unknown code
//!    answers `EINVAL`. The binding verbs change no byte of the volume, so they answer as
//!    `subtree_scope` rules, for the session's badge `0`, which no binding can scope.
//! 2. *Handles.* A minted handle is in `1..NEVER_MINTED_HANDLE`, is not one already held or one
//!    closed earlier in the session, and no more than 256 are held at once. `CLOSE` of `ROOT` or of a grant's root answers `EINVAL`, and of
//!    any other held handle succeeds. A request on a handle that is neither `ROOT` nor held
//!    succeeds at nothing, except `UNBIND` and `BIND_SYNC`, which name a badge and no handle. An
//!    `UNBIND` that succeeds closes the grant's root. The model of what is held and which badge is
//!    rooted where is this file's own, kept from the replies.
//! 3. *Scope.* A request that succeeds through a path named only names: no `.`, `..`, empty
//!    component, leading or trailing `/`, or the attribute store's reserved name.
//! 4. *Bounds.* A reply never claims more bytes than the window it could fill, and every error
//!    word carries a code in `1..=MAXIMUM_ERRNO`.
//! 5. *Stable reads.* The image never changes, so the same `READ` asked twice answers the same
//!    bytes.
//!
//! Name: provisional, minted 2026-11-26 (UTC) by lane/ext4-fuzz-rotation; calef names things.

#![no_main]

use std::collections::{BTreeMap, BTreeSet};

use ext4_oracle_fuzz::{image, is_relative_path_of_names, request, result, serve};
use libfuzzer_sys::arbitrary::{Result, Unstructured};
use libfuzzer_sys::fuzz_target;
use moho_abi::file_system;
use moho_abi::file_system::directory::rights;
use moho_abi::file_system::{extended_attribute, verb};
use moho_abi::service_error::Code;

/// Requests per session. Long enough to open, descend, read, close and reuse a slot.
const MAXIMUM_REQUESTS: usize = 48;
/// The most handles a server holds at once (`ext4_server`'s own bound).
const MAXIMUM_OPEN_HANDLES: usize = 256;
/// The page a listing, an attribute or the statistics reply fills at most.
const PAGE: usize = moho_abi::block::BLOCK_BYTES;

/// **Path components the corpus holds**, and the ones a walk must refuse.
const COMPONENTS: &[&[u8]] = &[
    b"files",
    b"size-0",
    b"size-1",
    b"size-60",
    b"size-1048579",
    b"hard-c",
    b"extents",
    b"depth-0",
    b"depth-1",
    b"depth-2",
    b"hole-only",
    b"htree",
    b"entry-00000-",
    b"links",
    b"fast",
    b"slow",
    b"fast-59",
    b"slow-60",
    b"dangling",
    b"hard-a",
    b"hard-b",
    b"attributes",
    b"small",
    b"large",
    b"directory",
    b"names",
    b"with space",
    "café".as_bytes(),
    "日本語".as_bytes(),
    b".hidden",
    b"-dash",
    b"fifo",
    b"empty-directory",
    b"deep",
    b"level-0",
    b"level-1",
    b"leaf",
    b"timestamps",
    b"nanoseconds",
    b"before-1970",
    b"after-2106",
    b"lost+found",
    b".",
    b"..",
    b"",
    b".extended-attributes",
    b"a\0b",
];

/// **Attribute names the corpus holds**, and a few it does not.
const ATTRIBUTES: &[&[u8]] = &[
    b"user.color",
    b"user.empty",
    b"user.blob",
    b"user.second",
    b"user.on-a-directory",
    b"user.absent",
    b"",
    b"trusted.x",
    b"user.\0",
];

/// The verbs a session draws from: every code the contract defines, mutating ones included.
const DEFINED_CODES: &[file_system::Operation] = &[
    file_system::Operation::OPEN,
    file_system::Operation::READ,
    file_system::Operation::WRITE,
    file_system::Operation::CLOSE,
    file_system::Operation::FSTAT,
    file_system::Operation::CREATE,
    file_system::Operation::TRUNCATE,
    file_system::Operation::OPENDIR,
    file_system::Operation::READDIR,
    file_system::Operation::MKDIR,
    file_system::Operation::RENAME,
    file_system::Operation::UNLINK,
    file_system::Operation::RMDIR,
    file_system::Operation::GETXATTR,
    file_system::Operation::SETXATTR,
    file_system::Operation::LISTXATTR,
    file_system::Operation::REMOVEXATTR,
    file_system::Operation::GET_VOLUME_STATISTICS,
    file_system::Operation::SYNC,
    file_system::Operation::GET_MODIFICATION_TIME_UNIX_SECONDS,
    file_system::Operation::SET_MODIFICATION_TIME,
    file_system::Operation::SET_MODIFICATION_TIME_AT_UNIX_SECONDS,
    file_system::Operation::NARROW,
];

/// The codes outside [`DEFINED_CODES`] a session also draws from.
const OTHER_CODES: &[u8] = &[64, 65, 66, 0, 24, 63, 67, 0xff];

/// Whether the name a verb carries is a path the walk resolves (as opposed to an attribute
/// name, or no name).
fn takes_path(code: file_system::Operation) -> bool {
    matches!(
        code,
        file_system::Operation::OPEN
            | file_system::Operation::OPENDIR
            | file_system::Operation::GET_MODIFICATION_TIME_UNIX_SECONDS
    )
}

fn path(u: &mut Unstructured) -> Result<Vec<u8>> {
    if u.ratio(1, 8)? {
        let len = u.int_in_range(0..=300)?;
        return Ok(u.bytes(len)?.to_vec());
    }
    let mut out = Vec::new();
    for i in 0..u.int_in_range(1..=4)? {
        if i > 0 {
            out.push(b'/');
        }
        out.extend_from_slice(u.choose(COMPONENTS)?);
    }
    if u.ratio(1, 16)? {
        out.insert(0, b'/');
    }
    Ok(out)
}

fn step_rights(u: &mut Unstructured) -> Result<u64> {
    Ok(match u.int_in_range(0..=3)? {
        0 => rights::PARENT_RIGHTS,
        1 => rights::READ,
        2 => rights::ENUMERATE | rights::DESCEND | rights::READ,
        _ => u.arbitrary()?,
    })
}

/// One request as drawn: its verb, handle, name, second word and length.
struct Drawn {
    code: file_system::Operation,
    handle: u64,
    name: Vec<u8>,
    w1: u64,
    len: u64,
}

fn draw(u: &mut Unstructured, held: &BTreeSet<u64>, closed: &BTreeSet<u64>) -> Result<Drawn> {
    let drawn = u.choose_index(DEFINED_CODES.len() + OTHER_CODES.len())?;
    let code = match DEFINED_CODES.get(drawn) {
        Some(code) => *code,
        None => OTHER_CODES[drawn - DEFINED_CODES.len()].into(),
    };
    let handle = match u.int_in_range(0..=6)? {
        0 | 1 => file_system::ROOT,
        2..=4 if !held.is_empty() => *held.iter().nth(u.choose_index(held.len())?).unwrap(),
        5 if !closed.is_empty() => *closed.iter().nth(u.choose_index(closed.len())?).unwrap(),
        _ => u.int_in_range(0..=file_system::NEVER_MINTED_HANDLE)?,
    };
    let mut name: Vec<u8> = match code {
        file_system::Operation::GETXATTR => u.choose(ATTRIBUTES)?.to_vec(),
        _ if takes_path(code) || u.ratio(1, 4)? => path(u)?,
        _ => Vec::new(),
    };
    name.truncate(PAGE);
    let w1: u64 = match code {
        file_system::Operation::OPEN
        | file_system::Operation::OPENDIR
        | file_system::Operation::NARROW => step_rights(u)?,
        file_system::Operation::READ | file_system::Operation::READDIR => {
            u.int_in_range(0..=1 << 21)?
        }
        _ => u.arbitrary()?,
    };
    let len = match code {
        file_system::Operation::READ => {
            u.int_in_range(0..=file_system::MAXIMUM_TRANSFER_BYTES as u64 + 1)?
        }
        _ => name.len() as u64,
    };
    Ok(Drawn {
        code,
        handle,
        name,
        w1,
        len,
    })
}

/// Whether `code` is one of the binding verbs, which the contract's verb table does not carry.
fn is_binding(code: file_system::Operation) -> bool {
    matches!(
        code,
        file_system::Operation::BIND
            | file_system::Operation::UNBIND
            | file_system::Operation::BIND_SYNC
    )
}

/// Rules 1 and 2 for a request whose answer they settle: whether the request is done with.
/// `roots` maps each badge a `BIND` scoped to the handle of its grant's root.
fn refused_as_it_must_be(
    code: file_system::Operation,
    handle: u64,
    answer: Reply,
    r0: i64,
    (held, roots): (&BTreeSet<u64>, &BTreeMap<u64, u64>),
) -> bool {
    // Rule 1: read only.
    match verb::of(code) {
        Some(v) if v.mutates() => {
            assert_eq!(
                answer,
                Err(Code::ReadOnlyFilesystem),
                "mutating verb {code:?} answered {r0}"
            );
            return true;
        }
        None if is_binding(code) => {}
        None => {
            assert_eq!(
                answer,
                Err(Code::InvalidInput),
                "unknown code {code:?} answered {r0}"
            );
            return true;
        }
        Some(_) => {}
    }

    // Rule 2: ROOT stays bound, and no handle but ROOT and the held ones does anything.
    if code == file_system::Operation::CLOSE && handle == file_system::ROOT {
        assert_eq!(
            answer,
            Err(Code::InvalidInput),
            "CLOSE of ROOT answered {r0}"
        );
        return true;
    }
    if code == file_system::Operation::CLOSE && roots.values().any(|&root| root == handle) {
        assert_eq!(
            answer,
            Err(Code::InvalidInput),
            "CLOSE of grant root {handle} answered {r0}"
        );
        return true;
    }
    let names_a_handle = !matches!(
        code,
        file_system::Operation::UNBIND | file_system::Operation::BIND_SYNC
    );
    if names_a_handle && handle != file_system::ROOT && !held.contains(&handle) {
        assert!(
            answer.is_err(),
            "verb {code:?} on handle {handle}, never minted, answered {r0}"
        );
        return true;
    }
    if code == file_system::Operation::CLOSE {
        assert_eq!(answer, Ok(0), "CLOSE of held handle {handle} answered {r0}");
    }
    false
}

type Reply = core::result::Result<u64, ext4_server::ErrorNumber>;

fn session(u: &mut Unstructured) -> Result<()> {
    let image = image(u)?;
    let Some(mut server) = serve(image) else {
        return Ok(());
    };
    let mut window = vec![0u8; file_system::MAXIMUM_TRANSFER_BYTES];
    let mut held: BTreeSet<u64> = BTreeSet::new();
    let mut closed: BTreeSet<u64> = BTreeSet::new();
    let mut roots: BTreeMap<u64, u64> = BTreeMap::new();

    for _ in 0..u.int_in_range(1..=MAXIMUM_REQUESTS)? {
        let Drawn {
            code,
            handle,
            name,
            w1,
            len,
        } = draw(u, &held, &closed)?;
        window[..name.len()].copy_from_slice(&name);
        let w0 = request(code, handle, len);
        let (r0, _) = server.handle(0, 0, w0, w1, &mut window);
        let answer = result(r0);
        if refused_as_it_must_be(code, handle, answer, r0, (&held, &roots)) {
            continue;
        }
        let Ok(value) = answer else { continue };

        // Rule 3: scope.
        if takes_path(code) {
            assert!(
                is_relative_path_of_names(&name)
                    && !name
                        .split(|&b| b == b'/')
                        .any(|c| c == extended_attribute::STORE_DIRECTORY.as_bytes()),
                "verb {code:?} succeeded through path {name:?}"
            );
        }

        match code {
            file_system::Operation::OPEN
            | file_system::Operation::OPENDIR
            | file_system::Operation::NARROW => {
                assert!(
                    (1..file_system::NEVER_MINTED_HANDLE).contains(&value),
                    "minted handle {value} is out of range"
                );
                assert!(
                    !closed.contains(&value),
                    "minted handle {value} was closed earlier"
                );
                assert!(held.insert(value), "minted handle {value} is already held");
                assert!(
                    held.len() <= MAXIMUM_OPEN_HANDLES,
                    "{} handles held",
                    held.len()
                );
            }
            file_system::Operation::CLOSE => {
                held.remove(&handle);
                closed.insert(handle);
            }
            file_system::Operation::BIND => {
                assert!(
                    roots.insert(w1, handle).is_none(),
                    "BIND of badge {w1}, already bound, succeeded"
                );
            }
            file_system::Operation::UNBIND => {
                if let Some(root) = roots.remove(&w1) {
                    held.remove(&root);
                    closed.insert(root);
                }
            }
            // Rules 4 and 5: bounds, and a stable read.
            file_system::Operation::READ => {
                let n = value as usize;
                assert!(
                    n as u64 <= len && n <= window.len(),
                    "READ of {len} answered {n}"
                );
                let first = window[..n].to_vec();
                let (again, _) = server.handle(0, 0, w0, w1, &mut window);
                assert_eq!(again, r0, "the same READ answered {r0}, then {again}");
                assert_eq!(
                    &window[..n],
                    &first[..],
                    "the same READ answered other bytes"
                );
            }
            file_system::Operation::READDIR
            | file_system::Operation::LISTXATTR
            | file_system::Operation::GET_VOLUME_STATISTICS => {
                assert!(
                    value as usize <= PAGE,
                    "verb {code:?} filled {value} bytes of a page"
                );
            }
            file_system::Operation::GETXATTR => {
                let n = extended_attribute::reply_value_len(r0);
                assert!(n <= PAGE, "GETXATTR filled {n} bytes of a page");
            }
            _ => {}
        }
    }
    Ok(())
}

fuzz_target!(|data: &[u8]| {
    let _ = session(&mut Unstructured::new(data));
});
