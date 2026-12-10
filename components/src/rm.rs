//! **`rm`: remove a name, and with `-r` the tree under it** (milestone 47 (navigation and naming), nifeos/record:notes/rm.md).
//!
//! A **program, not a shell builtin**: a builtin would run with the shell's entire endowment, where
//! a program takes an explicit attenuated grant, so `caps rm -r logs` prints the subtree at risk
//! first and a bug in the recursion reaches only what this process was handed. The recursion is
//! here because no single call on `moho_abi::file_system` takes a tree away ([`file_system::Operation::UNLINK`] refuses a
//! directory, [`file_system::Operation::RMDIR`] a non-empty one): enumerate, unlink, recurse, remove bottom-up, each
//! step needing its right at that level, so the walk stops where the capabilities stop. An
//! interrupted run leaves a partial tree and a non-zero exit, since no transaction spans requests.

//! # Capability contract (`kernel/src/user/fs_service/directory_grant.rs`, `start_granted_dir`)
//!
//! - **slot 0**: the narrowed directory endpoint, `WRITE`; [`file_system::ROOT`] on it is **the directory
//!   the name is in**, because taking a name away is an operation on a directory.
//! - **slot 1**: a report endpoint, `WRITE`: framed text, then one end of stream
//!   ([`moho_abi::byte_sink::end_of_stream`], its reserved words zero). Output at slot 1, unlike every other
//!   program, so both wirings agree (nifeos/record:notes/rm.md, "The program's shape").
//! - **slot 2** ([`rm::VERDICT_SLOT`]): a verdict endpoint, `WRITE`, optional: the exit status
//!   and the count, once, after the end of stream ([`moho_abi::grant::rm_report`], [`verdict`]). The
//!   shell leaves it empty.
//! - **[`PAGE_VA`]**: the page shared with the FS server. The options ride in the `START` spec
//!   word ([`caretaker_start_conventions::grant`]), and its two name words are zero: the operands are
//!   the names slot 0's set capability holds.
//!
//! Name: ratified 2026-09-14 (calef, working the unratified worklist), on AGENTS.md's naming
//! section, "standard terms a reader already knows from outside". This is the one of the five
//! Unix names where the acronym rule had to be actively refused rather than being irrelevant; the
//! refusal is below and the ratification rests on it. Introduced 2026-07-31. The Unix command's own name, so the protected class keeps it
//! and a rename would spend a newcomer's recognition to buy nothing. It is a shortening rather
//! than an acronym, so the acronym test set on 2026-09-05 does not reach it; read as one anyway,
//! "remove" is what a reader already takes from `rm`, which is that test's own criterion for an
//! expansion that teaches nothing. The tenet also makes a short name for a typed command a choice
//! its author makes rather than a convention to apply, so no rule was skipped here because none
//! applied.

#![no_std]
// Program entry points, not the crates/ library surface milestone 68's ratchet tracks
// (DECISIONS §107): each `[[bin]]` is its own crate root with one `_start`, and 58 of them
// documenting an OS-facing ABI entry point is not what the lint is for.
#![allow(missing_docs)]
#![no_main]

use caretaker_start_conventions::grant;
use moho_abi::file_system;
use moho_abi::file_system::{directory, directory_entry};
use moho_abi::grant::rm_report as rm;
use moho_abi::service_error::{Code, Decoded};
use user_mode_runtime::mapped_window::MappedWindow;
use user_mode_runtime::{call, exit, send};

/// The granted directory capability: this program's whole authority.
const DIR: u64 = 0;
/// Where the diagnostics and the `-v` lines go, ended by one end of stream.
const REPORT: u64 = 1;
/// Where the verdict goes, after the report has ended.
const VERDICT: u64 = rm::VERDICT_SLOT;
/// The page shared with the FS server.
const PAGE_VA: u64 = moho_abi::layout::PAIR_PAGES
    .page(memory_address_kinds::VirtualCpuAddress::new(
        0x0000_0000_0060_0000,
    ))
    .start()
    .get();

// SAFETY: the wiring maps one page read/write at PAGE_VA before this program runs (milestone 139
// round 2; see `user_mode_runtime::mapped_window`, which is what collapsed the hand-rolled read_volatile/
// write_volatile loops below).
const WINDOW: MappedWindow =
    unsafe { MappedWindow::new(PAGE_VA, moho_abi::file_system::PAGE_BYTES as u64) };

