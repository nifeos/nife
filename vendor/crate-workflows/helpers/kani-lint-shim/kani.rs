//! Enough of Kani's API for `clippy` to type-check the proof harnesses (milestone 113).
//!
//! `cfg(kani)` is set by the model checker and by nothing else, so until this existed the tree's
//! `#[cfg(kani)]` verification modules were compiled by no gate at all: not by `script/lint`'s
//! thirteen clippy passes, and not by `cargo test`. The consequence was measured rather than
//! guessed: **13 undocumented `unsafe` sites and 13 other clippy warnings**, in code that exists to
//! decide what the proofs are about. See notes/unsafe-obligations.md.
//!
//! `script/lint` compiles this with `rustc`, then runs a fourteenth clippy pass with `--cfg kani`
//! and `--extern kani=` pointing here. The alternative was `-D warnings` on the `script/verify`
//! build, which is correct by construction and finds **none of the 26**: `cargo kani` drives a
//! rustc, not a clippy-driver, so no `clippy::` lint can fire there at all.
//!
//! # What this is not
//!
//! **It is not Kani, and a clean lint pass is not a proof.** The surface below is the things
//! the harnesses use ([`any`], [`any_where`], [`Arbitrary`], [`assert`], [`assume`], [`cover`], `cover!`, `proof`, `should_panic`,
//! `solver`, `stub`, `unwind`), with the semantics deleted:
//! [`any`] returns nothing, [`assume`] constrains nothing.
//!
//! **It is deliberately looser than the real thing in one place.** Kani's `any` requires
//! `T: Arbitrary`; this one takes any `T` at all, because a lint gate must never reject code the
//! model checker accepts. The direction of the error matters: a harness that only *this* accepts
//! fails under `cargo kani`, loudly, at the one place anybody would look.
//!
//! # BUGS
//!
//! **A harness that reaches for Kani API this does not have breaks the lint pass, not the proof.**
//! `kani::proof_for_contract` and `#[derive(kani::Arbitrary)]` are both real and
//! both absent here; the `Arbitrary` trait is here, for a hand-written impl, and its derive is not.
//! The failure is a compile error naming the missing item, which is a fine way to find out; the fix
//! is to add the item below rather than to drop the pass. The surface was five
//! items across 21 crates and 108 harnesses when this was written, so growth is expected to be rare
//! and cheap.
//!
//! **Names are provisional**, per CLAUDE.md's naming tenet, except for `kani` itself: the harnesses
//! write `kani::any`, so the crate has exactly one possible name.

#![no_std]

pub use kani_attributes::{proof, should_panic, solver, stub, unwind};

/// A symbolic value. Under Kani this is the whole point; here it only has to type-check.
///
/// Unbounded in `T` on purpose: see the module's "looser than the real thing" note.
pub fn any<T>() -> T {
    unimplemented!("the lint shim's `kani::any` is never executed")
}

/// `kani::any_where(|value| condition)`: a symbolic value that satisfies the condition. Kani
/// bounds `T` by `Arbitrary`; like [`any`], this takes any `T`, and the closure is type-checked
/// and dropped.
pub fn any_where<T, F: FnOnce(&T) -> bool>(_condition: F) -> T {
    unimplemented!("the lint shim's `kani::any_where` is never executed")
}

/// `kani::Arbitrary`, which a crate implements for its own types under `cfg(kani)` so that a
/// harness can write `kani::any::<Type>()`. Here only the trait is needed, so the impl type-checks;
/// [`any`] does not require it.
pub trait Arbitrary {
    /// Any value of the type.
    fn any() -> Self;
}

/// `kani::assert(cond, msg)`: an assertion with a named failure. In a `no_std` crate Kani prints a
/// placeholder for the message of `assert!`, so harnesses call this to get the name. Same signature
/// as Kani's (`const fn`, `msg: &'static str`); the condition is evaluated and discarded here.
pub const fn assert(condition: bool, message: &'static str) {
    let _ = condition;
    let _ = message;
}

/// `kani::cover(cond, msg)`: the function form of `cover!`, with Kani's signature.
pub const fn cover(condition: bool, message: &'static str) {
    let _ = condition;
    let _ = message;
}

/// A constraint on the symbolic state. Under Kani it prunes the search; here it does nothing.
pub fn assume(_condition: bool) {}

/// `kani::cover!(cond)`: an assertion that the state is *reachable*, which is how the harnesses
/// check that a bound has not quietly made a proof vacuous. Evaluated and discarded here, so the
/// expression is still type-checked and its variables still count as used.
#[macro_export]
macro_rules! cover {
    ($condition:expr $(, $message:literal)? $(,)?) => {
        let _ = $condition;
    };
}
