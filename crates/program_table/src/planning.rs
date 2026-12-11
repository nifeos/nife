//! **Planning a typed line against the catalog**: resolve the first word to its row, then hand the
//! row's manifest to the planner in `grant_plan`.
//!
//! Name: provisional, minted 2026-11-14 (UTC) by lane milestone/1094-grant-plan-split.

use crate::{Endowment, Error, ParsedInvocation, Program, ShellHoldings, Streams, expansion};

/// Plan a line against the catalog: resolve its first word to a [`Program`] and plan it against
/// that row's manifest, with no operators on the line. [`plan_stage`] says what is checked.
///
/// Name: provisional, minted 2026-11-14 (UTC) by lane milestone/1094-grant-plan-split.
pub fn plan(
    run: &ParsedInvocation<'_>,
    shell_holdings: &ShellHoldings,
    expanded: &expansion::Expansion,
) -> Result<(Program, Endowment), Error> {
    plan_stage(run, shell_holdings, expanded, &Streams::default())
}

/// [`plan`], with the operators' answer folded in. The program is resolved first, because "there is
/// no such program" is a fact about the system, after the one answer that comes before any name:
/// a line whose quotes do not make sense ([`ParsedInvocation::misquoted`]), since its first word is
/// not reliable either.
///
/// Name: provisional, minted 2026-11-14 (UTC) by lane milestone/1094-grant-plan-split.
pub fn plan_stage(
    run: &ParsedInvocation<'_>,
    shell_holdings: &ShellHoldings,
    expanded: &expansion::Expansion,
    streams: &Streams,
) -> Result<(Program, Endowment), Error> {
    if let Some(r) = run.misquoted() {
        return Err(r);
    }
    let program = Program::from_name(run.program()).ok_or(Error::NoSuchProgram)?;
    let endowment = grant_plan::plan_against_with_streams(
        run,
        program.manifest(),
        shell_holdings,
        expanded,
        streams,
    )?;
    Ok((program, endowment))
}