/// `NotFound`, which this contract answers from three different rungs; `-f` cares about exactly one
/// of them (see [`remove`]).
const ENOENT: Code = Code::NotFound;
/// `InvalidInput`, for START words that still carry a name, which no wiring sends.
const EINVAL: Code = Code::InvalidInput;
/// `FilesystemLoop`, borrowed for a tree deeper than this program can walk. It is **this program's
/// refusal and not the filesystem's**, which is why it prints its own sentence for it: nothing was
/// wrong with the directory.
const ELOOP: Code = Code::FilesystemLoop;

/// The code a negative reply word carries, and `InputOutputError` for a word no code of the table
/// names, so a newer server's answer still stops the walk.
fn code_of(word: i64) -> Code {
    match Code::from_word(word) {
        Some(Decoded::Code(code)) => code,
        _ => Code::InputOutputError,
    }
}

/// How deep the walk goes. This program has no allocator, so the recursion is real stack, and each
/// level holds a listing buffer by value. Eight matches the depth of the shell's path stack and
/// is well inside the sixteen handles a `fs_subtree_caretaker` will mint. Deeper is refused rather
/// than silently leaving a tree half-removed with a zero exit status.
const MAXIMUM_DEPTH: usize = 8;

/// One round of a directory listing, decoded out of the shared page. The page is sixteen times
/// larger; a directory bigger than this buffer is read in rounds, and this program cannot hold the
/// page itself on the stack it has.
const LISTING: usize = 128;

/// The buffer [`sweep`] decodes a **whole set** out of, sized by the contract rather than chosen:
/// the widest set a grant carries, a directory entry's header per name and every byte of name the
/// set may hold. It is one frame at the top of the stack and is never held across the recursion,
/// which is why it can be larger than [`LISTING`] on a program with four stack pages.
const SET_LISTING: usize = directory_entry::record_len(0)
    * caretaker_start_conventions::nameset::MAXIMUM_NAMES
    + caretaker_start_conventions::nameset::MAXIMUM_NAME_SET_BYTES;

/// The most rounds one directory takes before the walk gives up on it. A ceiling rather than a limit
/// on directories: **each round removes everything it saw and starts again at cursor 0**, because a
/// removal shifts every entry after it, so a cursor carried across removals would skip names. The
/// bound is here so a directory whose entries somehow stop going away costs a diagnostic instead of
/// a process that never exits.
const MAXIMUM_ROUNDS: usize = 64;

/// Copy `bytes` into the shared page.
fn put_page(bytes: &[u8]) {
    for (i, &b) in bytes
        .iter()
        .take(moho_abi::file_system::PAGE_BYTES)
        .enumerate()
    {
        WINDOW.write_volatile::<u8>(i as u64, b);
    }
}

/// Copy `n` bytes out of it (a listing landed there).
fn get_page(n: usize, out: &mut [u8]) {
    for (i, b) in out.iter_mut().take(n).enumerate() {
        *b = WINDOW.read_volatile::<u8>(i as u64);
    }
}

/// One request that names something: stage the name in the shared page and call. The reply is the
/// contract's `i64`, so a negative value is a negated errno.
fn name_call(verb: file_system::Operation, handle: u64, name: &[u8], w1: u64) -> i64 {
    put_page(name);
    call(
        DIR,
        file_system::request(verb, handle, name.len() as u64)
            .expect("a request the contract packs"),
        w1,
    )
    .0 as i64
}

/// Give a directory handle back. A failure here is not actionable and is deliberately dropped: this
/// program is exiting shortly either way, and a handle nobody closes pins a node in a server whose
/// table outlives its clients.
fn close(handle: u64) {
    call(
        DIR,
        file_system::request(file_system::Operation::CLOSE, handle, 0)
            .expect("a request the contract packs"),
        0,
    );
}

