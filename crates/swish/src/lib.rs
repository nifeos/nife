//! **The capability shell's logic, with the IO taken out.** `components/src/swish/` is the
//! program, holding the terminal, spawn and result channels, a budget and maybe a directory; this
//! crate is everything it decides or renders with no capability in hand, so it is host-tested.
//! Every renderer writes through `out: &mut dyn FnMut(&[u8])`, and a directory listing comes
//! through a second callback, `expand`, so [`echo`] and [`expansion`] are testable end to end.
//! The split is milestone 70 (`swish`'s remaining logic in a crate, host-testable like its
//! siblings). See `nifeos/record:notes/shell.md`, "The program and the crate (milestone 70)", and
//! `nifeos/record:notes/shell/the-swish-crate.md`.

//! # BUGS
//!
//! - `builtin`, `dispatch_one`, `run` and `spawn` stay in the program: each is a capability
//!   invocation or a print; [`route`] lifts the decision they sit under.
//!
//! Name: ratified 2026-08-01 (calef), replacing `shell`. Refused `shell` (a category), `capsh`
//! (Linux's libcap ships one) and `sheesh` (dated, and an interjection). A swish goes through the
//! net touching nothing; the crate takes the program's name because it is the program's logic.

#![no_std]

pub mod bare;
pub mod complete;
pub mod jig_versions;
pub mod scope;
pub mod sequence;

mod apropos;
mod batching;
mod endowment;
mod ledger_pass;
mod number;
mod preview;
mod reclaim;
mod routing;
mod say;
mod sentences;
mod status;
#[cfg(test)]
mod test_support;
mod timing;
mod words;

#[cfg(test)]
extern crate std;

pub use apropos::{write_apropos, write_found};
pub use batching::{Sweep, write_batch, write_sweep};
use endowment::write_config_values;
pub use endowment::{write_census, write_holdings};
use grant_plan::expansion::{Expansion, NameSet};
use grant_plan::line::{self, Line};
use grant_plan::navigation::{self, PathError};
use grant_plan::{CommandLine, Endowment, Error, ParsedInvocation, ShellHoldings, Streams};
pub use ledger_pass::{
    LEDGER_PAGE_PASS_LIST, declares_ledger_page, image_is_passed_ledger_page, passes_ledger_page,
};
use moho_abi::environment::ConfigurationPage;
use moho_abi::file_system::directory;
use moho_abi::grant::{OutputDeclaration, ProgramArgumentDeclaration};
use moho_abi::service_error::{Code, Decoded};
pub use number::write_num;
pub use preview::{Vouched, write_capabilities, write_image_capabilities, write_preview};
use program_table::{Program, spawn_protocol};
pub use reclaim::{BudgetReturn, is_reclaimed_within, reclaim_budget_within, write_budget_left};
pub use routing::{Route, route};
pub use say::{HEAP_MAXIMUM_BYTES, Say, write_say};
pub use sentences::{
    DISPLAY_BUSY_SENTENCE, FAULTED_SENTENCE, NO_DISPLAY_SENTENCE, REFUSED_BY_MANIFEST_SENTENCE,
    UNVOUCHED_SENTENCE, USER_USAGE, VOUCH_USAGE, image_refusal_sentence, spawn_failure_sentence,
    was_not_spawned, write_at_ceiling, write_help, write_interface_not_served,
    write_interface_undeclared, write_interface_unknown, write_line_too_large_for_child,
    write_outcome, write_past_job_pool, write_pwd, write_refusal, write_too_large_for_child,
    write_vouch,
};
pub use status::{STATUS_WORD, Status};
pub use timing::{Untimed, write_duration, write_timing, write_untimed};
pub use words::{Piece, designation, echo, expansion, is_pattern, pieces, write_set};