/// **Remove `name` from the directory `parent` names**, recursing if it is a directory and `-r` is
/// on. Returns the errno of the first failure, or `Ok`.
///
/// The order of the two attempts is the whole of "`rm` on a directory is a refusal, never a silent
/// escalation": the [`file_system::Operation::UNLINK`] goes first, and its `EISDIR` is what a plain `rm` reports. The
/// recursive path is only reached because the option said so.
fn remove(parent: u64, name: &[u8], flags: u64, depth: usize, count: &mut u64) -> Result<(), Code> {
    let r = name_call(file_system::Operation::UNLINK, parent, name, 0);
    if r == 0 {
        *count += 1;
        if flags & moho_abi::grant::rm_options::VERBOSE != 0 {
            say(name, b"");
        }
        return Ok(());
    }
    let errno = code_of(r);

    // **`-f`, and exactly what it means** (`rm(1)`: "If the file does not exist, do not display a
    // diagnostic message or modify the exit status"), for *this* case only. A permission failure
    // still reports, and so does an `ENOENT` from elsewhere in the walk: the `OPENDIR` below
    // answers `ENOENT` when the capability may not descend, and swallowing that would turn a walk
    // that could not start into a silent success.
    if errno == ENOENT && flags & moho_abi::grant::rm_options::FORCE != 0 {
        return Ok(());
    }
    if errno != Code::IsADirectory {
        diagnose(name, errno);
        return Err(errno);
    }

    // It is a directory. Without `-r` that is the answer, and it is `rm`'s answer.
    if flags & moho_abi::grant::rm_options::RECURSIVE == 0 {
        diagnose(name, Code::IsADirectory);
        return Err(Code::IsADirectory);
    }
    if depth >= MAXIMUM_DEPTH {
        diagnose(name, ELOOP);
        return Err(ELOOP);
    }

    // Ask for exactly what a recursive removal needs, which is exactly what a `-r` grant carries.
    // Asking for more would be refused (`EPERM`) rather than quietly narrowed, and asking through a
    // grant that carries less is `ENOENT` from the rung above: **a `rm` handed the narrow grant
    // cannot even learn there is a subtree there.**
    let child = name_call(
        file_system::Operation::OPENDIR,
        parent,
        name,
        directory::rights::REMOVE_TREE,
    );
    if child < 0 {
        diagnose(name, code_of(child));
        return Err(code_of(child));
    }
    let emptied = empty(child as u64, flags, depth + 1, count);
    close(child as u64);
    emptied?;

    // Bottom-up: the name goes only once nothing is behind it. A `RMDIR` before this point would
    // have been `ENOTEMPTY`, which is the contract refusing to let one call take a tree away.
    let r = name_call(file_system::Operation::RMDIR, parent, name, 0);
    if r < 0 {
        diagnose(name, code_of(r));
        return Err(code_of(r));
    }
    *count += 1;
    if flags & moho_abi::grant::rm_options::VERBOSE != 0 {
        say(name, b"/");
    }
    Ok(())
}

/// Take everything out of the directory `handle` names, depth first.
///
/// Each round reads one page of entries **from cursor 0** and removes every name it decoded, then
/// starts again, because removing a name shifts the entries after it and `READDIR`'s cursor is an
/// index (nifeos/record:notes/dir-capability.md records that caveat where the verb is defined). Restarting is the
/// cheap correct answer; carrying the cursor would skip names.
///
/// A failure does not stop the round: `rm(1)` removes what it can and reports what it cannot, so
/// the first errno is kept and the walk keeps going. What it does stop is the `RMDIR` above, which
/// would only have answered `ENOTEMPTY` anyway.
fn empty(handle: u64, flags: u64, depth: usize, count: &mut u64) -> Result<(), Code> {
    let mut first_error = None;
    for _ in 0..MAXIMUM_ROUNDS {
        let n = call(
            DIR,
            file_system::request(file_system::Operation::READDIR, handle, 0)
                .expect("a request the contract packs"),
            0,
        )
        .0 as i64;
        if n < 0 {
            // `ENUMERATE` withheld is `EPERM` here, and that is the walk stopping where the
            // capability stops: it can see the directory and not what is in it.
            let errno = code_of(n);
            diagnose(b"", errno);
            return Err(first_error.unwrap_or(errno));
        }
        if n == 0 {
            return match first_error {
                Some(e) => Err(e),
                None => Ok(()),
            };
        }
        // Copy the round out of the shared page before anything else uses it: every removal below
        // stages a name in that same page, so a listing read lazily out of it would be reading its
        // own successor's request.
        let n = (n as usize).min(LISTING);
        let mut buf = [0u8; LISTING];
        get_page(n, &mut buf);

        let mut progress = false;
        for directory_entry::Entry { name, .. } in directory_entry::iter(&buf[..n]) {
            match remove(handle, name, flags, depth, count) {
                Ok(()) => progress = true,
                Err(e) => first_error = first_error.or(Some(e)),
            }
        }
        if !progress {
            // Nothing in this round could be removed, so another round would read the same names.
            return Err(first_error.unwrap_or(Code::PermissionDenied));
        }
    }
    Err(first_error.unwrap_or(ELOOP))
}

/// **Remove everything this process can see** (milestone 47's globbing lane).
///
/// `rm *.txt` grants a directory capability attenuated to the names the pattern matched, and says
/// so with a grant carrying no name ([`grant::WHOLE_NAMESPACE`]); this program learns the names by
/// **enumerating its own capability**, which reveals exactly what the command line printed. One
/// listing, no rounds: a set namespace is *fixed*, so re-reading as [`empty`] must would hand this
/// loop the names it has already taken away, a page of `ENOENT`s.
fn sweep(flags: u64, count: &mut u64) -> Result<(), Code> {
    let n = call(
        DIR,
        file_system::request(file_system::Operation::READDIR, file_system::ROOT, 0)
            .expect("a request the contract packs"),
        0,
    )
    .0 as i64;
    if n < 0 {
        // A capability that may not be listed cannot say what it was granted, which is the one
        // failure this mode cannot work around.
        let errno = code_of(n);
        diagnose(b"", errno);
        return Err(errno);
    }
    let n = (n as usize).min(SET_LISTING);
    let mut buf = [0u8; SET_LISTING];
    get_page(n, &mut buf);

    let mut first_error = None;
    for directory_entry::Entry { name, .. } in directory_entry::iter(&buf[..n]) {
        if let Err(e) = remove(file_system::ROOT, name, flags, 0, count) {
            first_error = first_error.or(Some(e));
        }
    }
    match first_error {
        Some(e) => Err(e),
        None => Ok(()),
    }
}

/// **The `-v` line: the name, and nothing else.** `rm(1)`'s `-v` is "showing them as they are
/// removed", and the default is silence, which is why every call to this is behind the option.
fn say(name: &[u8], suffix: &[u8]) {
    let mut out = [0u8; grant::MAXIMUM_NAME_BYTES + 16];
    let n = pack(&mut out, &[name, suffix, b"\n"]);
    text(&out[..n]);
}

/// **A diagnostic, which is not behind an option**: a failure is a line plus a non-zero exit,
/// always. The sentence comes from [`directory::explain`], so what a human reads is chosen next to the
/// decision that chose the errno rather than reinvented here.
fn diagnose(name: &[u8], errno: Code) {
    let reason: &[u8] = if errno == ELOOP {
        // This program's own refusal, not the filesystem's: `explain` would say "the filesystem
        // refused", which would be a lie about which side gave up.
        b"deeper than rm can walk without an allocator"
    } else {
        directory::explain(errno).as_bytes()
    };
    let mut out = [0u8; grant::MAXIMUM_NAME_BYTES + 96];
    let n = if name.is_empty() {
        pack(&mut out, &[b"rm: ", reason, b"\n"])
    } else {
        pack(&mut out, &[b"rm: ", name, b": ", reason, b"\n"])
    };
    text(&out[..n]);
}

/// Concatenate `parts` into `out`, returning the length. Truncating rather than growing, because
/// this program has no allocator and a diagnostic that could not be printed is worse than one that
/// is short. Each caller's buffer holds a name as long as a grant carries, so a name is never cut.
fn pack(out: &mut [u8], parts: &[&[u8]]) -> usize {
    let mut n = 0;
    for part in parts {
        for &b in *part {
            if n == out.len() {
                return n;
            }
            out[n] = b;
            n += 1;
        }
    }
    n
}

/// Send a line as framed text, 16 bytes per message: the std PAL's stdout framing, which `date`
/// shares deliberately so there is one convention for "a program printed something".
fn text(bytes: &[u8]) {
    for chunk in bytes.chunks(16) {
        let mut w1 = 0u64;
        let mut w2 = 0u64;
        for (i, &b) in chunk.iter().enumerate() {
            if i < 8 {
                w1 |= (b as u64) << (8 * i);
            } else {
                w2 |= (b as u64) << (8 * (i - 8));
            }
        }
        send(REPORT, chunk.len() as u64, w1, w2);
    }
}

/// **Close the report, then send the verdict on its own endpoint** ([`moho_abi::grant::rm_report`]).
///
/// This program's manifest declares [`moho_abi::grant::OutputDeclaration::Bytes`], the sink contract:
/// self-framing byte messages ending in `(end_of_stream(), 0, 0)`, which the shell reads through
/// `moho_abi::byte_sink::Message::decode`, so `rm -rv logs | wc` works. The contract reserves the end of
/// stream's other two words, so the status and the count cannot ride there; they go to
/// [`VERDICT`]. A `SEND` returns only once its message is received, so the verdict cannot overtake
/// the text: when it goes out, the reader already holds every line and the end. With no verdict
/// endpoint the second `SEND` is refused, and nothing is lost that the spawner asked for.
fn verdict(status: u64, count: u64) {
    send(REPORT, moho_abi::byte_sink::end_of_stream(), 0, 0);
    send(VERDICT, status, count, 0);
}

// **The interfaces it links, and the version of each** (milestone 956 (the linked interfaces carry
// checkable versions)): the progenitor refuses these bytes when their ABI entry is not the version
// it serves, and `helpers/interface_declarations_check.py` holds the list to the link graph.
moho_abi::carry_interfaces!(&[
    moho_abi::interfaces_note::DeclaredInterface {
        id: moho_abi::INTERFACE_ID,
        version: moho_abi::VERSION
    },
    moho_abi::interfaces_note::DeclaredInterface {
        id: moho_abi::byte_sink::INTERFACE_ID,
        version: moho_abi::byte_sink::VERSION
    },
    moho_abi::interfaces_note::DeclaredInterface {
        id: moho_abi::clock::INTERFACE_ID,
        version: moho_abi::clock::VERSION
    },
    moho_abi::interfaces_note::DeclaredInterface {
        id: moho_abi::counter_frequency::INTERFACE_ID,
        version: moho_abi::counter_frequency::VERSION
    },
    moho_abi::interfaces_note::DeclaredInterface {
        id: moho_abi::current_cpu::INTERFACE_ID,
        version: moho_abi::current_cpu::VERSION
    },
    moho_abi::interfaces_note::DeclaredInterface {
        id: moho_abi::entropy::INTERFACE_ID,
        version: moho_abi::entropy::VERSION
    },
    moho_abi::interfaces_note::DeclaredInterface {
        id: moho_abi::file_system::INTERFACE_ID,
        version: moho_abi::file_system::VERSION
    },
    moho_abi::interfaces_note::DeclaredInterface {
        id: moho_abi::grant::INTERFACE_ID,
        version: moho_abi::grant::VERSION
    },
    moho_abi::interfaces_note::DeclaredInterface {
        id: moho_abi::socket::INTERFACE_ID,
        version: moho_abi::socket::VERSION
    },
    moho_abi::interfaces_note::DeclaredInterface {
        id: moho_abi::program_start::INTERFACE_ID,
        version: moho_abi::program_start::VERSION
    },
    moho_abi::interfaces_note::DeclaredInterface {
        id: moho_abi::interfaces_note::INTERFACE_ID,
        version: moho_abi::interfaces_note::VERSION
    },
]);

user_mode_runtime::program_entry!(start);

fn start(spec: u64, name_lo: u64, name_hi: u64) -> ! {
    // The options ride in the spec word's mask field, the same field a caretaker's rights ride in:
    // both are "what this process was started with", and neither needs a frame. The bit order is
    // `moho_abi::grant::rm_options`, which is the shell's own numbering, so the program and the prompt cannot
    // disagree about what `-r` means.
    let flags = grant::specification_rights(spec);

    let mut count = 0u64;
    // **The operands are the namespace** (`grant::WHOLE_NAMESPACE`): the shell grants every `rm`
    // a set capability holding exactly the names its command line designated, and this program
    // learns them by listing it. START words that still carry a name are refused, restrictive
    // first, rather than read as a second way to say what to remove. See [`sweep`].
    let removal = if grant::words_carry_no_name(name_lo, name_hi, spec) {
        sweep(flags, &mut count)
    } else {
        diagnose(b"", EINVAL);
        Err(EINVAL)
    };
    let status = match removal {
        Ok(()) => rm::OK,
        // The status is the magnitude of the code word, so it is never zero.
        Err(code) => rm::status((-code.word()) as i32),
    };
    // The end of stream and then the verdict, last and once. Anything this run printed went out
    // before them, so a report that holds only the end means the run printed nothing, which is
    // `rm(1)`'s default.
    verdict(status, count);
    exit();
}

user_mode_runtime::panic_handler!();
